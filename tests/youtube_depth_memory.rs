//! A 10 MiB thumbnail is streamed, not held: the high-water mark of the process stays flat. This
//! binary holds one test so that nothing else moves `VmHWM`.
#![cfg(target_os = "linux")]

#[path = "support/mod.rs"]
mod support;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use futures::StreamExt;
use relay::clock::SystemClock;
use relay::secret::Secret;
use relay::youtube::{THUMBNAIL_MAX_BYTES, YouTube, YouTubeEndpoints};

use support::source::GeneratedSource;
use support::{fast_http, vm_hwm_kb};

/// The size of every request body, in order.
type Seen = Arc<Mutex<Vec<u64>>>;

/// Reads the body as a stream and counts it; nothing is kept.
async fn handle(State(seen): State<Seen>, request: Request) -> Response {
    let mut bytes = 0u64;
    let mut frames = Body::into_data_stream(request.into_body());
    while let Some(frame) = frames.next().await {
        match frame {
            Ok(piece) => bytes += piece.len() as u64,
            Err(_) => break,
        }
    }
    seen.lock().expect("seen lock").push(bytes);
    Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(Body::from(r#"{"items":[{}]}"#))
        .expect("response")
}

#[tokio::test]
async fn memory_flat() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new().fallback(handle).with_state(seen.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&format!("http://{addr}")),
        Arc::new(SystemClock),
    );
    let access = Secret::new("tok".to_string());

    // A small one first, so the client, the server and the connection are set up before the mark
    // is taken.
    let warm = GeneratedSource::new(100 * 1024, "image/jpeg");
    yt.set_thumbnail(&access, "vid-1", &warm, "image/jpeg")
        .await
        .expect("warm-up");

    let big = GeneratedSource::new(THUMBNAIL_MAX_BYTES, "image/jpeg");
    let before = vm_hwm_kb();
    yt.set_thumbnail(&access, "vid-1", &big, "image/jpeg")
        .await
        .expect("10 MiB thumbnail");
    let after = vm_hwm_kb();

    let sizes = seen.lock().expect("seen lock").clone();
    assert_eq!(sizes, vec![100 * 1024, THUMBNAIL_MAX_BYTES]);
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 8 * 1024,
        "the high-water mark grew by {grown_kb} kB for a 10 MiB body"
    );
}
