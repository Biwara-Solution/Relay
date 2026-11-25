//! Shared helpers of the examples. Nothing here talks to a service.
//!
//! OFFLINE STUB: every example runs only offline steps (build an authorize URL, check the rules,
//! build a request body) unless `RELAY_EXAMPLE_ONLINE=1` is set. The online path is compiled
//! documentation of the call order; it needs a real access token in `RELAY_EXAMPLE_TOKEN` and is
//! never run by the tests.
#![allow(dead_code)]

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::stream;
use relay::media::{ByteStream, MediaSource};
use relay::oauth::OAuthApp;
use relay::youtube::upload::{SinkError, UploadSession, UploadSessionSink};
use relay::{Http, HttpConfig, Secret, SystemClock};

/// The HTTP core with its default timeouts and retries.
pub fn http() -> Http {
    Http::new(HttpConfig::default(), Arc::new(SystemClock)).expect("the HTTP client builds")
}

/// A developer app with placeholder values. A real program reads these from its own secret store.
pub fn app() -> OAuthApp {
    OAuthApp {
        client_id: "example-client-id".to_string(),
        client_secret: Secret::new("example-not-a-secret".to_string()),
    }
}

/// True only when the person running the example asked for the online path.
pub fn online() -> bool {
    std::env::var("RELAY_EXAMPLE_ONLINE").is_ok_and(|value| value == "1")
}

/// The access token for the online path.
pub fn token() -> Secret<String> {
    Secret::new(std::env::var("RELAY_EXAMPLE_TOKEN").expect("RELAY_EXAMPLE_TOKEN is set"))
}

/// Tells the person how to leave the offline stub.
pub fn offline_notice() {
    println!(
        "offline stub: nothing was sent. Set RELAY_EXAMPLE_ONLINE=1 and RELAY_EXAMPLE_TOKEN to \
         run the online path against the real service."
    );
}

/// A file held in memory. A real program streams from disk or object storage.
pub struct BytesSource {
    bytes: Bytes,
    mime: String,
}

impl BytesSource {
    pub fn new(bytes: Vec<u8>, mime: &str) -> BytesSource {
        BytesSource {
            bytes: Bytes::from(bytes),
            mime: mime.to_string(),
        }
    }
}

#[async_trait]
impl MediaSource for BytesSource {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn mime(&self) -> &str {
        &self.mime
    }

    async fn open(&self) -> Result<ByteStream, io::Error> {
        let piece = Ok::<Bytes, io::Error>(self.bytes.clone());
        Ok(Box::pin(stream::iter([piece])))
    }
}

/// Prints that an upload session started. A real program saves the address: it is the only way
/// to ask about the upload after a crash.
pub struct PrintSink;

#[async_trait]
impl UploadSessionSink for PrintSink {
    async fn session_started(&self, session: &UploadSession) -> Result<(), SinkError> {
        println!("upload session started for {} bytes", session.size);
        Ok(())
    }
}
