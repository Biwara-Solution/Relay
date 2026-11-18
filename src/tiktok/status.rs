//! TikTok: publish status.
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/content-posting-api-reference-get-video-status`.
//! `POST /v2/post/publish/status/fetch/` with `{"publish_id": ".."}`, scope `video.upload` or
//! `video.publish`, 30 requests per minute per token. `data.status` is `PROCESSING_UPLOAD` /
//! `PROCESSING_DOWNLOAD`, `SEND_TO_USER_INBOX` (a draft, the upload flow only), `PUBLISH_COMPLETE`
//! or `FAILED` (with `fail_reason`). `data.publicaly_available_post_id` (sic) is a list of int64
//! that is filled only for a public post that passed moderation. Errors: `400 invalid_publish_id`,
//! `400 token_not_authorized_for_specified_publish_id`, `401 access_token_invalid`,
//! `401 scope_not_authorized`, `429 rate_limit_exceeded`, `5xx internal_error`.
//!
//! Any status word not listed is [`PublishStatus::Unknown`]: a word is never guessed.

use reqwest::Method;
use serde_json::Value;

use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::secret::Secret;

use super::errors::{PLATFORM, checked, read_error};
use super::oauth::TikTokEndpoints;

/// What TikTok reports for a publish id.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PublishStatus {
    /// `PROCESSING_UPLOAD` or `PROCESSING_DOWNLOAD`.
    Processing,
    /// `SEND_TO_USER_INBOX`: a draft waiting for the creator.
    Inbox,
    /// `PUBLISH_COMPLETE`. The ids are those of `publicaly_available_post_id`: empty for a private
    /// post and for one still in moderation.
    Published { post_ids: Vec<String> },
    /// `FAILED`, with TikTok's `fail_reason` when it sent one.
    Failed { reason: Option<String> },
    /// A status word this code does not know (or none at all).
    Unknown { word: String },
}

fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => n.as_i64().map(|n| n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// Reads the status of a post. Sends nothing that changes it.
pub async fn publish_status(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
    publish_id: &str,
) -> Result<PublishStatus, SdkError> {
    let answer = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::POST,
            &endpoints.api("/v2/post/publish/status/fetch/"),
        )
        .bearer(access)
        .json(&serde_json::json!({ "publish_id": publish_id }))
        .send(read_error)
        .await?;
    let value = checked(&answer)?;
    let data = value.get("data").unwrap_or(&Value::Null);
    let word = data.get("status").and_then(Value::as_str).unwrap_or("");
    Ok(match word {
        "PROCESSING_UPLOAD" | "PROCESSING_DOWNLOAD" => PublishStatus::Processing,
        "SEND_TO_USER_INBOX" => PublishStatus::Inbox,
        "PUBLISH_COMPLETE" => PublishStatus::Published {
            post_ids: data
                .get("publicaly_available_post_id")
                .and_then(Value::as_array)
                .map(|ids| ids.iter().filter_map(id_text).collect())
                .unwrap_or_default(),
        },
        "FAILED" => PublishStatus::Failed {
            reason: data
                .get("fail_reason")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        other => PublishStatus::Unknown {
            word: other.chars().take(64).collect(),
        },
    })
}
