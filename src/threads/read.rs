//! Threads: reading posts back and the publishing limits.
//!
//! T8 (<https://developers.facebook.com/documentation/threads/retrieve-and-discover-posts/retrieve-posts>,
//! read 20 Nov 2026): `GET /{post}` and `GET /{user}/threads` answer posts with the fields that
//! were asked for (`id` by default; `media_type`, `permalink`, `text`, `timestamp`, `username`,
//! ...). `media_type` is `TEXT_POST`, `IMAGE`, `VIDEO`, `CAROUSEL_ALBUM`, `AUDIO` or
//! `REPOST_FACADE`. The list takes `limit` (25 by default, 100 at most) and pages with
//! `paging.cursors`. Without Advanced Access to `threads_basic`, only the posts of Threads testers
//! can be read.
//!
//! T9 (<https://developers.facebook.com/documentation/threads/troubleshooting>):
//! `GET /{user}/threads_publishing_limit?fields=quota_usage,config,reply_quota_usage,reply_config,delete_quota_usage,delete_config`
//! answers `{"data":[{"quota_usage":0,"config":{"quota_total":250,"quota_duration":86400},...}]}`.
//! The limit is 250 posts, 1 000 replies and 100 deletes in a rolling 24 hours, and
//! `threads_publish` enforces it. Read the figures here instead of keeping a copy of the numbers.

use reqwest::Method;
use serde_json::Value;

use super::metrics::is_permission_code;
use super::{PLATFORM, Threads, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::secret::Secret;

/// A post as Threads describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ThreadsPostInfo {
    pub id: String,
    /// The text; empty for a post without any.
    pub text: String,
    /// `TEXT_POST`, `IMAGE`, `VIDEO`, `CAROUSEL_ALBUM`, `AUDIO` or `REPOST_FACADE`; empty when the
    /// answer did not say.
    pub media_type: String,
    pub permalink: Option<String>,
    /// As Threads writes it (`2026-11-20T02:37:09+0000`).
    pub timestamp: Option<String>,
}

/// One limit: how much of it is used in the window and how large it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    pub used: u64,
    pub total: u64,
    /// The length of the rolling window, in seconds (86 400).
    pub window_seconds: u64,
}

impl Quota {
    /// What is left, never below zero.
    pub fn remaining(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }
}

/// The limits of an account (T9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishingLimit {
    pub posts: Quota,
    /// `None` when the answer did not carry the reply figures.
    pub replies: Option<Quota>,
    /// `None` when the answer did not carry the delete figures.
    pub deletes: Option<Quota>,
}

fn post_of(value: &Value) -> Option<ThreadsPostInfo> {
    let id = match value.get("id")? {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Some(ThreadsPostInfo {
        id,
        text: text("text").unwrap_or_default(),
        media_type: text("media_type").unwrap_or_default(),
        permalink: text("permalink"),
        timestamp: text("timestamp"),
    })
}

fn number(value: &Value, key: &str) -> Option<u64> {
    match value.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn quota_of(used: &Value, used_key: &str, config_key: &str) -> Option<Quota> {
    let config = used.get(config_key)?;
    Some(Quota {
        used: number(used, used_key)?,
        total: number(config, "quota_total")?,
        window_seconds: number(config, "quota_duration").unwrap_or(86_400),
    })
}

const POST_FIELDS: &str = "id,text,media_type,permalink,timestamp";

const POST_LIMIT_FIELDS: &str = "quota_usage,config";
const ALL_LIMIT_FIELDS: &str =
    "quota_usage,config,reply_quota_usage,reply_config,delete_quota_usage,delete_config";

impl Threads {
    /// One post: `GET /{post}`.
    pub async fn get_post(
        &self,
        access: &Secret<String>,
        post_id: &str,
    ) -> Result<ThreadsPostInfo, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(post_id.as_ref(), "")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", POST_FIELDS),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        post_of(&value).ok_or_else(|| answer.malformed("post_malformed", "the post has no id"))
    }

    /// The newest posts of an account, newest first: `GET /{user}/threads?limit=`. `limit` is
    /// kept between 1 and 100. Use it to find the id of a post whose publish ended unknown.
    pub async fn recent_posts(
        &self,
        access: &Secret<String>,
        user_id: &str,
        limit: u32,
    ) -> Result<Vec<ThreadsPostInfo>, SdkError> {
        let limit = limit.clamp(1, 100).to_string();
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(user_id.as_ref(), "/threads")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", POST_FIELDS),
                ("limit", limit.as_str()),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(list) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("posts_malformed", "the answer has no data list"));
        };
        Ok(list.iter().filter_map(post_of).collect())
    }

    /// How much of the daily limits an account has used (T9).
    pub async fn publishing_limit(
        &self,
        access: &Secret<String>,
        user_id: &str,
    ) -> Result<PublishingLimit, SdkError> {
        // The reply and delete figures need `threads_manage_replies` and `threads_delete` (T9), and a
        // token without them gets the whole call refused (`meta_10`, seen on 2026-11-20 with a token
        // from the app's token generator). The post figures need only the publishing permission, so
        // that refusal is answered with a second call for them alone.
        match self.limit_call(access, user_id, ALL_LIMIT_FIELDS).await {
            Err(error)
                if error.class == ErrorClass::RuleRefused && is_permission_code(&error.code) =>
            {
                self.limit_call(access, user_id, POST_LIMIT_FIELDS).await
            }
            other => other,
        }
    }

    async fn limit_call(
        &self,
        access: &Secret<String>,
        user_id: &str,
        fields: &str,
    ) -> Result<PublishingLimit, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(user_id.as_ref(), "/threads_publishing_limit")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", fields),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(item) = value
            .get("data")
            .and_then(Value::as_array)
            .and_then(|list| list.first())
        else {
            return Err(answer.malformed("limit_malformed", "the answer has no data"));
        };
        let Some(posts) = quota_of(item, "quota_usage", "config") else {
            return Err(answer.malformed("limit_malformed", "the answer has no post limit"));
        };
        Ok(PublishingLimit {
            posts,
            replies: quota_of(item, "reply_quota_usage", "reply_config"),
            deletes: quota_of(item, "delete_quota_usage", "delete_config"),
        })
    }
}
