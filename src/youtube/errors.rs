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

use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc, Weekday};

use crate::error::Hint;
use crate::http::{ApiError, generic_error};

/// The reasons of the daily quota, which resets at midnight Pacific Time.
///
/// The reader returns the reason as Google writes it (`quotaExceeded`); the error built from it has
/// it in snake_case. Both spellings are listed so the check holds on either.
pub(crate) const DAILY_QUOTA_CODES: [&str; 4] = [
    "quotaExceeded",
    "dailyLimitExceeded",
    "quota_exceeded",
    "daily_limit_exceeded",
];

/// The `n`th Sunday of `month`.
fn nth_sunday(year: i32, month: u32, n: u32) -> NaiveDate {
    let first = NaiveDate::from_ymd_opt(year, month, 1).expect("a real date");
    let offset =
        (7 + Weekday::Sun.num_days_from_monday() - first.weekday().num_days_from_monday()) % 7;
    first + chrono::Days::new(u64::from(offset + 7 * (n - 1)))
}

/// Pacific Time's offset from UTC, in hours, at `instant`: -7 in daylight saving time (from 2:00 on
/// the second Sunday of March to 2:00 on the first Sunday of November), else -8.
fn pacific_offset_hours(instant: DateTime<Utc>) -> i64 {
    let year = instant.year();
    let starts = nth_sunday(year, 3, 2)
        .and_hms_opt(10, 0, 0)
        .expect("a time")
        .and_utc();
    let ends = nth_sunday(year, 11, 1)
        .and_hms_opt(9, 0, 0)
        .expect("a time")
        .and_utc();
    if instant >= starts && instant < ends {
        -7
    } else {
        -8
    }
}

/// How long until YouTube's daily quota resets: the next midnight in Pacific Time
/// (<https://developers.google.com/youtube/v3/getting-started#quota>).
pub fn quota_resets_in(now: DateTime<Utc>) -> Duration {
    let offset = pacific_offset_hours(now);
    let local_today = (now + chrono::Duration::hours(offset)).date_naive();
    let midnight = |offset: i64| {
        (local_today + chrono::Days::new(1))
            .and_hms_opt(0, 0, 0)
            .expect("a time")
            .and_utc()
            - chrono::Duration::hours(offset)
    };
    // A change of offset between now and that midnight (the switch is at 2:00) moves it by an hour.
    let reset = midnight(pacific_offset_hours(midnight(offset)));
    (reset - now).to_std().unwrap_or(Duration::from_secs(3600))
}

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
