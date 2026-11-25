//! Memory stays flat while a 300 MiB video goes through the LinkedIn client. This binary holds a
//! single test so that nothing else moves the process high-water mark.
#![cfg(target_os = "linux")]

#[path = "../support/mod.rs"]
mod support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use futures::StreamExt;
use relay::linkedin::errors::{Api, LinkedInEndpoints};
use relay::linkedin::publish::{MediaRef, PostContent, PostRequest};
use relay::linkedin::upload::VideoWait;
use relay::secret::Secret;
use support::source::GeneratedSource;
use support::{fast_http, vm_hwm_kb};

const MIB: u64 = 1024 * 1024;
const PART: u64 = 4 * MIB;

/// Method, path, bytes and largest frame of one request.
type Record = (String, String, u64, usize);

#[derive(Default)]
struct Seen {
    requests: Mutex<Vec<Record>>,
}

async fn handle(State(seen): State<Arc<Seen>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let host = parts
        .headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1")
        .to_string();
    let mut bytes = 0u64;
    let mut largest = 0usize;
    let mut collected: Vec<u8> = Vec::new();
    let is_part = parts.uri.path().starts_with("/dms-parts/");
    let mut frames = Body::into_data_stream(body);
    while let Some(Ok(frame)) = frames.next().await {
        bytes += frame.len() as u64;
        largest = largest.max(frame.len());
        if !is_part {
            collected.extend_from_slice(&frame);
        }
    }
    let method = parts.method.to_string();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().unwrap_or("").to_string();
    seen.requests
        .lock()
        .expect("lock")
        .push((method.clone(), path.clone(), bytes, largest));
    let json = |value: serde_json::Value| {
        Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .expect("response")
    };
    match (method.as_str(), path.as_str(), query.as_str()) {
        ("POST", "/rest/videos", "action=initializeUpload") => {
            let request: serde_json::Value = serde_json::from_slice(&collected).expect("json");
            let size = request["initializeUploadRequest"]["fileSizeBytes"]
                .as_u64()
                .expect("size");
            let mut instructions = Vec::new();
            let (mut first, mut index) = (0u64, 0);
            while first < size {
                instructions.push(serde_json::json!({
                    "uploadUrl": format!("http://{host}/dms-parts/{index}"),
                    "firstByte": first,
                    "lastByte": (first + PART).min(size) - 1,
                }));
                first += PART;
                index += 1;
            }
            json(serde_json::json!({
                "value": {
                    "video": "urn:li:video:BIG1",
                    "uploadToken": "tok",
                    "uploadInstructions": instructions,
                }
            }))
        }
        ("PUT", p, _) if p.starts_with("/dms-parts/") => Response::builder()
            .status(StatusCode::OK)
            .header(
                "etag",
                format!("\"etag-{}\"", p.rsplit('/').next().unwrap_or("")),
            )
            .body(Body::empty())
            .expect("response"),
        ("POST", "/rest/videos", "action=finalizeUpload") => Response::builder()
            .status(StatusCode::OK)
            .body(Body::empty())
            .expect("response"),
        ("GET", p, _) if p.starts_with("/rest/videos/") => json(serde_json::json!({
            "id": "urn:li:video:BIG1",
            "status": "AVAILABLE",
        })),
        ("POST", "/rest/posts", _) => Response::builder()
            .status(StatusCode::CREATED)
            .header("x-restli-id", "urn:li:share:7000000000000000009")
            .body(Body::empty())
            .expect("response"),
        _ => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::empty())
            .expect("response"),
    }
}

async fn start() -> (SocketAddr, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let app = Router::new().fallback(handle).with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.ok();
    });
    (addr, seen)
}

#[tokio::test]
async fn memory_flat() {
    let (addr, seen) = start().await;
    let api = Api::new(
        fast_http(),
        LinkedInEndpoints::at(&format!("http://{addr}")),
        "202609",
        Secret::new("tok-secret".to_string()),
    )
    .expect("api");
    let size = 300 * MIB;
    let source = GeneratedSource::new(size, "video/mp4");
    let before = vm_hwm_kb();

    let video = api
        .upload_video("urn:li:person:abc123", &source)
        .await
        .expect("the upload");
    api.wait_available(
        &video,
        &VideoWait {
            interval: Duration::from_millis(1),
            max_polls: 2,
        },
    )
    .await
    .expect("available");
    let post = api
        .create_post(&PostRequest {
            author: "urn:li:person:abc123".to_string(),
            commentary: "big".to_string(),
            content: PostContent::Video(MediaRef::new(video)),
        })
        .await
        .expect("post");
    let after = vm_hwm_kb();

    assert_eq!(post.0, "urn:li:share:7000000000000000009");
    let requests = seen.requests.lock().expect("lock").clone();
    let parts: Vec<_> = requests
        .iter()
        .filter(|(method, path, _, _)| method == "PUT" && path.starts_with("/dms-parts/"))
        .collect();
    assert_eq!(parts.len(), 75);
    assert!(parts.iter().all(|(_, _, bytes, _)| *bytes == PART));
    assert_eq!(parts.iter().map(|p| p.2).sum::<u64>(), size);
    let grown_kb = after.saturating_sub(before);
    assert!(
        grown_kb < 64 * 1024,
        "the high-water mark grew by {grown_kb} kB"
    );
}
