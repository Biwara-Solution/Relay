//! Memory stays flat while 512 MiB go up in 8 MiB chunks. This binary holds one test so that
//! nothing else moves the process high-water mark (`VmHWM`).
#![cfg(target_os = "linux")]

#[path = "../support/mod.rs"]
mod support;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use futures::StreamExt;
use relay::clock::SystemClock;
use relay::secret::Secret;
use relay::youtube::{
    DEFAULT_CHUNK, Privacy, SinkError, UploadOutcome, UploadRequest, UploadSession,
    UploadSessionSink, YouTube, YouTubeEndpoints,
};

use support::source::GeneratedSource;
use support::{fast_http, vm_hwm_kb};

const MIB: u64 = 1024 * 1024;

/// `(method, body bytes)` of every request, in order.
type Seen = Arc<Mutex<Vec<(String, u64)>>>;

struct Server {
    addr: std::net::SocketAddr,
    seen: Seen,
}

/// A server that reads every body as a stream, counts it, and follows the protocol from the
/// `Content-Range` alone.
async fn handle(State(server): State<Arc<Server>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut bytes = 0u64;
    let mut frames = Body::into_data_stream(body);
    while let Some(frame) = frames.next().await {
        match frame {
            Ok(piece) => bytes += piece.len() as u64,
            Err(_) => break,
        }
    }
    server
        .seen
        .lock()
        .expect("seen lock")
        .push((parts.method.to_string(), bytes));
    if parts.method == "POST" {
        return Response::builder()
            .status(200)
            .header(
                "location",
                format!("http://{}/session/s1?upload_id=memory", server.addr),
            )
            .body(Body::empty())
            .expect("response");
    }
    let range = parts
        .headers
        .get("content-range")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let (span, total) = range
        .trim_start_matches("bytes ")
        .split_once('/')
        .unwrap_or_default();
    let last: u64 = span
        .split_once('-')
        .and_then(|(_, last)| last.parse().ok())
        .unwrap_or(0);
    let total: u64 = total.parse().unwrap_or(0);
    if last + 1 >= total {
        return Response::builder()
            .status(201)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"id":"vid-1"}"#))
            .expect("response");
    }
    Response::builder()
        .status(308)
        .header("range", format!("bytes=0-{last}"))
        .body(Body::empty())
        .expect("response")
}

struct NullSink;

#[async_trait]
impl UploadSessionSink for NullSink {
    async fn session_started(&self, _session: &UploadSession) -> Result<(), SinkError> {
        Ok(())
    }
}

#[tokio::test]
async fn memory_flat() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    let server = Arc::new(Server {
        addr,
        seen: Arc::new(Mutex::new(Vec::new())),
    });
    let app = Router::new().fallback(handle).with_state(server.clone());
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });

    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&format!("http://{addr}")),
        Arc::new(SystemClock),
    );
    let request = UploadRequest {
        title: "Big".to_string(),
        description: String::new(),
        privacy: Privacy::Private,
        made_for_kids: false,
        tags: Vec::new(),
        mime: "video/mp4".to_string(),
    };
    let size = 512 * MIB;
    let source = GeneratedSource::new(size, "video/mp4");
    let before = vm_hwm_kb();
    let outcome = yt
        .upload_video(
            &Secret::new("tok".to_string()),
            &request,
            &source,
            &NullSink,
            DEFAULT_CHUNK,
        )
        .await
        .expect("uploaded");
    let after = vm_hwm_kb();

    assert_eq!(
        outcome,
        UploadOutcome::Done {
            video_id: "vid-1".to_string()
        }
    );
    let seen = server.seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 1 + 64, "one init and 64 chunks of 8 MiB");
    assert_eq!(seen[0].0, "POST");
    let chunks: Vec<u64> = seen[1..].iter().map(|(_, bytes)| *bytes).collect();
    assert_eq!(chunks.iter().sum::<u64>(), size);
    assert_eq!(
        chunks.iter().copied().max(),
        Some(8 * MIB),
        "the largest request body is one chunk"
    );
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 64 * 1024,
        "the high-water mark grew by {grown_kb} kB"
    );
}
