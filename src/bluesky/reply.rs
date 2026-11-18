//! Bluesky: replies, the parts of a thread.
//!
//! A reply is a post record whose `reply` field holds two strong references,
//! `{ root: { uri, cid }, parent: { uri, cid } }`: `parent` is the post replied to and `root`
//! is the first post of the thread; for a reply to the first post the two are the same
//! (<https://atproto.com/blog/create-post>, "Replies", read 15 Nov 2026). A strong reference
//! carries the record's content hash next to its address
//! (`com.atproto.repo.strongRef`, lexicon `uri` and `cid`, both required, read 15 Nov 2026 on
//! the lexicon source in the official `atproto` repository).
//!
//! The delivery core keeps only the AT-URI of a published post, so the `cid` of each referenced
//! post is **read, never assumed**: `com.atproto.repo.getRecord` answers `uri` and `cid` for a
//! record (lexicon read 15 Nov 2026; `cid` is optional in the answer, so a missing one refuses
//! the reply). The read has no side effect. When it fails, **nothing is written**: a missing
//! record or an unusable answer is a local refusal (no HTTP status in the error), and a read that
//! the platform fails keeps its own class (`Retryable`, `RateLimited`, `AuthExpired`).
//!
//! The write is [`super::publish::create_post`]: one `createRecord`, never repeated.
//!
//! Text limits of a reply are those of a post (300 graphemes and 3000 bytes, UNCONFIRMED on an
//! official page: the `app.bsky.feed.post` lexicon could not be read on 15 Nov 2026, see
//! `rules.rs`). Images in replies are not built: a part is text only.

use serde::Serialize;

use super::errors::PLATFORM;
use super::publish::{CreatedPost, POST_COLLECTION, PostRecord, create_post};
use super::read::{RecordReading, get_record, parse_at_uri};
use super::rules::check_post;
use crate::error::{Phase, SdkError, snake_case};
use crate::http::Http;
use crate::token::BlueskyCredential;

/// A post's address with its content hash: `com.atproto.repo.strongRef`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StrongRef {
    pub uri: String,
    pub cid: String,
}

/// The `reply` field of a post record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplyRef {
    pub root: StrongRef,
    pub parent: StrongRef,
}

/// A read that did not give a usable reference. Local: not one write was made.
fn unreadable(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Read, code, message)
}

/// Reads the `cid` of the post at `at_uri` (a `getRecord`) and returns its strong reference.
///
/// A local refusal says why no reference can be made: the address is not a post of this account
/// (`bad_record_id`, `account_mismatch`), the record is gone (`parent_not_found`) or the answer is
/// unusable (`parent_cid_missing`, `parent_read_failed` for another record). A read that fails
/// (a `5xx`, a `429`, a `401`) returns its own error with its real class. Either way nothing is
/// written.
pub async fn strong_ref(
    http: &Http,
    session: &BlueskyCredential,
    at_uri: &str,
) -> Result<StrongRef, SdkError> {
    let Some(parsed) = parse_at_uri(at_uri).filter(|parsed| parsed.collection == POST_COLLECTION)
    else {
        return Err(unreadable(
            "bad_record_id",
            "the address of the post to reply to is not a post address",
        ));
    };
    if parsed.repo != session.did {
        return Err(unreadable(
            "account_mismatch",
            "the post to reply to belongs to another account",
        ));
    }
    match get_record(http, &session.service, at_uri).await {
        Ok(RecordReading::Found { uri, cid }) => {
            if uri != at_uri {
                return Err(unreadable(
                    "parent_read_failed",
                    "the platform answered with another record",
                ));
            }
            match cid.filter(|cid| !cid.is_empty()) {
                Some(cid) => Ok(StrongRef {
                    uri: at_uri.to_string(),
                    cid,
                }),
                None => Err(unreadable(
                    "parent_cid_missing",
                    "the platform did not give the content hash of the post",
                )),
            }
        }
        Ok(RecordReading::NotFound) => Err(unreadable(
            "parent_not_found",
            "the post to reply to does not exist (any more)",
        )),
        // The read failed for a reason of its own (the server, a limit, the credential): the
        // error keeps its class, status and code so the caller can retry or reconnect. It is a
        // Read-phase error, so nothing was written.
        Err(error) => Err(error),
    }
}

/// Posts `text` as a reply: reads the `cid` of the root and of the parent (one read when they
/// are the same post), then makes the single `createRecord`. The text is checked first; a
/// refusal of the text, or of either read, sends no write.
pub async fn create(
    http: &Http,
    session: &BlueskyCredential,
    text: &str,
    root_uri: &str,
    parent_uri: &str,
) -> Result<CreatedPost, SdkError> {
    if let Err(violation) = check_post(text, &[]) {
        return Err(SdkError::refused(
            PLATFORM,
            Phase::Commit,
            &snake_case(violation.name),
            "the reply breaks a Bluesky rule",
        ));
    }
    let root = strong_ref(http, session, root_uri).await?;
    let parent = if parent_uri == root_uri {
        root.clone()
    } else {
        strong_ref(http, session, parent_uri).await?
    };
    let mut record = PostRecord::new(text);
    record.reply = Some(ReplyRef { root, parent });
    create_post(http, session, &record).await
}
