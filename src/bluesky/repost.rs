//! Bluesky: reposting one of the account's own posts.
//!
//! A repost is a record of the collection `app.bsky.feed.repost` made with the same
//! `com.atproto.repo.createRecord` call as a post: `{ $type, subject: { uri, cid }, createdAt }`,
//! where `subject` is a strong reference (`com.atproto.repo.strongRef`, lexicon `uri` and `cid`,
//! both required) and `createdAt` is RFC 3339 with a trailing `Z`
//! (<https://atproto.com/specs/lexicon> and the `app.bsky.feed.repost` lexicon of the official
//! `atproto` repository; the API reference pages at `docs.bsky.app` answer `308` to a
//! script-rendered site and could not be read).
//!
//! The delivery core keeps only the AT-URI of a published post, so the `cid` of the post is
//! **read, never assumed**: [`super::reply::strong_ref`] asks `com.atproto.repo.getRecord`, has no
//! side effect, and refuses locally (no HTTP status, nothing written) when the address is not a
//! post of this account, the record is gone, or the answer has no hash.
//!
//! The write is one `createRecord` in the Commit phase, sent once: an answer that is lost or a
//! `5xx` leaves the outcome unknown and nothing here repeats it.
//!
//! A repost is **idempotent**: before the write, the account's own repost records are listed
//! (`com.atproto.repo.listRecords`, newest first, at most [`MAX_LIST_PAGES`] pages of 100) and a
//! record whose `subject` is this post is returned as [`RepostOutcome::AlreadyReposted`] with no
//! write. So a caller that got an unknown answer can simply call again: if the first write landed,
//! the second call finds it instead of reposting twice. A failed listing is an error and nothing is
//! written.

use std::time::Duration;

use chrono::SecondsFormat;
use reqwest::Method;
use serde_json::{Value, json};

use super::errors::{PLATFORM, error_reader};
use super::publish::CreatedPost;
use super::reply::strong_ref;
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::token::BlueskyCredential;

/// The collection of a repost.
pub const REPOST_COLLECTION: &str = "app.bsky.feed.repost";

/// How many pages of the account's reposts are searched for an earlier repost of the post.
pub const MAX_LIST_PAGES: u32 = 5;

/// What a repost call came to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RepostOutcome {
    /// A new repost record was written.
    Created(CreatedPost),
    /// The account had already reposted this post: nothing was written, and the record is the
    /// repost that exists.
    AlreadyReposted(CreatedPost),
}

impl RepostOutcome {
    /// The repost record, new or existing.
    pub fn record(&self) -> &CreatedPost {
        match self {
            RepostOutcome::Created(record) | RepostOutcome::AlreadyReposted(record) => record,
        }
    }
}

/// The account's repost of `post_uri`, if it has one: pages of its repost records, newest first.
async fn find_existing(
    http: &Http,
    session: &BlueskyCredential,
    base: &str,
    post_uri: &str,
) -> Result<Option<CreatedPost>, SdkError> {
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_LIST_PAGES {
        let mut query = vec![
            ("repo", session.did.as_str()),
            ("collection", REPOST_COLLECTION),
            ("limit", "100"),
        ];
        if let Some(cursor) = &cursor {
            query.push(("cursor", cursor.as_str()));
        }
        let answer = http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &xrpc(base, "com.atproto.repo.listRecords"),
            )
            .query(&query)
            .send(error_reader)
            .await?;
        let page: Value = answer.json()?;
        for record in page
            .get("records")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let subject = record.pointer("/value/subject/uri").and_then(Value::as_str);
            let uri = record.get("uri").and_then(Value::as_str);
            let cid = record.get("cid").and_then(Value::as_str);
            if let (Some(subject), Some(uri), Some(cid)) = (subject, uri, cid)
                && subject == post_uri
            {
                return Ok(Some(CreatedPost {
                    uri: uri.to_string(),
                    cid: cid.to_string(),
                }));
            }
        }
        cursor = page
            .get("cursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok(None)
}

/// Reposts the account's own post at `post_uri`: reads the `cid` of the post, looks for a repost
/// the account already made, and only then makes the single `createRecord`. A repost that already
/// exists is returned as [`RepostOutcome::AlreadyReposted`] and nothing is written.
pub async fn create(
    http: &Http,
    session: &BlueskyCredential,
    post_uri: &str,
) -> Result<RepostOutcome, SdkError> {
    let subject = strong_ref(http, session, post_uri).await?;
    let base = validate_service(&session.service).map_err(|error| {
        SdkError::refused(
            PLATFORM,
            Phase::Commit,
            &error.code,
            "the service is not valid",
        )
    })?;
    if let Some(existing) = find_existing(http, session, base.as_str(), post_uri).await? {
        return Ok(RepostOutcome::AlreadyReposted(existing));
    }
    let body = json!({
        "repo": session.did,
        "collection": REPOST_COLLECTION,
        "record": {
            "$type": REPOST_COLLECTION,
            "subject": { "uri": subject.uri, "cid": subject.cid },
            "createdAt": http.clock().now().to_rfc3339_opts(SecondsFormat::Millis, true),
        },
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
        return Err(answer.malformed("record_malformed", "the repost answer is not usable"));
    }
    Ok(RepostOutcome::Created(created))
}
