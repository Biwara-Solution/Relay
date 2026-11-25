//! Facebook: publishing to a Page.
//!
//! - A text or link post: `POST /{page}/feed` with `message` and/or `link` (one of them is required)
//!   answers `{"id":"{page}_{post}"}`.
//! - One photo: `POST /{page}/photos` with `url` and `caption` answers `{"id","post_id"}`.
//! - Several photos: each photo is uploaded with `published=false`, then `POST /{page}/feed` with
//!   `attached_media[i]={"media_fbid":"<photo id>"}`. The documentation gives no maximum.
//! - A video from a URL: `POST https://graph-video.facebook.com/{v}/{page}/videos` with `file_url`,
//!   `title` and `description` answers `{"id":"<video id>"}`.
//! - A Reel from a URL (the Reels publishing guide): `POST /{page}/video_reels` with
//!   `upload_phase=start` answers `{"video_id","upload_url"}`; the bytes are pulled by Meta when
//!   `POST <upload_url>` carries the `file_url` header and `Authorization: OAuth <page token>`; then
//!   `upload_phase=finish` with `video_state=PUBLISHED` answers `{"success":true}`; the video is read
//!   with `GET /{video}?fields=status` until its `publishing_phase` says `published`. A Reel is 3 to
//!   90 seconds, 9:16, at most 30 API Reels per rolling 24 hours.
//! - Scheduling: `published=false` and `scheduled_publish_time`, at least 10 minutes ahead.
//!
//! `DELETE /{post}` answers `{"success":true}`.
//!
//! A publish is a `Phase::Commit` call and is never repeated. A Page post carries no idempotency
//! key, and Meta refuses the same post twice in a row (`506`), so after an unknown outcome read the
//! Page's newest posts ([`Facebook::recent_posts`]) before posting again.

use std::time::Duration;

use reqwest::Method;
use serde_json::Value;

use super::{Facebook, PLATFORM, PublishWait, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::secret::Secret;

/// Reels the API may publish per Page in a rolling 24 hours.
pub const REEL_MAX_PER_DAY: u32 = 30;

/// The seconds ahead of now a scheduled post must be (10 minutes).
const SCHEDULE_MIN_AHEAD: i64 = 600;

/// What a post holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FacebookContent {
    /// A message, a link, or both (one is required).
    Text {
        message: String,
        link: Option<String>,
    },
    /// One photo by public URL.
    Photo { url: String, caption: String },
    /// Two or more photos by public URL, with one message.
    Photos { urls: Vec<String>, message: String },
    /// A video by public URL.
    Video {
        url: String,
        title: String,
        description: String,
    },
}

/// A post to a Page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacebookPost {
    pub content: FacebookContent,
    /// Unix seconds at which to publish: the post is created unpublished and goes out then.
    /// Must be at least 10 minutes ahead.
    pub schedule_at: Option<i64>,
}

impl FacebookPost {
    /// A text post.
    pub fn text(message: &str) -> FacebookPost {
        FacebookPost {
            content: FacebookContent::Text {
                message: message.to_string(),
                link: None,
            },
            schedule_at: None,
        }
    }

    /// A link post (the message may be empty).
    pub fn link(url: &str, message: &str) -> FacebookPost {
        FacebookPost {
            content: FacebookContent::Text {
                message: message.to_string(),
                link: Some(url.to_string()),
            },
            schedule_at: None,
        }
    }

    /// A one-photo post.
    pub fn photo(url: &str, caption: &str) -> FacebookPost {
        FacebookPost {
            content: FacebookContent::Photo {
                url: url.to_string(),
                caption: caption.to_string(),
            },
            schedule_at: None,
        }
    }

    /// A post of several photos.
    pub fn photos(urls: &[&str], message: &str) -> FacebookPost {
        FacebookPost {
            content: FacebookContent::Photos {
                urls: urls.iter().map(|u| u.to_string()).collect(),
                message: message.to_string(),
            },
            schedule_at: None,
        }
    }

    /// A video post.
    pub fn video(url: &str, title: &str, description: &str) -> FacebookPost {
        FacebookPost {
            content: FacebookContent::Video {
                url: url.to_string(),
                title: title.to_string(),
                description: description.to_string(),
            },
            schedule_at: None,
        }
    }

    /// Publishes at `unix_seconds` instead of now.
    pub fn scheduled_at(mut self, unix_seconds: i64) -> FacebookPost {
        self.schedule_at = Some(unix_seconds);
        self
    }
}

/// What a publish made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedPost {
    /// The post id (`{page}_{post}`) for a text, link, photo or photos post; the **video id** for a
    /// video.
    pub id: String,
    /// The id of the photo, for a one-photo post.
    pub photo_id: Option<String>,
}

/// What a Reel publish made. The post id of a Reel is not in the answer: read the video with
/// [`Facebook::get_video`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedReel {
    pub video_id: String,
}

/// A Reel publish that did not finish. `video_id` is the Reel's id once the start call answered: from
/// the finish call on the Reel exists, and `error.class` is `OutcomeUnknown` for anything that
/// happens after it, so read the Reel by this id before publishing again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReelFailure {
    pub error: SdkError,
    pub video_id: Option<String>,
}

impl std::fmt::Display for ReelFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for ReelFailure {}

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Read, code, message)
}

fn https(url: &str, code: &str) -> Result<(), SdkError> {
    if url.starts_with("https://") && url.len() > "https://".len() {
        Ok(())
    } else {
        Err(refuse(code, "the media URL must be a public https URL"))
    }
}

/// Checks a post before any request. `now` is the current Unix time in seconds.
pub fn check_post(post: &FacebookPost, now: i64) -> Result<(), SdkError> {
    match &post.content {
        FacebookContent::Text { message, link } => {
            if message.trim().is_empty() && link.as_deref().is_none_or(|l| l.trim().is_empty()) {
                return Err(refuse("post_empty", "a post needs a message or a link"));
            }
            if let Some(link) = link {
                https(link, "link_not_https")?;
            }
        }
        FacebookContent::Photo { url, .. } => https(url, "photo_not_https")?,
        FacebookContent::Photos { urls, .. } => {
            if urls.len() < 2 {
                return Err(refuse(
                    "photos_count",
                    "a multi-photo post needs two or more photos",
                ));
            }
            for url in urls {
                https(url, "photo_not_https")?;
            }
        }
        FacebookContent::Video { url, .. } => https(url, "video_not_https")?,
    }
    if let Some(at) = post.schedule_at
        && at < now + SCHEDULE_MIN_AHEAD
    {
        return Err(refuse(
            "schedule_too_soon",
            "a scheduled post must be at least 10 minutes ahead",
        ));
    }
    Ok(())
}

fn id_of(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The form fields shared by every publish call, with the scheduling pair when the post has one.
fn timing(post: &FacebookPost, pairs: &mut Vec<(String, String)>) {
    if let Some(at) = post.schedule_at {
        pairs.push(("published".to_string(), "false".to_string()));
        pairs.push(("scheduled_publish_time".to_string(), at.to_string()));
    }
}

fn borrow(pairs: &[(String, String)]) -> Vec<(&str, &str)> {
    pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

impl Facebook {
    async fn post_form(
        &self,
        access: &Secret<String>,
        phase: Phase,
        url: &str,
        mut pairs: Vec<(String, String)>,
    ) -> Result<crate::http::Answer, SdkError> {
        pairs.push(("access_token".to_string(), access.expose().clone()));
        let mut call = self
            .http
            .request(PLATFORM, phase, Method::POST, url)
            .secret(access.expose());
        if phase == Phase::Commit {
            call = call.no_retry();
        }
        call.form(&borrow(&pairs)).send(errors::read_error).await
    }

    /// Publishes `post` to the Page `page_id` with the **Page** token `access`. The post is checked
    /// first ([`check_post`]); the publishing call is sent once and never repeated.
    pub async fn publish(
        &self,
        access: &Secret<String>,
        page_id: &str,
        post: &FacebookPost,
    ) -> Result<PublishedPost, SdkError> {
        check_post(post, self.clock.now().timestamp())?;
        match &post.content {
            FacebookContent::Text { message, link } => {
                let mut pairs = Vec::new();
                if !message.is_empty() {
                    pairs.push(("message".to_string(), message.clone()));
                }
                if let Some(link) = link {
                    pairs.push(("link".to_string(), link.clone()));
                }
                timing(post, &mut pairs);
                let answer = self
                    .post_form(
                        access,
                        Phase::Commit,
                        &self.checked_path(page_id.as_ref(), "/feed")?,
                        pairs,
                    )
                    .await?;
                let value: Value = answer.json()?;
                id_of(&value, "id")
                    .map(|id| PublishedPost { id, photo_id: None })
                    .ok_or_else(|| answer.malformed("post_id_missing", "the answer has no post id"))
            }
            FacebookContent::Photo { url, caption } => {
                let mut pairs = vec![("url".to_string(), url.clone())];
                if !caption.is_empty() {
                    pairs.push(("caption".to_string(), caption.clone()));
                }
                timing(post, &mut pairs);
                let answer = self
                    .post_form(
                        access,
                        Phase::Commit,
                        &self.checked_path(page_id.as_ref(), "/photos")?,
                        pairs,
                    )
                    .await?;
                let value: Value = answer.json()?;
                let photo_id = id_of(&value, "id");
                // A scheduled (unpublished) photo may answer without a post id.
                match id_of(&value, "post_id").or_else(|| photo_id.clone()) {
                    Some(id) => Ok(PublishedPost { id, photo_id }),
                    None => Err(answer.malformed("post_id_missing", "the answer has no post id")),
                }
            }
            FacebookContent::Photos { urls, message } => {
                let mut ids = Vec::new();
                for url in urls {
                    let pairs = vec![
                        ("url".to_string(), url.clone()),
                        ("published".to_string(), "false".to_string()),
                    ];
                    let answer = self
                        .post_form(
                            access,
                            Phase::Upload,
                            &self.checked_path(page_id.as_ref(), "/photos")?,
                            pairs,
                        )
                        .await?;
                    let value: Value = answer.json()?;
                    let Some(id) = id_of(&value, "id") else {
                        return Err(
                            answer.malformed("photo_id_missing", "the answer has no photo id")
                        );
                    };
                    ids.push(id);
                }
                let mut pairs = Vec::new();
                if !message.is_empty() {
                    pairs.push(("message".to_string(), message.clone()));
                }
                for (i, id) in ids.iter().enumerate() {
                    pairs.push((
                        format!("attached_media[{i}]"),
                        serde_json::json!({ "media_fbid": id }).to_string(),
                    ));
                }
                timing(post, &mut pairs);
                let answer = self
                    .post_form(
                        access,
                        Phase::Commit,
                        &self.checked_path(page_id.as_ref(), "/feed")?,
                        pairs,
                    )
                    .await?;
                let value: Value = answer.json()?;
                id_of(&value, "id")
                    .map(|id| PublishedPost { id, photo_id: None })
                    .ok_or_else(|| answer.malformed("post_id_missing", "the answer has no post id"))
            }
            FacebookContent::Video {
                url,
                title,
                description,
            } => {
                let mut pairs = vec![("file_url".to_string(), url.clone())];
                if !title.is_empty() {
                    pairs.push(("title".to_string(), title.clone()));
                }
                if !description.is_empty() {
                    pairs.push(("description".to_string(), description.clone()));
                }
                timing(post, &mut pairs);
                let answer = self
                    .post_form(
                        access,
                        Phase::Commit,
                        &self.checked_video_path(page_id.as_ref(), "/videos")?,
                        pairs,
                    )
                    .await?;
                let value: Value = answer.json()?;
                id_of(&value, "id")
                    .map(|id| PublishedPost { id, photo_id: None })
                    .ok_or_else(|| {
                        answer.malformed("video_id_missing", "the answer has no video id")
                    })
            }
        }
    }

    /// Deletes a post or a video: `DELETE /{id}` answers `{"success":true}`.
    pub async fn delete_post(&self, access: &Secret<String>, id: &str) -> Result<(), SdkError> {
        self.delete_object(access, id).await
    }

    pub(crate) async fn delete_object(
        &self,
        access: &Secret<String>,
        id: &str,
    ) -> Result<(), SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::DELETE,
                &self.checked_path(id.as_ref(), "")?,
            )
            .secret(access.expose())
            .no_retry()
            .query(&[("access_token", access.expose().as_str())])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(answer.malformed("delete_not_confirmed", "the answer does not say success"))
        }
    }

    /// Publishes a **Reel** from a public video URL and waits until it is published.
    ///
    /// The three steps (start, hand Meta the URL, finish) are made once each. **Once the finish call
    /// has succeeded the Reel exists**: any later failure (a poll that fails, a Reel still processing
    /// when `wait` ends) is an unknown outcome, never a retryable error, and the
    /// [`ReelFailure`] carries the `video_id`: read it with [`Facebook::get_video`] instead of
    /// publishing again.
    pub async fn publish_reel(
        &self,
        access: &Secret<String>,
        page_id: &str,
        video_url: &str,
        description: &str,
        wait: &PublishWait,
    ) -> Result<PublishedReel, ReelFailure> {
        let fail = |error: SdkError, video_id: Option<&str>| ReelFailure {
            error,
            video_id: video_id.map(str::to_string),
        };
        https(video_url, "video_not_https").map_err(|e| fail(e, None))?;
        let reels = self
            .checked_path(page_id, "/video_reels")
            .map_err(|e| fail(e, None))?;
        let answer = self
            .post_form(
                access,
                Phase::Upload,
                &reels,
                vec![("upload_phase".to_string(), "start".to_string())],
            )
            .await
            .map_err(|e| fail(e, None))?;
        let value: Value = answer.json().map_err(|e| fail(e, None))?;
        let (Some(video_id), Some(upload_url)) = (
            id_of(&value, "video_id"),
            value.get("upload_url").and_then(Value::as_str),
        ) else {
            return Err(fail(
                answer.malformed(
                    "reel_start_malformed",
                    "the start answer has no video id or upload URL",
                ),
                None,
            ));
        };
        crate::meta::check_graph_id(PLATFORM, &video_id).map_err(|e| fail(e, None))?;
        if !self.upload_url_ok(upload_url) {
            return Err(fail(
                crate::http::untrusted_upload_url(PLATFORM, Phase::Upload),
                Some(&video_id),
            ));
        }
        // Meta pulls the file itself: the URL travels in a header, the body is empty.
        let oauth = Secret::new(format!("OAuth {}", access.expose()));
        let uploaded = self
            .http
            .request(PLATFORM, Phase::Upload, Method::POST, upload_url)
            .secret_header("authorization", &oauth)
            .secret(access.expose())
            .header("file_url", video_url)
            .send(errors::read_error)
            .await
            .map_err(|e| fail(e, Some(&video_id)))?;
        // Redirects are never followed, so a 3xx is not an upload; the answer says `success`.
        let value: Value = uploaded.json().unwrap_or(Value::Null);
        if !(200..300).contains(&uploaded.status)
            || value.get("success").and_then(Value::as_bool) == Some(false)
        {
            return Err(fail(
                refuse(
                    "reel_upload_not_confirmed",
                    "Facebook did not accept the video URL",
                ),
                Some(&video_id),
            ));
        }
        let mut pairs = vec![
            ("upload_phase".to_string(), "finish".to_string()),
            ("video_id".to_string(), video_id.clone()),
            ("video_state".to_string(), "PUBLISHED".to_string()),
        ];
        if !description.is_empty() {
            pairs.push(("description".to_string(), description.to_string()));
        }
        let answer = self
            .post_form(access, Phase::Commit, &reels, pairs)
            .await
            .map_err(|e| fail(e, Some(&video_id)))?;
        let value: Value = answer.json().map_err(|e| fail(e, Some(&video_id)))?;
        if value.get("success").and_then(Value::as_bool) != Some(true) {
            return Err(fail(
                answer.malformed(
                    "reel_finish_not_confirmed",
                    "the finish answer does not say success",
                ),
                Some(&video_id),
            ));
        }
        // From here the Reel exists.
        match self.wait_reel_published(access, &video_id, wait).await {
            Ok(()) => Ok(PublishedReel { video_id }),
            Err(mut error) => {
                if error.code != "reel_failed" {
                    error.class = ErrorClass::OutcomeUnknown;
                }
                Err(fail(error, Some(&video_id)))
            }
        }
    }

    /// True for an https URL on a Meta upload host, or exactly the API origin (a local fake).
    fn upload_url_ok(&self, url: &str) -> bool {
        crate::meta::is_meta_url(url, &self.endpoints.api_base, &["facebook.com"])
    }

    async fn wait_reel_published(
        &self,
        access: &Secret<String>,
        video_id: &str,
        wait: &PublishWait,
    ) -> Result<(), SdkError> {
        let polls = wait.max_polls.max(1);
        for poll in 1..=polls {
            let answer = self
                .http
                .request(
                    PLATFORM,
                    Phase::Read,
                    Method::GET,
                    &self.checked_path(video_id.as_ref(), "")?,
                )
                .secret(access.expose())
                .query(&[
                    ("fields", "status"),
                    ("access_token", access.expose().as_str()),
                ])
                .send(errors::read_error)
                .await?;
            let value: Value = answer.json()?;
            let status = value.get("status");
            let video_status = status
                .and_then(|s| s.get("video_status"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let publish_status = status
                .and_then(|s| s.get("publishing_phase"))
                .and_then(|p| p.get("publish_status"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let phase_failed = ["uploading_phase", "processing_phase", "publishing_phase"]
                .iter()
                .any(|phase| {
                    status
                        .and_then(|s| s.get(*phase))
                        .and_then(|p| p.get("status"))
                        .and_then(Value::as_str)
                        == Some("error")
                });
            match (video_status, publish_status) {
                (_, "published") => return Ok(()),
                _ if phase_failed => {
                    return Err(refuse(
                        "reel_failed",
                        "Facebook could not process or publish the Reel",
                    ));
                }
                ("error" | "upload_failed" | "expired", _) | (_, "error") => {
                    return Err(refuse(
                        "reel_failed",
                        "Facebook could not process or publish the Reel",
                    ));
                }
                _ => {}
            }
            if poll < polls {
                tokio::time::sleep(wait.interval.max(Duration::from_millis(1))).await;
            }
        }
        Err(SdkError::new(
            PLATFORM,
            Phase::Upload,
            ErrorClass::OutcomeUnknown,
            "reel_not_ready",
            "the Reel was still being processed when the wait ended: it exists, read it by its video id",
            &[],
        ))
    }
}
