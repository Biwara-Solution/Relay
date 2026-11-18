//! TikTok: the inbox (draft) upload of a video.
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/content-posting-api-reference-upload-video`.
//! `POST /v2/post/publish/inbox/video/init/` (scope `video.upload`, 6 requests per minute per
//! token). The body is `source_info` and nothing else: **there is no `post_info`**, so a video
//! sent this way carries no caption, privacy or toggles; the creator opens the TikTok inbox
//! notification and finishes the post in the app (K19). `source_info.source` is `FILE_UPLOAD`
//! (`video_size`, `chunk_size`, `total_chunk_count`, as for the Direct Post) or `PULL_FROM_URL`
//! (not used: videos are always uploaded). The answer is the same as the Direct Post's
//! (`publish_id`, `upload_url`), so the chunks are sent by [`super::upload`] unchanged. Errors:
//! `400 invalid_param`, `401 access_token_invalid`, `401 scope_not_authorized`, `403
//! spam_risk_too_many_pending_share` ("The daily upload cap from the API is reached for the
//! current user": at most 5 pending shares in 24 hours, so it is a rate limit),
//! `403 spam_risk_user_banned_from_posting`, `403 url_ownership_unverified`, `429
//! rate_limit_exceeded`, `5xx`.
//!
//! UNCONFIRMED (K19): whether an unaudited app may use this flow. The upload-video page does not
//! mention unaudited clients or private-only posting at all, and the photo page says that content
//! of unaudited clients is private. The default of the plan stands: the audit rule applies to
//! `direct` mode only. The status of an inbox post is `SEND_TO_USER_INBOX`
//! ([`super::status::PublishStatus::Inbox`]).
//!
//! Phase: like the Direct Post's `init`, this call creates an upload task and nothing else
//! (a post exists only after the creator finishes it in the app), so it is an `Upload`-phase
//! request.

use reqwest::Method;
use serde::Serialize;

use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::secret::Secret;

use super::errors::{PLATFORM, read_error};
use super::oauth::TikTokEndpoints;
use super::publish::{InitResponse, SourceInfo, read_init_answer};

/// What the inbox `init` is asked: only the source of the video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InboxVideoRequest {
    pub source_info: SourceInfo,
}

#[derive(Serialize)]
struct Body {
    source_info: SourceInfo,
}

/// Creates the inbox upload task of a video.
pub async fn init_video(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
    request: &InboxVideoRequest,
) -> Result<InitResponse, SdkError> {
    let body = Body {
        source_info: request.source_info,
    };
    let answer = http
        .request(
            PLATFORM,
            Phase::Upload,
            Method::POST,
            &endpoints.api("/v2/post/publish/inbox/video/init/"),
        )
        .bearer(access)
        .json(&body)
        .send(read_error)
        .await?;
    read_init_answer(&answer, endpoints)
}
