//! TikTok: creating the post (the `init` call of a Direct Post upload).
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/content-posting-api-reference-direct-post`.
//! `POST /v2/post/publish/video/init/` (6 requests per minute per token, scope `video.publish`)
//! with `post_info` (`title` at most 2200 UTF-16 units, `privacy_level` one of the creator's
//! options, `disable_duet`, `disable_stitch`, `disable_comment`, `brand_content_toggle`,
//! `brand_organic_toggle`, `is_aigc`) and `source_info` (`source: "FILE_UPLOAD"`, `video_size`,
//! `chunk_size`, `total_chunk_count`). The answer has `data.publish_id` (at most 64 characters, the
//! record of the post from here on) and `data.upload_url` (at most 256 characters, valid for one
//! hour). Errors: `403 unaudited_client_can_only_post_to_private_accounts` (the call is blocked),
//! `403 privacy_level_option_mismatch`, `403 spam_risk_too_many_posts`,
//! `403 spam_risk_user_banned_from_posting`, `403 reached_active_user_cap`, `400 invalid_param`,
//! `401 access_token_invalid`, `401 scope_not_authorized`, `429 rate_limit_exceeded`, `5xx`.
//!
//! Phase: `init` creates an upload task and nothing else. A post exists only after the final chunk
//! is accepted, so this call is an `Upload`-phase request: a failure of it, however it looks,
//! proves nothing was posted, and the SDK may repeat it. The chunks (see `upload.rs`) are the
//! `Commit` phase.

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;

use crate::error::{Phase, SdkError};
use crate::http::{Answer, Http, is_trusted_upload_url, untrusted_upload_url};
use crate::secret::Secret;

use super::errors::{PLATFORM, checked, read_error};
use super::oauth::TikTokEndpoints;
use super::rules::TikTokOptions;
use super::upload::ChunkPlan;

/// What `init` is asked.
#[derive(Debug, Clone)]
pub struct InitRequest<'a> {
    /// The caption (`title`). Left out when empty.
    pub title: &'a str,
    pub options: &'a TikTokOptions,
    pub plan: ChunkPlan,
}

/// What `init` answered.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct InitResponse {
    /// The record of the post at TikTok; status reads use it.
    pub publish_id: String,
    /// Where the chunks go. A secret: never logged, never in an error.
    pub upload_url: Secret<String>,
}

fn title_is_empty(title: &&str) -> bool {
    title.is_empty()
}

#[derive(Serialize)]
struct PostInfo<'a> {
    #[serde(skip_serializing_if = "title_is_empty")]
    title: &'a str,
    privacy_level: &'a str,
    disable_duet: bool,
    disable_stitch: bool,
    disable_comment: bool,
    brand_content_toggle: bool,
    brand_organic_toggle: bool,
    is_aigc: bool,
}

/// `source_info` of a `FILE_UPLOAD` video: how it is cut into chunks. The Direct Post and the
/// inbox flow take the same object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SourceInfo {
    pub source: &'static str,
    pub video_size: u64,
    pub chunk_size: u64,
    pub total_chunk_count: u64,
}

impl SourceInfo {
    /// The `FILE_UPLOAD` description of a chunk plan.
    pub fn file_upload(plan: &ChunkPlan) -> SourceInfo {
        SourceInfo {
            source: "FILE_UPLOAD",
            video_size: plan.video_size,
            chunk_size: plan.chunk_size,
            total_chunk_count: plan.total_chunk_count,
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    post_info: PostInfo<'a>,
    source_info: SourceInfo,
}

/// Creates the upload task of a video post.
pub async fn init_video(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
    request: &InitRequest<'_>,
) -> Result<InitResponse, SdkError> {
    let options = request.options;
    let body = Body {
        post_info: PostInfo {
            title: request.title,
            privacy_level: options.privacy.as_str(),
            disable_duet: options.disable_duet,
            disable_stitch: options.disable_stitch,
            disable_comment: options.disable_comments,
            brand_content_toggle: options.branded_content,
            brand_organic_toggle: options.own_brand,
            is_aigc: options.ai_generated,
        },
        source_info: SourceInfo::file_upload(&request.plan),
    };
    let answer = http
        .request(
            PLATFORM,
            Phase::Upload,
            Method::POST,
            &endpoints.api("/v2/post/publish/video/init/"),
        )
        .bearer(access)
        .json(&body)
        .send(read_error)
        .await?;
    read_init_answer(&answer, endpoints)
}

/// Reads the answer of a video `init` (direct or inbox): the publish id and the upload URL. The
/// upload URL receives the video, so it must be on TikTok's own hosts (or, in a test, on the
/// configured origin); anything else is refused before a byte is sent.
pub(super) fn read_init_answer(
    answer: &Answer,
    endpoints: &TikTokEndpoints,
) -> Result<InitResponse, SdkError> {
    let value = checked(answer)?;
    let data = value.get("data").unwrap_or(&Value::Null);
    let publish_id = data.get("publish_id").and_then(Value::as_str);
    let upload_url = data.get("upload_url").and_then(Value::as_str);
    match (publish_id, upload_url) {
        (Some(id), Some(url)) if !id.is_empty() && !url.is_empty() => {
            if !is_trusted_upload_url(url, &endpoints.api_base) {
                return Err(untrusted_upload_url(PLATFORM, answer.phase));
            }
            Ok(InitResponse {
                publish_id: id.to_string(),
                upload_url: Secret::new(url.to_string()),
            })
        }
        _ => Err(answer.malformed(
            "init_answer_malformed",
            "the init answer has no publish id or upload URL",
        )),
    }
}
