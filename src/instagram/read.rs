//! Instagram: reading media back and the publishing limit.
//!
//! I8 (<https://developers.facebook.com/documentation/instagram-platform/reference/instagram-media>,
//! read 20 Nov 2026): `GET /{media}` answers the fields that were asked for: `id`, `caption`,
//! `media_type` (`CAROUSEL_ALBUM`, `IMAGE`, `VIDEO`), `media_product_type` (`FEED`, `REELS`, `STORY`;
//! a published reel reports `media_type` `VIDEO`, so this is the field that tells), `permalink`,
//! `timestamp`, `like_count`, `comments_count`, `media_url` (omitted for copyright-flagged video) and
//! `alt_text`. `GET /{ig-user}/media` lists the account's media with the same fields.
//!
//! I9 (`content_publishing_limit` reference): `GET /{ig-user}/content_publishing_limit?fields=quota_usage,config`
//! answers `{"data":[{"quota_usage":N,"config":{"quota_total":50,"quota_duration":86400}}]}`. The
//! pages disagree on the daily cap (50 on three pages and in this field, 100 on one), so the figure
//! is **read**, never kept as a constant. Carousels count as one post, and 400 containers can be made
//! in a rolling 24 hours.

use reqwest::Method;
use serde_json::Value;

use super::{Instagram, PLATFORM, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// A media as Instagram describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InstagramMediaInfo {
    pub id: String,
    /// The caption; empty for a media without one.
    pub caption: String,
    /// `IMAGE`, `VIDEO` or `CAROUSEL_ALBUM`; empty when the answer did not say.
    pub media_type: String,
    /// `FEED`, `REELS` or `STORY`; empty when the answer did not say.
    pub media_product_type: String,
    pub permalink: Option<String>,
    /// As Instagram writes it (`2026-11-20T02:37:09+0000`).
    pub timestamp: Option<String>,
    /// `None` when the account hides likes.
    pub like_count: Option<i64>,
    pub comments_count: Option<i64>,
}

/// How much of the daily publishing limit is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishingQuota {
    pub used: u64,
    pub total: u64,
    /// The length of the rolling window, in seconds (86 400).
    pub window_seconds: u64,
}

impl PublishingQuota {
    /// What is left, never below zero.
    pub fn remaining(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }
}

const MEDIA_FIELDS: &str =
    "id,caption,media_type,media_product_type,permalink,timestamp,like_count,comments_count";

fn count(value: &Value, key: &str) -> Option<i64> {
    match value.get(key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn media_of(value: &Value) -> Option<InstagramMediaInfo> {
    let id = match value.get("id")? {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Some(InstagramMediaInfo {
        id,
        caption: text("caption").unwrap_or_default(),
        media_type: text("media_type").unwrap_or_default(),
        media_product_type: text("media_product_type").unwrap_or_default(),
        permalink: text("permalink"),
        timestamp: text("timestamp"),
        like_count: count(value, "like_count"),
        comments_count: count(value, "comments_count"),
    })
}

impl Instagram {
    /// One media: `GET /{media}`.
    pub async fn get_media(
        &self,
        access: &Secret<String>,
        media_id: &str,
    ) -> Result<InstagramMediaInfo, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(media_id.as_ref(), "")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", MEDIA_FIELDS),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        media_of(&value).ok_or_else(|| answer.malformed("media_malformed", "the media has no id"))
    }

    /// The newest media of an account, newest first: `GET /{ig-user}/media?limit=`. `limit` is kept
    /// between 1 and 100. Use it to find the id of a post whose publish ended unknown.
    pub async fn recent_media(
        &self,
        access: &Secret<String>,
        user_id: &str,
        limit: u32,
    ) -> Result<Vec<InstagramMediaInfo>, SdkError> {
        let limit = limit.clamp(1, 100).to_string();
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(user_id.as_ref(), "/media")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", MEDIA_FIELDS),
                ("limit", limit.as_str()),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let Some(list) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("media_list_malformed", "the answer has no data list"));
        };
        Ok(list.iter().filter_map(media_of).collect())
    }

    /// How much of the daily publishing limit an account has used (I9).
    pub async fn publishing_limit(
        &self,
        access: &Secret<String>,
        user_id: &str,
    ) -> Result<PublishingQuota, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(user_id.as_ref(), "/content_publishing_limit")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", "quota_usage,config"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let item = value
            .get("data")
            .and_then(Value::as_array)
            .and_then(|list| list.first());
        let parsed = item.and_then(|item| {
            let config = item.get("config")?;
            Some(PublishingQuota {
                used: count(item, "quota_usage")?.max(0) as u64,
                total: count(config, "quota_total")?.max(0) as u64,
                window_seconds: count(config, "quota_duration").unwrap_or(86_400).max(0) as u64,
            })
        });
        parsed.ok_or_else(|| answer.malformed("limit_malformed", "the answer has no quota"))
    }
}
