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

use std::time::Duration;

use chrono::SecondsFormat;
use reqwest::Method;
use serde_json::json;

use super::errors::{PLATFORM, error_reader};
use super::publish::CreatedPost;
use super::reply::strong_ref;
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::token::BlueskyCredential;

/// The collection of a repost.
pub const REPOST_COLLECTION: &str = "app.bsky.feed.repost";

/// Reposts the account's own post at `post_uri`: reads the `cid` of the post, then makes the
/// single `createRecord`. Returns the address and hash of the new repost record.
pub async fn create(
    http: &Http,
    session: &BlueskyCredential,
    post_uri: &str,
) -> Result<CreatedPost, SdkError> {
    let subject = strong_ref(http, session, post_uri).await?;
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
    Ok(created)
}
