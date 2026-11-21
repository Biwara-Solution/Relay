//! The Threads client against local fakes: OAuth with a self-refreshing token, the container
//! publish flow, reading posts, the limits and the numbers. The answers are modelled on Meta's
//! documentation (`docs/design/meta-platforms.md` lists what was not verified); the answers the
//! real service gave in the live round are the fixtures named `live_*`.

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod errors;
mod extras;
mod live_fixtures;
mod oauth;
mod publish;
mod read;
mod replies;
mod review;
mod rules_check;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use relay::clock::SystemClock;
use relay::oauth::OAuthApp;
use relay::secret::Secret;
use relay::threads::{PublishWait, Threads, ThreadsEndpoints};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const TOKEN: &str = "th-TOKEN-secret-9f3a";
pub const USER: &str = "8675309";
pub const CLIENT_SECRET: &str = "APP-SECRET-xyz";
pub const REDIRECT: &str = "https://app.example/cb";

pub fn token() -> Secret<String> {
    Secret::new(TOKEN.to_string())
}

pub fn app() -> OAuthApp {
    OAuthApp {
        client_id: "app-1".to_string(),
        client_secret: Secret::new(CLIENT_SECRET.to_string()),
    }
}

/// A client whose calls go to `server`.
pub fn client(server: &MockServer) -> Threads {
    Threads::new(
        support::fast_http(),
        ThreadsEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    )
}

/// A wait that does not slow a test down.
pub fn quick_wait() -> PublishWait {
    PublishWait {
        interval: Duration::from_millis(1),
        max_polls: 4,
    }
}

pub fn json(status: u16, body: Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

pub async fn mount(server: &MockServer, verb: &str, at: &str, response: ResponseTemplate) {
    Mock::given(method(verb))
        .and(path(at))
        .respond_with(response)
        .mount(server)
        .await;
}

/// The form fields of a request body.
pub fn form(request: &Request) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

/// The query parameters of a request.
pub fn query(request: &Request) -> BTreeMap<String, String> {
    request.url.query_pairs().into_owned().collect()
}

/// `METHOD /path` of every request the fake received, in order.
pub async fn seen(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .expect("recorded")
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}

/// Nothing secret is in `text`.
pub fn assert_no_secrets(text: &str) {
    for secret in [TOKEN, CLIENT_SECRET, "th-SHORT-token", "th-new-token"] {
        assert!(!text.contains(secret), "{secret} leaked into: {text}");
    }
}

/// A recorded answer of `tests/fixtures/threads/`.
pub fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/threads/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("fixture {path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("fixture {name}: {e}"))
}
