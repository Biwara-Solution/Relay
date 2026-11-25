//! Instagram: publishing a post.
//!
//! I6 (<https://developers.facebook.com/docs/instagram-platform/content-publishing/>, read 20 Nov 2026):
//! a post is made in two calls. `POST /{ig-user}/media` creates a **container** and answers
//! `{"id"}`; `POST /{ig-user}/media_publish` with `creation_id` publishes it and answers `{"id"}` of
//! the media. The container is made from a **public URL**; Instagram fetches the media itself.
//!
//! - an image: `image_url` (JPEG only), `caption`, `alt_text`, `location_id`, `collaborators`;
//! - a reel: `media_type=REELS` with `video_url`, `share_to_feed`, `cover_url`, `thumb_offset`
//!   (milliseconds), `audio_name`;
//! - a story: `media_type=STORIES` with `image_url` or `video_url`; it has no caption, and no
//!   stickers are supported;
//! - a carousel: a container per item (`is_carousel_item=true`; a video item also has
//!   `media_type=VIDEO`) and a parent (`media_type=CAROUSEL`, `children=<ids>`, `caption`).
//!
//! I7 (`ig-container` reference): `GET /{container}?fields=status_code,status` answers `IN_PROGRESS`,
//! `FINISHED`, `PUBLISHED`, `ERROR` (with an error in `status`) or `EXPIRED` (not published within
//! 24 hours). The page advises asking once a minute for at most five minutes. A video container's id
//! does not mean the upload worked: ask the status first.
//!
//! A publish can succeed in part: the answer may carry `config_issue` (`CAPTION_NOT_ATTACHED`,
//! `USER_TAGGING_FAILURE`) or `caption_add_on_attachment_status`, and the media **is** published.
//! This client reads the media id from the answer and does not read those fields.
//!
//! # Phases
//!
//! Creating a container posts nothing (phase `Upload`). `media_publish` is the `Commit` phase and is
//! never repeated by the HTTP layer: a `5xx` or a lost answer ends `OutcomeUnknown`. **Whether a
//! second `media_publish` of one container is harmless is not documented and has not been tried**
//! (Threads answered the same post id). So after an unknown outcome the caller asks
//! [`Instagram::container_status`] (`PUBLISHED` means the post exists) and
//! [`Instagram::recent_media`] to find its id, and does not publish the container again until the
//! live test has answered the question. [`PublishFailure::container_id`] carries the container.
//! [`Instagram::publish_saved`] keeps the container before the publish, as Threads does.

use std::fmt;

use async_trait::async_trait;
use reqwest::Method;
use serde_json::Value;
use url::Url;

pub use crate::meta::PublishWait;

use super::rules::{CAPTION_MAX_CHARS, CAROUSEL_MAX_ITEMS, HASHTAG_LIMIT, MENTION_LIMIT};
use super::{Instagram, PLATFORM, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::secret::Secret;

/// The id Instagram gave a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerId(pub String);

/// The id of a published media.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaId(pub String);

/// The file of a story.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoryMedia {
    Image { url: String },
    Video { url: String },
}

/// An item of a carousel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CarouselItem {
    /// A JPEG. `alt_text` is at most 1000 characters.
    Image {
        url: String,
        alt_text: Option<String>,
    },
    Video {
        url: String,
    },
}

/// What kind of post to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstagramKind {
    /// One JPEG.
    Image {
        url: String,
        alt_text: Option<String>,
    },
    /// A reel.
    Reel {
        video_url: String,
        cover_url: Option<String>,
        /// Where in the video the cover is taken, in milliseconds.
        thumb_offset_ms: Option<u32>,
        /// Also show the reel in the feed (`share_to_feed`).
        share_to_feed: bool,
        audio_name: Option<String>,
    },
    /// A story: it has no caption.
    Story(StoryMedia),
    /// A carousel of 2 to 10 images and videos (see [`rules`](mod@super::rules)).
    Carousel(Vec<CarouselItem>),
}

/// A post to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstagramPost {
    pub kind: InstagramKind,
    /// At most 2 200 characters, 30 hashtags and 20 `@` tags; empty for a story.
    pub caption: String,
    /// Up to 3 usernames invited as collaborators (not on a story).
    pub collaborators: Vec<String>,
    /// A place id (`location_id`).
    pub location_id: Option<String>,
}

impl InstagramPost {
    fn of(kind: InstagramKind, caption: &str) -> InstagramPost {
        InstagramPost {
            kind,
            caption: caption.to_string(),
            collaborators: Vec::new(),
            location_id: None,
        }
    }

    /// An image post.
    pub fn image(url: &str, caption: &str) -> InstagramPost {
        InstagramPost::of(
            InstagramKind::Image {
                url: url.to_string(),
                alt_text: None,
            },
            caption,
        )
    }

    /// A reel that is also shown in the feed.
    pub fn reel(video_url: &str, caption: &str) -> InstagramPost {
        InstagramPost::of(
            InstagramKind::Reel {
                video_url: video_url.to_string(),
                cover_url: None,
                thumb_offset_ms: None,
                share_to_feed: true,
                audio_name: None,
            },
            caption,
        )
    }

    /// A story.
    pub fn story(media: StoryMedia) -> InstagramPost {
        InstagramPost::of(InstagramKind::Story(media), "")
    }

    /// A carousel.
    pub fn carousel(items: Vec<CarouselItem>, caption: &str) -> InstagramPost {
        InstagramPost::of(InstagramKind::Carousel(items), caption)
    }
}

/// What a container is doing (I7).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContainerStatus {
    /// Instagram is still fetching and processing the media.
    InProgress,
    /// Ready to publish.
    Finished,
    /// Already published.
    Published,
    /// Not published within 24 hours: make a new container.
    Expired,
    /// Failed; the code is `meta_<subcode>` when `status` names one (`meta_2207026`), else
    /// `container_error`.
    Error { code: String },
    /// A status word this code does not know.
    Unknown { word: String },
}

/// A post that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishedPost {
    pub media_id: MediaId,
    pub container_id: ContainerId,
}

/// A publish that did not end with a post: what failed, and the container if one was made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishFailure {
    pub error: SdkError,
    pub container_id: Option<String>,
}

impl fmt::Display for PublishFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for PublishFailure {}

/// A container that was made and has not been published yet.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContainerRecord {
    /// The Instagram user the container belongs to.
    pub user_id: String,
    pub container_id: ContainerId,
}

/// The sink could not keep the container.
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

/// Where the caller keeps the container before it is published: awaited after the container exists
/// and before the wait and the publish. An error from it ends the publish with nothing posted.
#[async_trait]
pub trait ContainerSink: Send + Sync {
    async fn container_made(&self, record: &ContainerRecord) -> Result<(), SinkError>;
}

/// A sink that keeps nothing (what [`Instagram::publish`] uses).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSink;

#[async_trait]
impl ContainerSink for NoSink {
    async fn container_made(&self, _record: &ContainerRecord) -> Result<(), SinkError> {
        Ok(())
    }
}

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Upload, code, message)
}

fn check_url(url: &str, code: &str) -> Result<(), SdkError> {
    match Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some() => {
            Ok(())
        }
        _ => Err(refuse(
            code,
            "a media address is not a public http or https URL",
        )),
    }
}

fn check_alt(alt: &Option<String>) -> Result<(), SdkError> {
    match alt {
        Some(alt) if alt.chars().count() > 1000 => Err(refuse(
            "alt_text_too_long",
            "an alt text is at most 1000 characters",
        )),
        _ => Ok(()),
    }
}

fn count_prefixed(text: &str, prefix: char) -> usize {
    text.split_whitespace()
        .filter(|word| word.starts_with(prefix) && word.chars().count() > 1)
        .count()
}

/// Refuses, before any request, a post Instagram would refuse.
pub fn check_post(post: &InstagramPost) -> Result<(), SdkError> {
    if post.caption.chars().count() > CAPTION_MAX_CHARS {
        return Err(refuse(
            "caption_too_long",
            "the caption is longer than 2200 characters",
        ));
    }
    if count_prefixed(&post.caption, '#') > HASHTAG_LIMIT {
        return Err(refuse(
            "too_many_hashtags",
            "a caption holds at most 30 hashtags",
        ));
    }
    if count_prefixed(&post.caption, '@') > MENTION_LIMIT {
        return Err(refuse(
            "too_many_mentions",
            "a caption holds at most 20 @ tags",
        ));
    }
    if post.collaborators.len() > 3 || post.collaborators.iter().any(|c| c.trim().is_empty()) {
        return Err(refuse(
            "collaborators_invalid",
            "a post has at most 3 collaborators, each a username",
        ));
    }
    match &post.kind {
        InstagramKind::Image { url, alt_text } => {
            check_url(url, "media_url_invalid")?;
            check_alt(alt_text)?;
        }
        InstagramKind::Reel {
            video_url,
            cover_url,
            ..
        } => {
            check_url(video_url, "media_url_invalid")?;
            if let Some(cover) = cover_url {
                check_url(cover, "media_url_invalid")?;
            }
        }
        InstagramKind::Story(media) => {
            let url = match media {
                StoryMedia::Image { url } | StoryMedia::Video { url } => url,
            };
            check_url(url, "media_url_invalid")?;
            if !post.caption.is_empty() {
                return Err(refuse("story_has_no_caption", "a story has no caption"));
            }
            if !post.collaborators.is_empty() {
                return Err(refuse(
                    "story_has_no_collaborators",
                    "a story has no collaborators",
                ));
            }
        }
        InstagramKind::Carousel(items) => {
            if !(2..=CAROUSEL_MAX_ITEMS).contains(&items.len()) {
                return Err(refuse(
                    "carousel_size",
                    "a carousel holds 2 to 10 images and videos",
                ));
            }
            for item in items {
                match item {
                    CarouselItem::Image { url, alt_text } => {
                        check_url(url, "media_url_invalid")?;
                        check_alt(alt_text)?;
                    }
                    CarouselItem::Video { url } => check_url(url, "media_url_invalid")?,
                }
            }
        }
    }
    Ok(())
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The 7-digit error subcode named in a container's `status` text (`2207026`), as `meta_<subcode>`.
fn code_in_status(status: &str) -> String {
    let digits: Vec<char> = status.chars().collect();
    let mut i = 0;
    while i + 7 <= digits.len() {
        let window: String = digits[i..i + 7].iter().collect();
        if window.starts_with("2207") && window.chars().all(|c| c.is_ascii_digit()) {
            return format!("meta_{window}");
        }
        i += 1;
    }
    "container_error".to_string()
}

impl Instagram {
    /// `POST /{ig-user}/media` with `fields` and the token: one container.
    async fn post_container(
        &self,
        access: &Secret<String>,
        user_id: &str,
        mut fields: Vec<(&'static str, String)>,
    ) -> Result<ContainerId, SdkError> {
        fields.push(("access_token", access.expose().clone()));
        let pairs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Upload,
                Method::POST,
                &self.checked_path(user_id.as_ref(), "/media")?,
            )
            .secret(access.expose())
            .form(&pairs)
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        string_field(&value, "id").map(ContainerId).ok_or_else(|| {
            answer.malformed("container_id_missing", "the answer has no container id")
        })
    }

    /// Makes the container of a post (a carousel: its item containers first, then the parent). A
    /// post Instagram would refuse is refused here, before any request ([`check_post`]).
    ///
    /// The parent of a carousel is made right after its items. A **video** item is processed by
    /// Instagram for a while, and a parent made over an item that is not `FINISHED` is refused: wait
    /// for the items yourself (`container_status`), or use [`Instagram::publish`] and
    /// [`Instagram::publish_saved`], which wait for each video item.
    pub async fn create_container(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &InstagramPost,
    ) -> Result<ContainerId, SdkError> {
        self.create_container_with(access, user_id, post, None)
            .await
    }

    async fn create_container_with(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &InstagramPost,
        child_wait: Option<&PublishWait>,
    ) -> Result<ContainerId, SdkError> {
        check_post(post)?;
        let mut common: Vec<(&'static str, String)> = Vec::new();
        if !post.caption.is_empty() {
            common.push(("caption", post.caption.clone()));
        }
        if !post.collaborators.is_empty() {
            common.push((
                "collaborators",
                serde_json::to_string(&post.collaborators).unwrap_or_default(),
            ));
        }
        if let Some(id) = &post.location_id {
            common.push(("location_id", id.clone()));
        }
        let fields = match &post.kind {
            InstagramKind::Image { url, alt_text } => {
                let mut fields = vec![("image_url", url.clone())];
                if let Some(alt) = alt_text {
                    fields.push(("alt_text", alt.clone()));
                }
                fields
            }
            InstagramKind::Reel {
                video_url,
                cover_url,
                thumb_offset_ms,
                share_to_feed,
                audio_name,
            } => {
                let mut fields = vec![
                    ("media_type", "REELS".to_string()),
                    ("video_url", video_url.clone()),
                    ("share_to_feed", share_to_feed.to_string()),
                ];
                if let Some(cover) = cover_url {
                    fields.push(("cover_url", cover.clone()));
                }
                if let Some(offset) = thumb_offset_ms {
                    fields.push(("thumb_offset", offset.to_string()));
                }
                if let Some(name) = audio_name {
                    fields.push(("audio_name", name.clone()));
                }
                fields
            }
            InstagramKind::Story(StoryMedia::Image { url }) => vec![
                ("media_type", "STORIES".to_string()),
                ("image_url", url.clone()),
            ],
            InstagramKind::Story(StoryMedia::Video { url }) => vec![
                ("media_type", "STORIES".to_string()),
                ("video_url", url.clone()),
            ],
            InstagramKind::Carousel(items) => {
                let mut children = Vec::with_capacity(items.len());
                for item in items {
                    let mut fields: Vec<(&'static str, String)> =
                        vec![("is_carousel_item", "true".to_string())];
                    match item {
                        CarouselItem::Image { url, alt_text } => {
                            fields.push(("image_url", url.clone()));
                            if let Some(alt) = alt_text {
                                fields.push(("alt_text", alt.clone()));
                            }
                        }
                        CarouselItem::Video { url } => {
                            fields.push(("media_type", "VIDEO".to_string()));
                            fields.push(("video_url", url.clone()));
                        }
                    }
                    let child = self.post_container(access, user_id, fields).await?;
                    if let (CarouselItem::Video { .. }, Some(wait)) = (item, child_wait) {
                        self.wait_until_ready(access, &child, wait).await?;
                    }
                    children.push(child.0);
                }
                vec![
                    ("media_type", "CAROUSEL".to_string()),
                    ("children", children.join(",")),
                ]
            }
        };
        let mut all = fields;
        all.extend(common);
        self.post_container(access, user_id, all).await
    }

    /// What a container is doing: `GET /{container}?fields=status_code,status`.
    pub async fn container_status(
        &self,
        access: &Secret<String>,
        container: &ContainerId,
    ) -> Result<ContainerStatus, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(container.0.as_ref(), "")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", "status_code,status"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let Some(word) = value.get("status_code").and_then(Value::as_str) else {
            return Err(answer.malformed("status_missing", "the answer has no status_code"));
        };
        Ok(match word {
            "IN_PROGRESS" => ContainerStatus::InProgress,
            "FINISHED" => ContainerStatus::Finished,
            "PUBLISHED" => ContainerStatus::Published,
            "EXPIRED" => ContainerStatus::Expired,
            "ERROR" => ContainerStatus::Error {
                code: code_in_status(value.get("status").and_then(Value::as_str).unwrap_or("")),
            },
            other => ContainerStatus::Unknown {
                word: other.to_string(),
            },
        })
    }

    /// Publishes a container that is `FINISHED`: `POST /{ig-user}/media_publish`. The `Commit`
    /// phase: sent once. See the module text for what an unknown outcome leaves to the caller.
    pub async fn publish_container(
        &self,
        access: &Secret<String>,
        user_id: &str,
        container: &ContainerId,
    ) -> Result<MediaId, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.checked_path(user_id.as_ref(), "/media_publish")?,
            )
            .secret(access.expose())
            .no_retry()
            .form(&[
                ("creation_id", container.0.as_str()),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        string_field(&value, "id")
            .map(MediaId)
            .ok_or_else(|| answer.malformed("media_id_missing", "the answer has no media id"))
    }

    /// Asks until the container is `FINISHED`. A container that failed or expired is a refusal
    /// (nothing was posted); one still `IN_PROGRESS` after `wait.max_polls` calls is retryable.
    pub async fn wait_until_ready(
        &self,
        access: &Secret<String>,
        container: &ContainerId,
        wait: &PublishWait,
    ) -> Result<(), SdkError> {
        let polls = wait.max_polls.max(1);
        for poll in 1..=polls {
            match self.container_status(access, container).await? {
                ContainerStatus::Finished => return Ok(()),
                ContainerStatus::Published => {
                    return Err(refuse(
                        "container_already_published",
                        "the container was already published",
                    ));
                }
                ContainerStatus::Expired => {
                    return Err(refuse(
                        "container_expired",
                        "the container was not published within 24 hours",
                    ));
                }
                ContainerStatus::Error { code } => {
                    return Err(refuse(&code, "Instagram could not process the media"));
                }
                _ => {}
            }
            if poll < polls {
                tokio::time::sleep(wait.interval).await;
            }
        }
        Err(SdkError::new(
            PLATFORM,
            Phase::Upload,
            ErrorClass::Retryable,
            "container_not_ready",
            "the container was still being processed when the wait ended",
            &[],
        ))
    }

    /// Makes a post: the container, the wait, the publish. The container id is not saved: use
    /// [`Instagram::publish_saved`] to keep it before the publish.
    pub async fn publish(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &InstagramPost,
        wait: &PublishWait,
    ) -> Result<PublishedPost, PublishFailure> {
        self.publish_saved(access, user_id, post, wait, &NoSink)
            .await
    }

    /// Makes a post and awaits `sink` after the container exists and before the wait and the
    /// publish. A sink that fails ends the publish with nothing posted: the error is
    /// `container_not_saved` (retryable) and carries the container.
    pub async fn publish_saved(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &InstagramPost,
        wait: &PublishWait,
        sink: &dyn ContainerSink,
    ) -> Result<PublishedPost, PublishFailure> {
        let container = self
            .create_container_with(access, user_id, post, Some(wait))
            .await
            .map_err(|error| PublishFailure {
                error,
                container_id: None,
            })?;
        let failure = |error: SdkError| PublishFailure {
            error,
            container_id: Some(container.0.clone()),
        };
        let record = ContainerRecord {
            user_id: user_id.to_string(),
            container_id: container.clone(),
        };
        if sink.container_made(&record).await.is_err() {
            return Err(failure(SdkError::new(
                PLATFORM,
                Phase::Upload,
                ErrorClass::Retryable,
                "container_not_saved",
                "the container could not be kept, so nothing was published",
                &[],
            )));
        }
        self.wait_until_ready(access, &container, wait)
            .await
            .map_err(failure)?;
        let media_id = self
            .publish_container(access, user_id, &container)
            .await
            .map_err(failure)?;
        Ok(PublishedPost {
            media_id,
            container_id: container,
        })
    }
}
