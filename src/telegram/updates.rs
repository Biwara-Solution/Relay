//! Telegram: receiving updates by long polling or by webhook.
//!
//! - `getUpdates` (`offset`, `limit` 1 to 100, `timeout` seconds of long polling, `allowed_updates`)
//!   answers a list of updates. An update is confirmed by calling again with `offset` one above its
//!   `update_id`; unconfirmed updates are kept for 24 hours. It does not work while a webhook is set
//!   (`409`).
//! - `setWebhook` (`url` over HTTPS, `secret_token`, `allowed_updates`, `max_connections` 1 to 100,
//!   `drop_pending_updates`) makes Telegram `POST` each update to the URL. Allowed ports are 443, 80,
//!   88 and 8443; IPv4 only; the update is answered with a `2xx`, or Telegram retries for a while.
//! - `secret_token` (1 to 256 characters of `A-Za-z0-9_-`) comes back in the header
//!   `X-Telegram-Bot-Api-Secret-Token` of every webhook request: check it with
//!   [`super::webhook::verify_secret_token`].
//! - The default `allowed_updates` leaves out `chat_member`, `message_reaction` and
//!   `message_reaction_count`.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::Telegram;
use super::rules::*;
use super::send::refuse;
use super::webhook::{Update, parse_update_value};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// What `getWebhookInfo` says. Its `Debug` shows the host of the URL only: the path may be a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookInfo {
    /// Empty when no webhook is set.
    pub url: String,
    pub pending_update_count: i64,
    pub has_custom_certificate: bool,
    pub max_connections: Option<i64>,
    pub allowed_updates: Vec<String>,
    /// Unix seconds of the last delivery error, and its text.
    pub last_error_date: Option<i64>,
    pub last_error_message: Option<String>,
}

impl std::fmt::Debug for WebhookInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = self
            .url
            .strip_prefix("https://")
            .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(""))
            .unwrap_or("");
        f.debug_struct("WebhookInfo")
            .field("host", &host)
            .field("pending_update_count", &self.pending_update_count)
            .field("allowed_updates", &self.allowed_updates)
            .field("has_last_error", &self.last_error_date.is_some())
            .finish_non_exhaustive()
    }
}

/// True for a secret token Telegram accepts: 1 to 256 characters of `A-Z a-z 0-9 _ -`.
pub fn is_valid_secret_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= SECRET_TOKEN_MAX_CHARS
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Telegram {
    /// Reads updates by long polling. `offset` is one above the last `update_id` already handled;
    /// `limit` is kept between 1 and 100; `timeout` is how long Telegram may hold the call open.
    pub async fn get_updates(
        &self,
        token: &Secret<String>,
        offset: Option<i64>,
        limit: u32,
        timeout: Duration,
        allowed_updates: Option<&[&str]>,
    ) -> Result<Vec<Update>, SdkError> {
        let mut params = Map::new();
        if let Some(offset) = offset {
            params.insert("offset".into(), json!(offset));
        }
        params.insert("limit".into(), json!(limit.clamp(1, UPDATES_MAX_LIMIT)));
        params.insert("timeout".into(), json!(timeout.as_secs()));
        if let Some(allowed) = allowed_updates {
            params.insert("allowed_updates".into(), json!(allowed));
        }
        // The call is held open for `timeout`: the request must outlive it.
        let result = self
            .call(
                token,
                "getUpdates",
                Phase::Read,
                params,
                Vec::new(),
                Some(timeout + Duration::from_secs(15)),
            )
            .await?;
        let Some(list) = result.as_array() else {
            return Err(refuse("updates_malformed", "the answer is not a list"));
        };
        Ok(list.iter().filter_map(parse_update_value).collect())
    }

    /// Makes Telegram send every update to `url` (HTTPS). `secret_token` is sent back in a header of
    /// each request.
    pub async fn set_webhook(
        &self,
        token: &Secret<String>,
        url: &str,
        secret_token: Option<&str>,
        allowed_updates: Option<&[&str]>,
        drop_pending_updates: bool,
    ) -> Result<(), SdkError> {
        if !url.starts_with("https://") || url.chars().any(char::is_whitespace) {
            return Err(refuse(
                "webhook_url_invalid",
                "a webhook URL is an https URL",
            ));
        }
        let mut params = Map::new();
        params.insert("url".into(), json!(url));
        if let Some(secret) = secret_token {
            if !is_valid_secret_token(secret) {
                return Err(refuse(
                    "secret_token_invalid",
                    "a secret token is 1 to 256 characters of letters, digits, _ and -",
                ));
            }
            params.insert("secret_token".into(), json!(secret));
        }
        if let Some(allowed) = allowed_updates {
            params.insert("allowed_updates".into(), json!(allowed));
        }
        if drop_pending_updates {
            params.insert("drop_pending_updates".into(), json!(true));
        }
        self.call(token, "setWebhook", Phase::Read, params, Vec::new(), None)
            .await
            .map(|_| ())
    }

    /// Removes the webhook (so that `get_updates` works again).
    pub async fn delete_webhook(
        &self,
        token: &Secret<String>,
        drop_pending_updates: bool,
    ) -> Result<(), SdkError> {
        let mut params = Map::new();
        if drop_pending_updates {
            params.insert("drop_pending_updates".into(), json!(true));
        }
        self.call(
            token,
            "deleteWebhook",
            Phase::Read,
            params,
            Vec::new(),
            None,
        )
        .await
        .map(|_| ())
    }

    /// The webhook as Telegram sees it: its URL, the updates waiting and the last delivery error.
    pub async fn webhook_info(&self, token: &Secret<String>) -> Result<WebhookInfo, SdkError> {
        let result = self
            .call(
                token,
                "getWebhookInfo",
                Phase::Read,
                Map::new(),
                Vec::new(),
                None,
            )
            .await?;
        Ok(WebhookInfo {
            url: result
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            pending_update_count: result
                .get("pending_update_count")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            has_custom_certificate: result
                .get("has_custom_certificate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            max_connections: result.get("max_connections").and_then(Value::as_i64),
            allowed_updates: result
                .get("allowed_updates")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            last_error_date: result.get("last_error_date").and_then(Value::as_i64),
            last_error_message: result
                .get("last_error_message")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }
}
