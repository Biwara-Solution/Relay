//! Bluesky: image blobs.
//!
//! `POST <service>/xrpc/com.atproto.repo.uploadBlob` with the raw bytes, `Content-Type` set to
//! the MIME type and `Content-Length` set, answers `{ "blob": { "$type": "blob", "ref":
//! { "$link": cid }, "mimeType", "size" } }` (<https://atproto.com/specs/blob>, read 15 Nov
//! 2026: clients "should" send both headers; a body that differs from `Content-Length` is
//! rejected; the MIME type and the lexicon limits are checked when a record uses the blob, so an
//! oversize image fails at `createRecord`). An unreferenced blob is deleted after at least one
//! hour, so a failed post leaves nothing behind that needs cleaning.

use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};

use super::errors::{PLATFORM, error_reader};
use super::rules::MAX_IMAGE_BYTES;
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::media::{MediaError, MediaSource};
use crate::token::BlueskyCredential;

/// The link of a blob (its CID).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobLink {
    #[serde(rename = "$link")]
    pub link: String,
}

/// A blob as the lexicon writes it; it goes into a record exactly as the service returned it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    #[serde(rename = "$type")]
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: BlobLink,
    #[serde(rename = "mimeType")]
    pub mime_type: String,
    pub size: u64,
}

#[derive(Deserialize)]
struct UploadWire {
    blob: BlobRef,
}

/// Uploads one image. A file above 1 000 000 bytes is refused here, before any request.
pub async fn upload_blob(
    http: &Http,
    session: &BlueskyCredential,
    media: &dyn MediaSource,
    mime: &str,
) -> Result<BlobRef, SdkError> {
    if media.size() > MAX_IMAGE_BYTES {
        return Err(SdkError::refused(
            PLATFORM,
            Phase::Upload,
            "image_too_big",
            "the image is over 1 000 000 bytes",
        ));
    }
    if media.size() == 0 {
        return Err(SdkError::refused(
            PLATFORM,
            Phase::Upload,
            "image_empty",
            "the image has no bytes",
        ));
    }
    let base = validate_service(&session.service)?;
    let stream = media
        .open()
        .await
        .map_err(|error| SdkError::from_media(PLATFORM, Phase::Upload, &MediaError::Io(error)))?;
    let answer = http
        .request(
            PLATFORM,
            Phase::Upload,
            Method::POST,
            &xrpc(base.as_str(), "com.atproto.repo.uploadBlob"),
        )
        .bearer(&session.access_jwt)
        .timeout(Duration::from_secs(120))
        .stream(stream, media.size(), mime)
        .send(error_reader)
        .await?;
    let wire: UploadWire = answer.json()?;
    if wire.blob.reference.link.is_empty() {
        return Err(answer.malformed("blob_malformed", "the blob answer is not usable"));
    }
    Ok(wire.blob)
}
