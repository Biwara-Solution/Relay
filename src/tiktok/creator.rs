//! TikTok: creator information.
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/content-posting-api-reference-query-creator-info`.
//! `POST /v2/post/publish/creator_info/query/` with the bearer token and no body, scope
//! `video.publish`, 20 requests per minute per token. It must be asked before every post: the
//! creator's privacy options, whether comments, duet and stitch are switched off, and the longest
//! video they may post change in TikTok's own settings at any time. The documented errors
//! (`spam_risk_too_many_posts`, `spam_risk_user_banned_from_posting`, `reached_active_user_cap`)
//! come with HTTP 200, so the body is read before the call is called a success.

use reqwest::Method;
use serde::Deserialize;

use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::secret::Secret;

use super::errors::{PLATFORM, checked, read_error};
use super::oauth::TikTokEndpoints;

/// What TikTok says this creator may do right now.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CreatorInfo {
    /// The creator's unique id (`creator_username`), without `@`.
    pub username: Option<String>,
    pub nickname: Option<String>,
    /// `PUBLIC_TO_EVERYONE`, `MUTUAL_FOLLOW_FRIENDS`, `FOLLOWER_OF_CREATOR`, `SELF_ONLY`.
    pub privacy_level_options: Vec<String>,
    pub comment_disabled: bool,
    pub duet_disabled: bool,
    pub stitch_disabled: bool,
    pub max_video_post_duration_sec: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Wire {
    creator_username: Option<String>,
    creator_nickname: Option<String>,
    privacy_level_options: Vec<String>,
    comment_disabled: bool,
    duet_disabled: bool,
    stitch_disabled: bool,
    max_video_post_duration_sec: Option<i64>,
}

impl CreatorInfo {
    /// The handle shown for the account: `@username`, only for a name made of letters, digits,
    /// dots and underscores (it ends up in a URL).
    pub fn handle(&self) -> Option<String> {
        let name = self.username.as_deref()?.trim().trim_start_matches('@');
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
        valid.then(|| format!("@{name}"))
    }

    /// Whether the creator is offered `privacy`.
    pub fn offers(&self, privacy: &str) -> bool {
        self.privacy_level_options.iter().any(|p| p == privacy)
    }
}

/// Asks TikTok what this creator may do. Nothing is created.
pub async fn creator_info(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
) -> Result<CreatorInfo, SdkError> {
    let answer = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::POST,
            &endpoints.api("/v2/post/publish/creator_info/query/"),
        )
        .bearer(access)
        .bytes(bytes::Bytes::new(), "application/json; charset=UTF-8")
        .send(read_error)
        .await?;
    let value = checked(&answer)?;
    let data = value.get("data").cloned().unwrap_or_default();
    let wire: Wire = serde_json::from_value(data).map_err(|_| {
        answer.malformed(
            "creator_info_malformed",
            "the creator information is not the expected shape",
        )
    })?;
    Ok(CreatorInfo {
        username: wire.creator_username,
        nickname: wire.creator_nickname,
        privacy_level_options: wire.privacy_level_options,
        comment_disabled: wire.comment_disabled,
        duet_disabled: wire.duet_disabled,
        stitch_disabled: wire.stitch_disabled,
        max_video_post_duration_sec: wire.max_video_post_duration_sec,
    })
}

/// The creator's name and handle, asked once at connect so a published post can be linked. Best
/// effort: nothing here may stop a connection, so a failure is an empty profile.
pub async fn fetch_profile(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
) -> (Option<String>, Option<String>) {
    match creator_info(http, endpoints, access).await {
        Ok(info) => {
            let handle = info.handle();
            (info.nickname.filter(|n| !n.trim().is_empty()), handle)
        }
        Err(error) => {
            tracing::debug!(code = %error.code, "the TikTok profile could not be read");
            (None, None)
        }
    }
}
