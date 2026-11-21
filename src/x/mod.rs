//! X (formerly Twitter) API v2 client: OAuth 2.0 with PKCE and a refresh token, posting (text,
//! replies, a thread, media, a poll), deleting a post, uploading media, reading a post and its
//! numbers.
//!
//! Sources, read on 21 Nov 2026 (X's developer documentation at <https://docs.x.com>):
//! `resources/fundamentals/authentication/oauth-2-0/authorization-code`,
//! `fundamentals/authentication/overview`, `x-api/posts/creation-of-a-post`,
//! `x-api/posts/delete-post`, `x-api/posts/get-post-by-id`, `x-api/users/get-my-user`,
//! `x-api/media/introduction`, `x-api/media/quickstart/media-upload-chunked`,
//! `x-api/fundamentals/response-codes-and-errors`, `x-api/fundamentals/rate-limits` and
//! `x-api/getting-started/pricing`. The design notes and what was not verified are in
//! `docs/design/meta-platforms.md` (section 14).
//!
//! **Access and cost.** X now sells API access as pay-per-use credits (and Enterprise); the Free,
//! Basic and Pro tiers were not on the pages read. A `POST /2/tweets` costs $0.015 and **$0.20 when the
//! post carries a URL** (pricing page); requests are blocked when the balance is empty. **Quote
//! posts need Enterprise** and are not offered here.
//!
//! **Not verified live.** The answers are modelled on the documentation and a local fake. Not found
//! in the pages read: whether a refresh rotates the refresh token (the answer's token is stored when
//! it carries one, otherwise the old one is kept), the exact `expires_in`, the token-exchange body
//! (standard PKCE assumed) and the confidential-client header (HTTP Basic assumed), a user-token
//! revoke endpoint, and how links and emoji count against the 280 characters.
//!
//! Media is uploaded from bytes the caller holds; a publish is a `Phase::Commit` call and is never
//! repeated.

pub mod errors;
pub mod media;
pub mod oauth;
pub mod post;
pub mod read;
pub mod rules;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::http::Http;

pub use media::{MediaCategory, MediaId, check_media};
pub use oauth::{DiscoveredAccount, SCOPES, XRefresher};
pub use post::{PostedTweet, ThreadFailure, XPoll, XPost, check_post};
pub use read::XPostInfo;
pub use rules::{
    MEDIA_PER_POST_MAX, POLL_DURATION_MAX_MINUTES, POLL_DURATION_MIN_MINUTES, POST_MAX_CHARS,
};

pub use crate::meta::PublishWait;

/// The platform name in errors and logs.
pub const PLATFORM: &str = "x";

/// Where the calls go. The defaults are the production https endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XEndpoints {
    /// Where the member is sent to approve the app.
    pub authorize_url: String,
    /// The token endpoint (code exchange and refresh).
    pub token_url: String,
    /// Origin of the API (`api.x.com`).
    pub api_base: String,
}

impl XEndpoints {
    /// The production endpoints.
    pub fn production() -> XEndpoints {
        XEndpoints {
            authorize_url: "https://x.com/i/oauth2/authorize".to_string(),
            token_url: "https://api.x.com/2/oauth2/token".to_string(),
            api_base: "https://api.x.com".to_string(),
        }
    }

    /// Every endpoint under one origin, for a local fake server (`origin` without a trailing slash).
    pub fn at(origin: &str) -> XEndpoints {
        let origin = origin.trim_end_matches('/');
        XEndpoints {
            authorize_url: format!("{origin}/i/oauth2/authorize"),
            token_url: format!("{origin}/2/oauth2/token"),
            api_base: origin.to_string(),
        }
    }
}

impl Default for XEndpoints {
    fn default() -> XEndpoints {
        XEndpoints::production()
    }
}

/// The X client.
#[derive(Clone)]
pub struct X {
    pub(crate) http: Http,
    pub(crate) endpoints: XEndpoints,
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for X {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("X")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl X {
    /// A client over `http`.
    pub fn new(http: Http, endpoints: XEndpoints, clock: Arc<dyn Clock>) -> X {
        X {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &XEndpoints {
        &self.endpoints
    }

    /// `path` (starting with `/`) under the API origin.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{}", self.endpoints.api_base.trim_end_matches('/'), path)
    }
}
