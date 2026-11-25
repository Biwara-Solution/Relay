//! WhatsApp: the error table of the platform.
//!
//! The answers are Meta's ([`crate::meta`]); the numeric `code` names the problem
//! (<https://developers.facebook.com/documentation/business-messaging/whatsapp/support/error-codes>,
//! read 21 Nov 2026; the page says to build on `code`, since `error_subcode` is no longer returned).
//! The error code of an [`SdkError`] is `meta_<code>`.
//!
//! | code | meaning | class |
//! |---|---|---|
//! | `0`, `190` | the token is invalid or expired | auth expired |
//! | `130429`, `131056`, `80007`, `4` | the throughput, the pair or the account limit | rate limited |
//! | `3`, `10`, `200`..`299`, `131005` | a permission is missing | refused |
//! | `131047` | more than 24 hours since the recipient wrote: send a template | refused |
//! | `131026`, `131021`, `131050`, `130403` | the recipient cannot get it (not on WhatsApp, same number, opted out, blocked) | refused |
//! | `131049`, `131048`, `131064` | a marketing message held back, a spam-flagged number, the template limit | refused |
//! | `132000`, `132001`, `132005`, `132007`, `132012`, `132015`, `132016` | the template is missing, unapproved, paused or given wrong values | refused |
//! | `131008`, `131009`, `131051`, `131053`, `135000`, `100` | a parameter or a media type is wrong | refused |
//! | `131031`, `368`, `131037`, `131042`, `131045` | the account or the number is restricted, unnamed, unpaid or unregistered | refused |
//! | `131016`, `131057`, `133004` | the service is unavailable or in maintenance | retryable |
//! | `131000` | an unknown error | retryable; **outcome unknown** when it came while sending |
//!
//! A refusal is read by its status (`400`) alone for most codes, so [`retag`] corrects the class of
//! the transient ones after the call. A `5xx` while sending is an unknown outcome whatever the code.
//! Not on the page and therefore not classified: `131030`.

use crate::error::{ErrorClass, Hint, Phase, SdkError};
use crate::http::ApiError;
use crate::meta::graph_error;

const AUTH_EXPIRED: [i64; 2] = [0, 190];
const RATE_LIMITED: [i64; 4] = [130_429, 131_056, 80_007, 4];
const REFUSED: [i64; 37] = [
    3, 10, 100, 368, 130_403, 130_472, 131_005, 131_008, 131_009, 131_021, 131_026, 131_031,
    131_037, 131_042, 131_045, 131_047, 131_048, 131_049, 131_050, 131_051, 131_052, 131_053,
    132_000, 132_001, 132_005, 132_007, 132_012, 132_015, 132_016, 132_068, 132_069, 133_005,
    133_006, 135_000, 132_018, 803, 131_064,
];
/// Codes the page says to retry later.
const TRANSIENT: [i64; 3] = [131_016, 131_057, 133_004];
/// The unknown error.
const UNKNOWN: i64 = 131_000;

/// The numeric code at the end of `meta_<code>`.
fn code_of(code: &str) -> Option<i64> {
    code.strip_prefix("meta_")?.split('_').next()?.parse().ok()
}

/// Reads an error answer of the WhatsApp Cloud API.
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let mut api = graph_error(status, body);
    if let Some(code) = code_of(&api.code) {
        if AUTH_EXPIRED.contains(&code) {
            api.hint = Hint::AuthExpired;
        } else if RATE_LIMITED.contains(&code) {
            api.hint = Hint::RateLimited;
        } else if REFUSED.contains(&code) {
            api.hint = Hint::Refused;
        }
    }
    api
}

/// Corrects the class of an error whose code says "try later": see the module text. An error that is
/// not a plain refusal is left as it is; the unknown error `131000` is an unknown outcome while
/// sending (`Phase::Commit`) and retryable otherwise.
pub fn retag(mut error: SdkError) -> SdkError {
    if error.class != ErrorClass::RuleRefused {
        return error;
    }
    match code_of(&error.code) {
        Some(code) if TRANSIENT.contains(&code) => error.class = ErrorClass::Retryable,
        Some(UNKNOWN) => {
            error.class = if error.phase == Phase::Commit {
                ErrorClass::OutcomeUnknown
            } else {
                ErrorClass::Retryable
            };
        }
        _ => {}
    }
    error
}
