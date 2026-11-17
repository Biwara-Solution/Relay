//! YouTube: the custom thumbnail of a published video.
//!
//! Y15 (<https://developers.google.com/youtube/v3/docs/thumbnails/set>, read 15 Nov 2026):
//! `POST https://www.googleapis.com/upload/youtube/v3/thumbnails/set?videoId=<id>` with the image
//! itself as the body. The page accepts `image/jpeg`, `image/png` and `application/octet-stream`
//! and says 50 MB; the service takes only the first two and its own stricter cap of 10 MiB (a
//! larger PNG or JPEG is converted to a JPEG under it before this call, and never refused
//! first). Any one of the scopes `youtubepartner`, `youtube.upload`, `youtube` and
//! `youtube.force-ssl` is enough, so the thumbnail needs no scope beyond the upload scope that is
//! always asked. The cost is about 50 quota units (the quota page lists `thumbnails set 50`). For
//! a Short the page says to call only after `processingDetails.processingStatus` is `succeeded`;
//! the part therefore waits for the video target to be `published`, which is the processed state.
//!
//! UNCONFIRMED: the page does not name the upload type of this simple media upload. The call
//! sends `uploadType=media` (Google's documented name for a plain media upload) beside
//! `videoId`; if YouTube turns out to want something else the fake server of the tests will not
//! show it, and the first real thumbnail does.
//!
//! Y16 (same page, errors): `400 invalidImage` and `400 mediaBodyRequired` are refusals,
//! `403 forbidden` is `thumbnail_not_allowed` (the request was refused; the member's sign-in is
//! fine, so nothing flags the account and the video, already published, stays published),
//! `404 videoNotFound` is a refusal and `429 uploadRateLimitExceeded` is a rate limit. The page
//! says nothing about who may set thumbnails (that is YouTube's own product rule), so the server
//! cannot pre-check it.
//!
//! The call is in the `Upload` phase: no post is created by it, a thumbnail set twice is the same
//! thumbnail, and a failure is `Retryable` with nothing created. The body is streamed with its
//! known length, so the HTTP layer sends it once and never repeats it.

use std::time::Duration;

use reqwest::Method;

use super::{PLATFORM, YouTube, errors, join};
use crate::error::{Phase, SdkError};
use crate::media::{MediaError, MediaSource};
use crate::secret::Secret;

/// The largest thumbnail the service sends: its own cap, stricter than the page's 50 MB.
pub const THUMBNAIL_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// The image types the service sends.
pub const THUMBNAIL_MIMES: [&str; 2] = ["image/jpeg", "image/png"];

/// The longest the body of one thumbnail may take.
const TIMEOUT: Duration = Duration::from_secs(120);

impl YouTube {
    /// Sets the thumbnail of `video_id` to `media` (Y15, Y16). `mime` is the `Content-Type` of the
    /// body; the media is streamed, never read whole. A type other than JPEG or PNG
    /// (`file_type`), an empty file (`empty_media`) and one over [`THUMBNAIL_MAX_BYTES`]
    /// (`image_too_big`) are refused before any request.
    pub async fn set_thumbnail(
        &self,
        access: &Secret<String>,
        video_id: &str,
        media: &dyn MediaSource,
        mime: &str,
    ) -> Result<(), SdkError> {
        if video_id.trim().is_empty() {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "video_id_missing",
                "the thumbnail has no video to belong to",
            ));
        }
        if !THUMBNAIL_MIMES.contains(&mime) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "file_type",
                "a thumbnail must be a JPEG or a PNG",
            ));
        }
        let size = media.size();
        if size == 0 {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "empty_media",
                "the thumbnail has no bytes",
            ));
        }
        if size > THUMBNAIL_MAX_BYTES {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "image_too_big",
                "the thumbnail is larger than 10 MiB",
            ));
        }
        let stream = media.open().await.map_err(|error| {
            SdkError::from_media(PLATFORM, Phase::Upload, &MediaError::Io(error))
        })?;
        let url = join(
            &self.endpoints.upload_base,
            "/upload/youtube/v3/thumbnails/set",
        );
        let answer = self
            .http
            .request(PLATFORM, Phase::Upload, Method::POST, &url)
            .query(&[("videoId", video_id), ("uploadType", "media")])
            .bearer(access)
            .stream(stream, size, mime)
            .timeout(TIMEOUT)
            .send(errors::thumbnail_error)
            .await?;
        if !(200..300).contains(&answer.status) {
            return Err(answer.unexpected());
        }
        Ok(())
    }
}
