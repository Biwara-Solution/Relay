//! Threads client: OAuth with a self-refreshing 60-day token, publishing a post through a
//! container, reading it back, its limits and its numbers, deleting it.
//!
//! Sources, read on 20 Nov 2026 (Meta's Threads API documentation):
//! - overview and rate limits: <https://developers.facebook.com/documentation/threads/overview>
//! - posts, carousels, limits on text and links: <https://developers.facebook.com/documentation/threads/posts>
//! - the publishing parameters: <https://developers.facebook.com/documentation/threads/reference/publishing>
//! - authorization and tokens: <https://developers.facebook.com/documentation/threads/get-started/get-access-tokens-and-permissions>
//!   and <https://developers.facebook.com/documentation/threads/get-started/long-lived-tokens>
//! - container status: <https://developers.facebook.com/documentation/threads/troubleshooting>
//! - insights: <https://developers.facebook.com/documentation/threads/insights>
//! - the design notes and what was not verified: `docs/design/meta-platforms.md`
//!
//! A [`Threads`] holds the HTTP client and the endpoints (production defaults are https; tests
//! point them at a local fake). Every call takes the access token of the member and never stores it.
//!
//! **Media is fetched by Threads from a public URL.** The caller hosts the file and passes its
//! address; Relay uploads nothing.

pub mod chain;
pub mod errors;
pub mod metrics;
pub mod oauth;
pub mod publish;
pub mod read;
pub mod replies;
pub mod rules;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::http::Http;

pub use chain::{ChainFailure, ContainerRecord, ContainerSink, NoSink, SinkError};
pub use metrics::ThreadsAccountMetrics;
pub use oauth::{
    DiscoveredAccount, SCOPE_BASIC, SCOPE_CONTENT_PUBLISH, SCOPE_DELETE, SCOPE_MANAGE_INSIGHTS,
    SCOPE_MANAGE_REPLIES, SCOPE_READ_REPLIES, SCOPES, ThreadsRefresher,
};
pub use publish::{
    ContainerId, ContainerStatus, PostId, PublishFailure, PublishWait, PublishedPost, ReplyControl,
    ThreadsMedia, ThreadsPost, check_post,
};
pub use read::{PublishingLimit, Quota, ThreadsPostInfo};
pub use replies::{PageRequest, RepliesPage, ThreadsReply};
pub use rules::{
    LINK_LIMIT, MAX_CAROUSEL_ITEMS, TEXT_MAX_CHARS, TOPIC_TAG_MAX_CHARS, rules, topic_tag_problem,
};

/// How long before its expiry a Threads token should be refreshed: a `ManagerConfig::skew` of this
/// keeps the 60-day token alive (the default of five minutes would leave one chance, at the very
/// end, and an expired token cannot be refreshed).
pub const REFRESH_SKEW: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// The platform name in errors and logs.
pub const PLATFORM: &str = "threads";

/// Where the calls go. The defaults are the production https endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadsEndpoints {
    /// Where the member is sent to approve the app. It is on `threads.com`, not on a Graph host.
    pub authorize_url: String,
    /// Origin of the Graph API. The documentation allows `graph.threads.com` and
    /// `graph.threads.net`; the examples use `.com`.
    pub api_base: String,
    /// The API version in the path (`v1.0`).
    pub version: String,
}

impl ThreadsEndpoints {
    /// The production endpoints.
    pub fn production() -> ThreadsEndpoints {
        ThreadsEndpoints {
            authorize_url: "https://threads.com/oauth/authorize".to_string(),
            api_base: "https://graph.threads.com".to_string(),
            version: "v1.0".to_string(),
        }
    }

    /// Every endpoint under one origin, for a local fake server (`origin` without a trailing
    /// slash, for example `http://127.0.0.1:4000`).
    pub fn at(origin: &str) -> ThreadsEndpoints {
        let origin = origin.trim_end_matches('/');
        ThreadsEndpoints {
            authorize_url: format!("{origin}/oauth/authorize"),
            api_base: origin.to_string(),
            version: "v1.0".to_string(),
        }
    }
}

impl Default for ThreadsEndpoints {
    fn default() -> ThreadsEndpoints {
        ThreadsEndpoints::production()
    }
}

/// The Threads client.
#[derive(Clone)]
pub struct Threads {
    pub(crate) http: Http,
    pub(crate) endpoints: ThreadsEndpoints,
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for Threads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Threads")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl Threads {
    /// A client over `http`.
    pub fn new(http: Http, endpoints: ThreadsEndpoints, clock: Arc<dyn Clock>) -> Threads {
        Threads {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &ThreadsEndpoints {
        &self.endpoints
    }

    /// `/{id}{rest}` under the versioned Graph origin, after the id is checked.
    pub(crate) fn checked_path(&self, id: &str, rest: &str) -> Result<String, crate::SdkError> {
        crate::meta::check_graph_id(PLATFORM, id)?;
        Ok(self.versioned(&format!("/{id}{rest}")))
    }

    /// `path` (starting with `/`) under the versioned Graph origin.
    pub(crate) fn versioned(&self, path: &str) -> String {
        format!(
            "{}/{}{}",
            self.endpoints.api_base.trim_end_matches('/'),
            self.endpoints.version.trim_matches('/'),
            path
        )
    }

    /// `path` (starting with `/`) under the Graph origin, without a version (the token calls).
    pub(crate) fn unversioned(&self, path: &str) -> String {
        format!("{}{}", self.endpoints.api_base.trim_end_matches('/'), path)
    }
}
