//! The Instagram client against local fakes: OAuth with a self-refreshing token, the container
//! publish flow, reading media, the limit and the numbers. The answers are modelled on Meta's
//! documentation and have **not** been checked against the real service yet (see
//! `docs/design/meta-platforms.md`).

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod oauth;
mod publish;
mod read;
mod review;
mod rules_check;
mod unified;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use relay::clock::SystemClock;
use relay::instagram::{Instagram, InstagramEndpoints, PublishWait};
use relay::oauth::OAuthApp;
use relay::secret::Secret;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const TOKEN: &str = "ig-TOKEN-secret-9f3a";
pub const USER: &str = "17841400000000000";
pub const CLIENT_SECRET: &str = "IG-APP-SECRET-xyz";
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
pub fn client(server: &MockServer) -> Instagram {
    Instagram::new(
        support::fast_http(),
        InstagramEndpoints::at(&server.uri()),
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

pub fn form(request: &Request) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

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
    for secret in [TOKEN, CLIENT_SECRET, "ig-SHORT-token", "ig-new-token"] {
        assert!(!text.contains(secret), "{secret} leaked into: {text}");
    }
}
