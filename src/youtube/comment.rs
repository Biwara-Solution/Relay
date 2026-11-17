//! YouTube: the first comment on a published video.
//!
//! Y17 (<https://developers.google.com/youtube/v3/docs/commentThreads/insert>, read 15 Nov
//! 2026): `POST https://www.googleapis.com/youtube/v3/commentThreads?part=snippet` with a
//! `commentThread` body: `snippet.channelId`, `snippet.videoId` and
//! `snippet.topLevelComment.snippet.textOriginal`. The only scope the page lists is
//! `youtube.force-ssl`, which every connect asks for (owner decision 3). The page says the call
//! costs 50 quota units and the `snippet` part adds 2 (the quota page lists 50 for the method).
//! The page gives **no numeric limit** for the text, only the error `commentTextTooLong`; the
//! service's own cap of 10 000 characters is a guess, and the platform's answer is the authority.
//!
//! Errors (same page): `400 channelOrVideoIdMissing`, `commentTextRequired`,
//! `commentTextTooLong`, `invalidCommentThreadMetadata`, `processingFailure`; `403 forbidden`,
//! `ineligibleAccount` (the channel must be merged with a Google Account); `404 channelNotFound`,
//! `videoNotFound`. All are plain refusals. The page names no `commentsDisabled` error.
//!
//! The call is in the `Commit` phase and is never repeated: a `5xx` or a lost answer leaves open
//! whether the comment exists, there is no call that reads it back, and the part ends `unknown`
//! for a person to settle.

use reqwest::Method;
use serde::Deserialize;

use super::{PLATFORM, YouTube, errors, join};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// The longest comment the service sends, in characters (see the module text: not a platform
/// figure).
pub const COMMENT_MAX_CHARS: usize = 10_000;

/// The id YouTube gave a new comment thread. The top-level comment has the same id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentId(pub String);

#[derive(Deserialize)]
struct Created {
    id: Option<String>,
}

impl YouTube {
    /// Posts `text` as a top-level comment on `video_id`, which belongs to `channel_id` (Y17).
    /// A blank text (`comment_text_required`), one over [`COMMENT_MAX_CHARS`]
    /// (`comment_text_too_long`) and a missing id are refused before any request. Sent once.
    pub async fn insert_comment(
        &self,
        access: &Secret<String>,
        channel_id: &str,
        video_id: &str,
        text: &str,
    ) -> Result<CommentId, SdkError> {
        let refuse =
            |code: &str, message: &str| SdkError::refused(PLATFORM, Phase::Upload, code, message);
        if channel_id.trim().is_empty() || video_id.trim().is_empty() {
            return Err(refuse(
                "channel_or_video_id_missing",
                "the comment is not linked to a video",
            ));
        }
        if text.trim().is_empty() {
            return Err(refuse("comment_text_required", "a comment cannot be empty"));
        }
        if text.chars().count() > COMMENT_MAX_CHARS {
            return Err(refuse(
                "comment_text_too_long",
                "the comment is longer than 10 000 characters",
            ));
        }
        let body = serde_json::json!({
            "snippet": {
                "channelId": channel_id,
                "videoId": video_id,
                "topLevelComment": { "snippet": { "textOriginal": text } },
            }
        });
        let url = join(&self.endpoints.api_base, "/youtube/v3/commentThreads");
        let answer = self
            .http
            .request(PLATFORM, Phase::Commit, Method::POST, &url)
            .query(&[("part", "snippet")])
            .bearer(access)
            .json(&body)
            .send(errors::read_error)
            .await?;
        if !(200..300).contains(&answer.status) {
            return Err(answer.unexpected());
        }
        let created: Created = answer.json()?;
        created
            .id
            .filter(|id| !id.is_empty())
            .map(CommentId)
            .ok_or_else(|| answer.malformed("comment_id_missing", "the answer has no comment id"))
    }
}
