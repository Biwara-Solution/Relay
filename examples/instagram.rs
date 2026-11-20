//! Instagram: connect, publish a story, read it back and its numbers.
//!
//! OFFLINE STUB by default: see `common/mod.rs`. Run with `cargo run --example instagram`.
//! Instagram fetches media from a public URL, so the online path needs `RELAY_EXAMPLE_IMAGE_URL`
//! (a public JPEG). It posts a **story**, which expires by itself: this client has no call to delete
//! a published media.

#[path = "common/mod.rs"]
mod common;

use std::sync::Arc;

use relay::instagram::{
    Instagram, InstagramEndpoints, InstagramPost, PublishWait, StoryMedia, check_post,
};
use relay::{SdkError, SystemClock};

fn client() -> Instagram {
    Instagram::new(
        common::http(),
        InstagramEndpoints::production(),
        Arc::new(SystemClock),
    )
}

/// Connect (steps 1 and 2), post (3), read back (4), limit and numbers (5).
async fn online_flow() -> Result<(), SdkError> {
    let instagram = client();
    let access = common::token();

    // 1. The member opens the authorize URL, 2. Instagram sends them back with a code, which
    //    `instagram.exchange_code(&app, redirect, code)` turns into a 60-day token and the Instagram
    //    user id (not run here). The token renews itself: hand `instagram.refresher()` to a
    //    `TokenManager`.
    let me = instagram.discover(&access).await?;
    println!("posting as @{} ({})", me.username, me.id);

    // 3. Post. The container is made, awaited and published. Keep the container id before the
    //    publish with a `ContainerSink` (`publish_saved`) so that a crash cannot lose it.
    let url = std::env::var("RELAY_EXAMPLE_IMAGE_URL").expect("RELAY_EXAMPLE_IMAGE_URL is set");
    let post = InstagramPost::story(StoryMedia::Image { url });
    let made = match instagram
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

    // 4. Read back, 5. the daily limit and the numbers.
    println!(
        "media: {:?}",
        instagram.get_media(&access, &made.media_id.0).await?
    );
    println!(
        "limit: {:?}",
        instagram.publishing_limit(&access, &me.id).await?
    );
    println!(
        "metrics: {:?}",
        instagram
            .fetch_post_metrics(&access, &made.media_id.0)
            .await?
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let instagram = client();
    let url = instagram
        .authorize_url(
            &common::app(),
            "https://example.invalid/callback",
            "state-1",
        )
        .expect("the authorize URL builds");
    println!("authorize URL: {}", url.split('?').next().unwrap_or(""));
    println!("scopes: {}", relay::instagram::SCOPES.join(","));

    // The checks that need no request: a post Instagram would refuse is refused here.
    let too_long = InstagramPost::image("https://example.invalid/a.jpg", &"x".repeat(2201));
    match check_post(&too_long) {
        Ok(()) => println!("a 2201-character caption: accepted"),
        Err(error) => println!("a 2201-character caption: {}", error.code),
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
