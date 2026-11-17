//! LinkedIn: creating the post.
//!
//! Docs read 15 Nov 2026:
//! <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/posts-api>
//! and the multi-image page
//! <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/multiimage-post-api>.
//!
//! `POST /rest/posts` with `author`, `commentary`, `visibility`, `distribution`
//! (`feedDistribution: MAIN_FEED`, empty `targetEntities` and `thirdPartyDistributionChannels`),
//! `content`, `lifecycleState: PUBLISHED` and `isReshareDisabledByAuthor` answers `201` with an
//! empty body; the id of the post is in the `x-restli-id` header (`urn:li:share:...` or
//! `urn:li:ugcPost:...`). One image is `content.media {id, altText}`, two to twenty are
//! `content.multiImage.images [{id, altText}]`, a video is `content.media {id}`, a document (the
//! carousel PDF) is `content.media {id, title}`
//! (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/documents-api>,
//! "Create Document content", read 15 Nov 2026). A `201` without
//! the header is a post that exists and cannot be named: `OutcomeUnknown`. This is the only
//! request of the module in the Commit phase, and it is never sent twice.
//!
//! Only `PUBLIC` is offered. A blank caption is left out (the error table lists
//! `INVALID_VALUE_BLANK_FIELD`; the required fields it names do not include `commentary`).

use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};

use super::errors::{Api, PLATFORM, api_error};
use super::identity::{is_author, is_urn};
use super::rules::DOCUMENT_TITLE_MAX_CHARS;
use super::text::escape_commentary;
use crate::error::{Phase, SdkError};

/// The longest `altText` LinkedIn takes.
pub const ALT_TEXT_MAX_CHARS: usize = 4086;
/// LinkedIn takes two to twenty images in one post.
pub const MULTI_IMAGE_MIN: usize = 2;
pub const MULTI_IMAGE_MAX: usize = 20;

/// An uploaded image or video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRef {
    /// `urn:li:image:...` or `urn:li:video:...`.
    pub id: String,
    pub alt_text: Option<String>,
}

impl MediaRef {
    pub fn new(id: impl Into<String>) -> MediaRef {
        MediaRef {
            id: id.into(),
            alt_text: None,
        }
    }
}

/// What a post carries besides its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostContent {
    TextOnly,
    Image(MediaRef),
    /// Two to twenty images.
    MultiImage(Vec<MediaRef>),
    Video(MediaRef),
    /// An uploaded document and the title LinkedIn shows with it (1 to 100 characters).
    Document {
        id: String,
        title: String,
    },
}

/// The post to create. `commentary` is plain text: it is escaped for little text here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRequest {
    /// `urn:li:person:...` or `urn:li:organization:...`.
    pub author: String,
    pub commentary: String,
    pub content: PostContent,
}

/// The id of a created post: `urn:li:share:...` or `urn:li:ugcPost:...`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PostUrn(pub String);

impl PostUrn {
    /// `https://www.linkedin.com/feed/update/<urn>/`.
    pub fn public_url(&self) -> String {
        format!("https://www.linkedin.com/feed/update/{}/", self.0)
    }
}

/// True for the id of a post.
pub fn is_post_urn(value: &str) -> bool {
    is_urn(value, "share") || is_urn(value, "ugcPost")
}

fn refused(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Commit, code, message)
}

fn media_json(media: &MediaRef, kind: &str) -> Result<Value, SdkError> {
    if !is_urn(&media.id, kind) {
        return Err(refused("media_urn_invalid", "a media URN is not valid"));
    }
    let mut entry = json!({ "id": media.id });
    if let Some(alt) = &media.alt_text {
        if alt.chars().count() > ALT_TEXT_MAX_CHARS {
            return Err(refused("alt_text_too_long", "an alt text is too long"));
        }
        entry["altText"] = json!(alt);
    }
    Ok(entry)
}

/// The JSON body of the create request, or the local refusal that says why none can be built.
pub fn post_body(request: &PostRequest) -> Result<Value, SdkError> {
    if !is_author(&request.author) {
        return Err(refused(
            "invalid_author",
            "the author is not a member or page URN",
        ));
    }
    let mut body = json!({
        "author": request.author,
        "visibility": "PUBLIC",
        "distribution": {
            "feedDistribution": "MAIN_FEED",
            "targetEntities": [],
            "thirdPartyDistributionChannels": [],
        },
        "lifecycleState": "PUBLISHED",
        "isReshareDisabledByAuthor": false,
    });
    if !request.commentary.trim().is_empty() {
        body["commentary"] = json!(escape_commentary(&request.commentary));
    }
    match &request.content {
        PostContent::TextOnly => {
            if request.commentary.trim().is_empty() {
                return Err(refused("empty_post", "the post has no text and no media"));
            }
        }
        PostContent::Image(image) => {
            body["content"] = json!({ "media": media_json(image, "image")? });
        }
        PostContent::MultiImage(images) => {
            if !(MULTI_IMAGE_MIN..=MULTI_IMAGE_MAX).contains(&images.len()) {
                return Err(refused(
                    "image_count",
                    "LinkedIn takes two to twenty images in one post",
                ));
            }
            let entries = images
                .iter()
                .map(|image| media_json(image, "image"))
                .collect::<Result<Vec<Value>, SdkError>>()?;
            body["content"] = json!({ "multiImage": { "images": entries } });
        }
        PostContent::Video(video) => {
            body["content"] = json!({ "media": media_json(video, "video")? });
        }
        PostContent::Document { id, title } => {
            if !is_urn(id, "document") {
                return Err(refused("media_urn_invalid", "a media URN is not valid"));
            }
            let title = title.trim();
            if title.is_empty() || title.chars().count() > DOCUMENT_TITLE_MAX_CHARS {
                return Err(refused(
                    "document_title_invalid",
                    "the document title is empty or too long",
                ));
            }
            body["content"] = json!({ "media": { "title": title, "id": id } });
        }
    }
    Ok(body)
}

impl Api {
    /// Creates the post. The request is sent once, whatever happens: a failure that does not say
    /// whether the post exists is `OutcomeUnknown`.
    pub async fn create_post(&self, request: &PostRequest) -> Result<PostUrn, SdkError> {
        let body = post_body(request)?;
        let url = self.url("/rest/posts");
        let answer = self
            .call(Phase::Commit, Method::POST, &url)
            .json(&body)
            .timeout(Duration::from_secs(60))
            .send(api_error)
            .await?;
        if !(200..300).contains(&answer.status) {
            return Err(answer.unexpected());
        }
        match answer.header("x-restli-id") {
            Some(id) if is_post_urn(id.trim()) => Ok(PostUrn(id.trim().to_string())),
            _ => Err(answer.malformed(
                "post_id_missing",
                "the post was accepted but its id is not in the answer",
            )),
        }
    }
}
