//! YouTube: the resumable video upload.
//!
//! Sources (read 15 Nov 2026):
//! - <https://developers.google.com/youtube/v3/guides/using_resumable_upload_protocol> (R)
//! - <https://developers.google.com/youtube/v3/docs/videos/insert> (I)
//!
//! Y5 (R, I): `POST .../upload/youtube/v3/videos?uploadType=resumable&part=snippet,status` with
//! `Authorization`, `Content-Type: application/json; charset=UTF-8`, `X-Upload-Content-Length`,
//! `X-Upload-Content-Type` and a JSON `video` resource. The answer is `200` with the session URI
//! in `Location`. The URI is a secret: it goes to the [`UploadSessionSink`] before the first
//! byte, and is never logged or put in an error.
//!
//! Y6 (R): chunks are `PUT` to the session URI with `Content-Length` = chunk size and
//! `Content-Range: bytes FIRST-LAST/TOTAL`. Every chunk but the last is the same size and a
//! multiple of 256 KiB (8 MiB here). An intermediate chunk answers `308` with
//! `Range: bytes=0-N`, N being the last byte stored (it may be lower than what was sent); no
//! `Range` means nothing is stored. The last chunk answers `201 Created` (the plan said
//! `200`/`201`; the page names `201`, both are accepted) with the video resource. Chunks must be
//! contiguous: overlapping or skipping bytes drops the content.
//!
//! Y7 (R): after a lost connection or a `500`, `502`, `503` or `504` the state is asked with an
//! empty `PUT` (`Content-Length: 0`, `Content-Range: bytes */TOTAL`): `308` with `Range` says
//! where to continue, the original completion answer says it is done. "Do not assume the server
//! received all or none of the bytes." The SDK resumes at most [`MAX_RESUMES`] times in a row,
//! then ends the call as `OutcomeUnknown`. Every other `4xx`/`5xx` is permanent.
//!
//! Y8 (R): `404` means the session expired and R says to start over. The SDK never does: the
//! first session may have completed, so it ends `OutcomeUnknown` `session_expired` and a person
//! decides. This is a deliberate deviation from the page.

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::rules::Privacy;
use super::{PLATFORM, YouTube, errors, join};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::http::{Answer, is_trusted_upload_url, untrusted_upload_url};
use crate::media::{ChunkReader, MediaError, MediaSource};
use crate::secret::Secret;

/// A chunk is a multiple of this (R: 256 KB).
pub const CHUNK_ALIGN: u64 = 256 * 1024;
/// The chunk size in use: 8 MiB.
pub const DEFAULT_CHUNK: u64 = 8 * 1024 * 1024;
/// How many failed resumes in a row end the call.
pub const MAX_RESUMES: u32 = 3;

/// The longest one chunk may take.
const CHUNK_TIMEOUT: Duration = Duration::from_secs(300);
/// Bytes skipped per read when the source is re-read to a resume point.
const SKIP_STEP: u64 = 1024 * 1024;

/// What the video says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRequest {
    pub title: String,
    pub description: String,
    /// Always sent: an omitted value makes the video public (I).
    pub privacy: Privacy,
    /// Sent as `status.selfDeclaredMadeForKids`.
    pub made_for_kids: bool,
    /// Sent as `snippet.tags`, in this order, when there are any (an empty list is not sent).
    pub tags: Vec<String>,
    /// The media type of the file (`X-Upload-Content-Type`).
    pub mime: String,
}

/// A started resumable upload. The address is a secret: `Debug` hides it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSession {
    pub url: Secret<String>,
    /// The size of the file in bytes.
    pub size: u64,
    pub mime: String,
    pub started_at: DateTime<Utc>,
}

/// The sink could not keep the session.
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

/// Where the caller keeps the session address. [`UploadSessionSink::session_started`] is awaited
/// before the first byte is sent; an error from it ends the upload with nothing created.
#[async_trait]
pub trait UploadSessionSink: Send + Sync {
    async fn session_started(&self, session: &UploadSession) -> Result<(), SinkError>;
}

/// How an upload call ended without an error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadOutcome {
    /// YouTube answered with the video.
    Done { video_id: String },
    /// YouTube reports every byte stored but has not answered with a video: ask the session
    /// again later with [`YouTube::query_upload`].
    Stored { session: UploadSession },
}

/// What YouTube says about a session.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UploadProgress {
    /// The bytes before `received` are stored.
    Incomplete { received: u64 },
    /// The upload is finished and this is the video.
    Complete { video_id: String },
    /// The session no longer exists (`404`).
    Expired,
}

/// What one chunk request came to.
enum Sent {
    Done(String),
    Stored(u64),
}

#[derive(Deserialize)]
struct Created {
    id: Option<String>,
}

fn video_id(answer: &Answer) -> Result<String, SdkError> {
    let created: Created = answer.json()?;
    created
        .id
        .filter(|id| !id.is_empty())
        .ok_or_else(|| answer.malformed("video_id_missing", "the answer has no video id"))
}

/// The next byte YouTube needs, from `Range: bytes=0-N` (N + 1); no header means 0.
fn received(answer: &Answer) -> Result<u64, SdkError> {
    let bad = || answer.malformed("range_malformed", "the Range header is not understood");
    let Some(value) = answer.header("range") else {
        return Ok(0);
    };
    let rest = value.trim().strip_prefix("bytes=").ok_or_else(bad)?;
    let (first, last) = rest.split_once('-').ok_or_else(bad)?;
    if first.trim() != "0" {
        return Err(bad());
    }
    let last: u64 = last.trim().parse().map_err(|_| bad())?;
    Ok(last.saturating_add(1))
}

/// The session is gone (Y8): the video may or may not exist, and nothing is started again.
fn session_expired() -> SdkError {
    SdkError::new(
        PLATFORM,
        Phase::Commit,
        ErrorClass::OutcomeUnknown,
        "session_expired",
        "the upload session no longer exists; the video may or may not have been created",
        &[],
    )
    .with_status(404)
}

/// A failed chunk request, read for what it proves about the session.
fn chunk_error(error: SdkError) -> SdkError {
    match error.status {
        Some(404) => session_expired(),
        // The access token ran out while a long upload was going on. The member is not
        // disconnected: nothing here flags the account, and the saved session is read later.
        Some(401) => SdkError::new(
            PLATFORM,
            Phase::Commit,
            ErrorClass::OutcomeUnknown,
            "access_token_expired",
            "the access token ran out during the upload",
            &[],
        )
        .with_status(401),
        _ => error,
    }
}

/// An error that left the video's existence open.
fn as_unknown(error: SdkError) -> SdkError {
    if error.class == ErrorClass::OutcomeUnknown {
        return error;
    }
    SdkError {
        phase: Phase::Commit,
        class: ErrorClass::OutcomeUnknown,
        connect_failed: false,
        ..error
    }
}

/// True for a failure Y7 resumes: a lost connection, or `500`, `502`, `503`, `504`.
fn resumable(error: &SdkError) -> bool {
    if error.connect_failed {
        return true;
    }
    error.class == ErrorClass::OutcomeUnknown
        && matches!(error.status, None | Some(500 | 502 | 503 | 504))
}

/// A media problem. After a chunk request whose outcome was open, even a local problem leaves
/// the outcome open.
fn media_failure(error: &MediaError, ambiguous: bool) -> SdkError {
    if !ambiguous {
        return SdkError::from_media(PLATFORM, Phase::Upload, error);
    }
    let code = match error {
        MediaError::LengthMismatch { .. } => "media_length_mismatch",
        MediaError::Io(_) => "media_unreadable",
    };
    SdkError::new(
        PLATFORM,
        Phase::Commit,
        ErrorClass::OutcomeUnknown,
        code,
        "the media could not be read after an upload request with an open outcome",
        &[],
    )
}

/// The source read again from the start, up to `offset`.
async fn reader_at(media: &dyn MediaSource, offset: u64) -> Result<ChunkReader, MediaError> {
    let mut reader = ChunkReader::open(media).await?;
    let mut left = offset;
    while left > 0 {
        let step = left.min(SKIP_STEP);
        reader.read_chunk(step as usize).await?;
        left -= step;
    }
    Ok(reader)
}

/// Where a transfer begins: at the first byte of a new session, or at the byte YouTube holds up to
/// when a saved session is resumed (then bytes of this upload are already at YouTube, so a failure
/// leaves the outcome open from the first chunk on).
#[derive(Clone, Copy)]
struct Start {
    offset: u64,
    resumed: bool,
}

impl Start {
    fn fresh() -> Start {
        Start {
            offset: 0,
            resumed: false,
        }
    }

    fn resumed(offset: u64) -> Start {
        Start {
            offset,
            resumed: true,
        }
    }
}

/// The bytes still to send, read once and kept only for the chunk in flight.
struct Transfer<'a> {
    media: &'a dyn MediaSource,
    reader: ChunkReader,
    /// The latest chunk read from the source and where it starts. Its end is the reader's
    /// position.
    held: Option<(u64, Bytes)>,
    /// True once the stream was checked to end exactly at the declared size.
    eof_checked: bool,
    /// True once a chunk request ended without a clear answer.
    ambiguous: bool,
}

impl Transfer<'_> {
    /// The bytes `offset..offset + len`. A resume point inside the held chunk is served from it;
    /// one before it makes the source be read again. The last chunk is read only after the
    /// stream is proven to end at the declared size.
    async fn take(&mut self, offset: u64, len: u64, total: u64) -> Result<Bytes, MediaError> {
        let position = self.reader.consumed();
        let mut tail = Bytes::new();
        if let Some((start, data)) = &self.held {
            let end = *start + data.len() as u64;
            if *start <= offset && offset <= end && end == position {
                tail = data.slice((offset - *start) as usize..);
            }
        }
        if offset + tail.len() as u64 != position {
            self.reader = reader_at(self.media, offset).await?;
            self.held = None;
            self.eof_checked = false;
            tail = Bytes::new();
        }
        let wanted = len as usize;
        let data = if tail.len() >= wanted {
            tail.slice(..wanted)
        } else {
            let more = self.reader.read_chunk(wanted - tail.len()).await?;
            let data = if tail.is_empty() {
                more
            } else {
                let mut joined = BytesMut::with_capacity(wanted);
                joined.extend_from_slice(&tail);
                joined.extend_from_slice(&more);
                joined.freeze()
            };
            self.held = Some((offset, data.clone()));
            data
        };
        if offset + len == total && !self.eof_checked {
            self.reader.finish_expecting_eof().await?;
            self.eof_checked = true;
        }
        Ok(data)
    }
}

impl YouTube {
    /// Uploads a video in chunks of `chunk` bytes (a multiple of 256 KiB; use
    /// [`DEFAULT_CHUNK`]).
    ///
    /// The session address goes to `sink` before the first byte; an error from the sink ends the
    /// call with nothing created. A failure before the first chunk is `Upload` phase (nothing
    /// exists); from the first chunk on the call is in the `Commit` phase. A lost connection or
    /// a `500`, `502`, `503`, `504` is resumed after asking the session (Y7), at most
    /// [`MAX_RESUMES`] times in a row; then the call ends `OutcomeUnknown`. A `404` on the
    /// session is `OutcomeUnknown` `session_expired` and no new session is started (Y8).
    pub async fn upload_video(
        &self,
        access: &Secret<String>,
        request: &UploadRequest,
        media: &dyn MediaSource,
        sink: &dyn UploadSessionSink,
        chunk: u64,
    ) -> Result<UploadOutcome, SdkError> {
        if chunk == 0 || !chunk.is_multiple_of(CHUNK_ALIGN) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "bad_chunk_size",
                "a chunk must be a multiple of 256 KiB",
            ));
        }
        let size = media.size();
        if size == 0 {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "empty_media",
                "the video has no bytes",
            ));
        }
        let reader = ChunkReader::open(media)
            .await
            .map_err(|error| SdkError::from_media(PLATFORM, Phase::Upload, &error))?;
        let session = self.begin(access, request, size).await?;
        if sink.session_started(&session).await.is_err() {
            return Err(SdkError::new(
                PLATFORM,
                Phase::Upload,
                ErrorClass::Retryable,
                "session_not_saved",
                "the upload address could not be kept, so nothing was sent",
                &[],
            ));
        }
        self.send_chunks(access, &session, media, reader, chunk, Start::fresh())
            .await
    }

    /// Continues an upload from a saved session after a crash or a restart: asks YouTube how many
    /// bytes it holds (Y7), then sends the rest of `media` from there. `media` must be the same
    /// file the session was started for. A finished upload answers `Done`; a session that no
    /// longer exists is `OutcomeUnknown` `session_expired` and no new session is started (Y8).
    pub async fn resume_upload(
        &self,
        access: &Secret<String>,
        session: &UploadSession,
        media: &dyn MediaSource,
        chunk: u64,
    ) -> Result<UploadOutcome, SdkError> {
        if chunk == 0 || !chunk.is_multiple_of(CHUNK_ALIGN) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "bad_chunk_size",
                "a chunk must be a multiple of 256 KiB",
            ));
        }
        if media.size() != session.size {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "media_length_mismatch",
                "the media is not the size the upload session was started for",
            ));
        }
        match self.query_upload(access, session).await? {
            UploadProgress::Complete { video_id } => Ok(UploadOutcome::Done { video_id }),
            UploadProgress::Expired => Err(SdkError::new(
                PLATFORM,
                Phase::Commit,
                ErrorClass::OutcomeUnknown,
                "session_expired",
                "the upload session no longer exists",
                &[],
            )),
            UploadProgress::Incomplete { received } if received >= session.size => {
                Ok(UploadOutcome::Stored {
                    session: session.clone(),
                })
            }
            UploadProgress::Incomplete { received } => {
                // Bytes of this upload are already at YouTube: whatever goes wrong now leaves the
                // outcome open, so the transfer starts in the "ambiguous" state.
                let reader = ChunkReader::open(media)
                    .await
                    .map_err(|error| SdkError::from_media(PLATFORM, Phase::Commit, &error))?;
                self.send_chunks(
                    access,
                    session,
                    media,
                    reader,
                    chunk,
                    Start::resumed(received),
                )
                .await
            }
        }
    }

    /// Starts a resumable session (Y5). Nothing exists on YouTube yet, so the `Upload` phase
    /// applies and the request may be repeated.
    async fn begin(
        &self,
        access: &Secret<String>,
        request: &UploadRequest,
        size: u64,
    ) -> Result<UploadSession, SdkError> {
        let url = join(&self.endpoints.upload_base, "/upload/youtube/v3/videos");
        let mut snippet = serde_json::json!({
            "title": request.title,
            "description": request.description,
        });
        if !request.tags.is_empty() {
            snippet["tags"] = serde_json::json!(request.tags);
        }
        let resource = serde_json::json!({
            "snippet": snippet,
            "status": {
                "privacyStatus": request.privacy.as_str(),
                "selfDeclaredMadeForKids": request.made_for_kids,
            },
        });
        let body = serde_json::to_vec(&resource).map_err(|_| {
            SdkError::refused(
                PLATFORM,
                Phase::Upload,
                "bad_body",
                "the video resource could not be built",
            )
        })?;
        let answer = self
            .http
            .request(PLATFORM, Phase::Upload, Method::POST, &url)
            .query(&[("uploadType", "resumable"), ("part", "snippet,status")])
            .bearer(access)
            .header("x-upload-content-length", &size.to_string())
            .header("x-upload-content-type", &request.mime)
            .bytes(Bytes::from(body), "application/json; charset=UTF-8")
            .send(errors::read_error)
            .await?;
        if !(200..300).contains(&answer.status) {
            return Err(answer.unexpected());
        }
        let location = answer
            .header("location")
            .filter(|value| reqwest::Url::parse(value).is_ok())
            .map(str::to_string)
            .ok_or_else(|| {
                answer.malformed("session_uri_missing", "the answer has no upload address")
            })?;
        // The session address receives the access token on every chunk: it must be on Google's
        // own hosts (or, in a test, on the configured origin).
        if !is_trusted_upload_url(&location, &self.endpoints.upload_base) {
            return Err(untrusted_upload_url(PLATFORM, Phase::Upload));
        }
        Ok(UploadSession {
            url: Secret::new(location),
            size,
            mime: request.mime.clone(),
            started_at: self.clock.now(),
        })
    }

    /// Waits before a resume: the client's retry pause, doubling.
    async fn pause(&self, attempt: u32) {
        let base = self.http.config().retry.base_delay;
        let factor = 1u32 << attempt.saturating_sub(1).min(10);
        tokio::time::sleep(base.saturating_mul(factor)).await;
    }

    async fn send_chunks(
        &self,
        access: &Secret<String>,
        session: &UploadSession,
        media: &dyn MediaSource,
        reader: ChunkReader,
        chunk: u64,
        start: Start,
    ) -> Result<UploadOutcome, SdkError> {
        let total = session.size;
        let mut transfer = Transfer {
            media,
            reader,
            held: None,
            eof_checked: false,
            ambiguous: start.resumed,
        };
        let mut offset = start.offset;
        let mut failed_resumes = 0u32;
        loop {
            let len = chunk.min(total - offset);
            let data = transfer
                .take(offset, len, total)
                .await
                .map_err(|error| media_failure(&error, transfer.ambiguous))?;
            match self
                .put_chunk(access, session, offset, offset + len - 1, data)
                .await
            {
                Ok(Sent::Done(video_id)) => return Ok(UploadOutcome::Done { video_id }),
                Ok(Sent::Stored(next)) => {
                    if next >= total {
                        return Ok(UploadOutcome::Stored {
                            session: session.clone(),
                        });
                    }
                    if next > offset {
                        failed_resumes = 0;
                    } else {
                        // The server did not move forward: that counts like a failed resume.
                        if failed_resumes >= MAX_RESUMES {
                            return Err(SdkError::new(
                                PLATFORM,
                                Phase::Commit,
                                ErrorClass::OutcomeUnknown,
                                "upload_stalled",
                                "the upload made no progress",
                                &[],
                            ));
                        }
                        failed_resumes += 1;
                        self.pause(failed_resumes).await;
                    }
                    offset = next;
                }
                Err(error) => {
                    let error = chunk_error(error);
                    if !resumable(&error) {
                        return Err(error);
                    }
                    transfer.ambiguous = true;
                    if failed_resumes >= MAX_RESUMES {
                        return Err(as_unknown(error));
                    }
                    failed_resumes += 1;
                    self.pause(failed_resumes).await;
                    match self.query_upload(access, session).await {
                        Ok(UploadProgress::Incomplete { received: next }) => {
                            if next >= total {
                                return Ok(UploadOutcome::Stored {
                                    session: session.clone(),
                                });
                            }
                            offset = next;
                        }
                        Ok(UploadProgress::Complete { video_id }) => {
                            return Ok(UploadOutcome::Done { video_id });
                        }
                        Ok(UploadProgress::Expired) => return Err(session_expired()),
                        // The session cannot be asked: whether the video exists is open.
                        Err(query_error) => return Err(as_unknown(query_error)),
                    }
                }
            }
        }
    }

    /// One chunk (Commit phase: the video may exist once the last one is accepted).
    async fn put_chunk(
        &self,
        access: &Secret<String>,
        session: &UploadSession,
        first: u64,
        last: u64,
        data: Bytes,
    ) -> Result<Sent, SdkError> {
        let answer = self
            .http
            .request(PLATFORM, Phase::Commit, Method::PUT, session.url.expose())
            .bearer(access)
            .secret(session.url.expose())
            .header(
                "content-range",
                &format!("bytes {first}-{last}/{}", session.size),
            )
            .bytes(data, &session.mime)
            .timeout(CHUNK_TIMEOUT)
            .send(errors::read_error)
            .await?;
        match answer.status {
            308 => Ok(Sent::Stored(received(&answer)?)),
            200 | 201 => Ok(Sent::Done(video_id(&answer)?)),
            _ => Err(answer.unexpected()),
        }
    }

    /// Asks YouTube where a session stands (Y7). Sends no video bytes: an empty `PUT` with
    /// `Content-Range: bytes */TOTAL`. A finished upload answers with its completion answer.
    pub async fn query_upload(
        &self,
        access: &Secret<String>,
        session: &UploadSession,
    ) -> Result<UploadProgress, SdkError> {
        // The saved address comes from storage: it is checked again before the token goes to it.
        if !is_trusted_upload_url(session.url.expose(), &self.endpoints.upload_base) {
            return Err(untrusted_upload_url(PLATFORM, Phase::Read));
        }
        let result = self
            .http
            .request(PLATFORM, Phase::Read, Method::PUT, session.url.expose())
            .bearer(access)
            .secret(session.url.expose())
            .header("content-range", &format!("bytes */{}", session.size))
            .header("content-length", "0")
            .bytes(Bytes::new(), "application/octet-stream")
            .send(errors::read_error)
            .await;
        match result {
            Ok(answer) => match answer.status {
                308 => Ok(UploadProgress::Incomplete {
                    received: received(&answer)?,
                }),
                200 | 201 => Ok(UploadProgress::Complete {
                    video_id: video_id(&answer)?,
                }),
                _ => Err(answer.unexpected()),
            },
            Err(error) if error.status == Some(404) => Ok(UploadProgress::Expired),
            Err(error) => Err(error),
        }
    }
}
