//! A fake YouTube upload server that follows the documented protocol: it stores bytes only when
//! a chunk starts exactly where the stored bytes end, answers `308` with `Range` for an
//! intermediate chunk, the video for the last, and the same for an empty `PUT` that asks. A
//! script makes it misbehave on chosen requests. Every request is recorded in order.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use bytes::Bytes;
use relay::youtube::{SinkError, UploadSession, UploadSessionSink};

use crate::support::source::matches_pattern;

/// The secret part of the session address the fake hands out.
pub const UPLOAD_ID: &str = "SECRET-UPLOAD-ID";

/// How the fake treats one chunk request.
#[derive(Clone, Debug)]
pub enum Fault {
    /// Stores `keep` bytes of the chunk, then drops the connection without an answer.
    Reset { keep: u64 },
    /// Stores `keep` bytes, then answers with this status and JSON body.
    Reply {
        status: u16,
        body: String,
        keep: u64,
    },
    /// Stores only the first `keep` bytes and answers `308` as usual.
    Partial { keep: u64 },
    /// Stores the chunk, then loses everything after byte `to` (answers `308` for `to`).
    Forget { to: u64 },
    /// Stores the chunk but answers `308` even when the last byte arrived.
    NoVideoYet,
    /// The session does not exist: `404`.
    Gone,
}

impl Fault {
    /// How many bytes of the chunk the fake stores before it misbehaves, when the fault says.
    fn keep(&self) -> Option<u64> {
        match self {
            Fault::Reset { keep } | Fault::Reply { keep, .. } | Fault::Partial { keep } => {
                Some(*keep)
            }
            _ => None,
        }
    }
}

/// How the fake treats one status query.
#[derive(Clone, Debug)]
pub enum StatusFault {
    Reset,
    Reply { status: u16, body: String },
}

pub struct Script {
    /// A fixed answer to the init request.
    pub init_reply: Option<(u16, String)>,
    /// Faults by chunk request index (0-based, counting every chunk request).
    pub chunk_faults: HashMap<usize, Fault>,
    /// A fault for every chunk request that has none of its own.
    pub all_chunks: Option<Fault>,
    pub status_faults: HashMap<usize, StatusFault>,
    pub all_status: Option<StatusFault>,
    /// The completion answer.
    pub video_status: u16,
    pub video_body: String,
}

#[derive(Clone, Debug)]
pub struct InitSeen {
    pub path_and_query: String,
    pub headers: Vec<(String, String)>,
    pub body: serde_json::Value,
}

impl InitSeen {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Clone, Debug)]
pub struct ChunkSeen {
    pub first: u64,
    pub last: u64,
    pub total: u64,
    pub len: usize,
    pub content_range: String,
    pub content_length: Option<String>,
    pub content_type: Option<String>,
    pub authorization: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StatusSeen {
    pub content_range: Option<String>,
    pub content_length: Option<String>,
    pub body_len: usize,
    pub authorization: Option<String>,
}

#[derive(Default)]
pub struct Seen {
    pub inits: Vec<InitSeen>,
    pub chunks: Vec<ChunkSeen>,
    pub statuses: Vec<StatusSeen>,
    /// The contiguous bytes the server holds.
    pub stored: u64,
    pub total: u64,
    /// A chunk that did not start where the stored bytes end.
    pub gaps: u32,
    /// Stored bytes that are not the generated pattern.
    pub wrong_bytes: bool,
    pub other: Vec<String>,
}

struct Inner {
    script: Script,
    seen: Seen,
}

struct Shared {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<String>>>,
    state: Mutex<Inner>,
}

pub struct Fake {
    shared: Arc<Shared>,
}

fn video_body() -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/youtube/y5_video_created.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("the video fixture")
}

impl Fake {
    /// Starts a fake whose requests are logged into `log` (shared with a test sink, so the order
    /// of both can be asserted).
    pub async fn start(log: Arc<Mutex<Vec<String>>>) -> Fake {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the fake");
        let addr = listener.local_addr().expect("fake address");
        let shared = Arc::new(Shared {
            addr,
            log,
            state: Mutex::new(Inner {
                script: Script {
                    init_reply: None,
                    chunk_faults: HashMap::new(),
                    all_chunks: None,
                    status_faults: HashMap::new(),
                    all_status: None,
                    video_status: 201,
                    video_body: video_body(),
                },
                seen: Seen::default(),
            }),
        });
        let app = Router::new().fallback(handle).with_state(shared.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        Fake { shared }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.shared.addr)
    }

    pub fn script<R>(&self, change: impl FnOnce(&mut Script) -> R) -> R {
        change(&mut self.shared.state.lock().expect("state lock").script)
    }

    pub fn seen<R>(&self, read: impl FnOnce(&Seen) -> R) -> R {
        read(&self.shared.state.lock().expect("state lock").seen)
    }

    pub fn chunks(&self) -> Vec<ChunkSeen> {
        self.seen(|seen| seen.chunks.clone())
    }

    pub fn statuses(&self) -> Vec<StatusSeen> {
        self.seen(|seen| seen.statuses.clone())
    }

    pub fn inits(&self) -> Vec<InitSeen> {
        self.seen(|seen| seen.inits.clone())
    }

    /// The `(first, last)` pairs of the chunk requests, in order.
    pub fn ranges(&self) -> Vec<(u64, u64)> {
        self.seen(|seen| seen.chunks.iter().map(|c| (c.first, c.last)).collect())
    }
}

fn reply(status: u16, body: &str) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("response")
}

fn reset() -> Response {
    let broken = futures::stream::iter(vec![Err::<Bytes, io::Error>(io::Error::other("reset"))]);
    Response::builder()
        .status(200)
        .body(Body::from_stream(broken))
        .expect("response")
}

fn resume_incomplete(stored: u64) -> Response {
    let mut response = Response::builder().status(308);
    if stored > 0 {
        response = response.header("range", format!("bytes=0-{}", stored - 1));
    }
    response.body(Body::empty()).expect("response")
}

/// `bytes FIRST-LAST/TOTAL`.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.strip_prefix("bytes ")?;
    let (span, total) = rest.split_once('/')?;
    let (first, last) = span.split_once('-')?;
    Some((first.parse().ok()?, last.parse().ok()?, total.parse().ok()?))
}

async fn handle(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .map(|(key, value)| {
            (
                key.to_string(),
                value.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.clone())
    };
    let path = parts.uri.path().to_string();
    let method = parts.method.as_str().to_string();
    let mut guard = shared.state.lock().expect("state lock");
    let state = &mut *guard;
    let log = |entry: String| shared.log.lock().expect("log lock").push(entry);

    if method == "POST" && path == "/upload/youtube/v3/videos" {
        log("init".to_string());
        state.seen.inits.push(InitSeen {
            path_and_query: parts
                .uri
                .path_and_query()
                .map(|p| p.to_string())
                .unwrap_or_default(),
            headers: headers.clone(),
            body: serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        });
        if let Some((status, body)) = state.script.init_reply.clone() {
            return reply(status, &body);
        }
        state.seen.total = header("x-upload-content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        return Response::builder()
            .status(200)
            .header(
                "location",
                format!("http://{}/session/s1?upload_id={UPLOAD_ID}", shared.addr),
            )
            .header("content-length", "0")
            .body(Body::empty())
            .expect("response");
    }

    if method == "PUT" && path == "/session/s1" {
        let range = header("content-range").unwrap_or_default();
        if range.starts_with("bytes */") {
            let index = state.seen.statuses.len();
            log("status".to_string());
            state.seen.statuses.push(StatusSeen {
                content_range: Some(range),
                content_length: header("content-length"),
                body_len: bytes.len(),
                authorization: header("authorization"),
            });
            let fault = state
                .script
                .status_faults
                .get(&index)
                .cloned()
                .or_else(|| state.script.all_status.clone());
            return match fault {
                Some(StatusFault::Reset) => reset(),
                Some(StatusFault::Reply { status, body }) => reply(status, &body),
                None if state.seen.total > 0 && state.seen.stored >= state.seen.total => {
                    reply(state.script.video_status, &state.script.video_body)
                }
                None => resume_incomplete(state.seen.stored),
            };
        }
        let Some((first, last, total)) = parse_content_range(&range) else {
            state.seen.other.push(format!("bad content-range {range}"));
            return reply(400, "{}");
        };
        let index = state.seen.chunks.len();
        log(format!("chunk:{first}-{last}"));
        state.seen.chunks.push(ChunkSeen {
            first,
            last,
            total,
            len: bytes.len(),
            content_range: range,
            content_length: header("content-length"),
            content_type: header("content-type"),
            authorization: header("authorization"),
        });
        if state.seen.total == 0 {
            state.seen.total = total;
        }
        let fault = state
            .script
            .chunk_faults
            .get(&index)
            .cloned()
            .or_else(|| state.script.all_chunks.clone());
        if matches!(fault, Some(Fault::Gone)) {
            return reply(404, "{}");
        }
        let all = bytes.len() as u64;
        let keep = fault
            .as_ref()
            .and_then(Fault::keep)
            .map_or(all, |keep| keep.min(all));
        if first == state.seen.stored {
            if !matches_pattern(&bytes[..keep as usize], first) {
                state.seen.wrong_bytes = true;
            }
            state.seen.stored += keep;
        } else {
            state.seen.gaps += 1;
        }
        if let Some(Fault::Forget { to }) = fault {
            state.seen.stored = to;
        }
        return match fault {
            Some(Fault::Reset { .. }) => reset(),
            Some(Fault::Reply { status, body, .. }) => reply(status, &body),
            Some(Fault::NoVideoYet) => resume_incomplete(state.seen.stored),
            _ if state.seen.stored >= total => {
                reply(state.script.video_status, &state.script.video_body)
            }
            _ => resume_incomplete(state.seen.stored),
        };
    }

    state.seen.other.push(format!("{method} {path}"));
    reply(404, "{}")
}

/// A sink that records the session and the moment it was told, in the same log as the fake.
pub struct RecordingSink {
    log: Arc<Mutex<Vec<String>>>,
    pub sessions: Mutex<Vec<UploadSession>>,
    fail: bool,
}

impl RecordingSink {
    pub fn new(log: Arc<Mutex<Vec<String>>>) -> RecordingSink {
        RecordingSink {
            log,
            sessions: Mutex::new(Vec::new()),
            fail: false,
        }
    }

    pub fn failing(log: Arc<Mutex<Vec<String>>>) -> RecordingSink {
        RecordingSink {
            fail: true,
            ..RecordingSink::new(log)
        }
    }
}

#[async_trait]
impl UploadSessionSink for RecordingSink {
    async fn session_started(&self, session: &UploadSession) -> Result<(), SinkError> {
        self.log.lock().expect("log lock").push("sink".to_string());
        if self.fail {
            return Err(SinkError::new("disk_full"));
        }
        self.sessions
            .lock()
            .expect("sessions lock")
            .push(session.clone());
        Ok(())
    }
}
