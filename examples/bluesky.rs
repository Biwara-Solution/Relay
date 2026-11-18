//! Bluesky: connect with an app password, post text, read the record and the metrics.
//!
//! OFFLINE STUB by default: see `common/mod.rs`. Run with `cargo run --example bluesky`.

#[path = "common/mod.rs"]
mod common;

use relay::bluesky::metrics::{PUBLIC_APPVIEW, fetch_post_metrics};
use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::read::get_record;
use relay::bluesky::session::{DEFAULT_SERVICE, create_session};
use relay::{Clock, SdkError, Secret, SystemClock};

async fn online_flow() -> Result<(), SdkError> {
    let http = common::http();
    let identifier = std::env::var("RELAY_EXAMPLE_HANDLE").expect("RELAY_EXAMPLE_HANDLE is set");
    let app_password = Secret::new(std::env::var("RELAY_EXAMPLE_TOKEN").expect("an app password"));

    // Connect: Bluesky has no OAuth here, a handle and an app password open a session.
    let session = create_session(&http, DEFAULT_SERVICE, &identifier, &app_password).await?;
    let credential = session.into_credential(DEFAULT_SERVICE, &identifier, app_password);

    // Post, then read the record back and fetch the counts.
    let created = create_post(
        &http,
        &credential,
        &PostRecord::new("Hello from the Relay example."),
    )
    .await?;
    println!("created {}", created.uri);
    println!(
        "record: {:?}",
        get_record(&http, DEFAULT_SERVICE, &created.uri).await?
    );
    println!(
        "metrics: {:?}",
        fetch_post_metrics(&http, PUBLIC_APPVIEW, &created.uri).await?
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // Offline: the record Relay would send, with its link facet.
    let record = PostRecord::new("Read https://example.com/post now");
    let json = record.to_json(SystemClock.now());
    println!("record: {json}");
    println!(
        "rules check: {:?}",
        relay::bluesky::rules::check_post("Read https://example.com/post now", &[])
    );

    if common::online() {
        if let Err(error) = online_flow().await {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    } else {
        common::offline_notice();
    }
}
