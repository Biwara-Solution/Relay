//! Bluesky: creating the post.
//!
//! `POST <service>/xrpc/com.atproto.repo.createRecord { repo: <did>, collection:
//! "app.bsky.feed.post", record }` answers `{ uri, cid }`. The record holds `$type`, `text`,
//! `createdAt` (RFC 3339 with a trailing `Z`, which the guide prefers over `+00:00`), the
//! facets and the embed; `alt` of an image is required but may be an empty string
//! (<https://atproto.com/blog/create-post>, read 15 Nov 2026). The video embed is `{ video:
//! <blob>, aspectRatio: { width, height } }` with the aspect ratio required
//! (<https://bsky.network/docs/about-bluesky-content/video/>).
//!
//! This is the one Commit-phase request: it is sent once, whatever happens.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::blob::BlobRef;
use super::errors::{PLATFORM, error_reader};
use super::facets::{Facet, text_facets};
use super::reply::ReplyRef;
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::token::BlueskyCredential;

/// The collection of a post.
pub const POST_COLLECTION: &str = "app.bsky.feed.post";

/// One image of a post with its alt text (`""` is allowed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageEmbed {
    pub blob: BlobRef,
    pub alt: String,
}

/// What a post carries besides its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Embed {
    Images(Vec<ImageEmbed>),
    Video {
        blob: BlobRef,
        width: u32,
        height: u32,
        alt: Option<String>,
    },
}

/// A post to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostRecord {
    pub text: String,
    pub facets: Vec<Facet>,
    pub embed: Option<Embed>,
    /// Set when the post is a reply (a part of a thread).
    pub reply: Option<ReplyRef>,
}

impl PostRecord {
    /// A post with `text`; the link and hashtag facets are made from the text. Mentions need a
    /// request to resolve their handles: add them with [`PostRecord::with_mentions`].
    pub fn new(text: &str) -> PostRecord {
        PostRecord {
            text: text.to_string(),
            facets: text_facets(text),
            embed: None,
            reply: None,
        }
    }

    /// Adds mention facets (from [`super::facets::mention_facets`]). A facet that overlaps one the
    /// post already has is left out; the facets stay in text order.
    pub fn with_mentions(mut self, mentions: Vec<Facet>) -> PostRecord {
        for mention in mentions {
            let overlaps = self.facets.iter().any(|facet| {
                mention.index.byte_start < facet.index.byte_end
                    && facet.index.byte_start < mention.index.byte_end
            });
            if !overlaps {
                self.facets.push(mention);
            }
        }
        self.facets.sort_by_key(|facet| facet.index.byte_start);
        self
    }

    pub fn with_embed(mut self, embed: Embed) -> PostRecord {
        self.embed = Some(embed);
        self
    }

    /// The record as the lexicon writes it.
    pub fn to_json(&self, created_at: DateTime<Utc>) -> Value {
        let mut record = json!({
            "$type": POST_COLLECTION,
            "text": self.text,
            "createdAt": created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        });
        if !self.facets.is_empty() {
            record["facets"] = serde_json::to_value(&self.facets).unwrap_or(Value::Null);
        }
        if let Some(reply) = &self.reply {
            record["reply"] = serde_json::to_value(reply).unwrap_or(Value::Null);
        }
        match &self.embed {
            None => {}
            Some(Embed::Images(images)) => {
                let items: Vec<Value> = images
                    .iter()
                    .map(|image| json!({ "alt": image.alt, "image": image.blob }))
                    .collect();
                record["embed"] = json!({ "$type": "app.bsky.embed.images", "images": items });
            }
            Some(Embed::Video {
                blob,
                width,
                height,
                alt,
            }) => {
                let mut embed = json!({
                    "$type": "app.bsky.embed.video",
                    "video": blob,
                    "aspectRatio": { "width": width, "height": height },
                });
                if let Some(alt) = alt
                    && !alt.is_empty()
                {
                    embed["alt"] = Value::String(alt.clone());
                }
                record["embed"] = embed;
            }
        }
        record
    }
}

/// The AT-URI and CID of a created post.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct CreatedPost {
    pub uri: String,
    pub cid: String,
}

/// The address of a post on bsky.app: `https://bsky.app/profile/<handle>/post/<rkey>`.
pub fn post_url(handle: &str, uri: &str) -> Option<String> {
    let rkey = uri.rsplit('/').next().filter(|rkey| !rkey.is_empty())?;
    let handle = handle.trim_start_matches('@');
    if handle.is_empty() {
        return None;
    }
    Some(format!("https://bsky.app/profile/{handle}/post/{rkey}"))
}

/// Creates the post. The request is in the Commit phase: any failure that does not prove
/// the platform refused it leaves the outcome unknown, and nothing here repeats it.
pub async fn create_post(
    http: &Http,
    session: &BlueskyCredential,
    record: &PostRecord,
) -> Result<CreatedPost, SdkError> {
    let base = validate_service(&session.service).map_err(|error| {
        SdkError::refused(
            PLATFORM,
            Phase::Commit,
            &error.code,
            "the service is not valid",
        )
    })?;
    let body = json!({
        "repo": session.did,
        "collection": POST_COLLECTION,
        "record": record.to_json(http.clock().now()),
    });
    let answer = http
        .request(
            PLATFORM,
            Phase::Commit,
            Method::POST,
            &xrpc(base.as_str(), "com.atproto.repo.createRecord"),
        )
        .bearer(&session.access_jwt)
        .timeout(Duration::from_secs(60))
        .no_retry()
        .json(&body)
        .send(error_reader)
        .await?;
    let created: CreatedPost = answer.json()?;
    if !created.uri.starts_with("at://") || created.cid.is_empty() {
        return Err(answer.malformed("record_malformed", "the create answer is not usable"));
    }
    Ok(created)
}
