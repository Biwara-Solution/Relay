//! A byte sink that reads request bodies as a stream and keeps only counts, so that a test can
//! push hundreds of megabytes through the SDK and measure the process memory. `wiremock` buffers
//! whole bodies and cannot prove flat memory.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use futures::StreamExt;

/// What the sink saw of one request.
#[derive(Debug, Clone)]
pub struct Received {
    pub method: String,
    pub path_and_query: String,
    pub headers: Vec<(String, String)>,
    pub bytes: u64,
    pub largest_frame: usize,
}

impl Received {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// The status and headers of one scripted answer.
type Scripted = (u16, Vec<(String, String)>);

struct SinkState {
    requests: Mutex<Vec<Received>>,
    script: Mutex<VecDeque<Scripted>>,
}

/// A local server on a free port that swallows every request body.
pub struct Sink {
    addr: SocketAddr,
    state: Arc<SinkState>,
}

impl Sink {
    pub async fn start() -> Sink {
        let state = Arc::new(SinkState {
            requests: Mutex::new(Vec::new()),
            script: Mutex::new(VecDeque::new()),
        });
        let app = Router::new().fallback(handle).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the sink");
        let addr = listener.local_addr().expect("sink address");
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        Sink { addr, state }
    }

    /// `http://127.0.0.1:<port><path>`.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    /// The answer to the next request that has no scripted answer yet (default `200`).
    pub fn answer_next(&self, status: u16, headers: &[(&str, &str)]) {
        let headers = headers
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        self.state
            .script
            .lock()
            .expect("script lock")
            .push_back((status, headers));
    }

    pub fn requests(&self) -> Vec<Received> {
        self.state.requests.lock().expect("requests lock").clone()
    }
}

async fn handle(State(state): State<Arc<SinkState>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let mut bytes = 0u64;
    let mut largest_frame = 0usize;
    let mut frames = Body::into_data_stream(body);
    while let Some(frame) = frames.next().await {
        match frame {
            Ok(piece) => {
                bytes += piece.len() as u64;
                largest_frame = largest_frame.max(piece.len());
            }
            Err(_) => break,
        }
    }
    let headers = parts
        .headers
        .iter()
        .map(|(key, value)| {
            (
                key.to_string(),
                value.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    state
        .requests
        .lock()
        .expect("requests lock")
        .push(Received {
            method: parts.method.to_string(),
            path_and_query: parts
                .uri
                .path_and_query()
                .map(|p| p.to_string())
                .unwrap_or_default(),
            headers,
            bytes,
            largest_frame,
        });
    let (status, headers) = state
        .script
        .lock()
        .expect("script lock")
        .pop_front()
        .unwrap_or((200, Vec::new()));
    let mut response = Response::builder().status(status);
    for (key, value) in headers {
        response = response.header(key, value);
    }
    response.body(Body::empty()).expect("sink response")
}
