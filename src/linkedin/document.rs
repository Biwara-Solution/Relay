//! LinkedIn: uploading a document (the carousel PDF) and waiting until it is usable.
//!
//! Docs read 15 Nov 2026:
//! <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/documents-api>.
//!
//! - `POST /rest/documents?action=initializeUpload` with `{initializeUploadRequest:{owner}}`
//!   (a person or organization URN) answers `{value:{uploadUrl, uploadUrlExpiresAt, document}}`.
//!   `SYNCHRONOUS_UPLOAD` is not supported, so the request never asks for it.
//! - The file goes to `uploadUrl` with `PUT`; the page's sample sends the OAuth token
//!   (`Authorization: Bearer`) and answers `201`. Types PPT, PPTX, DOC, DOCX and PDF, at most
//!   100 MB and 300 pages.
//! - `GET /rest/documents/<urn>` answers `status`: `WAITING_UPLOAD`, `PROCESSING`, `AVAILABLE`,
//!   `PROCESSING_FAILED`.
//! - Permissions: for an organization owner the caller needs ADMIN or DSC permission on the page,
//!   for a person owner the caller must be that person; otherwise `403 DOCUMENT_FORBIDDEN`
//!   (`Accessing this document resource is forbidden`), which is a refusal that changes nothing
//!   about the account (code `access_denied`, from the generic reader).
//! - The post that carries the document is `POST /rest/posts` with `content.media {id, title}`
//!   (see `publish`).
//!
//! UNCONFIRMED: the page does not say whether a token that only has `w_member_social` may `GET`
//! a document it owns (the Images page says it may not for images). A poll that answers 403 is
//! therefore an error here, not "assume available": a document nobody saw `AVAILABLE` is never
//! posted. The first real carousel of the owner shows whether the answer is 200.

use std::time::Duration;

use bytes::Bytes;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::errors::{Api, PLATFORM, api_error};
use super::identity::{encode_component, is_author, is_urn};
use super::upload::VideoWait;
use crate::error::{Phase, SdkError};
use crate::http::ApiError;

/// How long a document is waited for: the same 12 requests, 5 seconds apart, as a video (N7).
pub type DocumentWait = VideoWait;

/// An initialised upload: where to send the file and the id the document will have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentInit {
    /// The address of the `PUT`. It is a secret of its call.
    pub upload_url: String,
    /// `urn:li:document:...`.
    pub document: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Init {
    value: InitValue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitValue {
    upload_url: String,
    document: String,
}

/// The generic reader, with the document page's own code for a caller who may not use the
/// document (`DOCUMENT_FORBIDDEN`) read as `access_denied`: a refusal that changes nothing about
/// the account.
fn document_error(status: u16, body: &[u8]) -> ApiError {
    let mut error = api_error(status, body);
    if error.code == "DOCUMENT_FORBIDDEN" {
        error.code = "access_denied".to_string();
    }
    error
}

fn refused(phase: Phase, code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, phase, code, message)
}

/// Registers an upload for `owner` (a member or page URN).
pub async fn initialize_upload(api: &Api, owner: &str) -> Result<DocumentInit, SdkError> {
    if !is_author(owner) {
        return Err(refused(
            Phase::Upload,
            "invalid_owner",
            "the owner is not a member or page URN",
        ));
    }
    let url = api.url("/rest/documents?action=initializeUpload");
    let body = json!({ "initializeUploadRequest": { "owner": owner } });
    let answer = api
        .call(Phase::Upload, Method::POST, &url)
        .json(&body)
        .send(document_error)
        .await?;
    let init: Init = answer.json()?;
    if !is_urn(&init.value.document, "document") {
        return Err(answer.malformed("document_urn_invalid", "the document URN is not valid"));
    }
    Ok(DocumentInit {
        upload_url: init.value.upload_url,
        document: init.value.document,
    })
}

/// Sends the file. The token goes only to an address on LinkedIn's own hosts or to the
/// configured origin (`upload_url_untrusted` otherwise, nothing sent).
pub async fn upload(api: &Api, upload_url: &str, bytes: Bytes) -> Result<(), SdkError> {
    if bytes.is_empty() {
        return Err(refused(
            Phase::Upload,
            "empty_document",
            "the document has no bytes",
        ));
    }
    let put = api
        .image_upload_call(upload_url)?
        .bytes(bytes, "application/octet-stream")
        .timeout(Duration::from_secs(300))
        .send(document_error)
        .await?;
    if !(200..300).contains(&put.status) {
        return Err(put.unexpected());
    }
    Ok(())
}

/// Waits until LinkedIn has processed `document`. `PROCESSING_FAILED` and running out of polls
/// are refusals that carry the answered status (nothing is posted either way).
pub async fn wait_available(
    api: &Api,
    document: &str,
    wait: &DocumentWait,
) -> Result<(), SdkError> {
    if !is_urn(document, "document") {
        return Err(refused(
            Phase::Read,
            "document_urn_invalid",
            "the document URN is not valid",
        ));
    }
    let url = api.url(&format!("/rest/documents/{}", encode_component(document)));
    for poll in 0..wait.max_polls {
        if poll > 0 {
            tokio::time::sleep(wait.interval).await;
        }
        let answer = api
            .call(Phase::Read, Method::GET, &url)
            .send(document_error)
            .await?;
        let value: Value = answer.json()?;
        match value.get("status").and_then(Value::as_str) {
            Some("AVAILABLE") => return Ok(()),
            Some("PROCESSING_FAILED") => {
                return Err(refused(
                    Phase::Read,
                    "document_processing_failed",
                    "LinkedIn could not process the document",
                )
                .with_status(answer.status));
            }
            _ => {}
        }
    }
    Err(refused(
        Phase::Read,
        "document_processing_timeout",
        "LinkedIn is still processing the document",
    )
    .with_status(200))
}
