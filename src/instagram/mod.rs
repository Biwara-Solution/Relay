//! Instagram client (Instagram API with Instagram Login): OAuth with a self-refreshing 60-day token,
//! publishing an image, a reel, a story or a carousel through a container, reading media back, the
//! publishing limit and the numbers of a post.
//!
//! Sources, read on 20 Nov 2026 (Meta's Instagram Platform documentation):
//! - the three login models (Instagram Login is the one used here):
//!   <https://developers.facebook.com/documentation/instagram-platform/overview>
//! - authorization and tokens:
//!   <https://developers.facebook.com/documentation/instagram-platform/instagram-api-with-instagram-login/business-login>
//! - publishing: <https://developers.facebook.com/docs/instagram-platform/content-publishing/> and the
//!   `ig-user/media`, `ig-user/media_publish`, `ig-container` and `content_publishing_limit` references
//!   under <https://developers.facebook.com/documentation/instagram-platform/instagram-graph-api/reference/>
//! - publishing errors: `.../reference/error-codes`
//! - insights: <https://developers.facebook.com/documentation/instagram-platform/reference/instagram-media/insights>
//! - the design notes and what was not verified: `docs/design/meta-platforms.md`
//!
//! **Not verified live.** Unlike Threads, this client has been tested against a local fake only. The
//! answers are modelled on the documentation; the live test (`tests/live/instagram.rs`) is the way to
//! confirm them, and the module notes say where the pages disagree (the daily publishing limit, the
//! carousel size, whether a second publish of one container is harmless).
//!
//! **Media is fetched by Instagram from a public URL**, as for Threads. The caller hosts the file.

pub mod errors;
pub mod metrics;
pub mod oauth;
pub mod publish;
pub mod read;
pub mod rules;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::http::Http;

pub use oauth::{
    DiscoveredAccount, InstagramRefresher, SCOPE_BASIC, SCOPE_CONTENT_PUBLISH,
    SCOPE_MANAGE_COMMENTS, SCOPE_MANAGE_INSIGHTS, SCOPES, UNIFIED_SCOPES,
};
pub use publish::{
    CarouselItem, ContainerId, ContainerRecord, ContainerSink, ContainerStatus, InstagramKind,
    InstagramPost, MediaId, NoSink, PublishFailure, PublishWait, PublishedPost, SinkError,
    StoryMedia, check_post,
};
pub use read::{InstagramMediaInfo, PublishingQuota};
pub use rules::{CAPTION_MAX_CHARS, CAROUSEL_MAX_ITEMS, HASHTAG_LIMIT, MENTION_LIMIT, rules};

/// How long before its expiry an Instagram Login token should be refreshed: a `ManagerConfig::skew`
/// of this keeps the 60-day token alive (the default of five minutes would leave one chance, at the
/// very end, and an expired token cannot be refreshed).
pub const REFRESH_SKEW: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);

/// The platform name in errors and logs.
pub const PLATFORM: &str = "instagram";

/// Where the calls go. The defaults are the production https endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstagramEndpoints {
    /// Where the member is sent to approve the app (`instagram.com`, not a Graph host).
    pub authorize_url: String,
    /// The code-exchange endpoint (`api.instagram.com`), which answers a one-hour token.
    pub token_url: String,
    /// Origin of the Graph API (`graph.instagram.com`).
    pub api_base: String,
    /// The API version in the path. The reference pages show `v27.0` as the latest.
    pub version: String,
    /// True for Unified login (graph.facebook.com): there is no code exchange or self-refresh.
    pub unified: bool,
}

impl InstagramEndpoints {
    /// The production endpoints.
    pub fn production() -> InstagramEndpoints {
        InstagramEndpoints {
            authorize_url: "https://www.instagram.com/oauth/authorize".to_string(),
            token_url: "https://api.instagram.com/oauth/access_token".to_string(),
            api_base: "https://graph.instagram.com".to_string(),
            version: "v27.0".to_string(),
            unified: false,
        }
    }

    /// The endpoints of **Unified login** (Facebook Login for Business), the only model a newer Meta
    /// app can use ("API setup with Instagram login is not available for newer apps", Meta's
    /// dashboard, 20 Nov 2026). The Graph host is `graph.facebook.com`; the token is a Facebook one,
    /// usually a system-user token that never expires (so there is nothing to refresh: do not hand
    /// [`Instagram::refresher`] to a token manager). The Instagram user id is not in the token: read
    /// it with [`Instagram::connected_accounts`] or [`Instagram::discover_account`]. Publishing,
    /// reading and the numbers are the same calls as with Instagram Login. Use [`UNIFIED_SCOPES`].
    ///
    /// Not verified live: see `docs/design/meta-platforms.md`.
    pub fn unified() -> InstagramEndpoints {
        InstagramEndpoints {
            authorize_url: "https://www.facebook.com/v27.0/dialog/oauth".to_string(),
            token_url: "https://graph.facebook.com/v27.0/oauth/access_token".to_string(),
            api_base: "https://graph.facebook.com".to_string(),
            version: "v27.0".to_string(),
            unified: true,
        }
    }

    /// Every endpoint under one origin, for a local fake server (`origin` without a trailing slash).
    pub fn at(origin: &str) -> InstagramEndpoints {
        let origin = origin.trim_end_matches('/');
        InstagramEndpoints {
            authorize_url: format!("{origin}/oauth/authorize"),
            token_url: format!("{origin}/api/oauth/access_token"),
            api_base: origin.to_string(),
            version: "v27.0".to_string(),
            unified: false,
        }
    }
}

impl Default for InstagramEndpoints {
    fn default() -> InstagramEndpoints {
        InstagramEndpoints::production()
    }
}

/// The Instagram client.
#[derive(Clone)]
pub struct Instagram {
    pub(crate) http: Http,
    pub(crate) endpoints: InstagramEndpoints,
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for Instagram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instagram")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl Instagram {
    /// A client over `http`.
    pub fn new(http: Http, endpoints: InstagramEndpoints, clock: Arc<dyn Clock>) -> Instagram {
        Instagram {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &InstagramEndpoints {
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
