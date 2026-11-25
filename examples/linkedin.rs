//! LinkedIn: connect, post text, read the post state and the metrics.
//!
//! OFFLINE STUB by default: see `common/mod.rs`. Run with `cargo run --example linkedin`.

#[path = "common/mod.rs"]
mod common;

use relay::SdkError;
use relay::linkedin::errors::{Api, LinkedInEndpoints};
use relay::linkedin::oauth::{authorize_url, scopes};
use relay::linkedin::publish::{PostContent, PostRequest, post_body};

/// The REST API version header LinkedIn wants, as `YYYYMM`.
const API_VERSION: &str = "202511";

fn request(author: &str) -> PostRequest {
    PostRequest {
        author: author.to_string(),
        commentary: "Hello from the Relay example.".to_string(),
        content: PostContent::TextOnly,
    }
}

async fn online_flow() -> Result<(), SdkError> {
    let api = Api::new(
        common::http(),
        LinkedInEndpoints::production(),
        API_VERSION,
        common::token(),
    )?;

    // Connect: `relay::linkedin::exchange_code` turns the code into tokens. `identity` then says
    // who the member is, and the post author is their person URN.
    let person = api.identity().await?;
    println!("connected: {person:?}");

    // Post, then read the state and the metrics of the post.
    let author =
        std::env::var("RELAY_EXAMPLE_AUTHOR").expect("RELAY_EXAMPLE_AUTHOR is a person URN");
    let urn = api.create_post(&request(&author)).await?;
    println!("created {}", urn.public_url());
    println!("state: {:?}", api.read_post(&urn.0).await?);
    println!(
        "metrics: {:?}",
        api.fetch_post_metrics(&author, &urn.0).await?
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let endpoints = LinkedInEndpoints::production();
    let url = authorize_url(
        &endpoints,
        &common::app(),
        "https://example.invalid/callback",
        false,
        "state-1",
    )
    .expect("the authorize URL builds");
    println!("authorize URL: {}", url.split('?').next().unwrap_or(""));
    println!("scopes: {}", scopes(false).join(" "));

    let body = post_body(&request("urn:li:person:example")).expect("the body builds");
    println!("post body: {body}");

    if common::online() {
        if let Err(error) = online_flow().await {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    } else {
        common::offline_notice();
    }
}
