//! Facebook Pages client (Graph API): finding the Pages a token manages and their Page tokens,
//! publishing a text or link post, one photo, several photos, a video or a Reel to a Page, reading a
//! post back, the newest posts, comments (read, write, hide, delete) and the numbers of a post.
//!
//! Sources, read on 21 Nov 2026 (Meta's Pages API and Graph API reference pages, under
//! <https://developers.facebook.com/docs/>): `pages-api`, `graph-api/reference/page/feed`,
//! `.../page/photos`, `.../page/videos`, `.../page/video_reels`, `.../page/published_posts`,
//! `.../page-post`, `.../object/comments`, `.../comment`, `.../insights`, the deprecated-metrics page,
//! `video-api/guides/reels-publishing`, `pages/overview/permissions-features`,
//! `facebook-login/guides/access-tokens/get-long-lived`, `graph-api/overview/rate-limiting` and
//! `graph-api/guides/error-handling`. The design notes and what was not verified are in
//! `docs/design/meta-platforms.md` (section 13).
//!
//! **Tokens.** Publishing needs a **Page access token**, not the user's: [`Facebook::pages`] reads
//! them with `GET /me/accounts` from a user token (or a system-user token) that holds
//! `pages_show_list`. A Page token made from a long-lived user token does not expire (Meta's Login
//! guide; the Pages overview says Pages tokens "have an expiration time", so the token is still
//! checked on every call and an expired one is `AuthExpired`). The member needs the right Page task:
//! `CREATE_CONTENT` to publish, `MODERATE` for comments, `ANALYZE` for insights.
//!
//! **Not verified live.** The answers are modelled on the documentation and a local fake. Where the
//! pages disagree the client takes the stricter reading and says so: the scheduling window (10
//! minutes to 30 days by the Posts guide; 75 days, 6 months or 29 days on other pages) is checked
//! only for its lower bound.
//!
//! **Media is fetched by Facebook from a public URL** (photos, videos and Reels). Relay hosts
//! nothing. A publish is a `Phase::Commit` call and is never repeated by the client.

pub mod errors;
pub mod pages;
pub mod publish;
pub mod read;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::http::Http;

pub use pages::FacebookPage;
pub use publish::{
    FacebookContent, FacebookPost, PublishedPost, PublishedReel, REEL_MAX_PER_DAY, ReelFailure,
    check_post,
};
pub use read::{
    CommentsPage, FacebookComment, FacebookPostInfo, FacebookVideoInfo, PostsPage,
    SCOPE_ENGAGEMENT, SCOPE_INSIGHTS, SCOPE_MANAGE_ENGAGEMENT, SCOPE_MANAGE_POSTS, SCOPE_SHOW_LIST,
};

pub use crate::meta::PublishWait;

/// The platform name in errors and logs.
pub const PLATFORM: &str = "facebook";

/// Where the calls go. The defaults are the production https endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacebookEndpoints {
    /// Origin of the Graph API (`graph.facebook.com`).
    pub api_base: String,
    /// Origin of the video upload host (`graph-video.facebook.com`), used for a video from a URL.
    pub video_base: String,
    /// The API version in the path.
    pub version: String,
}

impl FacebookEndpoints {
    /// The production endpoints.
    pub fn production() -> FacebookEndpoints {
        FacebookEndpoints {
            api_base: "https://graph.facebook.com".to_string(),
            video_base: "https://graph-video.facebook.com".to_string(),
            version: "v27.0".to_string(),
        }
    }

    /// Every endpoint under one origin, for a local fake server (`origin` without a trailing slash).
    pub fn at(origin: &str) -> FacebookEndpoints {
        let origin = origin.trim_end_matches('/');
        FacebookEndpoints {
            api_base: origin.to_string(),
            video_base: origin.to_string(),
            version: "v27.0".to_string(),
        }
    }
}

impl Default for FacebookEndpoints {
    fn default() -> FacebookEndpoints {
        FacebookEndpoints::production()
    }
}

/// The Facebook Pages client.
#[derive(Clone)]
pub struct Facebook {
    pub(crate) http: Http,
    pub(crate) endpoints: FacebookEndpoints,
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for Facebook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Facebook")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl Facebook {
    /// A client over `http`.
    pub fn new(http: Http, endpoints: FacebookEndpoints, clock: Arc<dyn Clock>) -> Facebook {
        Facebook {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &FacebookEndpoints {
        &self.endpoints
    }

    /// `/{id}{rest}` under the versioned Graph origin, after the id is checked.
    pub(crate) fn checked_path(&self, id: &str, rest: &str) -> Result<String, crate::SdkError> {
        crate::meta::check_graph_id(PLATFORM, id)?;
        Ok(self.versioned(&format!("/{id}{rest}")))
    }

    /// `/{id}{rest}` under the versioned video host, after the id is checked.
    pub(crate) fn checked_video_path(
        &self,
        id: &str,
        rest: &str,
    ) -> Result<String, crate::SdkError> {
        crate::meta::check_graph_id(PLATFORM, id)?;
        Ok(self.video(&format!("/{id}{rest}")))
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

    /// `path` under the versioned video host.
    pub(crate) fn video(&self, path: &str) -> String {
        format!(
            "{}/{}{}",
            self.endpoints.video_base.trim_end_matches('/'),
            self.endpoints.version.trim_matches('/'),
            path
        )
    }
}
