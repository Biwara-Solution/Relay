//! Bluesky: the error table of the platform.
//!
//! Every XRPC error is `{ "error": "<Name>", "message"?: "<text>" }` with one of the statuses
//! 400, 401, 403, 404, 413, 429, 500, 501, 502, 503, 504; a 429 may carry `Retry-After`, and a
//! 501 is never retried.
//! <https://atproto.com/specs/xrpc> (read 15 Nov 2026).
//!
//! That page does not list the names of the token errors, and the lexicon pages of the API
//! reference (`docs.bsky.app` answers `308` to `bsky.network`, where the pages are script-rendered
//! and could not be read) were not readable either. The names below (`ExpiredToken`,
//! `InvalidToken`, `AuthenticationRequired`, `AuthMissing`, `AccountTakedown`, `RecordNotFound`,
//! `RateLimitExceeded`) are therefore the ones the plan carries; a 401 is an expired sign-in
//! whatever its name, because the shared table says so.

use serde_json::Value;

use crate::error::Hint;
use crate::http::ApiError;

/// The platform name in every [`crate::SdkError`] of this module.
pub const PLATFORM: &str = "bluesky";

const AUTH_NAMES: [&str; 4] = [
    "ExpiredToken",
    "InvalidToken",
    "AuthenticationRequired",
    "AuthMissing",
];

const REFUSED_NAMES: [&str; 5] = [
    "AccountTakedown",
    "AccountDeactivated",
    "AuthFactorTokenRequired",
    "MethodNotImplemented",
    "RecordNotFound",
];

const RATE_NAMES: [&str; 1] = ["RateLimitExceeded"];

fn read_body(status: u16, body: &[u8]) -> (String, String) {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    let code = text("error").unwrap_or_else(|| format!("http_{status}"));
    let message = text("message").unwrap_or_default();
    (code, message)
}

fn named_hint(name: &str, status: u16) -> Hint {
    if AUTH_NAMES.contains(&name) {
        Hint::AuthExpired
    } else if REFUSED_NAMES.contains(&name) || status == 501 {
        Hint::Refused
    } else if RATE_NAMES.contains(&name) {
        Hint::RateLimited
    } else {
        Hint::None
    }
}

/// Reads an error of the member's own PDS (sign-in, repo and server calls). A token error means
/// the session is no longer accepted; a takedown or an unimplemented method is a refusal.
pub fn error_reader(status: u16, body: &[u8]) -> ApiError {
    let (code, message) = read_body(status, body);
    let hint = named_hint(&code, status);
    ApiError {
        code,
        message,
        hint,
    }
}

/// Reads an error of `createSession`: a wrong, revoked or malformed app password is answered
/// with 400, 401 or 403 depending on the server, and all of them mean "this sign-in is not
/// accepted". A takedown stays a refusal and a rate limit stays a rate limit.
pub fn sign_in_error_reader(status: u16, body: &[u8]) -> ApiError {
    let mut error = error_reader(status, body);
    if error.hint == Hint::None && matches!(status, 400 | 401 | 403) {
        error.hint = Hint::AuthExpired;
    }
    error
}

/// Reads an error of a service that is not the member's PDS (the video service, the public
/// AppView). Its rejection of a token says nothing about the member's session, so it is never
/// `AuthExpired`: that would flag a healthy account for reconnecting.
pub fn service_error_reader(status: u16, body: &[u8]) -> ApiError {
    let mut error = error_reader(status, body);
    if error.hint == Hint::AuthExpired || matches!(status, 401 | 403) {
        error.hint = Hint::Refused;
    }
    error
}
