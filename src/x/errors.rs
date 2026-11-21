//! X: the error answers of the platform.
//!
//! Two shapes are documented (`x-api/fundamentals/response-codes-and-errors`, read 21 Nov 2026): the
//! problem details `{"title","detail","type":"https://api.x.com/2/problems/<kind>","status"}` and the
//! older `{"errors":[{"code","message"}]}` (a `429` is `{"errors":[{"code":88,"message":"Rate limit
//! exceeded"}]}`), plus the OAuth token endpoint's `{"error","error_description"}`. A `200` can also
//! carry an `errors` array for a partial failure: the calls here read the `data` they need.
//!
//! The error code of an [`SdkError`](crate::SdkError) is the last segment of the problem `type`
//! (`rate_limit_exceeded`, `usage_capped`, `not_authorized_for_resource`, `invalid_request`), else
//! `x_<code>` of the legacy shape, else the OAuth error, else the title in snake_case.
//!
//! | status or problem | class |
//! |---|---|
//! | `401` (an invalid or expired token) | auth expired |
//! | `429`, `rate-limit-exceeded`, code `88` | rate limited |
//! | `usage-capped` (the plan's quota or the credit balance is used up) | rate limited |
//! | `400`, `403` (a duplicate post, a forbidden media length, no permission), `404` | refused |
//! | `5xx` while posting | unknown outcome |
//!
//! Not on the pages read: the text of the duplicate-post `403`, of a post that is too long and of an
//! expired token, so none of them is matched by text. `x-rate-limit-reset` (a Unix time) tells when a
//! window ends; it is not read here.

use serde_json::Value;

use crate::error::Hint;
use crate::http::ApiError;

fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Reads an error answer of the X API.
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let legacy = value
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|list| list.first());
    // Only a problem URL names a kind; a type of `about:blank` says nothing, so the title is used then.
    let kind = text(value.get("type"))
        .filter(|t| t.starts_with("http"))
        .and_then(|t| t.rsplit('/').next().map(str::to_string))
        .filter(|k| !k.is_empty());
    let legacy_code = legacy.and_then(|e| match e.get("code")? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    });
    let code = kind
        .clone()
        .or_else(|| legacy_code.as_ref().map(|c| format!("x_{c}")))
        .or_else(|| text(value.get("error")))
        .or_else(|| text(value.get("title")))
        .unwrap_or_else(|| format!("http_{status}"));
    let message = text(value.get("detail"))
        .or_else(|| text(legacy.and_then(|e| e.get("message"))))
        .or_else(|| text(value.get("error_description")))
        .or_else(|| text(value.get("title")))
        .unwrap_or_default();
    let hint = match kind.as_deref() {
        Some("rate-limit-exceeded" | "usage-capped") => Hint::RateLimited,
        _ if legacy_code.as_deref() == Some("88") => Hint::RateLimited,
        // Payment required: the credit balance or the plan's quota is used up (retry after a top-up).
        _ if status == 402 => Hint::RateLimited,
        _ => Hint::None,
    };
    ApiError {
        code: crate::error::snake_case(&code),
        message,
        hint,
    }
}
