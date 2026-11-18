//! LinkedIn: media upload.
//!
//! Docs read 15 Nov 2026:
//! - images: <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/images-api>.
//!   `POST /rest/images?action=initializeUpload` with `{initializeUploadRequest:{owner}}` answers
//!   `200 {value:{uploadUrl, image, uploadUrlExpiresAt}}`; the bytes go to `uploadUrl` with `PUT`.
//!   The page sends the reader to the Assets page for that call, which says it "requires a valid
//!   OAuth token in the Authorization header"
//!   (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/vector-asset-api#upload-the-image>)
//!   and names no other header; the answer is `201`.
//! - videos: <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/videos-api>.
//!   `POST /rest/videos?action=initializeUpload` with `{initializeUploadRequest:{owner,
//!   fileSizeBytes, uploadCaptions, uploadThumbnail}}` answers `{value:{video, uploadToken,
//!   uploadUrlsExpireAt, uploadInstructions:[{firstByte, lastByte, uploadUrl}]}}`. The first range
//!   is 0-4194303 (4 MiB). The ranges come from the instructions, never from arithmetic: the
//!   page's own sample answers `lastByte: 4194303` for a file of 1 055 736 bytes, so the last
//!   range may reach past the end of the file and is cut at the file size. Each part is a `PUT`
//!   with `Content-Type: application/octet-stream` and no token (the Assets page: the video call
//!   "shouldn't include an OAuth token"); its `ETag` header is the part id (the page's examples
//!   show it quoted and unquoted: surrounding quotes are stripped). `POST ...?action=
//!   finalizeUpload` with `{finalizeUploadRequest:{video, uploadToken, uploadedPartIds}}` (ids in
//!   instruction order) answers `200`. Then `GET /rest/videos/<urn>` until `status` is
//!   `AVAILABLE` (`WAITING_UPLOAD`, `PROCESSING`, `PROCESSING_FAILED` with
//!   `processingFailureReason`). Upload URLs expire (the page says 401 in one place and lists
//!   `400 EXPIRED_UPLOAD_URL` in its error table: both are read as `expired_upload_url`).
//! - the Images page says a token with only `w_member_social` cannot `GET` an image, and the
//!   Videos page is silent about it: a 403 on the video status poll is taken as "cannot be
//!   checked" and the post is created anyway (the Posts page: a post whose media still
//!   processes is `PUBLISH_REQUESTED` and publishes by itself, or ends `PUBLISH_FAILED`, which the
//!   read of the post shows).

use std::time::Duration;

use bytes::Bytes;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::errors::{Api, PLATFORM, api_error, part_error};
use super::identity::{encode_component, is_author, is_urn};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::media::{ChunkReader, LengthKind, MediaError, MediaSource};

/// The largest part this client will hold in memory. LinkedIn's parts are 4 MiB.
pub const MAX_PART_BYTES: u64 = 16 * 1024 * 1024;

/// How long a video is waited for after it was uploaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoWait {
    pub interval: Duration,
    /// The number of status requests before giving up.
    pub max_polls: u32,
}

impl Default for VideoWait {
    /// 60 requests, 5 seconds apart: five minutes, which a video needs.
    fn default() -> VideoWait {
        VideoWait {
            interval: Duration::from_secs(5),
            max_polls: 60,
        }
    }
}

/// What the wait for a video found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoReady {
    /// LinkedIn says `AVAILABLE`.
    Available,
    /// LinkedIn would not say (403): the post is created and its own state tells the rest.
    Unchecked,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageInit {
    value: ImageInitValue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageInitValue {
    upload_url: String,
    image: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VideoInit {
    value: VideoInitValue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VideoInitValue {
    video: String,
    upload_token: Option<String>,
    upload_instructions: Vec<Instruction>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Instruction {
    first_byte: u64,
    last_byte: u64,
    upload_url: String,
}

fn invalid_instructions() -> SdkError {
    SdkError::refused(
        PLATFORM,
        Phase::Upload,
        "upload_instructions_invalid",
        "the upload instructions do not cover the file",
    )
}

/// The length of every part, from the instructions: contiguous from byte 0, the last one cut at
/// the end of the file, none beyond it.
fn part_lengths(size: u64, instructions: &[Instruction]) -> Result<Vec<u64>, SdkError> {
    let mut lengths = Vec::with_capacity(instructions.len());
    let mut next_first = 0u64;
    for (index, instruction) in instructions.iter().enumerate() {
        if instruction.first_byte != next_first || instruction.last_byte < instruction.first_byte {
            return Err(invalid_instructions());
        }
        let after_last = instruction.last_byte.saturating_add(1);
        let end = after_last.min(size);
        let length = end - instruction.first_byte.min(end);
        if length == 0 || length > MAX_PART_BYTES {
            return Err(invalid_instructions());
        }
        lengths.push(length);
        next_first = after_last;
        if end == size {
            if index + 1 != instructions.len() {
                return Err(invalid_instructions());
            }
            return Ok(lengths);
        }
    }
    Err(invalid_instructions())
}

fn media_error(error: &MediaError) -> SdkError {
    SdkError::from_media(PLATFORM, Phase::Upload, error)
}

fn check_owner(owner: &str) -> Result<(), SdkError> {
    if is_author(owner) {
        return Ok(());
    }
    Err(SdkError::refused(
        PLATFORM,
        Phase::Upload,
        "invalid_owner",
        "the owner is not a member or page URN",
    ))
}

/// An ETag as a part id: the value without its surrounding quotes.
fn part_id(etag: &str) -> &str {
    etag.trim().trim_matches('"')
}

impl Api {
    /// Uploads one image for `owner` (a member or page URN) and returns its `urn:li:image:...`.
    /// The file is streamed with its known length; nothing is read whole.
    pub async fn upload_image(
        &self,
        owner: &str,
        source: &dyn MediaSource,
    ) -> Result<String, SdkError> {
        check_owner(owner)?;
        if source.size() == 0 {
            return Err(media_error(&MediaError::LengthMismatch {
                declared: 0,
                kind: LengthKind::Shorter { got: 0 },
            }));
        }
        let init_url = self.url("/rest/images?action=initializeUpload");
        let body = json!({ "initializeUploadRequest": { "owner": owner } });
        let answer = self
            .call(Phase::Upload, Method::POST, &init_url)
            .json(&body)
            .send(api_error)
            .await?;
        let init: ImageInit = answer.json()?;
        let value = init.value;
        if !is_urn(&value.image, "image") {
            return Err(answer.malformed("image_urn_invalid", "the image URN is not valid"));
        }
        let stream = source
            .open()
            .await
            .map_err(|error| media_error(&MediaError::Io(error)))?;
        let put = self
            .image_upload_call(&value.upload_url)?
            .stream(stream, source.size(), "application/octet-stream")
            .timeout(Duration::from_secs(300))
            .send(api_error)
            .await?;
        if !(200..300).contains(&put.status) {
            return Err(put.unexpected());
        }
        Ok(value.image)
    }

    /// Uploads one video for `owner` in the parts LinkedIn's instructions name, finalizes it and
    /// returns its `urn:li:video:...`. A part is held in memory one at a time. The video is not
    /// usable until [`Api::wait_available`] says so.
    pub async fn upload_video(
        &self,
        owner: &str,
        source: &dyn MediaSource,
    ) -> Result<String, SdkError> {
        check_owner(owner)?;
        let size = source.size();
        let init_url = self.url("/rest/videos?action=initializeUpload");
        let body = json!({
            "initializeUploadRequest": {
                "owner": owner,
                "fileSizeBytes": size,
                "uploadCaptions": false,
                "uploadThumbnail": false,
            }
        });
        let answer = self
            .call(Phase::Upload, Method::POST, &init_url)
            .json(&body)
            .send(api_error)
            .await?;
        let init: VideoInit = answer.json()?;
        let value = init.value;
        if !is_urn(&value.video, "video") {
            return Err(answer.malformed("video_urn_invalid", "the video URN is not valid"));
        }
        let lengths = part_lengths(size, &value.upload_instructions)?;
        let mut reader = ChunkReader::open(source)
            .await
            .map_err(|error| media_error(&error))?;
        let mut part_ids: Vec<String> = Vec::with_capacity(lengths.len());
        let last_index = lengths.len() - 1;
        for (index, length) in lengths.iter().enumerate() {
            let chunk = reader
                .read_chunk(*length as usize)
                .await
                .map_err(|error| media_error(&error))?;
            if index == last_index {
                // Before the last part leaves: the file ends where it said it would.
                reader
                    .finish_expecting_eof()
                    .await
                    .map_err(|error| media_error(&error))?;
            }
            let part = &value.upload_instructions[index];
            let id = self.upload_part(&part.upload_url, chunk).await?;
            part_ids.push(id);
        }
        let finalize_url = self.url("/rest/videos?action=finalizeUpload");
        let body = json!({
            "finalizeUploadRequest": {
                "video": value.video,
                "uploadToken": value.upload_token.unwrap_or_default(),
                "uploadedPartIds": part_ids,
            }
        });
        let finalized = self
            .call(Phase::Upload, Method::POST, &finalize_url)
            .json(&body)
            .send(api_error)
            .await?;
        if !(200..300).contains(&finalized.status) {
            return Err(finalized.unexpected());
        }
        Ok(value.video)
    }

    /// One part: `PUT` to its URL, and the ETag that names it.
    async fn upload_part(&self, url: &str, chunk: Bytes) -> Result<String, SdkError> {
        let put = self
            .upload_call(Phase::Upload, Method::PUT, url)
            .bytes(chunk, "application/octet-stream")
            .timeout(Duration::from_secs(120))
            .send(part_error)
            .await?;
        if !(200..300).contains(&put.status) {
            return Err(put.unexpected());
        }
        let etag = put.header("etag").map(part_id).unwrap_or("");
        if etag.is_empty() {
            return Err(put.malformed("etag_missing", "the part answer has no ETag"));
        }
        Ok(etag.to_string())
    }

    /// Waits until LinkedIn has processed `video`. `PROCESSING_FAILED` and running out of polls are
    /// refusals that carry the answered status (nothing is posted either way).
    pub async fn wait_available(
        &self,
        video: &str,
        wait: &VideoWait,
    ) -> Result<VideoReady, SdkError> {
        if !is_urn(video, "video") {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "video_urn_invalid",
                "the video URN is not valid",
            ));
        }
        let url = self.url(&format!("/rest/videos/{}", encode_component(video)));
        for poll in 0..wait.max_polls {
            if poll > 0 {
                tokio::time::sleep(wait.interval).await;
            }
            let answer = match self
                .call(Phase::Read, Method::GET, &url)
                .send(api_error)
                .await
            {
                Ok(answer) => answer,
                Err(error) if error.status == Some(403) => return Ok(VideoReady::Unchecked),
                Err(error) => return Err(error),
            };
            let value: Value = answer.json()?;
            match value.get("status").and_then(Value::as_str) {
                Some("AVAILABLE") => return Ok(VideoReady::Available),
                Some("PROCESSING_FAILED") => {
                    return Err(SdkError::refused(
                        PLATFORM,
                        Phase::Read,
                        "video_processing_failed",
                        "LinkedIn could not process the video",
                    )
                    .with_status(answer.status));
                }
                _ => {}
            }
        }
        // Still processing is not a refusal: nothing is wrong, the caller waits and asks again.
        Err(SdkError::new(
            PLATFORM,
            Phase::Read,
            ErrorClass::Retryable,
            "video_processing_timeout",
            "LinkedIn is still processing the video",
            &[],
        )
        .with_status(200))
    }
}
