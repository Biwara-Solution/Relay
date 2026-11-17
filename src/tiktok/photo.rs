//! TikTok: photo posts (`PULL_FROM_URL` only), direct or through the inbox.
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/content-posting-api-reference-photo-post`.
//! `POST /v2/post/publish/content/init/` (6 requests per minute per token) with
//! - `media_type: "PHOTO"` and `post_mode`: `DIRECT_POST` (scope `video.publish`) or
//!   `MEDIA_UPLOAD` (scope `video.upload`, the inbox flow; the creator finishes the post in the
//!   TikTok app, version 31.8 or later);
//! - `post_info`: `title` (at most 90 UTF-16 runes), `description` (at most 4000), and for a
//!   Direct Post only `privacy_level` (one of the creator's options), `disable_comment`,
//!   `auto_add_music`, `brand_content_toggle` and `brand_organic_toggle`;
//! - `source_info`: `source: "PULL_FROM_URL"`, `photo_images` (up to 35 URLs that are on a
//!   domain or URL prefix verified in the developer portal) and `photo_cover_index`, which the
//!   page says **starts from 0**;
//! - `is_aigc` at the **top level**, not inside `post_info`.
//!
//! Duet and stitch do not apply to photos. The answer is `data.publish_id`. Errors: `400
//! invalid_param`, `400 app_version_check_failed`, `401 access_token_invalid`, `401
//! scope_not_authorized`, `403 spam_risk_too_many_posts`, `403 spam_risk_user_banned_from_posting`,
//! `403 spam_risk_too_many_pending_share` (at most 5 pending shares in 24 hours),
//! `403 reached_active_user_cap`, `403 unaudited_client_can_only_post_to_private_accounts`, `403
//! url_ownership_unverified`, `403 privacy_level_option_mismatch`, `429 rate_limit_exceeded`,
//! `5xx internal_error`.
//!
//! Phase: with `PULL_FROM_URL` the `init` call **is** the commit: TikTok starts to download the
//! pictures and to post as soon as it accepted the call, so a failure that does not prove
//! otherwise leaves the outcome unknown (a `5xx` is one request, never repeated, and there is no
//! publish id to read: the caller must not guess one). A refusal TikTok answered (`403
//! url_ownership_unverified`, `400 invalid_param`, ...) proves nothing was created.
//!
//! The pictures are pulled from the addresses the caller supplies; they must be `https`, which
//! this module checks before any request. The addresses are secrets (a signed token): they are
//! never put in an error.

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;
use url::{Host, Url};

use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::secret::Secret;

use super::errors::{PLATFORM, checked, read_error};
use super::oauth::TikTokEndpoints;
use super::rules::{MAX_PHOTOS, PHOTO_DESCRIPTION_MAX_UTF16, PHOTO_TITLE_MAX_UTF16, Privacy};

/// Direct post, or an upload to the creator's inbox to finish in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostMode {
    /// `DIRECT_POST` (scope `video.publish`).
    Direct,
    /// `MEDIA_UPLOAD` (scope `video.upload`).
    Inbox,
}

impl PostMode {
    fn wire(self) -> &'static str {
        match self {
            PostMode::Direct => "DIRECT_POST",
            PostMode::Inbox => "MEDIA_UPLOAD",
        }
    }
}

/// What a photo post is asked to be.
#[derive(Debug, Clone)]
pub struct PhotoRequest<'a> {
    pub mode: PostMode,
    /// At most 90 UTF-16 units; left out when absent or empty.
    pub title: Option<&'a str>,
    /// At most 4000 UTF-16 units; left out when empty.
    pub description: &'a str,
    /// Direct only, required there.
    pub privacy: Option<Privacy>,
    /// Direct only (`disable_comment`); not sent for the inbox.
    pub disable_comment: bool,
    /// Direct only.
    pub auto_add_music: bool,
    /// Direct only (`brand_content_toggle`).
    pub brand_content_toggle: bool,
    /// Direct only (`brand_organic_toggle`).
    pub brand_organic_toggle: bool,
    /// `is_aigc`, at the top level of the body.
    pub is_aigc: bool,
    /// The pictures TikTok pulls: 1 to 35 `https` addresses.
    pub urls: &'a [Url],
    /// Which picture is the cover, counted from 0.
    pub cover_index: usize,
}

/// TikTok's record of a post (`publish_id`, at most 64 characters): what status reads use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishId(String);

impl PublishId {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

#[derive(Serialize)]
struct PostInfo<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    privacy_level: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disable_comment: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_add_music: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brand_content_toggle: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brand_organic_toggle: Option<bool>,
}

#[derive(Serialize)]
struct SourceInfo {
    source: &'static str,
    photo_cover_index: usize,
    photo_images: Vec<String>,
}

#[derive(Serialize)]
struct Body<'a> {
    media_type: &'static str,
    post_mode: &'static str,
    post_info: PostInfo<'a>,
    source_info: SourceInfo,
    is_aigc: bool,
}

fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

fn non_empty(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

fn refused(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Commit, code, message)
}

/// Everything that can be refused without asking TikTok.
fn check_request(request: &PhotoRequest<'_>) -> Result<(), SdkError> {
    if request.urls.is_empty() || request.urls.len() > MAX_PHOTOS {
        return Err(refused(
            "invalid_photo_count",
            "a photo post takes 1 to 35 pictures",
        ));
    }
    for url in request.urls {
        // The host of a verified prefix is a domain, never an address (media transfer guide).
        let domain = matches!(url.host(), Some(Host::Domain(_)));
        if url.scheme() != "https" || !domain {
            return Err(refused(
                "invalid_photo_url",
                "a picture address must be https on a domain",
            ));
        }
    }
    if request.cover_index >= request.urls.len() {
        return Err(refused(
            "invalid_cover_index",
            "the cover picture is not one of the pictures",
        ));
    }
    if request
        .title
        .is_some_and(|title| utf16(title) > PHOTO_TITLE_MAX_UTF16)
    {
        return Err(refused(
            "photo_title_too_long",
            "the title is longer than 90 characters",
        ));
    }
    if utf16(request.description) > PHOTO_DESCRIPTION_MAX_UTF16 {
        return Err(refused(
            "photo_description_too_long",
            "the description is longer than 4000 characters",
        ));
    }
    match request.mode {
        PostMode::Direct => {
            if request.privacy.is_none() {
                return Err(refused(
                    "privacy_required",
                    "a direct post needs the privacy chosen",
                ));
            }
        }
        PostMode::Inbox => {
            if request.privacy.is_some()
                || request.auto_add_music
                || request.brand_content_toggle
                || request.brand_organic_toggle
            {
                return Err(refused(
                    "inbox_direct_only_field",
                    "privacy, music and branded content belong to a direct post",
                ));
            }
        }
    }
    Ok(())
}

fn body<'a>(request: &'a PhotoRequest<'a>) -> Body<'a> {
    let direct = request.mode == PostMode::Direct;
    Body {
        media_type: "PHOTO",
        post_mode: request.mode.wire(),
        post_info: PostInfo {
            title: request.title.and_then(non_empty),
            description: non_empty(request.description),
            privacy_level: request.privacy.filter(|_| direct).map(Privacy::as_str),
            disable_comment: direct.then_some(request.disable_comment),
            auto_add_music: direct.then_some(request.auto_add_music),
            brand_content_toggle: direct.then_some(request.brand_content_toggle),
            brand_organic_toggle: direct.then_some(request.brand_organic_toggle),
        },
        source_info: SourceInfo {
            source: "PULL_FROM_URL",
            photo_cover_index: request.cover_index,
            photo_images: request.urls.iter().map(|url| url.to_string()).collect(),
        },
        is_aigc: request.is_aigc,
    }
}

/// Creates a photo post. One request, never repeated.
pub async fn init(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
    request: &PhotoRequest<'_>,
) -> Result<PublishId, SdkError> {
    check_request(request)?;
    let body = body(request);
    let answer = http
        .request(
            PLATFORM,
            Phase::Commit,
            Method::POST,
            &endpoints.api("/v2/post/publish/content/init/"),
        )
        .bearer(access)
        .json(&body)
        .send(read_error)
        .await?;
    let value = checked(&answer)?;
    let publish_id = value
        .get("data")
        .and_then(|data| data.get("publish_id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    match publish_id {
        Some(id) => Ok(PublishId(id.to_string())),
        None => Err(answer.malformed(
            "init_answer_malformed",
            "the photo init answer has no publish id",
        )),
    }
}
