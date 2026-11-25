//! The WhatsApp client against local fakes: sending, marking read, the error table and the webhook.
//! The answers are modelled on Meta's documentation and have **not** been checked against the real
//! service yet (see `docs/design/meta-platforms.md`).

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod errors;
mod media;
mod send;
mod templates;
mod webhook;

use std::sync::Arc;

use relay::clock::SystemClock;
use relay::secret::Secret;
use relay::whatsapp::{WhatsApp, WhatsAppEndpoints};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

pub const TOKEN: &str = "wa-TOKEN-secret-5d1c";
pub const SENDER: &str = "106540352242922";
pub const WAMID: &str = "wamid.HBgLMTY1MDM4Nzk0MzkVAgARGBI1RjQyNUE3NEYxMzAzMzQ5MkEA";

pub fn token() -> Secret<String> {
    Secret::new(TOKEN.to_string())
}

/// A client whose calls go to `server`.
pub fn client(server: &MockServer) -> WhatsApp {
    WhatsApp::new(
        support::fast_http(),
        WhatsAppEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    )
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

pub async fn requests(server: &MockServer) -> Vec<wiremock::Request> {
    server.received_requests().await.expect("recorded")
}

/// The JSON bodies of the requests the fake received, in order.
pub async fn bodies(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .expect("recorded")
        .iter()
        .map(|r| serde_json::from_slice(&r.body).unwrap_or(Value::Null))
        .collect()
}

pub fn accepted() -> ResponseTemplate {
    json(
        200,
        serde_json::json!({
            "messaging_product": "whatsapp",
            "contacts": [{"input": "+16505551234", "wa_id": "16505551234"}],
            "messages": [{"id": WAMID}]
        }),
    )
}
