//! TikTok: the error table of the platform.
//!
//! Every TikTok API body is `{ "data": .., "error": { "code", "message", "log_id" } }` and a call
//! succeeded only when `error.code == "ok"`. Some failures arrive with HTTP 200, so a success
//! status proves nothing until [`checked`] has read the body. The token endpoint answers in the
//! OAuth shape instead (`{ "error": "invalid_grant", "error_description", "log_id" }`).
//!
//! Pages (read 15 Nov 2026):
//! - creator info errors: `https://developers.tiktok.com/doc/content-posting-api-reference-query-creator-info`
//! - init errors: `https://developers.tiktok.com/doc/content-posting-api-reference-direct-post`
//! - status errors: `https://developers.tiktok.com/doc/content-posting-api-reference-get-video-status`
//! - photo and inbox init errors: `https://developers.tiktok.com/doc/content-posting-api-reference-photo-post`
//!   and `.../content-posting-api-reference-upload-video` (read 15 Nov 2026)
//! - OAuth errors: `https://developers.tiktok.com/doc/oauth-error-handling`

use serde_json::Value;

use crate::error::{Hint, SdkError};
use crate::http::{Answer, ApiError};

/// The platform name used in every error.
pub const PLATFORM: &str = "tiktok";

/// The code TikTok gives to an unaudited client that tries to post publicly.
pub const UNAUDITED_CODE: &str = "unaudited_client_can_only_post_to_private_accounts";

/// What a TikTok error code means for the request (the SDK's hint). Codes it does not know have no
/// hint, and the status decides.
pub fn hint_for(code: &str) -> Hint {
    match code {
        // 401, creator info, init and status pages: the token is no good.
        "access_token_invalid" => Hint::AuthExpired,
        // 429, and the daily cap of one creator.
        // `spam_risk_too_many_pending_share` is the cap of 5 pending shares in 24 hours of the
        // inbox flow (K16, K19): a limit, so a person may try again later.
        "rate_limit_exceeded"
        | "spam_risk_too_many_posts"
        | "spam_risk_too_many_pending_share" => Hint::RateLimited,
        // The request, the creator or our client is refused for good.
        "reached_active_user_cap"
        | "spam_risk_user_banned_from_posting"
        | UNAUDITED_CODE
        | "url_ownership_unverified"
        | "privacy_level_option_mismatch"
        // The inbox flow needs TikTok 31.8 or later on the creator's phone (K16).
        | "app_version_check_failed"
        | "invalid_param"
        // The member did not grant the scope the call needs: reconnecting the same token does not
        // help, so it is a refusal and does not flag the account as expired.
        | "scope_not_authorized"
        | "invalid_publish_id"
        | "token_not_authorized_for_specified_publish_id" => Hint::Refused,
        _ => Hint::None,
    }
}

/// The code and text of an error body, in either shape.
fn fields(body: &[u8]) -> (Option<String>, String) {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
    let error = value.get("error");
    let code = text(error.and_then(|e| e.get("code"))).or_else(|| text(error));
    let message = text(error.and_then(|e| e.get("message")))
        .or_else(|| text(value.get("error_description")))
        .unwrap_or_default();
    (code, message)
}

/// The error reader of every TikTok API call (status 400 or more).
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let (code, message) = fields(body);
    let code = code.unwrap_or_else(|| format!("http_{status}"));
    let hint = hint_for(&code);
    ApiError {
        code,
        message,
        hint,
    }
}

/// The hint hook of the OAuth spec: TikTok's own codes on the token endpoint.
pub fn token_hint(_status: u16, body: &[u8]) -> Hint {
    match fields(body).0 {
        Some(code) => hint_for(&code),
        None => Hint::None,
    }
}

/// Reads the JSON body of an answer with a success status and turns `error.code != "ok"` into an
/// error. A body with no `error.code` at all is `MalformedSuccess`: TikTok always sends one.
pub fn checked(answer: &Answer) -> Result<Value, SdkError> {
    let value: Value = answer.json()?;
    let code = value
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str);
    match code {
        Some("ok") => Ok(value),
        Some(code) => {
            let message = value
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            Err(SdkError::from_answer(
                answer.platform,
                answer.phase,
                answer.status,
                hint_for(code),
                code,
                message,
                &[],
            ))
        }
        None => Err(answer.malformed(
            "answer_without_error_code",
            "the answer has no error.code field",
        )),
    }
}
