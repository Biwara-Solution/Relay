//! Threads: connect, publish a text post, read it back, its numbers, then delete it.
//!
//! OFFLINE STUB by default: see `common/mod.rs`. Run with `cargo run --example threads`.
//! Media is fetched by Threads from a public URL: this example posts text only.

#[path = "common/mod.rs"]
mod common;

use std::sync::Arc;

use relay::threads::{PublishWait, Threads, ThreadsEndpoints, ThreadsPost, check_post};
use relay::{SdkError, SystemClock};

fn client() -> Threads {
    Threads::new(
        common::http(),
        ThreadsEndpoints::production(),
        Arc::new(SystemClock),
    )
}

/// Connect (steps 1 and 2), post (3), read back (4), numbers (5) and delete (6).
async fn online_flow() -> Result<(), SdkError> {
    let threads = client();
    let access = common::token();

    // 1. The member opens the authorize URL, 2. Threads sends them back with a code, which
    //    `threads.exchange_code(&app, redirect, code)` turns into a 60-day token and the Threads
    //    user id (not run here). The token renews itself: hand `threads.refresher()` to a
    //    `TokenManager`.
    let me = threads.discover(&access).await?;
    println!("posting as @{} ({})", me.username, me.id);

    // 3. Post. The container is made, awaited and published; an unknown outcome carries the
    //    container so the caller can ask what became of it.
    let post = ThreadsPost::text("Relay example, deleted right after.");
    let made = match threads
        .publish(&access, &me.id, &post, &PublishWait::default())
        .await
    {
        Ok(made) => made,
        Err(failure) => {
            println!(
                "no post: {} (container: {:?})",
                failure.error, failure.container_id
            );
            return Err(failure.error);
        }
    };

    // 4. Read back, 5. numbers, 6. delete.
    println!(
        "post: {:?}",
        threads.get_post(&access, &made.post_id.0).await?
    );
    println!(
        "metrics: {:?}",
        threads.fetch_post_metrics(&access, &made.post_id.0).await?
    );
    threads.delete_post(&access, &made.post_id.0).await?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let threads = client();
    let url = threads
        .authorize_url(
            &common::app(),
            "https://example.invalid/callback",
            "state-1",
        )
        .expect("the authorize URL builds");
    println!("authorize URL: {}", url.split('?').next().unwrap_or(""));
    println!("scopes: {}", relay::threads::SCOPES.join(","));

    // The checks that need no request: a post Threads would refuse is refused here.
    let too_long = ThreadsPost::text(&"x".repeat(501));
    match check_post(&too_long) {
        Ok(()) => println!("a 501-character post: accepted"),
        Err(error) => println!("a 501-character post: {}", error.code),
    }

    if common::online() {
        if let Err(error) = online_flow().await {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    } else {
        common::offline_notice();
    }
}
