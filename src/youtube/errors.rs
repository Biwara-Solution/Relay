//! YouTube: the error table of the platform.
//!
//! Google's error body is `{"error":{"code":403,"message":"..","errors":[{"reason":"quotaExceeded"}]}}`
//! (<https://developers.google.com/youtube/v3/docs/core_errors>). The reasons that decide the
//! class are listed on the `videos.insert` page
//! (<https://developers.google.com/youtube/v3/docs/videos/insert>, errors table) and on the
//! quota page (<https://developers.google.com/youtube/v3/determine_quota_cost>):
//!
//! | status | reason | class |
//! |---|---|---|
//! | 400 | `invalidTitle`, `invalidDescription`, `invalidVideoMetadata`, `mediaBodyRequired`, `invalidCategoryId`, `invalidTags`, ... | refused |
//! | 403 | `forbidden`, `forbiddenPrivacySetting`, `forbiddenLicenseSetting`, `insufficientPermissions` | refused |
//! | 400 | `uploadLimitExceeded` | rate limited |
//! | 403 / 402 | `quotaExceeded`, `dailyLimitExceeded` | rate limited |
//! | 403 / 429 | `rateLimitExceeded`, `userRateLimitExceeded` | rate limited |
//! | 401 | `authError`, `unauthorized`, `expired`, ... | auth expired |
//! | 5xx | `backendError`, `internalError`, `notReady` | per phase (unknown after a commit request) |

use crate::error::Hint;
use crate::http::{ApiError, generic_error};

/// The reasons that mean a quota or rate limit was reached.
const RATE_LIMITED: [&str; 6] = [
    "uploadRateLimitExceeded",
    "quotaExceeded",
    "dailyLimitExceeded",
    "rateLimitExceeded",
    "userRateLimitExceeded",
    "uploadLimitExceeded",
];

/// The reasons that mean the member's access token is no longer accepted.
const AUTH_EXPIRED: [&str; 4] = ["authError", "unauthorized", "expired", "invalidCredentials"];

/// Reads an error answer: the first `error.errors[].reason` is the code, and the quota reasons
/// are told apart from plain refusals (a quota `403` is not "forbidden").
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let mut api = generic_error(status, body);
    api.hint = hint_of(status, &api.code);
    api
}

/// The error reader of `thumbnails.set` (read 15 Nov 2026 at
/// <https://developers.google.com/youtube/v3/docs/thumbnails/set>): `400 invalidImage` and
/// `400 mediaBodyRequired` and `404 videoNotFound` are plain refusals, `429
/// uploadRateLimitExceeded` is a rate limit, and a `403 forbidden` ("the thumbnail can't be set
/// for the specified video", "the user doesn't have permissions to upload and set custom video
/// thumbnails") becomes the code `thumbnail_not_allowed`: a refusal of this one request that says
/// nothing about the member's sign-in.
pub fn thumbnail_error(status: u16, body: &[u8]) -> ApiError {
    let mut api = read_error(status, body);
    if status == 403 && api.code == "forbidden" {
        api.code = "thumbnail_not_allowed".to_string();
        api.hint = Hint::Refused;
    }
    api
}

fn hint_of(status: u16, reason: &str) -> Hint {
    if RATE_LIMITED.contains(&reason) {
        Hint::RateLimited
    } else if status == 401 && AUTH_EXPIRED.contains(&reason) {
        Hint::AuthExpired
    } else {
        Hint::None
    }
}
