//! YouTube: connect, upload a private video, read its status and its metrics.
//!
//! OFFLINE STUB by default: see `common/mod.rs`. Run with `cargo run --example youtube`.

#[path = "common/mod.rs"]
mod common;

use std::sync::Arc;

use relay::youtube::upload::{DEFAULT_CHUNK, UploadOutcome, UploadProgress, UploadRequest};
use relay::youtube::{Privacy, YouTube, YouTubeEndpoints};
use relay::{SdkError, SystemClock};

fn client() -> YouTube {
    YouTube::new(
        common::http(),
        YouTubeEndpoints::production(),
        Arc::new(SystemClock),
    )
}

/// Connect (steps 1 and 2), post (3), status (4) and metrics (5).
async fn online_flow() -> Result<(), SdkError> {
    let yt = client();
    let access = common::token();

    // 1. The member opens this URL, 2. YouTube sends them back with a code, which
    //    `yt.exchange_code(&app, redirect, code)` turns into tokens (not run here).

    // 3. Post: a private video, so a test never publishes anything.
    let request = UploadRequest {
        title: "Relay example".to_string(),
        description: "Uploaded by the Relay YouTube example.".to_string(),
        privacy: Privacy::Private,
        made_for_kids: false,
        tags: Vec::new(),
        mime: "video/mp4".to_string(),
    };
    let media = common::BytesSource::new(vec![0; 1024], "video/mp4");
    let outcome = yt
        .upload_video(&access, &request, &media, &common::PrintSink, DEFAULT_CHUNK)
        .await?;
    let video_id = match outcome {
        UploadOutcome::Done { video_id } => video_id,
        UploadOutcome::Stored { session } => match yt.query_upload(&access, &session).await? {
            UploadProgress::Complete { video_id } => video_id,
            other => {
                println!("the upload is not finished yet: {other:?}");
                return Ok(());
            }
        },
        // The outcome enums may grow: handle what you know, report the rest.
        other => {
            println!("an outcome this example does not know: {other:?}");
            return Ok(());
        }
    };

    // 4. Status, 5. metrics.
    println!("status: {:?}", yt.video_status(&access, &video_id).await?);
    println!(
        "metrics: {:?}",
        yt.fetch_post_metrics(&access, &video_id).await?
    );
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let yt = client();
    let url = yt
        .authorize_url(
            &common::app(),
            "https://example.invalid/callback",
            "state-1",
        )
        .expect("the authorize URL builds");
    println!("authorize URL: {}", url.split('?').next().unwrap_or(""));
    println!("scopes: {}", relay::youtube::SCOPES.join(" "));

    if common::online() {
        if let Err(error) = online_flow().await {
            eprintln!("failed: {error}");
            std::process::exit(1);
        }
    } else {
        common::offline_notice();
    }
}
