//! WhatsApp: uploading, locating, downloading and deleting media.
//!
//! (`business-phone-numbers/media` and `reference/media/media-api`, read 21 Nov 2026.)
//!
//! - Upload: `POST /{phone-number-id}/media`, `multipart/form-data` with `messaging_product=whatsapp`,
//!   `type=<mime>` and `file`; answers `{"id":"<media id>"}`. The id can be used in a send
//!   ([`MediaRef::Id`](super::MediaRef)) for 30 days.
//! - Locate: `GET /{media-id}[?phone_number_id=..]` answers `{"messaging_product","url","mime_type",
//!   "sha256","file_size":"<string>","id"}`. The `url` is valid for **5 minutes**.
//! - Download: `GET <url>` with `Authorization: Bearer <token>`; a plain `GET` fails. On a `404` ask
//!   for a new URL.
//! - Delete: `DELETE /{media-id}` answers `{"success":true}`.
//!
//! Media ids in an inbound webhook expire after 7 days. **This client downloads only what fits the
//! HTTP layer's 1 MiB answer limit**: [`WhatsApp::media_info`] gives the URL and the size, and a
//! larger file is downloaded by the caller with that URL and the token.

use reqwest::Method;
use serde_json::Value;
use sha2::Digest;

use super::send::numeric_id;
use super::{PLATFORM, WhatsApp, errors};
use crate::error::{Phase, SdkError};
use crate::http::MAX_BODY_BYTES;
use crate::secret::Secret;

const MB: u64 = 1024 * 1024;

/// The most a file of this MIME type may hold, or `None` for a type WhatsApp does not accept
/// (`business-phone-numbers/media`). A static sticker is limited to 100 KB and an animated one to
/// 500 KB; as a sticker and an image are both `image/webp`, the image limit is applied here.
pub fn media_limit(mime: &str) -> Option<u64> {
    let kind = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        "image/jpeg" | "image/png" | "image/webp" => Some(5 * MB),
        "audio/aac" | "audio/amr" | "audio/mpeg" | "audio/mp4" | "audio/ogg" => Some(16 * MB),
        "video/mp4" | "video/3gpp" => Some(16 * MB),
        "text/plain"
        | "application/pdf"
        | "application/vnd.ms-excel"
        | "application/msword"
        | "application/vnd.ms-powerpoint"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            Some(100 * MB)
        }
        _ => None,
    }
}

/// Checks a file before any request.
pub fn check_upload(mime: &str, size: u64) -> Result<(), SdkError> {
    let refuse =
        |code: &str, message: &str| SdkError::refused(PLATFORM, Phase::Upload, code, message);
    let Some(limit) = media_limit(mime) else {
        return Err(refuse(
            "media_type_unsupported",
            "WhatsApp does not accept this media type",
        ));
    };
    if size == 0 {
        return Err(refuse("media_empty", "the file is empty"));
    }
    if size > limit {
        return Err(refuse(
            "media_too_big",
            "the file is over the size limit of its type",
        ));
    }
    Ok(())
}

/// Where a media is and what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInfo {
    pub id: String,
    /// The download URL, valid for five minutes.
    pub url: String,
    pub mime_type: String,
    pub sha256: String,
    /// The size in bytes, when the answer had it.
    pub file_size: Option<u64>,
}

fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '"' | '\r' | '\n'))
        .collect()
}

/// A `multipart/form-data` body and its boundary.
fn multipart(mime: &str, filename: &str, bytes: &[u8]) -> (Vec<u8>, String) {
    let boundary = crate::meta::multipart_boundary(bytes);
    let mut body = Vec::with_capacity(bytes.len() + 512);
    let field = |body: &mut Vec<u8>, name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    };
    field(&mut body, "messaging_product", "whatsapp");
    field(&mut body, "type", &clean(mime));
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            clean(filename),
            clean(mime)
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (body, boundary)
}

impl WhatsApp {
    /// Uploads a file for `phone_number_id` and returns its media id. The file is checked first
    /// ([`check_upload`]).
    pub async fn upload_media(
        &self,
        access: &Secret<String>,
        phone_number_id: &str,
        filename: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<String, SdkError> {
        numeric_id(phone_number_id, "phone_number_id_invalid")?;
        check_upload(mime, bytes.len() as u64)?;
        let (body, boundary) = multipart(mime, filename, bytes);
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Upload,
                Method::POST,
                &self.versioned(&format!("/{phone_number_id}/media")),
            )
            .bearer(access)
            .bytes(
                body.into(),
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        match value.get("id") {
            Some(Value::String(id)) if !id.is_empty() => Ok(id.clone()),
            Some(Value::Number(n)) => Ok(n.to_string()),
            _ => Err(answer.malformed("media_id_missing", "the answer has no media id")),
        }
    }

    /// The URL, type, hash and size of a media. `phone_number_id` is optional: when given, the media
    /// must belong to that number.
    pub async fn media_info(
        &self,
        access: &Secret<String>,
        media_id: &str,
        phone_number_id: Option<&str>,
    ) -> Result<MediaInfo, SdkError> {
        numeric_id(media_id, "media_id_invalid")?;
        let mut call = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.versioned(&format!("/{media_id}")),
            )
            .bearer(access);
        if let Some(number) = phone_number_id {
            numeric_id(number, "phone_number_id_invalid")?;
            call = call.query(&[("phone_number_id", number)]);
        }
        let answer = call.send(errors::read_error).await.map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let url = text("url");
        if url.is_empty() {
            return Err(answer.malformed("media_url_missing", "the answer has no media URL"));
        }
        let file_size = match value.get("file_size") {
            Some(Value::String(s)) => s.trim().parse().ok(),
            Some(Value::Number(n)) => n.as_u64(),
            _ => None,
        };
        Ok(MediaInfo {
            id: text("id"),
            url,
            mime_type: text("mime_type"),
            sha256: text("sha256"),
            file_size,
        })
    }

    /// True for an https URL on a Meta host (`lookaside.fbsbx.com` is where Meta serves WhatsApp
    /// media), or exactly the API origin (a local fake).
    fn media_url_ok(&self, url: &str) -> bool {
        crate::meta::is_meta_url(
            url,
            &self.endpoints.api_base,
            &[
                "facebook.com",
                "fbcdn.net",
                "fbsbx.com",
                "whatsapp.net",
                "whatsapp.com",
                "fb.com",
            ],
        )
    }

    /// Downloads a media whose URL [`WhatsApp::media_info`] gave (at most 1 MiB: see the module
    /// text). The token is sent only to a Meta host. An expired URL is a `404`: ask again for the
    /// info.
    pub async fn download_media(
        &self,
        access: &Secret<String>,
        info: &MediaInfo,
    ) -> Result<Vec<u8>, SdkError> {
        if !self.media_url_ok(&info.url) {
            return Err(crate::http::untrusted_upload_url(PLATFORM, Phase::Read));
        }
        if info.file_size.is_some_and(|n| n > MAX_BODY_BYTES as u64) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "media_too_large_for_inline_download",
                "this client downloads at most 1 MiB: download it with the URL and the token",
            ));
        }
        let answer = self
            .http
            .request(PLATFORM, Phase::Read, Method::GET, &info.url)
            .bearer(access)
            .send(errors::read_error)
            .await?;
        // Redirects are never followed, so a 3xx is not a file.
        if !(200..300).contains(&answer.status) {
            return Err(answer.unexpected());
        }
        if !info.sha256.is_empty() {
            let digest = hex::encode(sha2::Sha256::digest(&answer.body));
            if !digest.eq_ignore_ascii_case(info.sha256.trim()) {
                return Err(answer.malformed(
                    "media_hash_mismatch",
                    "the downloaded file does not match the hash Meta gave",
                ));
            }
        }
        Ok(answer.body.to_vec())
    }

    /// Deletes a media: `DELETE /{media-id}` answers `{"success":true}`.
    pub async fn delete_media(
        &self,
        access: &Secret<String>,
        media_id: &str,
    ) -> Result<(), SdkError> {
        numeric_id(media_id, "media_id_invalid")?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::DELETE,
                &self.versioned(&format!("/{media_id}")),
            )
            .bearer(access)
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(answer.malformed("delete_not_confirmed", "the answer does not say success"))
        }
    }
}
