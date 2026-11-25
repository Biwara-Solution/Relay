//! YouTube: reading a video back.
//!
//! Y10 (<https://developers.google.com/youtube/v3/docs/videos>, read 15 Nov 2026):
//! `videos.list?part=status,processingDetails,statistics&id=` and `status.uploadStatus`:
//!
//! - `uploaded` -> still being processed;
//! - `processed` -> published (`https://www.youtube.com/watch?v=<id>`);
//! - `failed`, with `failureReason` (`codec`, `conversion`, `emptyFile`, `invalidFile`,
//!   `tooSmall`, `uploadAborted`) -> failed, that reason is the code;
//! - `rejected`, with `rejectionReason` (`claim`, `copyright`, `duplicate`, `inappropriate`,
//!   `legal`, `length`, `termsOfUse`, `trademark`, `uploaderAccountClosed`,
//!   `uploaderAccountSuspended`) -> failed, that reason is the code;
//! - `deleted` -> failed `video_deleted`;
//! - no item -> not found (the video is gone or never existed).
//!
//! The page does not define `uploaded`, `processed` or `deleted`; the meanings above are the
//! previous implementation's reading and the plan's. `status.privacyStatus` more private than
//! the requested value (public < unlisted < private) is reported so the caller can warn: "some
//! uploads may default to private based on creator account settings"
//! (<https://developers.google.com/youtube/v3/docs/videos/insert>).

use reqwest::Method;
use serde_json::Value;

use super::rules::Privacy;
use super::{PLATFORM, YouTube, errors, join};
use crate::error::{Phase, SdkError, snake_case};
use crate::secret::Secret;

/// What YouTube says about a video.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoStatus {
    /// No such video.
    NotFound,
    /// Uploaded and being processed.
    Processing { privacy: Option<Privacy> },
    /// Processed: watchable (as far as its privacy allows).
    Published { privacy: Option<Privacy> },
    /// Failed or rejected; the code is YouTube's reason in snake_case, or `video_deleted`.
    Failed { code: String },
}

/// True when the video is more private than what was asked for.
pub fn privacy_restricted(requested: Privacy, actual: Option<Privacy>) -> bool {
    actual.is_some_and(|actual| actual.rank() > requested.rank())
}

impl YouTube {
    /// The first item of `videos.list` for `video_id` with the given parts, or `None`.
    pub(crate) async fn fetch_video(
        &self,
        access: &Secret<String>,
        video_id: &str,
        parts: &str,
    ) -> Result<Option<Value>, SdkError> {
        let url = join(&self.endpoints.api_base, "/youtube/v3/videos");
        let answer = self
            .http
            .request(PLATFORM, Phase::Read, Method::GET, &url)
            .query(&[("part", parts), ("id", video_id)])
            .bearer(access)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        Ok(value
            .get("items")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .cloned())
    }

    /// The upload status of a video (Y10).
    pub async fn video_status(
        &self,
        access: &Secret<String>,
        video_id: &str,
    ) -> Result<VideoStatus, SdkError> {
        let item = self
            .fetch_video(access, video_id, "status,processingDetails,statistics")
            .await?;
        Ok(match item {
            None => VideoStatus::NotFound,
            Some(item) => status_of(&item),
        })
    }
}

fn status_of(item: &Value) -> VideoStatus {
    let status = item.get("status");
    let text = |key: &str| status.and_then(|s| s.get(key)).and_then(Value::as_str);
    let privacy = text("privacyStatus").and_then(Privacy::parse);
    match text("uploadStatus") {
        Some("processed") => VideoStatus::Published { privacy },
        Some("failed") => VideoStatus::Failed {
            code: text("failureReason")
                .map(snake_case)
                .unwrap_or_else(|| "upload_failed".to_string()),
        },
        Some("rejected") => VideoStatus::Failed {
            code: text("rejectionReason")
                .map(snake_case)
                .unwrap_or_else(|| "rejected".to_string()),
        },
        Some("deleted") => VideoStatus::Failed {
            code: "video_deleted".to_string(),
        },
        // `uploaded`, and anything the page does not name: keep asking.
        _ => VideoStatus::Processing { privacy },
    }
}
