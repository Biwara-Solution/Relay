//! Threads: publishing a post.
//!
//! T6 (<https://developers.facebook.com/documentation/threads/posts>, read 20 Nov 2026): a post is
//! made in two calls. `POST /{user}/threads` creates a **container** (`media_type` `TEXT`, `IMAGE`,
//! `VIDEO` or `CAROUSEL`, with `text`, `image_url`, `video_url`) and answers `{"id"}`;
//! `POST /{user}/threads_publish` with `creation_id` publishes it and answers `{"id"}` of the post.
//! A carousel is a container per item (`is_carousel_item=true`) and a parent
//! (`media_type=CAROUSEL`, `children=<ids>`, 2 to 20 of them). The container is made from a **public
//! URL**; Threads fetches the media itself. A container that is not published within 24 hours
//! expires.
//!
//! T7 (<https://developers.facebook.com/documentation/threads/troubleshooting>):
//! `GET /{container}?fields=status,error_message` answers `IN_PROGRESS`, `FINISHED`, `PUBLISHED`,
//! `ERROR` or `EXPIRED`; the page advises asking once a minute, for at most five minutes, and the
//! posts page advises waiting about 30 seconds before publishing. The error messages are
//! `FAILED_DOWNLOADING_VIDEO`, `FAILED_PROCESSING_AUDIO`, `FAILED_PROCESSING_VIDEO`,
//! `INVALID_ASPEC_RATIO` (sic), `INVALID_BIT_RATE`, `INVALID_DURATION`, `INVALID_FRAME_RATE`,
//! `INVALID_AUDIO_CHANNELS`, `INVALID_AUDIO_CHANNEL_LAYOUT` and `UNKNOWN`; each names a problem
//! with the file, so each is a refusal (the code is the message in snake_case).
//!
//! # Phases
//!
//! Creating a container posts nothing (phase `Upload`: it may be repeated, and an extra container
//! is harmless). `threads_publish` is the `Commit` phase and is never repeated by the HTTP layer: a
//! `5xx` or a lost answer ends `OutcomeUnknown`.
//!
//! **Publishing the same container again is safe.** No documentation page says what
//! `threads_publish` does when it is called twice with one container. The live round of
//! 20 Nov 2026 called it a second time and got `Ok` with **the same post id** (so the same post;
//! one observation on one account, and the documentation may still change). So after an unknown
//! outcome the caller calls [`Threads::publish_container`] again with the same container: it
//! answers the post id whether or not the first call had worked. Before that the caller may ask
//! [`Threads::container_status`] (`PUBLISHED` means the post exists) and [`Threads::recent_posts`].
//! A container that has expired (24 hours) cannot be published and needs a new post.
//! [`PublishFailure::container_id`] carries the container for that.

use std::fmt;
use std::time::Duration;

use reqwest::Method;
use serde_json::Value;
use url::Url;

use super::rules::{LINK_LIMIT, MAX_CAROUSEL_ITEMS, TEXT_MAX_CHARS, topic_tag_problem};
use super::{PLATFORM, Threads, errors};
use crate::error::{ErrorClass, Phase, SdkError, snake_case};
use crate::secret::Secret;

/// The id Threads gave a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerId(pub String);

/// The id of a published post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostId(pub String);

/// Who may reply (`reply_control`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReplyControl {
    Everyone,
    AccountsYouFollow,
    MentionedOnly,
    ParentPostAuthorOnly,
    FollowersOnly,
}

impl ReplyControl {
    /// The value the API takes.
    pub fn as_str(self) -> &'static str {
        match self {
            ReplyControl::Everyone => "everyone",
            ReplyControl::AccountsYouFollow => "accounts_you_follow",
            ReplyControl::MentionedOnly => "mentioned_only",
            ReplyControl::ParentPostAuthorOnly => "parent_post_author_only",
            ReplyControl::FollowersOnly => "followers_only",
        }
    }
}

/// A file of a post, named by the public URL Threads fetches it from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadsMedia {
    /// A JPEG or PNG. `alt_text` is at most 1000 characters.
    Image {
        url: String,
        alt_text: Option<String>,
    },
    Video {
        url: String,
    },
}

impl ThreadsMedia {
    fn url(&self) -> &str {
        match self {
            ThreadsMedia::Image { url, .. } | ThreadsMedia::Video { url } => url,
        }
    }
}

/// A post to make. No media is a text post, one file is an image or a video post, two to twenty
/// are a carousel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadsPost {
    pub text: String,
    pub media: Vec<ThreadsMedia>,
    /// The id of the post this one replies to (needs `threads_manage_replies`).
    pub reply_to_id: Option<String>,
    pub reply_control: Option<ReplyControl>,
    /// One topic tag, 1 to 50 characters, no period and no ampersand.
    pub topic_tag: Option<String>,
    /// A link shown as a card; for a text post only.
    pub link_attachment: Option<String>,
    /// The id of a post to quote.
    pub quote_post_id: Option<String>,
    /// A poll: 2 to 4 options of 1 to 25 characters each. A poll goes on a text-only post.
    pub poll: Option<Vec<String>>,
    /// Long-form text of up to 10,000 characters, shown behind the post (a "text attachment"). A text
    /// post only; not with a poll.
    pub text_attachment: Option<String>,
    /// The id of a GIPHY GIF. A text post only; not with a poll or a text attachment.
    pub gif_id: Option<String>,
    /// Replies must be approved before they show (`enable_reply_approvals`). Not on a ghost post.
    pub enable_reply_approvals: bool,
    /// A ghost post: visible to others for 24 hours only (`is_ghost_post`).
    pub ghost: bool,
    /// A place from the location search (`location_id`).
    pub location_id: Option<String>,
    /// The media is hidden behind a spoiler (`is_spoiler_media`).
    pub spoiler_media: bool,
    /// The post is marked as made with AI (`is_made_with_ai`).
    pub made_with_ai: bool,
}

impl ThreadsPost {
    /// A text post.
    pub fn text(text: &str) -> ThreadsPost {
        ThreadsPost {
            text: text.to_string(),
            ..ThreadsPost::default()
        }
    }
}

/// What a container is doing (T7).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContainerStatus {
    /// Threads is still fetching and processing the media.
    InProgress,
    /// Ready to publish.
    Finished,
    /// Already published.
    Published,
    /// Not published within 24 hours: make a new container.
    Expired,
    /// Failed; the code is Threads' `error_message` in snake_case (`failed_downloading_video`).
    Error { code: String },
    /// A status word this code does not know.
    Unknown { word: String },
}

/// How long a publish waits for the container (T7 advises about once a minute for five minutes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishWait {
    /// The pause between two status calls.
    pub interval: Duration,
    /// How many status calls at most.
    pub max_polls: u32,
}

impl Default for PublishWait {
    fn default() -> PublishWait {
        PublishWait {
            interval: Duration::from_secs(15),
            max_polls: 20,
        }
    }
}

/// A post that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublishedPost {
    pub post_id: PostId,
    pub container_id: ContainerId,
}

/// A publish that did not end with a post: what failed, and the container if one was made, so the
/// caller can ask what became of it.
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

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Upload, code, message)
}

/// The links of a text: the words that start with `http://` or `https://`, once each.
fn links_in(text: &str) -> Vec<&str> {
    let mut links: Vec<&str> = text
        .split_whitespace()
        .filter(|word| word.starts_with("http://") || word.starts_with("https://"))
        .collect();
    links.sort_unstable();
    links.dedup();
    links
}

fn check_url(url: &str) -> Result<(), SdkError> {
    match Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some() => {
            Ok(())
        }
        _ => Err(refuse(
            "media_url_invalid",
            "a media address is not a public http or https URL",
        )),
    }
}

/// Refuses, before any request, a post Threads would refuse.
pub fn check_post(post: &ThreadsPost) -> Result<(), SdkError> {
    let has_text = !post.text.trim().is_empty();
    if !has_text && post.media.is_empty() && post.quote_post_id.is_none() {
        return Err(refuse("empty", "a post needs text or media"));
    }
    if post.text.chars().count() > TEXT_MAX_CHARS {
        return Err(refuse(
            "text_too_long",
            "the text is longer than 500 characters",
        ));
    }
    if post.media.len() > MAX_CAROUSEL_ITEMS {
        return Err(refuse(
            "too_many_media",
            "a carousel holds at most 20 images and videos",
        ));
    }
    for media in &post.media {
        check_url(media.url())?;
        if let ThreadsMedia::Image {
            alt_text: Some(alt),
            ..
        } = media
            && alt.chars().count() > 1000
        {
            return Err(refuse(
                "alt_text_too_long",
                "an alt text is at most 1000 characters",
            ));
        }
    }
    if let Some(tag) = &post.topic_tag
        && let Some(problem) = topic_tag_problem(tag)
    {
        return Err(refuse("topic_tag_invalid", problem));
    }
    if let Some(link) = &post.link_attachment {
        if !post.media.is_empty() {
            return Err(refuse(
                "link_attachment_needs_text_post",
                "a link card can be attached to a text post only",
            ));
        }
        check_url(link)
            .map_err(|_| refuse("link_invalid", "the link is not an http or https URL"))?;
    }
    let mut links = links_in(&post.text);
    if let Some(link) = post.link_attachment.as_deref()
        && !links.contains(&link)
    {
        links.push(link);
    }
    if links.len() > LINK_LIMIT {
        return Err(refuse(
            "link_limit_exceeded",
            "a post holds at most 5 links",
        ));
    }
    if let Some(options) = &post.poll {
        if !(2..=4).contains(&options.len()) {
            return Err(refuse("poll_options", "a poll has 2 to 4 options"));
        }
        if options
            .iter()
            .any(|o| o.chars().count() == 0 || o.chars().count() > 25)
        {
            return Err(refuse(
                "poll_option_length",
                "a poll option is 1 to 25 characters",
            ));
        }
    }
    if let Some(attachment) = &post.text_attachment {
        let length = attachment.chars().count();
        if length == 0 || length > 10_000 {
            return Err(refuse(
                "text_attachment_length",
                "a text attachment is 1 to 10000 characters",
            ));
        }
    }
    if let Some(id) = &post.gif_id
        && id.trim().is_empty()
    {
        return Err(refuse("gif_invalid", "the GIF id is empty"));
    }
    let text_only_features = [
        ("a poll", post.poll.is_some()),
        ("a text attachment", post.text_attachment.is_some()),
        ("a GIF", post.gif_id.is_some()),
    ];
    let used: Vec<&str> = text_only_features
        .iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| *name)
        .collect();
    if !used.is_empty() && !post.media.is_empty() {
        return Err(refuse(
            "text_only_feature_with_media",
            "a poll, a text attachment and a GIF go on a text-only post",
        ));
    }
    if used.len() > 1 {
        return Err(refuse(
            "text_only_features_combined",
            "a poll, a text attachment and a GIF cannot be combined",
        ));
    }
    if post.ghost && post.enable_reply_approvals {
        return Err(refuse(
            "ghost_with_reply_approvals",
            "reply approvals are not allowed on a ghost post",
        ));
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

impl Threads {
    /// `POST /{user}/threads` with `fields` and the token: one container.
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
                &self.versioned(&format!("/{user_id}/threads")),
            )
            .secret(access.expose())
            .form(&pairs)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        string_field(&value, "id").map(ContainerId).ok_or_else(|| {
            answer.malformed("container_id_missing", "the answer has no container id")
        })
    }

    /// Makes the container of a post (a carousel: its item containers first, then the parent).
    /// A post Threads would refuse is refused here, before any request ([`check_post`]).
    pub async fn create_container(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &ThreadsPost,
    ) -> Result<ContainerId, SdkError> {
        check_post(post)?;
        let mut common: Vec<(&'static str, String)> = Vec::new();
        if !post.text.is_empty() {
            common.push(("text", post.text.clone()));
        }
        if let Some(id) = &post.reply_to_id {
            common.push(("reply_to_id", id.clone()));
        }
        if let Some(control) = post.reply_control {
            common.push(("reply_control", control.as_str().to_string()));
        }
        if let Some(tag) = &post.topic_tag {
            common.push(("topic_tag", tag.clone()));
        }
        if let Some(link) = &post.link_attachment {
            common.push(("link_attachment", link.clone()));
        }
        if let Some(id) = &post.quote_post_id {
            common.push(("quote_post_id", id.clone()));
        }
        if let Some(options) = &post.poll {
            let letters = ["option_a", "option_b", "option_c", "option_d"];
            let mut object = serde_json::Map::new();
            for (letter, option) in letters.iter().zip(options) {
                object.insert((*letter).to_string(), Value::String(option.clone()));
            }
            common.push(("poll_attachment", Value::Object(object).to_string()));
        }
        if let Some(text) = &post.text_attachment {
            common.push((
                "text_attachment",
                serde_json::json!({ "plaintext": text }).to_string(),
            ));
        }
        if let Some(id) = &post.gif_id {
            common.push((
                "gif_attachment",
                serde_json::json!({ "gif_id": id, "provider": "GIPHY" }).to_string(),
            ));
        }
        if post.enable_reply_approvals {
            common.push(("enable_reply_approvals", "true".to_string()));
        }
        if post.ghost {
            common.push(("is_ghost_post", "true".to_string()));
        }
        if let Some(id) = &post.location_id {
            common.push(("location_id", id.clone()));
        }
        if post.spoiler_media {
            common.push(("is_spoiler_media", "true".to_string()));
        }
        if post.made_with_ai {
            common.push(("is_made_with_ai", "true".to_string()));
        }
        match post.media.as_slice() {
            [] => {
                let mut fields = vec![("media_type", "TEXT".to_string())];
                fields.extend(common);
                self.post_container(access, user_id, fields).await
            }
            [single] => {
                let mut fields = media_fields(single, false);
                fields.extend(common);
                self.post_container(access, user_id, fields).await
            }
            items => {
                let mut children = Vec::with_capacity(items.len());
                for item in items {
                    let id = self
                        .post_container(access, user_id, media_fields(item, true))
                        .await?;
                    children.push(id.0);
                }
                let mut fields = vec![
                    ("media_type", "CAROUSEL".to_string()),
                    ("children", children.join(",")),
                ];
                fields.extend(common);
                self.post_container(access, user_id, fields).await
            }
        }
    }

    /// What a container is doing: `GET /{container}?fields=status,error_message`.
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
                &self.versioned(&format!("/{}", container.0)),
            )
            .secret(access.expose())
            .query(&[
                ("fields", "status,error_message"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(word) = value.get("status").and_then(Value::as_str) else {
            return Err(answer.malformed("status_missing", "the answer has no status"));
        };
        Ok(match word {
            "IN_PROGRESS" => ContainerStatus::InProgress,
            "FINISHED" => ContainerStatus::Finished,
            "PUBLISHED" => ContainerStatus::Published,
            "EXPIRED" => ContainerStatus::Expired,
            "ERROR" => ContainerStatus::Error {
                code: value
                    .get("error_message")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                    .map(snake_case)
                    .unwrap_or_else(|| "container_error".to_string()),
            },
            other => ContainerStatus::Unknown {
                word: other.to_string(),
            },
        })
    }

    /// Publishes a container that is `FINISHED`: `POST /{user}/threads_publish`. The `Commit`
    /// phase: sent once. See the module text for what an unknown outcome leaves to the caller.
    pub async fn publish_container(
        &self,
        access: &Secret<String>,
        user_id: &str,
        container: &ContainerId,
    ) -> Result<PostId, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.versioned(&format!("/{user_id}/threads_publish")),
            )
            .secret(access.expose())
            .no_retry()
            .form(&[
                ("creation_id", container.0.as_str()),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        string_field(&value, "id")
            .map(PostId)
            .ok_or_else(|| answer.malformed("post_id_missing", "the answer has no post id"))
    }

    /// Asks until the container is `FINISHED`. A container that failed or expired is a refusal
    /// (nothing was posted); one still `IN_PROGRESS` after `wait.max_polls` calls is retryable (the
    /// container stays valid for 24 hours: call [`Threads::publish_container`] later).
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
                    return Err(refuse(&code, "Threads could not process the media"));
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

    /// Makes a post: the container, the wait, the publish. Nothing is posted until the last call.
    /// The container id is not saved anywhere: use [`Threads::publish_saved`] to keep it before the
    /// publish, so that a crash cannot lose it.
    pub async fn publish(
        &self,
        access: &Secret<String>,
        user_id: &str,
        post: &ThreadsPost,
        wait: &PublishWait,
    ) -> Result<PublishedPost, PublishFailure> {
        self.publish_saved(access, user_id, post, wait, &super::chain::NoSink)
            .await
    }

    /// Reposts a post: `POST /{post}/repost`. The `Commit` phase, sent once. A repost is a post of
    /// its own (`media_type` `REPOST_FACADE`) and has no numbers.
    pub async fn repost(&self, access: &Secret<String>, post_id: &str) -> Result<PostId, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.versioned(&format!("/{post_id}/repost")),
            )
            .secret(access.expose())
            .no_retry()
            .form(&[("access_token", access.expose().as_str())])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        string_field(&value, "id")
            .map(PostId)
            .ok_or_else(|| answer.malformed("post_id_missing", "the answer has no post id"))
    }
    /// Deletes a post: `DELETE /{post}`. The `Commit` phase, sent once. Threads allows 100 deletes
    /// a day, and the page asks for the permission `threads_delete`.
    pub async fn delete_post(
        &self,
        access: &Secret<String>,
        post_id: &str,
    ) -> Result<(), SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::DELETE,
                &self.versioned(&format!("/{post_id}")),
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
}

/// The fields of one image or video container; `carousel_item` marks a child of a carousel.
fn media_fields(media: &ThreadsMedia, carousel_item: bool) -> Vec<(&'static str, String)> {
    let mut fields = match media {
        ThreadsMedia::Image { url, alt_text } => {
            let mut fields = vec![
                ("media_type", "IMAGE".to_string()),
                ("image_url", url.clone()),
            ];
            if let Some(alt) = alt_text {
                fields.push(("alt_text", alt.clone()));
            }
            fields
        }
        ThreadsMedia::Video { url } => vec![
            ("media_type", "VIDEO".to_string()),
            ("video_url", url.clone()),
        ],
    };
    if carousel_item {
        fields.push(("is_carousel_item", "true".to_string()));
    }
    fields
}
