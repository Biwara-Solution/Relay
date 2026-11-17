//! YouTube client: OAuth, discovery, the resumable video upload, reading a video back and its
//! numbers, a custom thumbnail and a first comment.
//!
//! Sources, read on 15 Nov 2026:
//! - resumable upload protocol: <https://developers.google.com/youtube/v3/guides/using_resumable_upload_protocol>
//! - `videos.insert`: <https://developers.google.com/youtube/v3/docs/videos/insert>
//! - the `videos` resource: <https://developers.google.com/youtube/v3/docs/videos>
//! - OAuth for web server apps: <https://developers.google.com/identity/protocols/oauth2/web-server>
//! - thumbnails: <https://developers.google.com/youtube/v3/docs/thumbnails/set>
//! - comments: <https://developers.google.com/youtube/v3/docs/commentThreads/insert>
//! - quota costs: <https://developers.google.com/youtube/v3/determine_quota_cost>
//! - revision history (2 Nov 2026, uploads from unverified API projects are no longer private):
//!   <https://developers.google.com/youtube/v3/revision_history>
//!
//! A [`YouTube`] holds the HTTP client and the endpoints (production defaults are https; tests
//! point them at a local fake). Every call takes the access token of the member, never stores it.

pub mod comment;
pub mod errors;
pub mod metrics;
pub mod oauth;
pub mod read;
pub mod rules;
pub mod thumbnail;
pub mod upload;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::http::Http;

pub use comment::{COMMENT_MAX_CHARS, CommentId};
pub use oauth::{DiscoveredAccount, SCOPE_FORCE_SSL, SCOPE_READONLY, SCOPE_UPLOAD, SCOPES};
pub use read::{VideoStatus, privacy_restricted};
pub use rules::{Privacy, YouTubeOptions, rules, tags_length};
pub use thumbnail::{THUMBNAIL_MAX_BYTES, THUMBNAIL_MIMES};
pub use upload::{
    CHUNK_ALIGN, DEFAULT_CHUNK, MAX_RESUMES, SinkError, UploadOutcome, UploadProgress,
    UploadRequest, UploadSession, UploadSessionSink,
};

/// The platform name in errors and logs.
pub const PLATFORM: &str = "youtube";

/// Where the calls go. The defaults are the production https endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YouTubeEndpoints {
    /// Google's authorize endpoint (web-server flow).
    pub authorize_url: String,
    /// Google's token endpoint.
    pub token_url: String,
    /// Origin of the data API (`/youtube/v3/channels`, `/youtube/v3/videos`).
    pub api_base: String,
    /// Origin of the upload API (`/upload/youtube/v3/videos`).
    pub upload_base: String,
}

impl YouTubeEndpoints {
    /// The production endpoints.
    pub fn production() -> YouTubeEndpoints {
        YouTubeEndpoints {
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".to_string(),
            token_url: "https://oauth2.googleapis.com/token".to_string(),
            api_base: "https://www.googleapis.com".to_string(),
            upload_base: "https://www.googleapis.com".to_string(),
        }
    }

    /// Every endpoint under one origin, for a local fake server (`origin` without a trailing
    /// slash, for example `http://127.0.0.1:4000`).
    pub fn at(origin: &str) -> YouTubeEndpoints {
        let origin = origin.trim_end_matches('/');
        YouTubeEndpoints {
            authorize_url: format!("{origin}/o/oauth2/v2/auth"),
            token_url: format!("{origin}/token"),
            api_base: origin.to_string(),
            upload_base: origin.to_string(),
        }
    }
}

impl Default for YouTubeEndpoints {
    fn default() -> YouTubeEndpoints {
        YouTubeEndpoints::production()
    }
}

/// The YouTube client.
#[derive(Clone)]
pub struct YouTube {
    pub(crate) http: Http,
    pub(crate) endpoints: YouTubeEndpoints,
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for YouTube {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("YouTube")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl YouTube {
    /// A client over `http`. `clock` stamps the upload sessions it starts.
    pub fn new(http: Http, endpoints: YouTubeEndpoints, clock: Arc<dyn Clock>) -> YouTube {
        YouTube {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &YouTubeEndpoints {
        &self.endpoints
    }
}

/// `base` and `path` joined with exactly one slash between them.
pub(crate) fn join(base: &str, path: &str) -> String {
    format!("{}{}", base.trim_end_matches('/'), path)
}
