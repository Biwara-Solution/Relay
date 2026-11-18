//! Bluesky: video upload.
//!
//! The documented flow (<https://bsky.network/docs/about-bluesky-content/video/>, read 15 Nov
//! 2026; the same steps are in <https://atproto.com/guides/video-handling>):
//!
//! 1. `com.atproto.server.getServiceAuth` on the member's PDS with `aud` the PDS DID
//!    (`did:web:` plus the host of the `#atproto_pds` entry of the DID document), `lxm`
//!    `com.atproto.repo.uploadBlob` and `exp` about 30 minutes ahead;
//! 2. `POST https://video.bsky.app/xrpc/app.bsky.video.uploadVideo?did=<did>&name=<file>` with
//!    `Authorization: Bearer <service token>`, `Content-Type: video/mp4`, `Content-Length` and
//!    the raw bytes; the answer is a `JobStatus` with `jobId` and, once ready, `blob`;
//! 3. `app.bsky.video.getJobStatus?jobId=` until `blob` appears. The state names are not
//!    listed (any state ending `FAILED` is treated as failed). A video the service already
//!    processed answers an error whose message is `already_exists` that still carries the
//!    blob, so the blob is looked for in a failure too.
//!
//! Bluesky-hosted accounts must have a verified e-mail first (`com.atproto.server.getSession`
//! says `emailConfirmed`), and daily caps exist without a published number.
//! `app.bsky.video.getUploadLimits` is the call that reports them (`canUpload`); its page could
//! not be read, so its field names and the service-auth audience it needs
//! (`did:web:<video host>`, `lxm` `app.bsky.video.getUploadLimits`) are the plan's reading.
//! Our own limits (not from the docs): 100 MiB and 180 seconds.
//!
//! Every request here is in the Upload phase: no post exists until `createRecord`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::blob::BlobRef;
use super::errors::{PLATFORM, error_reader, service_error_reader};
use super::rules::MAX_VIDEO_BYTES;
use super::session::{get_session, validate_service, xrpc};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::http::{ApiError, Http};
use crate::media::{MediaError, MediaSource};
use crate::secret::Secret;
use crate::token::BlueskyCredential;

/// The video service.
pub const VIDEO_SERVICE: &str = "https://video.bsky.app";

/// Where the video service is and how long to wait for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoOptions {
    pub video_service: String,
    /// The pause between two `getJobStatus` calls.
    pub poll_interval: Duration,
    /// How many `getJobStatus` calls are made before the wait is given up.
    pub max_polls: u32,
}

impl Default for VideoOptions {
    fn default() -> VideoOptions {
        VideoOptions {
            video_service: VIDEO_SERVICE.to_string(),
            poll_interval: Duration::from_secs(5),
            max_polls: 60,
        }
    }
}

/// How long a service token lives.
const SERVICE_TOKEN_LIFE_SECS: i64 = 30 * 60;

#[derive(Deserialize)]
struct TokenWire {
    token: String,
}

fn refused(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Upload, code, message)
}

/// The `did:web:` identifier of a service address (a port is written `%3A`).
fn did_web_of(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port() {
        Some(port) => format!("did:web:{host}%3A{port}"),
        None => format!("did:web:{host}"),
    })
}

fn did_web_of_endpoint(endpoint: &str) -> Option<String> {
    did_web_of(&Url::parse(endpoint).ok()?)
}

/// `GET <service>/xrpc/com.atproto.server.getServiceAuth?aud=&lxm=&exp=`.
async fn service_auth(
    http: &Http,
    session: &BlueskyCredential,
    aud: &str,
    lxm: &str,
) -> Result<Secret<String>, SdkError> {
    let base = validate_service(&session.service)?;
    let exp = (http.clock().now().timestamp() + SERVICE_TOKEN_LIFE_SECS).to_string();
    let answer = http
        .request(
            PLATFORM,
            Phase::Upload,
            Method::GET,
            &xrpc(base.as_str(), "com.atproto.server.getServiceAuth"),
        )
        .bearer(&session.access_jwt)
        .query(&[("aud", aud), ("lxm", lxm), ("exp", exp.as_str())])
        .send(error_reader)
        .await?;
    let wire: TokenWire = answer.json()?;
    if wire.token.is_empty() {
        return Err(answer.malformed("service_auth_malformed", "no service token was given"));
    }
    Ok(Secret::new(wire.token))
}

/// The job status of the lexicon: `jobId`, `state`, `blob`, `error`, `message`. The answer of
/// `getJobStatus` wraps it in `jobStatus`; the answer of `uploadVideo` is read either way.
#[derive(Debug, Default)]
struct Job {
    job_id: Option<String>,
    state: Option<String>,
    blob: Option<BlobRef>,
    error: Option<String>,
}

fn read_job(body: &[u8]) -> Option<Job> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let status = value.get("jobStatus").unwrap_or(&value);
    let text = |key: &str| status.get(key).and_then(Value::as_str).map(str::to_string);
    let blob = status
        .get("blob")
        .and_then(|blob| serde_json::from_value::<BlobRef>(blob.clone()).ok());
    let job = Job {
        job_id: text("jobId"),
        state: text("state"),
        blob,
        error: text("error"),
    };
    if job.job_id.is_none() && job.state.is_none() && job.blob.is_none() {
        return None;
    }
    Some(job)
}

/// An error reader that keeps the body of a refusal: an `already_exists` answer carries the
/// blob in it.
fn keeping(
    kept: Arc<Mutex<Vec<u8>>>,
    reader: fn(u16, &[u8]) -> ApiError,
) -> impl Fn(u16, &[u8]) -> ApiError + Send + Sync {
    move |status, body| {
        if let Ok(mut slot) = kept.lock() {
            slot.clear();
            slot.extend_from_slice(body);
        }
        reader(status, body)
    }
}

fn blob_of_failure(kept: &Arc<Mutex<Vec<u8>>>) -> Option<BlobRef> {
    let body = kept.lock().ok()?.clone();
    read_job(&body)?.blob
}

fn failed_state(job: &Job) -> bool {
    job.state.as_deref().is_some_and(|s| s.ends_with("FAILED"))
}

async fn limits(
    http: &Http,
    options: &VideoOptions,
    session: &BlueskyCredential,
    video_base: &Url,
) -> Result<(), SdkError> {
    let Some(aud) = did_web_of(video_base) else {
        return Err(refused(
            "bad_service",
            "the video service address is not valid",
        ));
    };
    let token = service_auth(http, session, &aud, "app.bsky.video.getUploadLimits").await?;
    let answer = http
        .request(
            PLATFORM,
            Phase::Upload,
            Method::GET,
            &xrpc(&options.video_service, "app.bsky.video.getUploadLimits"),
        )
        .bearer(&token)
        .send(service_error_reader)
        .await?;
    let value: Value = answer.json()?;
    match value.get("canUpload").and_then(Value::as_bool) {
        Some(true) => Ok(()),
        Some(false) => Err(refused(
            "daily_limit",
            "the daily video upload limit is reached",
        )),
        None => Err(answer.malformed("limits_malformed", "the limits answer is not usable")),
    }
}

/// Uploads a video through the video service and waits until it is processed. Returns the blob
/// to put in the embed. Nothing is posted: a failure at any point means no post exists.
pub async fn upload_video(
    http: &Http,
    options: &VideoOptions,
    session: &BlueskyCredential,
    media: &dyn MediaSource,
    name: &str,
) -> Result<BlobRef, SdkError> {
    if media.mime() != "video/mp4" {
        return Err(refused("file_type", "Bluesky takes MP4 video"));
    }
    if media.size() == 0 || media.size() > MAX_VIDEO_BYTES {
        return Err(refused("video_too_big", "the video is over 100 MiB"));
    }
    let video_base = validate_service(&options.video_service)?;
    let info = get_session(http, &session.service, Phase::Upload, &session.access_jwt).await?;
    if info.email_confirmed == Some(false) {
        return Err(refused(
            "email_unverified",
            "the account's e-mail address is not verified",
        ));
    }
    let pds_endpoint = session
        .pds_endpoint
        .clone()
        .or(info.pds_endpoint)
        .unwrap_or_else(|| session.service.clone());
    let Some(pds_aud) = did_web_of_endpoint(&pds_endpoint) else {
        return Err(refused("pds_unknown", "the account's server is not known"));
    };
    limits(http, options, session, &video_base).await?;
    let token = service_auth(http, session, &pds_aud, "com.atproto.repo.uploadBlob").await?;

    let stream = media
        .open()
        .await
        .map_err(|error| SdkError::from_media(PLATFORM, Phase::Upload, &MediaError::Io(error)))?;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sent = http
        .request(
            PLATFORM,
            Phase::Upload,
            Method::POST,
            &xrpc(&options.video_service, "app.bsky.video.uploadVideo"),
        )
        .bearer(&token)
        .query(&[("did", session.did.as_str()), ("name", name)])
        .timeout(Duration::from_secs(20 * 60))
        .stream(stream, media.size(), "video/mp4")
        .send(keeping(kept.clone(), service_error_reader))
        .await;
    let answer = match sent {
        Ok(answer) => answer,
        Err(error) => {
            return match blob_of_failure(&kept) {
                Some(blob) if error.status.is_some() => Ok(blob),
                _ => Err(error),
            };
        }
    };
    let Some(job) = read_job(&answer.body) else {
        return Err(answer.malformed("job_malformed", "the upload answer is not usable"));
    };
    if let Some(blob) = job.blob {
        return Ok(blob);
    }
    if failed_state(&job) {
        return Err(refused(
            "video_processing_failed",
            "Bluesky could not process the video",
        ));
    }
    let Some(job_id) = job.job_id else {
        return Err(answer.malformed("job_malformed", "the upload answer has no job id"));
    };
    poll(http, options, &job_id).await
}

async fn poll(http: &Http, options: &VideoOptions, job_id: &str) -> Result<BlobRef, SdkError> {
    for round in 1..=options.max_polls {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let sent = http
            .request(
                PLATFORM,
                Phase::Upload,
                Method::GET,
                &xrpc(&options.video_service, "app.bsky.video.getJobStatus"),
            )
            .query(&[("jobId", job_id)])
            .send(keeping(kept.clone(), service_error_reader))
            .await;
        match sent {
            Ok(answer) => {
                let Some(job) = read_job(&answer.body) else {
                    return Err(answer.malformed("job_malformed", "the job answer is not usable"));
                };
                if let Some(blob) = job.blob {
                    return Ok(blob);
                }
                if failed_state(&job) || job.error.is_some() {
                    return Err(refused(
                        "video_processing_failed",
                        "Bluesky could not process the video",
                    ));
                }
            }
            Err(error) => {
                if let Some(blob) = blob_of_failure(&kept)
                    && error.status.is_some()
                {
                    return Ok(blob);
                }
                return Err(error);
            }
        }
        if round < options.max_polls {
            tokio::time::sleep(options.poll_interval).await;
        }
    }
    // Still processing is not a refusal: nothing is wrong, the caller waits and asks again.
    Err(SdkError::new(
        PLATFORM,
        Phase::Upload,
        ErrorClass::Retryable,
        "video_processing_timeout",
        "Bluesky is still processing the video",
        &[],
    ))
}
