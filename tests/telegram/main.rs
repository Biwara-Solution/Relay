//! The Telegram client against local fakes: sending, albums, editing, errors, updates, webhooks and
//! files. The answers are modelled on the Bot API documentation and have **not** been checked against
//! the real service yet (see `docs/design/meta-platforms.md`).

#![allow(dead_code)]

#[path = "../support/mod.rs"]
mod support;

mod send;
mod updates;

use std::sync::Arc;

use relay::clock::SystemClock;
use relay::secret::Secret;
use relay::telegram::{Telegram, TelegramEndpoints};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const TOKEN_TEXT: &str = "123456789:AAH-secret_token-9f3a";
pub const CHAT: i64 = -1001234567890;

pub fn token() -> Secret<String> {
    Secret::new(TOKEN_TEXT.to_string())
}

/// A client whose calls go to `server`.
pub fn client(server: &MockServer) -> Telegram {
    Telegram::new(
        support::fast_http(),
        TelegramEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    )
}

pub fn json(status: u16, body: Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

/// `/bot<token>/<method>`
pub fn at(method_name: &str) -> String {
    format!("/bot{TOKEN_TEXT}/{method_name}")
}

pub async fn mount(server: &MockServer, method_name: &str, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(at(method_name)))
        .respond_with(response)
        .mount(server)
        .await;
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

pub fn ok(result: Value) -> ResponseTemplate {
    json(200, serde_json::json!({"ok": true, "result": result}))
}

pub fn message(id: i64) -> Value {
    serde_json::json!({
        "message_id": id,
        "date": 1_763_700_000,
        "chat": {"id": CHAT, "type": "channel", "title": "Biwara"},
        "text": "hello"
    })
}

pub fn failure(status: u16, description: &str) -> ResponseTemplate {
    json(
        status,
        serde_json::json!({"ok": false, "error_code": status, "description": description}),
    )
}
