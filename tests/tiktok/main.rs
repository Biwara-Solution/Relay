//! The TikTok client against local fakes: OAuth, creator information, init, chunked upload,
//! status, metrics and rules. One binary holds every module (the plan's test names are in the test
//! function names); the memory test is `tests/tiktok_memory.rs`, alone in its own process.

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod chunk_plan;
mod chunk_upload;
mod creator_info;
mod depth;
mod error_table;
mod init_video;
mod legacy_patch;
mod oauth_tiktok;
mod post_metrics;
mod publish_status;
mod rule_checks;
mod strict_host;
mod upload_task;
mod upload_url_trust;

use std::sync::atomic::{AtomicUsize, Ordering};

use relay::oauth::OAuthApp;
use relay::secret::Secret;
use relay::tiktok::oauth::TikTokEndpoints;
use serde_json::Value;
use wiremock::{MockServer, Request, Respond, ResponseTemplate};

/// A recorded fixture of `tests/fixtures/tiktok/`.
pub fn fixture_text(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/tiktok/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"))
}

pub fn fixture(name: &str) -> Value {
    serde_json::from_str(&fixture_text(name)).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}

pub const CLIENT_SECRET: &str = "CLIENT-SECRET-zzz";
pub const ACCESS: &str = "act.TOKEN-secret-abc";
pub const REDIRECT: &str = "https://app.example/api/connect/callback";

pub fn app() -> OAuthApp {
    OAuthApp {
        client_id: "ck-test".to_string(),
        client_secret: Secret::new(CLIENT_SECRET.to_string()),
    }
}

pub fn token() -> Secret<String> {
    Secret::new(ACCESS.to_string())
}

pub fn endpoints(server: &MockServer) -> TikTokEndpoints {
    TikTokEndpoints::at(&server.uri())
}

pub fn json_response(status: u16, body: Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

/// The `init` answer of a fixture with the upload URL filled in.
pub fn init_answer(upload_url: &str) -> Value {
    let mut body = fixture("k6_init_ok.json");
    body["data"]["upload_url"] = Value::String(upload_url.to_string());
    body
}

pub fn header(request: &Request, name: &str) -> String {
    request
        .headers
        .get(name)
        .unwrap_or_else(|| panic!("no header {name}"))
        .to_str()
        .expect("header text")
        .to_string()
}

/// Parses `bytes first-last/total`.
pub fn parse_range(value: &str) -> (u64, u64, u64) {
    let rest = value.strip_prefix("bytes ").expect("bytes prefix");
    let (range, total) = rest.split_once('/').expect("slash");
    let (first, last) = range.split_once('-').expect("dash");
    (
        first.parse().expect("first"),
        last.parse().expect("last"),
        total.parse().expect("total"),
    )
}

/// What a fake upload host does with a chunk.
#[derive(Clone, Copy)]
pub enum OnChunk {
    /// 206 for every chunk but the last, 201 for the last.
    Normal,
    /// The nth request (1-based, counting repeats) answers `status`; the others behave normally.
    FailRequest { nth: usize, status: u16 },
    /// Every request for the chunk starting at `first` answers `status`.
    FailChunk { first: u64, status: u16 },
    /// 201 for every chunk, even a non-final one.
    AlwaysCreated,
    /// 206 for every chunk, even the final one.
    AlwaysPartial,
}

/// A fake upload host: answers by `Content-Range` and counts requests.
pub struct ChunkResponder {
    pub mode: OnChunk,
    pub seen: AtomicUsize,
}

impl ChunkResponder {
    pub fn new(mode: OnChunk) -> ChunkResponder {
        ChunkResponder {
            mode,
            seen: AtomicUsize::new(0),
        }
    }
}

impl Respond for ChunkResponder {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let nth = self.seen.fetch_add(1, Ordering::SeqCst) + 1;
        let (first, last, total) = parse_range(&header(request, "content-range"));
        let is_last = last + 1 == total;
        match self.mode {
            OnChunk::Normal => {}
            OnChunk::FailRequest {
                nth: wanted,
                status,
            } if wanted == nth => {
                return ResponseTemplate::new(status);
            }
            OnChunk::FailChunk {
                first: wanted,
                status,
            } if wanted == first => return ResponseTemplate::new(status),
            OnChunk::AlwaysCreated => return ResponseTemplate::new(201),
            OnChunk::AlwaysPartial => return ResponseTemplate::new(206),
            _ => {}
        }
        ResponseTemplate::new(if is_last { 201 } else { 206 })
    }
}
