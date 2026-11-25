//! Instagram: the error table of the platform.
//!
//! The answers are Meta's (see [`crate::meta`]); the publishing problems are named by the
//! `error_subcode`, which the error code carries as `meta_<code>_<subcode>`
//! (<https://developers.facebook.com/documentation/instagram-platform/instagram-graph-api/reference/error-codes>,
//! read 20 Nov 2026). The page says to retry some of them on the same container, to make a new
//! container for others, and to stop for the rest:
//!
//! | subcode | meaning | class |
//! |---|---|---|
//! | `2207003`, `2207001`, `2207032`, `2207008`, `2207027` | a download timeout, a server error, or media not ready | retryable (same container) |
//! | `2207020`, `2207053` | media expired, an unknown upload error | retryable (**make a new container**) |
//! | `2207042` | the daily publishing limit | rate limited |
//! | `2207050`, `2207051` | the account is restricted, or flagged as spam | refused |
//! | `2207004`, `2207009`, `2207010`, `2207026`, `2207052`, `2207040`, `2207028`, `2207057`, `2207023` | a file or a caption that is not accepted | refused |
//! | `meta_190` | the token expired or was revoked | auth expired |
//! | `meta_10`, `meta_200`..`meta_299` | a permission is missing | refused |
//!
//! The retry subcodes are a refusal as far as the HTTP status goes, so the class is corrected after
//! the call ([`retag`]): a retryable subcode outside the `Commit` phase makes the error `Retryable`.
//! Inside `Commit` (the publish) a server-error subcode is left as the status and the phase say: the
//! outcome is unknown, and the caller reads the container before trying again.
//!
//! **Not documented:** whether `media_publish` called twice with one container is harmless (Threads
//! answered the same post id; Instagram has not been tried), and the error of a reached daily limit
//! beyond its subcode. The client never publishes a container twice by itself.

use serde_json::Value;

use crate::error::{ErrorClass, Hint, Phase, SdkError};
use crate::http::ApiError;
use crate::meta::graph_error;

/// Subcodes that mean "try the same container again".
const RETRY_SAME: [i64; 5] = [2_207_003, 2_207_001, 2_207_032, 2_207_008, 2_207_027];
/// Subcodes that mean "make a new container" (also retryable).
const RETRY_NEW: [i64; 2] = [2_207_020, 2_207_053];
/// The daily publishing limit.
const DAILY_LIMIT: i64 = 2_207_042;
/// Subcodes of a refusal that no repeat can fix.
const REFUSED: [i64; 11] = [
    2_207_050, 2_207_051, 2_207_004, 2_207_009, 2_207_010, 2_207_026, 2_207_052, 2_207_040,
    2_207_028, 2_207_057, 2_207_023,
];

/// The `error_subcode` of an error answer, if it has one.
fn subcode_of(body: &[u8]) -> Option<i64> {
    let value: Value = serde_json::from_slice(body).ok()?;
    value.get("error")?.get("error_subcode")?.as_i64()
}

/// Reads an error answer of the Instagram API.
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let mut api = graph_error(status, body);
    if matches!(api.hint, Hint::None | Hint::Unknown)
        && let Some(sub) = subcode_of(body)
    {
        if sub == DAILY_LIMIT {
            api.hint = Hint::RateLimited;
        } else if REFUSED.contains(&sub) {
            api.hint = Hint::Refused;
        } else if RETRY_SAME.contains(&sub) || RETRY_NEW.contains(&sub) {
            api.hint = Hint::Unknown;
        }
    }
    api
}

/// The subcode at the end of an error code (`meta_2_2207003` -> `2207003`).
fn subcode_in(code: &str) -> Option<i64> {
    code.rsplit('_')
        .next()?
        .parse()
        .ok()
        .filter(|n| *n > 1_000_000)
}

/// True when the error's subcode says the caller must make a new container.
pub fn needs_new_container(error: &SdkError) -> bool {
    subcode_in(&error.code).is_some_and(|sub| RETRY_NEW.contains(&sub))
}

/// Corrects the class of an error whose subcode says "retry": see the module text. Errors that are
/// not a plain refusal, and every error of the `Commit` phase, are left as they are.
pub fn retag(mut error: SdkError) -> SdkError {
    if error.class != ErrorClass::RuleRefused || error.phase == Phase::Commit {
        return error;
    }
    if let Some(sub) = subcode_in(&error.code)
        && (RETRY_SAME.contains(&sub) || RETRY_NEW.contains(&sub))
    {
        error.class = ErrorClass::Retryable;
    }
    error
}
