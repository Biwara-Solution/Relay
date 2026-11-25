//! Telegram: finding and downloading a file the bot received.
//!
//! `getFile` (`file_id`) answers `{"file_id","file_unique_id","file_size","file_path"}` for a file of
//! at most 20 MB; the file is then at `https://api.telegram.org/file/bot<token>/<file_path>`, a link
//! that is valid for at least an hour (`bots/api`, read 21 Nov 2026). The link holds the bot token,
//! so it is **never returned**: [`Telegram::download_file`] fetches it and the token is redacted from
//! every error. The shared HTTP layer reads at most 1 MiB of an answer, so a larger file is refused
//! with `file_too_large_for_inline_download`; [`FileInfo::file_size`] tells in advance.

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::rules::DOWNLOAD_MAX_BYTES;
use super::send::refuse;
use super::{PLATFORM, Telegram, errors, is_valid_token};
use crate::error::{Phase, SdkError};
use crate::http::MAX_BODY_BYTES;
use crate::secret::Secret;

/// A file on Telegram's servers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub file_id: String,
    pub file_unique_id: String,
    /// In bytes, when Telegram said.
    pub file_size: Option<u64>,
    /// Where to download it; absent when the file is over 20 MB.
    pub file_path: Option<String>,
}

impl Telegram {
    /// Locates a file by its id (`getFile`). Files over 20 MB have no `file_path`.
    pub async fn get_file(
        &self,
        token: &Secret<String>,
        file_id: &str,
    ) -> Result<FileInfo, SdkError> {
        if file_id.is_empty() || file_id.chars().any(char::is_whitespace) {
            return Err(refuse(
                "file_id_invalid",
                "a file id is not empty and has no spaces",
            ));
        }
        let mut params = Map::new();
        params.insert("file_id".into(), json!(file_id));
        let result = self
            .call(token, "getFile", Phase::Read, params, Vec::new(), None)
            .await?;
        let text = |key: &str| {
            result
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let Some(file_id) = text("file_id") else {
            return Err(refuse("file_malformed", "the file has no id"));
        };
        Ok(FileInfo {
            file_id,
            file_unique_id: text("file_unique_id").unwrap_or_default(),
            file_size: result.get("file_size").and_then(Value::as_u64),
            file_path: text("file_path"),
        })
    }

    /// Downloads a file found by [`Telegram::get_file`], up to 1 MiB (see the module text).
    pub async fn download_file(
        &self,
        token: &Secret<String>,
        info: &FileInfo,
    ) -> Result<Vec<u8>, SdkError> {
        if !is_valid_token(token.expose()) {
            return Err(refuse(
                "token_invalid",
                "a bot token looks like 123456:ABC-def",
            ));
        }
        let Some(path) = &info.file_path else {
            return Err(refuse(
                "file_not_downloadable",
                "Telegram gave no path: the file is over 20 MB",
            ));
        };
        // The path is Telegram's, but it goes into a URL: no dots-and-slashes tricks.
        if path.starts_with('/')
            || path.contains("..")
            || path.contains('?')
            || path.contains('#')
            || path.contains('\\')
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'))
        {
            return Err(refuse(
                "file_path_invalid",
                "the file path is not a plain path",
            ));
        }
        if info
            .file_size
            .is_some_and(|n| n > DOWNLOAD_MAX_BYTES || n > MAX_BODY_BYTES as u64)
        {
            return Err(refuse(
                "file_too_large_for_inline_download",
                "this client downloads at most 1 MiB",
            ));
        }
        let url = format!(
            "{}/file/bot{}/{path}",
            self.endpoints.api_base.trim_end_matches('/'),
            token.expose()
        );
        let answer = self
            .http
            .request(PLATFORM, Phase::Read, Method::GET, &url)
            .secret(token.expose())
            // A file over the 1 MiB answer limit would otherwise be fetched again and again.
            .no_retry()
            .send(errors::read_error)
            .await?;
        if !(200..300).contains(&answer.status) {
            return Err(answer.unexpected());
        }
        Ok(answer.body.to_vec())
    }
}
