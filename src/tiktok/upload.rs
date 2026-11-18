//! TikTok: media upload (`FILE_UPLOAD`).
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/content-posting-api-media-transfer-guide`.
//! Each chunk is at least 5 MB and at most 64 MB, except the final chunk, which may be larger
//! (up to 128 MB); `total_chunk_count` is `video_size / chunk_size` rounded down (the trailing
//! bytes join the last chunk), between 1 and 1000; a video under 5 MB is uploaded whole; at most
//! 4 GB; chunks are uploaded one after the other with `PUT <upload_url>` and the headers
//! `Content-Type` (`video/mp4`, `video/quicktime` or `video/webm`), `Content-Length` and
//! `Content-Range: bytes first-last/total`. Answers: `206` chunk accepted, more to come; `201`
//! all parts uploaded; `400` malformed headers or a size that does not match the body; `403` the
//! upload URL expired; `404` no upload task for the URL; `416` the range does not match the
//! progress; `5xx` "you should retry submitting this chunk". The `upload_url` (valid one hour,
//! from the init answer) is the same for every chunk. We read "MB" conservatively on both sides:
//! at least 5 MiB, at most 64 000 000 bytes, final at most 128 000 000.
//!
//! Safety rules of this module:
//! - a media stream is checked against its declared length **before the final chunk is sent**, so
//!   a file that is not the size it was stored with never completes an upload;
//! - the only repetition is of the very same chunk after a `5xx`, at most twice; every other
//!   failure ends the upload, and the caller never asks for a second `init`;
//! - every chunk request is a Commit-phase request, so a failure that does not prove "nothing was
//!   posted" is `OutcomeUnknown`, and the publish id (known since init) lets the caller read the
//!   status instead of guessing.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use reqwest::Method;

use crate::error::{ErrorClass, Phase, SdkError};
use crate::http::{ApiError, Http, untrusted_upload_url};
use crate::media::{ChunkReader, MediaSource};
use crate::secret::Secret;

use super::errors::PLATFORM;
use super::oauth::TikTokEndpoints;
use super::publish::{InitRequest, init_video};

pub const MIN_CHUNK: u64 = 5 * 1024 * 1024;
pub const MAX_CHUNK: u64 = 64_000_000;
pub const MAX_FINAL: u64 = 128_000_000;
pub const MAX_VIDEO: u64 = 4_000_000_000;
pub const MAX_CHUNKS: u64 = 1000;
pub const DEFAULT_CHUNK: u64 = 10 * 1024 * 1024;

/// A chunk is repeated at most this many times after a `5xx`.
pub const MAX_CHUNK_REPEATS: u32 = 2;

/// The whole-request timeout of one chunk.
pub const CHUNK_TIMEOUT: Duration = Duration::from_secs(300);

/// A video size no plan can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PlanError {
    #[error("the video size is zero or above 4 GB, or does not fit in 1000 chunks")]
    Size,
}

/// How a video is cut into chunks: `source_info` of the init call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkPlan {
    pub video_size: u64,
    pub chunk_size: u64,
    pub total_chunk_count: u64,
}

/// An inclusive byte range, as `Content-Range` writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub first: u64,
    pub last: u64,
}

impl ByteRange {
    /// The number of bytes in the range.
    pub fn byte_len(&self) -> u64 {
        self.last - self.first + 1
    }
}

impl ChunkPlan {
    /// The plan for a video of `size` bytes, with chunks of about `preferred` bytes (clamped to
    /// the documented limits).
    pub fn new(size: u64, preferred: u64) -> Result<ChunkPlan, PlanError> {
        if size == 0 || size > MAX_VIDEO {
            return Err(PlanError::Size);
        }
        let mut chunk = preferred.clamp(MIN_CHUNK, MAX_CHUNK);
        // The whole file as one chunk, also under 5 MB; never above 64 MB (a larger video must be
        // uploaded in several chunks).
        if size < 2 * chunk && size <= MAX_CHUNK {
            return Ok(ChunkPlan {
                video_size: size,
                chunk_size: size,
                total_chunk_count: 1,
            });
        }
        // `floor(size / chunk)` would give one chunk larger than 64 MB here; two chunks of half
        // the size each stay within the limits.
        if size / chunk < 2 {
            chunk = size / 2;
        }
        let count = size / chunk;
        let plan = ChunkPlan {
            video_size: size,
            chunk_size: chunk,
            total_chunk_count: count,
        };
        let last = plan.range(count - 1);
        if count > MAX_CHUNKS || last.byte_len() > MAX_FINAL {
            return Err(PlanError::Size);
        }
        Ok(plan)
    }

    /// The bytes of chunk `index` (0-based); the last chunk takes the remainder.
    pub fn range(&self, index: u64) -> ByteRange {
        let first = index * self.chunk_size;
        let last = if index + 1 == self.total_chunk_count {
            self.video_size - 1
        } else {
            first + self.chunk_size - 1
        };
        ByteRange { first, last }
    }
}

/// How TikTok's answer to a chunk request is read. The upload host does not use the API error
/// body, so the code is the status.
fn chunk_error(status: u16, _body: &[u8]) -> ApiError {
    let code = match status {
        400 => "chunk_rejected",
        403 => "upload_url_expired",
        404 => "upload_task_missing",
        416 => "range_mismatch",
        _ => "",
    };
    ApiError {
        code: if code.is_empty() {
            format!("http_{status}")
        } else {
            code.to_string()
        },
        message: String::new(),
        hint: crate::error::Hint::None,
    }
}

/// An error from a request that sent chunk bytes: whatever it was, TikTok may hold an upload in an
/// unknown state, so only "not one byte left the machine" stays a retryable failure.
///
/// `earlier_attempt` is true when this is a repeat of a chunk whose earlier attempt got an answer
/// (a `5xx` after the bytes were sent): that attempt may have been stored, so even a repeat that
/// cannot connect says nothing about the post, and the error is unknown with `connect_failed`
/// cleared (the caller must never read it as "nothing was sent").
fn after_bytes(mut error: SdkError, earlier_attempt: bool) -> SdkError {
    if earlier_attempt || !error.connect_failed {
        error.class = ErrorClass::OutcomeUnknown;
        error.connect_failed = false;
    }
    error
}

async fn send_chunk(
    http: &Http,
    upload_url: &Secret<String>,
    body: Bytes,
    range: ByteRange,
    total: u64,
    mime: &str,
    last: bool,
) -> Result<(), SdkError> {
    let content_range = format!("bytes {}-{}/{}", range.first, range.last, total);
    let mut repeats = 0u32;
    loop {
        let result = http
            .request(PLATFORM, Phase::Commit, Method::PUT, upload_url.expose())
            .secret(upload_url.expose())
            .header("content-range", &content_range)
            .timeout(CHUNK_TIMEOUT)
            .bytes(body.clone(), mime)
            .send(chunk_error)
            .await;
        match result {
            Ok(answer) => {
                let expected = if last { 201 } else { 206 };
                return if answer.status == expected {
                    Ok(())
                } else {
                    Err(after_bytes(answer.unexpected(), repeats > 0))
                };
            }
            Err(error)
                if matches!(error.status, Some(500..=599)) && repeats < MAX_CHUNK_REPEATS =>
            {
                repeats += 1;
                let pause = http
                    .config()
                    .retry
                    .base_delay
                    .saturating_mul(1u32 << (repeats - 1));
                tracing::debug!(repeats, "repeating the same chunk after a server error");
                tokio::time::sleep(pause).await;
            }
            Err(error) => return Err(after_bytes(error, repeats > 0)),
        }
    }
}

/// True for an address the video may be sent to: https, or http on a loopback address (a local
/// test host), and no user or password. Where the address came from is checked by `init`, which
/// knows the endpoints; this is the check that holds for any caller of [`upload_chunks`].
fn upload_target_is_acceptable(address: &str) -> bool {
    let Ok(url) = url::Url::parse(address) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.scheme() {
        "https" => url.host().is_some(),
        "http" => match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
            None => false,
        },
        _ => false,
    }
}

/// Uploads `source` to `upload_url` in the chunks of `plan`, one after the other, holding one chunk
/// in memory at a time. Returns when TikTok answered `201` to the final chunk.
///
/// A stream that does not match its declared size fails before the final chunk is sent, as a
/// failure of the `Upload` phase: no complete video reached TikTok, so no post can exist.
pub async fn upload_chunks(
    http: &Http,
    upload_url: &Secret<String>,
    source: &dyn MediaSource,
    plan: &ChunkPlan,
    mime: &str,
) -> Result<(), SdkError> {
    if !upload_target_is_acceptable(upload_url.expose()) {
        return Err(untrusted_upload_url(PLATFORM, Phase::Upload));
    }
    if plan.video_size != source.size() || plan.total_chunk_count == 0 {
        return Err(SdkError::refused(
            PLATFORM,
            Phase::Upload,
            "media_length_mismatch",
            "the media is not the size the upload was planned for",
        ));
    }
    let mut reader = ChunkReader::open(source)
        .await
        .map_err(|e| SdkError::from_media(PLATFORM, Phase::Upload, &e))?;
    for index in 0..plan.total_chunk_count {
        let range = plan.range(index);
        let last = index + 1 == plan.total_chunk_count;
        let body = reader
            .read_chunk(range.byte_len() as usize)
            .await
            .map_err(|e| SdkError::from_media(PLATFORM, Phase::Upload, &e))?;
        if last {
            // The check that matters: a stream with more bytes than declared is found here,
            // before the request that would complete the upload.
            reader
                .finish_expecting_eof()
                .await
                .map_err(|e| SdkError::from_media(PLATFORM, Phase::Upload, &e))?;
        }
        send_chunk(http, upload_url, body, range, plan.video_size, mime, last).await?;
    }
    Ok(())
}

/// The upload task TikTok created for a video: what a caller must keep to ask about the post, or
/// to know that bytes may have been sent, after a crash. The upload address is a secret: `Debug`
/// hides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadTask {
    /// The record of the post at TikTok; status reads use it.
    pub publish_id: String,
    pub upload_url: Secret<String>,
    pub video_size: u64,
}

/// The sink could not keep the task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkError {
    /// A short fixed code; never text from a person or a platform.
    pub code: String,
}

impl SinkError {
    pub fn new(code: &str) -> SinkError {
        SinkError {
            code: code.to_string(),
        }
    }
}

/// Where the caller keeps the task. [`UploadTaskSink::task_started`] is awaited after `init` and
/// before the first byte is sent; an error from it ends the upload with no byte sent. It mirrors
/// YouTube's `UploadSessionSink`: without it a crash between `init` and the last chunk loses the
/// `publish_id`, and the post can no longer be looked up.
#[async_trait]
pub trait UploadTaskSink: Send + Sync {
    async fn task_started(&self, task: &UploadTask) -> Result<(), SinkError>;
}

/// An upload that did not finish. `publish_id` is known from the moment `init` answered, so a
/// failure of the sink or of any chunk carries it: the caller reads the status with it instead of
/// guessing. It is `None` only when `init` itself failed and no task exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadFailure {
    pub error: SdkError,
    pub publish_id: Option<String>,
}

impl fmt::Display for UploadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for UploadFailure {}

/// Posts a video in one call: `init`, then the sink, then the chunks. Returns the `publish_id`
/// once TikTok has answered `201` to the final chunk; the post is processed afterwards, so read
/// its status with [`super::status::publish_status`].
///
/// The sink is awaited before the first byte. When it fails nothing was sent, and the failure
/// still carries the `publish_id` of the empty task.
pub async fn upload_video(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
    request: &InitRequest<'_>,
    source: &dyn MediaSource,
    mime: &str,
    sink: &dyn UploadTaskSink,
) -> Result<String, UploadFailure> {
    let init = init_video(http, endpoints, access, request)
        .await
        .map_err(|error| UploadFailure {
            error,
            publish_id: None,
        })?;
    let task = UploadTask {
        publish_id: init.publish_id.clone(),
        upload_url: init.upload_url.clone(),
        video_size: request.plan.video_size,
    };
    let known = Some(init.publish_id.clone());
    if sink.task_started(&task).await.is_err() {
        return Err(UploadFailure {
            error: SdkError::new(
                PLATFORM,
                Phase::Upload,
                ErrorClass::Retryable,
                "task_not_saved",
                "the upload task could not be kept, so no byte was sent",
                &[],
            ),
            publish_id: known,
        });
    }
    upload_chunks(http, &init.upload_url, source, &request.plan, mime)
        .await
        .map_err(|error| UploadFailure {
            error,
            publish_id: known.clone(),
        })?;
    Ok(init.publish_id)
}
