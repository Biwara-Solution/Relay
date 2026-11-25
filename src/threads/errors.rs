//! Threads: the error table of the platform.
//!
//! The answers are Meta's (see [`crate::meta`]). On top of its numeric codes, what the Threads pages
//! name is read here:
//!
//! | code | meaning | class |
//! |---|---|---|
//! | `THREADS_API__LINK_LIMIT_EXCEEDED` | more than 5 links in a post (since 22 Dec 2025) | refused |
//! | any other `THREADS_API__*` string | a request the platform does not accept | refused |
//! | `meta_190` | the token expired or was revoked | auth expired |
//! | `meta_4`, `meta_17`, `meta_32`, `meta_613`, `meta_8000x` | a limit | rate limited |
//! | `meta_10`, `meta_200`..`meta_299` | a permission is missing (for example `threads_content_publish`) | refused |
//!
//! **Not documented** on any page read: the body of the error that `threads_publish` answers when
//! the 250-posts-a-day limit is reached. It is read through the numeric rate-limit codes above and
//! has not been seen yet. What `threads_publish` does when it is called a second time with the same
//! container is not documented either; the live round of 20 Nov 2026 saw it answer **the same post
//! id** (see [`publish`](super::publish)).
//!
//! The container errors (`FAILED_DOWNLOADING_VIDEO`, `INVALID_ASPEC_RATIO` (sic), `INVALID_DURATION`,
//! ...) are answers of the status call, not of a request; they are read in
//! [`publish`](super::publish).

use crate::error::Hint;
use crate::http::ApiError;
use crate::meta::graph_error;

/// The prefix of the string codes the Threads API names.
const THREADS_CODE_PREFIX: &str = "THREADS_API__";

/// Reads an error answer of the Threads API.
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let mut api = graph_error(status, body);
    if api.code.starts_with(THREADS_CODE_PREFIX) && api.hint == Hint::None {
        api.hint = Hint::Refused;
    }
    api
}
