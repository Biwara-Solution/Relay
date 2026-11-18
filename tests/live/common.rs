//! What every live test needs: the opt-in check, the environment, a real HTTP client and a file as
//! a media source.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream;
use relay::media::{ByteStream, MediaSource};
use relay::secret::Secret;
use relay::{Http, HttpConfig, SystemClock};
use tokio::io::AsyncReadExt;

/// True only when `RELAY_LIVE=1`.
pub fn enabled() -> bool {
    std::env::var("RELAY_LIVE").is_ok_and(|value| value == "1")
}

/// The value of `name`, or `None` (the test then prints why it did nothing and passes).
pub fn require(name: &str) -> Option<String> {
    if !enabled() {
        println!("skipped: RELAY_LIVE=1 is not set");
        return None;
    }
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => Some(value),
        _ => {
            println!("skipped: {name} is not set");
            None
        }
    }
}

pub fn secret(value: String) -> Secret<String> {
    Secret::new(value)
}

/// The real HTTP client with its default timeouts and retries.
pub fn http() -> Http {
    Http::new(HttpConfig::default(), Arc::new(SystemClock)).expect("the HTTP client builds")
}

/// A file on disk, streamed in pieces of 64 KiB.
pub struct FileSource {
    path: PathBuf,
    size: u64,
    mime: String,
}

impl FileSource {
    pub fn open(path: &str, mime: &str) -> io::Result<FileSource> {
        let size = std::fs::metadata(Path::new(path))?.len();
        Ok(FileSource {
            path: PathBuf::from(path),
            size,
            mime: mime.to_string(),
        })
    }
}

#[async_trait]
impl MediaSource for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn mime(&self) -> &str {
        &self.mime
    }

    async fn open(&self) -> Result<ByteStream, io::Error> {
        let file = tokio::fs::File::open(&self.path).await?;
        let pieces = stream::unfold(Some(file), |state| async move {
            let mut file = state?;
            let mut buffer = vec![0u8; 64 * 1024];
            match file.read(&mut buffer).await {
                Ok(0) => None,
                Ok(read) => {
                    buffer.truncate(read);
                    Some((Ok(Bytes::from(buffer)), Some(file)))
                }
                Err(error) => Some((Err(error), None)),
            }
        });
        Ok(Box::pin(pieces))
    }
}

/// Sends a call and returns what came back as `(status, text)`: the body of an answer, or the
/// redacted message of an error (with its status, `0` when no answer came).
pub async fn probe(
    call: relay::http::Call,
    reader: fn(u16, &[u8]) -> relay::http::ApiError,
) -> (u16, String) {
    match call.send(reader).await {
        Ok(answer) => (answer.status, answer.text()),
        Err(error) => (error.status.unwrap_or(0), error.to_string()),
    }
}
