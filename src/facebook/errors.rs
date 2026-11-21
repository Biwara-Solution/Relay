//! Facebook Pages: the error table of the platform.
//!
//! The answers are Meta's ([`crate::meta`]); the numeric code (with its subcode when it has one)
//! names the problem. The error code of an [`SdkError`](crate::SdkError) is `meta_<code>` or
//! `meta_<code>_<subcode>` (Graph API error handling and the Pages API error-code pages, read
//! 21 Nov 2026):
//!
//! | code | meaning | class |
//! |---|---|---|
//! | `190` (subcodes `458`, `459`, `460`, `463`, `467`, `492`), `102` | the token expired, was revoked or its user must act | auth expired |
//! | `4`, `17`, `32`, `613`, `80000`..`80014` | an app, user or Page limit (`80001` is the Page limit) | rate limited |
//! | `10`, `200`..`299`, `1` with subcode `2853006` | a permission or a Page task is missing | refused |
//! | `368` | the post was judged abusive or the Page is temporarily blocked | refused |
//! | `506` | the same post was published twice in a row | refused |
//! | `1609005` | the link in the post could not be scraped | refused |
//! | `324`, `382`, `389`, `6000`, `6001`, `1363040`, `1363127`..`1363129` | the image or the video is not accepted | refused |
//! | `1705`, `100`, `3001`, `2500`, `1713216` | a parameter is wrong | refused |
//! | `2874008` (Page under 100 followers), `2932001` (post not public) | the numbers cannot be read | refused |
//!
//! A `5xx` while publishing is an unknown outcome whatever the code (the post may exist): read the
//! Page's newest posts before posting again. Not on the pages read and therefore not classified:
//! `220`.

use crate::error::Hint;
use crate::http::ApiError;
use crate::meta::graph_error;

const REFUSED: [i64; 17] = [
    368, 506, 1_609_005, 324, 382, 389, 6_000, 6_001, 1_363_040, 1_363_127, 1_363_128, 1_363_129,
    1_705, 3_001, 2_500, 1_713_216, 210,
];
/// Subcodes that make the whole error a refusal.
const REFUSED_SUBCODES: [i64; 4] = [2_853_006, 2_874_008, 2_932_001, 1_504_028];

fn numbers_of(code: &str) -> (Option<i64>, Option<i64>) {
    let mut parts = code.strip_prefix("meta_").unwrap_or("").split('_');
    let code = parts.next().and_then(|c| c.parse().ok());
    let sub = parts.next().and_then(|c| c.parse().ok());
    (code, sub)
}

/// Reads an error answer of the Pages API.
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let mut api = graph_error(status, body);
    if matches!(api.hint, Hint::None | Hint::Unknown) {
        let (code, sub) = numbers_of(&api.code);
        if code.is_some_and(|c| REFUSED.contains(&c))
            || sub.is_some_and(|s| REFUSED_SUBCODES.contains(&s))
        {
            api.hint = Hint::Refused;
        }
    }
    api
}

/// True when the error says a permission or a Page task is missing: code 3, 10, 200..299, or the
/// Page-task subcode `2853006`.
pub fn is_permission_error(code: &str) -> bool {
    let (code, sub) = numbers_of(code);
    code.is_some_and(|c| matches!(c, 3 | 10) || (200..=299).contains(&c)) || sub == Some(2_853_006)
}

/// The subcode of an error code (`meta_100_2932001` -> `2932001`), if it has one.
pub fn subcode_of(code: &str) -> Option<i64> {
    numbers_of(code).1
}
