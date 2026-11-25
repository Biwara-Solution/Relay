//! TikTok: connect, post a self-only video, read the publish status and the metrics.
//!
//! OFFLINE STUB by default: see `common/mod.rs`. Run with `cargo run --example tiktok`.

#[path = "common/mod.rs"]
mod common;

use relay::SdkError;
use relay::tiktok::creator::creator_info;
use relay::tiktok::oauth::{SCOPES, TikTokEndpoints, authorize_url};
use relay::tiktok::publish::{InitRequest, init_video};
use relay::tiktok::rules::{Privacy, TikTokOptions};
use relay::tiktok::status::publish_status;
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK, upload_chunks};

/// Options for a test post: only the account holder sees it.
fn options() -> TikTokOptions {
    TikTokOptions {
        privacy: Privacy::SelfOnly,
        disable_comments: true,
        disable_duet: true,
        disable_stitch: true,
        branded_content: false,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    }
}

async fn online_flow() -> Result<(), SdkError> {
    let http = common::http();
    let endpoints = TikTokEndpoints::default();
    let access = common::token();

    // Connect: `relay::tiktok::exchange_code` turns the code into tokens and checks the scopes.
    let creator = creator_info(&http, &endpoints, &access).await?;
    println!("posting as {:?}", creator.handle());

    // Post: plan the chunks, ask TikTok for an upload address, send the bytes.
    let media = common::BytesSource::new(vec![0; 6 * 1024 * 1024], "video/mp4");
    let plan = ChunkPlan::new(relay::media::MediaSource::size(&media), DEFAULT_CHUNK)
        .expect("a plan for this size");
    let options = options();
    let request = InitRequest {
        title: "Relay example",
        options: &options,
        plan,
    };
    let init = init_video(&http, &endpoints, &access, &request).await?;
    upload_chunks(&http, &init.upload_url, &media, &plan, "video/mp4").await?;

    // Status: TikTok processes the video after the last chunk.
    let status = publish_status(&http, &endpoints, &access, &init.publish_id).await?;
    println!("status: {status:?}");

    // Metrics need the video id TikTok reports once the post is public; see
    // `relay::tiktok::metrics::fetch_post_metrics`.
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let endpoints = TikTokEndpoints::default();
    let url = authorize_url(
        &endpoints,
        &common::app(),
        "https://example.invalid/callback",
        "state-1",
    )
    .expect("the authorize URL builds");
    println!("authorize URL: {}", url.split('?').next().unwrap_or(""));
    println!("scopes: {}", SCOPES.join(","));

    let plan = ChunkPlan::new(30 * 1024 * 1024, DEFAULT_CHUNK).expect("a plan");
    println!(
        "the first chunk of a 30 MiB file is {} bytes",
        plan.range(0).byte_len()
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
