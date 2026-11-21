//! The Facebook Pages client against local fakes: the Pages and their tokens, publishing, reading,
//! comments and numbers. The answers are modelled on Meta's documentation and have **not** been
//! checked against the real service yet (see `docs/design/meta-platforms.md`).

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod publish;
mod read;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use relay::clock::SystemClock;
use relay::facebook::{Facebook, FacebookEndpoints, PublishWait};
use relay::secret::Secret;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const TOKEN: &str = "fb-PAGE-TOKEN-secret-77aa";
pub const PAGE: &str = "100000000000001";
pub const POST: &str = "100000000000001_200000000000002";

pub fn token() -> Secret<String> {
    Secret::new(TOKEN.to_string())
}

/// A client whose calls go to `server`.
pub fn client(server: &MockServer) -> Facebook {
    Facebook::new(
        support::fast_http(),
        FacebookEndpoints::at(&server.uri()),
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

/// `METHOD /path` of every request the fake received, in order.
pub async fn seen(server: &MockServer) -> Vec<String> {
    requests(server)
        .await
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}
