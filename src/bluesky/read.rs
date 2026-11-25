//! Bluesky: reading a post back.
//!
//! Reconcile asks `com.atproto.repo.getRecord?repo=<did>&collection=app.bsky.feed.post&rkey=`
//! for the stored AT-URI: a record means the post exists, `RecordNotFound` means it does not
//! (it may have been deleted). A publish whose answer was lost has no URI, so nothing can be
//! read for it. A deterministic `rkey` could make creation idempotent, but the lexicon's key
//! rule is not confirmed on an official page, so it is not used.

use reqwest::Method;
use serde_json::Value;

use super::errors::{PLATFORM, error_reader};
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;

/// The parts of an `at://<did>/<collection>/<rkey>` address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtUri {
    pub repo: String,
    pub collection: String,
    pub rkey: String,
}

/// Splits an AT-URI; `None` for anything that is not `at://repo/collection/rkey`.
pub fn parse_at_uri(uri: &str) -> Option<AtUri> {
    let rest = uri.strip_prefix("at://")?;
    let mut parts = rest.split('/');
    let repo = parts.next().filter(|p| !p.is_empty())?;
    let collection = parts.next().filter(|p| !p.is_empty())?;
    let rkey = parts.next().filter(|p| !p.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    Some(AtUri {
        repo: repo.to_string(),
        collection: collection.to_string(),
        rkey: rkey.to_string(),
    })
}

/// What the read found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordReading {
    Found { uri: String, cid: Option<String> },
    NotFound,
}

/// Reads one record. No sign-in is needed (the repo is public), so none is sent.
pub async fn get_record(
    http: &Http,
    service: &str,
    at_uri: &str,
) -> Result<RecordReading, SdkError> {
    let Some(parsed) = parse_at_uri(at_uri) else {
        return Err(SdkError::refused(
            PLATFORM,
            Phase::Read,
            "bad_record_id",
            "the stored post address is not an AT-URI",
        ));
    };
    let base = validate_service(service)?;
    let result = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::GET,
            &xrpc(base.as_str(), "com.atproto.repo.getRecord"),
        )
        .query(&[
            ("repo", parsed.repo.as_str()),
            ("collection", parsed.collection.as_str()),
            ("rkey", parsed.rkey.as_str()),
        ])
        .send(error_reader)
        .await;
    match result {
        Ok(answer) => {
            let value: Value = answer.json()?;
            let uri = value
                .get("uri")
                .and_then(Value::as_str)
                .unwrap_or(at_uri)
                .to_string();
            let cid = value.get("cid").and_then(Value::as_str).map(str::to_string);
            Ok(RecordReading::Found { uri, cid })
        }
        Err(error) if error.code == "record_not_found" => Ok(RecordReading::NotFound),
        Err(error) => Err(error),
    }
}
