//! The X client against local fakes: OAuth with PKCE and Basic auth, posting, threads, media, reading
//! and the error table. The answers are modelled on X's documentation and have **not** been checked
//! against the real service yet (see `docs/design/meta-platforms.md`).

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod media;
mod oauth;
mod post;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use relay::clock::SystemClock;
use relay::oauth::OAuthApp;
use relay::secret::Secret;
use relay::x::{PublishWait, X, XEndpoints};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const TOKEN: &str = "x-ACCESS-secret-31ab";
pub const CLIENT_ID: &str = "x-client-1";
pub const CLIENT_SECRET: &str = "X-CLIENT-SECRET-zz9";
pub const REDIRECT: &str = "https://app.example/cb";

pub fn token() -> Secret<String> {
    Secret::new(TOKEN.to_string())
}

pub fn app() -> OAuthApp {
    OAuthApp {
        client_id: CLIENT_ID.to_string(),
        client_secret: Secret::new(CLIENT_SECRET.to_string()),
    }
}

/// A client whose calls go to `server`.
pub fn client(server: &MockServer) -> X {
    X::new(
        support::fast_http(),
        XEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    )
}

pub fn quick_wait() -> PublishWait {
    PublishWait {
        interval: Duration::from_millis(1),
        max_polls: 3,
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

pub fn form(request: &Request) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

pub fn query(request: &Request) -> BTreeMap<String, String> {
    request.url.query_pairs().into_owned().collect()
}

pub async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.expect("recorded")
}

pub async fn bodies(server: &MockServer) -> Vec<Value> {
    requests(server)
        .await
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
        .collect()
}

/// `METHOD /path` of every request the fake received, in order.
pub async fn seen(server: &MockServer) -> Vec<String> {
    requests(server)
        .await
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}
