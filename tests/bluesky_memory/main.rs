//! A 100 MiB video goes through the video upload as one streamed request and the process memory
//! stays flat. This binary holds a single test so that nothing else moves the high-water mark.
//! The fake service keeps counts only (a mock server would buffer the whole body).
#![cfg(target_os = "linux")]

#[path = "../support/mod.rs"]
mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use futures::StreamExt;
use relay::bluesky::video::{VideoOptions, upload_video};
use relay::secret::Secret;
use relay::token::BlueskyCredential;
use support::source::GeneratedSource;
use support::{fast_http, vm_hwm_kb};

const MIB: u64 = 1024 * 1024;

#[derive(Default)]
struct Seen {
    paths: Vec<String>,
    upload_bytes: u64,
    upload_length_header: Option<String>,
    chunked: bool,
    largest_frame: usize,
}

const SESSION: &str = r##"{"did":"did:plc:alice123","handle":"alice.bsky.social","emailConfirmed":true,
"didDoc":{"id":"did:plc:alice123","service":[{"id":"#atproto_pds","serviceEndpoint":"https://pds.example.com"}]}}"##;
const TOKEN: &str = r#"{"token":"service-token"}"#;
const LIMITS: &str = r#"{"canUpload":true}"#;
const DONE: &str = r#"{"jobId":"j1","state":"JOB_STATE_COMPLETED","blob":{"$type":"blob",
"ref":{"$link":"bafkreivideo0123456789"},"mimeType":"video/mp4","size":104857600}}"#;

async fn handle(State(seen): State<Arc<Mutex<Seen>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_string();
    let mut bytes = 0u64;
    let mut largest = 0usize;
    let mut frames = Body::into_data_stream(body);
    while let Some(Ok(piece)) = frames.next().await {
        bytes += piece.len() as u64;
        largest = largest.max(piece.len());
    }
    let answer = if path.ends_with("getSession") {
        SESSION
    } else if path.ends_with("getServiceAuth") {
        TOKEN
    } else if path.ends_with("getUploadLimits") {
        LIMITS
    } else {
        DONE
    };
    {
        let mut seen = seen.lock().expect("seen lock");
        seen.paths.push(path.clone());
        if path.ends_with("uploadVideo") {
            seen.upload_bytes = bytes;
            seen.largest_frame = largest;
            seen.upload_length_header = parts
                .headers
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            seen.chunked = parts.headers.contains_key("transfer-encoding");
        }
    }
    Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(Body::from(answer))
        .expect("response")
}

#[tokio::test]
async fn memory_flat() {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let app = Router::new().fallback(handle).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });

    let session = BlueskyCredential {
        service: base.clone(),
        identifier: "alice.bsky.social".to_string(),
        app_password: Secret::new("abcd-efgh-ijkl-mnop".to_string()),
        did: "did:plc:alice123".to_string(),
        handle: "alice.bsky.social".to_string(),
        access_jwt: Secret::new("access".to_string()),
        refresh_jwt: Secret::new("refresh".to_string()),
        pds_endpoint: Some("https://pds.example.com".to_string()),
    };
    let options = VideoOptions {
        video_service: format!("{base}/video"),
        poll_interval: Duration::from_millis(1),
        max_polls: 2,
    };
    let video = GeneratedSource::new(100 * MIB, "video/mp4");
    let before = vm_hwm_kb();
    let blob = upload_video(&fast_http(), &options, &session, &video, "big.mp4")
        .await
        .expect("the upload");
    let after = vm_hwm_kb();

    assert_eq!(blob.reference.link, "bafkreivideo0123456789");
    let seen = seen.lock().expect("seen lock");
    assert_eq!(
        seen.paths
            .iter()
            .filter(|p| p.ends_with("uploadVideo"))
            .count(),
        1,
        "the video goes up in one request"
    );
    assert_eq!(seen.upload_bytes, 100 * MIB);
    assert_eq!(seen.upload_length_header.as_deref(), Some("104857600"));
    assert!(
        !seen.chunked,
        "the length is known, so the body is not chunked"
    );
    assert!(seen.largest_frame < MIB as usize, "no frame holds the file");
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 64 * 1024,
        "the high-water mark grew by {grown_kb} kB"
    );
}
