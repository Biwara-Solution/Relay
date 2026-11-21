//! X: uploading media (the v2 chunked flow).
//!
//! (`x-api/media/quickstart/media-upload-chunked` and `x-api/media/introduction`, read 21 Nov 2026.)
//! The old `command=INIT/APPEND/FINALIZE` protocol is not used.
//!
//! 1. `POST /2/media/upload/initialize` with `{"media_type":"image/jpeg","total_bytes":N,
//!    "media_category":"tweet_image"}` answers `{"data":{"id","media_key","expires_after_secs":86400}}`.
//! 2. `POST /2/media/upload/{id}/append`, `multipart/form-data` with `segment_index` (from 0) and
//!    `media` (the bytes): one segment is at most 5 MB (the guide uses 4 MB, the server takes 8 MB).
//! 3. `POST /2/media/upload/{id}/finalize` answers `{"data":{"id","processing_info":{"state",
//!    "check_after_secs"}}}` when the file needs processing (a video or a GIF).
//! 4. `GET /2/media/upload?command=STATUS&media_id={id}` until `processing_info.state` is
//!    `succeeded` (or `failed`).
//!
//! The scope is `media.write`. Limits follow the **posting member's** status, not the app's plan: an
//! image 5 MB, a GIF 15 MB, a video 8 GB (16 GB for Premium or verified accounts). Uploading does not
//! guarantee that the media can be attached to a post. The bytes are held in memory by the caller.

use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};

use super::rules::*;
use super::{PLATFORM, PublishWait, X, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::secret::Secret;

/// What the media is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCategory {
    Image,
    Gif,
    Video,
}

impl MediaCategory {
    fn as_str(self) -> &'static str {
        match self {
            MediaCategory::Image => "tweet_image",
            MediaCategory::Gif => "tweet_gif",
            MediaCategory::Video => "tweet_video",
        }
    }
}

/// An uploaded media: the id to attach to a post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaId(pub String);

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Upload, code, message)
}

/// Checks a file before any request.
pub fn check_media(category: MediaCategory, mime: &str, size: u64) -> Result<(), SdkError> {
    if size == 0 {
        return Err(refuse("media_empty", "the file is empty"));
    }
    let mime = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let (allowed, limit): (&[&str], u64) = match category {
        MediaCategory::Image => (
            &["image/jpeg", "image/png", "image/gif", "image/webp"],
            IMAGE_MAX_BYTES,
        ),
        MediaCategory::Gif => (&["image/gif"], GIF_MAX_BYTES),
        MediaCategory::Video => (&["video/mp4", "video/quicktime"], VIDEO_MAX_BYTES),
    };
    if !allowed.contains(&mime.as_str()) {
        return Err(refuse(
            "media_type_unsupported",
            "X does not accept this type for this use",
        ));
    }
    if size > limit {
        return Err(refuse(
            "media_too_big",
            "the file is over the size limit of its type",
        ));
    }
    Ok(())
}

fn multipart(fields: &[(&str, &str)], file_name: &str, bytes: &[u8]) -> (Vec<u8>, String) {
    let boundary = crate::meta::multipart_boundary(bytes);
    let mut body = Vec::with_capacity(bytes.len() + 512);
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"media\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (body, boundary)
}

impl X {
    /// Uploads `bytes` in chunks and waits until X has processed them. The call sequence is made once
    /// per chunk; a failed chunk ends the upload with the error (nothing is posted by an upload).
    pub async fn upload_media(
        &self,
        access: &Secret<String>,
        category: MediaCategory,
        mime: &str,
        bytes: &[u8],
        wait: &PublishWait,
    ) -> Result<MediaId, SdkError> {
        check_media(category, mime, bytes.len() as u64)?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Upload,
                Method::POST,
                &self.url("/2/media/upload/initialize"),
            )
            .bearer(access)
            .json(&json!({
                "media_type": mime,
                "total_bytes": bytes.len(),
                "media_category": category.as_str(),
            }))
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(id) = value
            .get("data")
            .and_then(|d| d.get("id"))
            .and_then(Value::as_str)
            .filter(|id| {
                !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        else {
            return Err(answer.malformed("media_id_missing", "the answer has no media id"));
        };
        let id = id.to_string();
        for (index, chunk) in bytes.chunks(UPLOAD_CHUNK_BYTES).enumerate() {
            let (body, boundary) =
                multipart(&[("segment_index", &index.to_string())], "chunk", chunk);
            self.http
                .request(
                    PLATFORM,
                    Phase::Upload,
                    Method::POST,
                    &self.url(&format!("/2/media/upload/{id}/append")),
                )
                .bearer(access)
                // A chunk of 4 MiB on a slow uplink takes longer than the default timeout.
                .timeout(Duration::from_secs(180))
                .bytes(
                    body.into(),
                    &format!("multipart/form-data; boundary={boundary}"),
                )
                .send(errors::read_error)
                .await?;
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Upload,
                Method::POST,
                &self.url(&format!("/2/media/upload/{id}/finalize")),
            )
            .bearer(access)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let mut info = value
            .get("data")
            .and_then(|d| d.get("processing_info"))
            .cloned();
        let polls = wait.max_polls.max(1);
        let mut poll = 0;
        while let Some(current) = info.clone() {
            match current.get("state").and_then(Value::as_str).unwrap_or("") {
                "succeeded" => break,
                "failed" => {
                    let detail = current
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("X could not process the media");
                    return Err(refuse("media_processing_failed", detail));
                }
                _ => {}
            }
            poll += 1;
            if poll > polls {
                return Err(SdkError::new(
                    PLATFORM,
                    Phase::Upload,
                    ErrorClass::Retryable,
                    "media_not_ready",
                    "the media was still being processed when the wait ended",
                    &[],
                ));
            }
            // The server says when to look again; never wait longer than the caller's interval.
            let asked = current
                .get("check_after_secs")
                .and_then(Value::as_u64)
                .map(Duration::from_secs)
                .unwrap_or(wait.interval);
            tokio::time::sleep(asked.min(wait.interval).max(Duration::from_millis(1))).await;
            let answer = self
                .http
                .request(
                    PLATFORM,
                    Phase::Upload,
                    Method::GET,
                    &self.url("/2/media/upload"),
                )
                .bearer(access)
                .query(&[("command", "STATUS"), ("media_id", id.as_str())])
                .send(errors::read_error)
                .await?;
            let value: Value = answer.json()?;
            info = value
                .get("data")
                .and_then(|d| d.get("processing_info"))
                .cloned();
        }
        Ok(MediaId(id))
    }
}
