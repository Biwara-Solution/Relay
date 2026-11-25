//! The HTTP layer every platform module uses.
//!
//! One [`Http`] wraps a `reqwest::Client` that never follows a redirect (an `Authorization` header
//! must not travel to another host; the caller reads `Location` where a platform needs it). A call
//! is built with [`Http::request`], given a body (`json`, `form`, `bytes` or a `stream` of known
//! length) and sent with [`Call::send`], which
//!
//! - reads the answer through a bounded reader (1 MiB; a larger success answer is
//!   `MalformedSuccess`),
//! - turns every status of 400 or more into an [`SdkError`] through the platform's [`ErrorReader`]
//!   and [`classify`](crate::classify),
//! - repeats a request only in the `Read` and `Upload` phases, only when its body can be replayed,
//!   at most 3 times in all, 500 ms doubling, honouring `Retry-After` up to 30 seconds. A
//!   `Commit`-phase request is never repeated here.
//!
//! No URL, header value or request body is ever written to a log or an error: the URL of a
//! resumable upload is a secret.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::clock::{Clock, SystemClock};
use crate::error::{ErrorClass, Hint, Phase, SdkError, Seen};
use crate::media::ByteStream;
use crate::secret::Secret;

/// The largest answer body that is read.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;

/// `relay/<version>`.
pub const USER_AGENT: &str = concat!("relay/", env!("CARGO_PKG_VERSION"));

/// The longest pause a `Retry-After` can ask for that is still waited out.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// A year: no `Retry-After` is kept longer than this.
const RETRY_AFTER_CEILING: Duration = Duration::from_secs(366 * 24 * 60 * 60);

/// How a `Read`/`Upload` request is repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Attempts in all, the first included.
    pub attempts: u32,
    /// The pause after the first failure; it doubles.
    pub base_delay: Duration,
    /// A `Retry-After` above this ends the retries instead of being waited out.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> RetryPolicy {
        RetryPolicy {
            attempts: 3,
            base_delay: Duration::from_millis(500),
            max_retry_after: MAX_RETRY_AFTER,
        }
    }
}

/// Timeouts and retries; tests shrink them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpConfig {
    pub connect_timeout: Duration,
    /// The whole-request timeout of a call that sets none of its own (JSON calls).
    pub default_timeout: Duration,
    pub retry: RetryPolicy,
}

impl Default for HttpConfig {
    fn default() -> HttpConfig {
        HttpConfig {
            connect_timeout: Duration::from_secs(10),
            default_timeout: Duration::from_secs(30),
            retry: RetryPolicy::default(),
        }
    }
}

/// The HTTP client could not be built.
#[derive(Debug, thiserror::Error)]
#[error("the HTTP client could not be built")]
pub struct HttpBuildError;

struct Inner {
    client: reqwest::Client,
    config: HttpConfig,
    clock: Arc<dyn Clock>,
}

/// The shared HTTP client of the SDK. Cheap to clone.
#[derive(Clone)]
pub struct Http {
    inner: Arc<Inner>,
}

impl fmt::Debug for Http {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http")
            .field("config", &self.inner.config)
            .finish_non_exhaustive()
    }
}

impl Http {
    /// A client with the SDK's rules: no redirects, the connect timeout of `config`, the user
    /// agent `relay/<version>`.
    pub fn new(config: HttpConfig, clock: Arc<dyn Clock>) -> Result<Http, HttpBuildError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(config.connect_timeout)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| HttpBuildError)?;
        Ok(Http::from_client(client, config, clock))
    }

    /// The production client: default timeouts and retries, the system clock.
    pub fn production() -> Result<Http, HttpBuildError> {
        Http::new(HttpConfig::default(), Arc::new(SystemClock))
    }

    /// Wraps a client the caller built. It must have been built with
    /// `redirect::Policy::none()`, or the no-redirect rule is not enforced.
    pub fn from_client(client: reqwest::Client, config: HttpConfig, clock: Arc<dyn Clock>) -> Http {
        Http {
            inner: Arc::new(Inner {
                client,
                config,
                clock,
            }),
        }
    }

    /// The time source (also used to read an HTTP-date `Retry-After`).
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.inner.clock
    }

    /// The timeouts and retry policy in force.
    pub fn config(&self) -> &HttpConfig {
        &self.inner.config
    }

    /// Starts a call. `url` may be a secret (a session URI): it is never logged and never put in an
    /// error, and a URL that does not parse is reported without being echoed.
    pub fn request(&self, platform: &'static str, phase: Phase, method: Method, url: &str) -> Call {
        let mut call = Call {
            http: self.clone(),
            platform,
            phase,
            method,
            url: Url::parse(url).ok(),
            headers: HeaderMap::new(),
            content_type: None,
            timeout: None,
            payload: Payload::Empty,
            secrets: Vec::new(),
            retries: true,
            builder_error: None,
        };
        if call.url.is_none() {
            call.builder_error = Some("bad_url");
        }
        call
    }
}

/// The code of the refusal for an upload address the platform named on a foreign host.
pub const UPLOAD_URL_UNTRUSTED: &str = "upload_url_untrusted";

/// True when `candidate` (an upload address taken from a platform's answer) may be sent bytes, and
/// the member's access token where the platform wants one.
///
/// `endpoint` is the configured endpoint of the same platform. The candidate is trusted when it
/// has no user name or password, and either is exactly the origin of `endpoint` (scheme, host and
/// port: the way a test points the client at a local fake), or is `https` on port 443 with a DNS
/// name under the same registrable suffix as the endpoint's host (its last two labels, so
/// `www.googleapis.com` trusts `youtubeupload.googleapis.com`). An IP address is never trusted
/// unless the endpoint itself is that origin.
pub fn is_trusted_upload_url(candidate: &str, endpoint: &str) -> bool {
    let (Ok(url), Ok(base)) = (Url::parse(candidate), Url::parse(endpoint)) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let (Some(host), Some(base_host)) = (url.host(), base.host()) else {
        return false;
    };
    if url.scheme() == base.scheme()
        && url.host_str() == base.host_str()
        && url.port_or_known_default() == base.port_or_known_default()
    {
        return true;
    }
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        return false;
    }
    let (url::Host::Domain(domain), url::Host::Domain(base_domain)) = (host, base_host) else {
        return false;
    };
    let labels: Vec<&str> = base_domain.split('.').collect();
    let skip = labels.len().saturating_sub(2);
    let suffix = labels[skip..].join(".");
    domain == suffix || domain.ends_with(&format!(".{suffix}"))
}

/// The refusal for an upload address that failed [`is_trusted_upload_url`]: nothing was sent, and
/// the address is not in the message.
pub fn untrusted_upload_url(platform: &'static str, phase: Phase) -> SdkError {
    SdkError::refused(
        platform,
        phase,
        UPLOAD_URL_UNTRUSTED,
        "the platform named an upload address on a host that is not its own, so nothing was sent",
    )
}

/// What the platform's error body says, read by a platform module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// The platform's own code (any spelling; it is stored in snake_case).
    pub code: String,
    pub message: String,
    pub hint: Hint,
}

/// A plain function that reads the body of an answer with a status of 400 or more. [`Call::send`]
/// takes any `Fn(u16, &[u8]) -> ApiError`, so a closure that captures data works too.
pub type ErrorReader = fn(status: u16, body: &[u8]) -> ApiError;

/// An [`ErrorReader`] for bodies in the common shapes (`{"error":{"code","message","errors":[{"reason"}]}}`,
/// `{"error":"x","error_description":".."}`, `{"message","code"}`); the code falls back to
/// `http_<status>`. It has no opinion on the hint.
pub fn generic_error(status: u16, body: &[u8]) -> ApiError {
    let value: serde_json::Value = serde_json::from_slice(body).unwrap_or(serde_json::Value::Null);
    let error = value.get("error");
    let text = |v: Option<&serde_json::Value>| v.and_then(|v| v.as_str()).map(str::to_string);
    let code = text(
        error
            .and_then(|e| e.get("errors"))
            .and_then(|e| e.get(0))
            .and_then(|e| e.get("reason")),
    )
    .or_else(|| text(error.and_then(|e| e.get("code"))))
    .or_else(|| text(error.and_then(|e| e.get("status"))))
    .or_else(|| text(error))
    .or_else(|| text(value.get("code")))
    .unwrap_or_else(|| format!("http_{status}"));
    let message = text(error.and_then(|e| e.get("message")))
        .or_else(|| text(value.get("error_description")))
        .or_else(|| text(value.get("message")))
        .unwrap_or_default();
    ApiError {
        code,
        message,
        hint: Hint::None,
    }
}

enum Payload {
    Empty,
    Bytes(Bytes),
    Stream {
        stream: Option<ByteStream>,
        len: u64,
    },
}

/// A request being built. Consumed by [`Call::send`].
pub struct Call {
    http: Http,
    platform: &'static str,
    phase: Phase,
    method: Method,
    url: Option<Url>,
    headers: HeaderMap,
    content_type: Option<HeaderValue>,
    timeout: Option<Duration>,
    payload: Payload,
    secrets: Vec<String>,
    retries: bool,
    builder_error: Option<&'static str>,
}

impl Call {
    /// Adds a header. The value is not secret; use [`Call::bearer`] or [`Call::secret_header`] for
    /// a credential.
    pub fn header(mut self, name: &str, value: &str) -> Call {
        match (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            (Ok(name), Ok(value)) => {
                self.headers.insert(name, value);
            }
            _ => self.builder_error = Some("bad_header"),
        }
        self
    }

    /// Adds a header whose value is a secret: it is marked sensitive and removed from error text.
    pub fn secret_header(mut self, name: &str, value: &Secret<String>) -> Call {
        match (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value.expose()),
        ) {
            (Ok(name), Ok(mut header_value)) => {
                header_value.set_sensitive(true);
                self.headers.insert(name, header_value);
                self.secrets.push(value.expose().clone());
            }
            _ => self.builder_error = Some("bad_header"),
        }
        self
    }

    /// `Authorization: Bearer <token>`.
    pub fn bearer(self, token: &Secret<String>) -> Call {
        let value = Secret::new(format!("Bearer {}", token.expose()));
        let mut call = self.secret_header("authorization", &value);
        call.secrets.push(token.expose().clone());
        call
    }

    /// Appends query parameters to the URL.
    pub fn query(mut self, pairs: &[(&str, &str)]) -> Call {
        if let Some(url) = self.url.as_mut() {
            let mut serializer = url.query_pairs_mut();
            for (key, value) in pairs {
                serializer.append_pair(key, value);
            }
        }
        self
    }

    /// Registers a value that must not appear in an error from this call (for example the session
    /// URI that is also the URL).
    pub fn secret(mut self, value: &str) -> Call {
        if !value.is_empty() {
            self.secrets.push(value.to_string());
        }
        self
    }

    /// The whole-request timeout of this call (default: the client's JSON timeout).
    pub fn timeout(mut self, timeout: Duration) -> Call {
        self.timeout = Some(timeout);
        self
    }

    /// Sends the request once, whatever the phase.
    pub fn no_retry(mut self) -> Call {
        self.retries = false;
        self
    }

    /// A JSON body.
    pub fn json<T: Serialize + ?Sized>(mut self, body: &T) -> Call {
        match serde_json::to_vec(body) {
            Ok(bytes) => {
                self.payload = Payload::Bytes(Bytes::from(bytes));
                self.content_type = Some(HeaderValue::from_static("application/json"));
            }
            Err(_) => self.builder_error = Some("bad_body"),
        }
        self
    }

    /// An `application/x-www-form-urlencoded` body.
    pub fn form(mut self, pairs: &[(&str, &str)]) -> Call {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in pairs {
            serializer.append_pair(key, value);
        }
        self.payload = Payload::Bytes(Bytes::from(serializer.finish()));
        self.content_type = Some(HeaderValue::from_static(
            "application/x-www-form-urlencoded",
        ));
        self
    }

    /// A body held in memory (one chunk at most), with its content type.
    pub fn bytes(mut self, body: Bytes, content_type: &str) -> Call {
        match HeaderValue::from_str(content_type) {
            Ok(value) => {
                self.payload = Payload::Bytes(body);
                self.content_type = Some(value);
            }
            Err(_) => self.builder_error = Some("bad_header"),
        }
        self
    }

    /// A streamed body of known length: `Content-Length` is `len`, nothing is buffered, and the
    /// request is not repeated (a stream can be read once).
    pub fn stream(mut self, stream: ByteStream, len: u64, content_type: &str) -> Call {
        match HeaderValue::from_str(content_type) {
            Ok(value) => {
                self.payload = Payload::Stream {
                    stream: Some(stream),
                    len,
                };
                self.content_type = Some(value);
            }
            Err(_) => self.builder_error = Some("bad_header"),
        }
        self
    }

    fn secret_refs(&self) -> Vec<&str> {
        self.secrets.iter().map(String::as_str).collect()
    }

    fn error(&self, class: ErrorClass, code: &str, message: &str) -> SdkError {
        SdkError::new(
            self.platform,
            self.phase,
            class,
            code,
            message,
            &self.secret_refs(),
        )
    }

    /// Sends the request. A status below 400 is returned as an [`Answer`] (redirects included: the
    /// caller decides what a 3xx or a 308 means); a status of 400 or more is an error read through
    /// `reader`.
    pub async fn send<R>(mut self, reader: R) -> Result<Answer, SdkError>
    where
        R: Fn(u16, &[u8]) -> ApiError + Send + Sync,
    {
        if let Some(code) = self.builder_error {
            return Err(self.error(
                ErrorClass::RuleRefused,
                code,
                "the request could not be built",
            ));
        }
        let policy = self.http.inner.config.retry;
        let replayable = !matches!(self.payload, Payload::Stream { .. });
        let attempts = if self.retries && replayable && self.phase != Phase::Commit {
            policy.attempts.max(1)
        } else {
            1
        };
        let mut attempt = 1;
        loop {
            let error = match self.attempt(&reader).await {
                Ok(answer) => return Ok(answer),
                Err(error) => error,
            };
            if attempt >= attempts || error.class != ErrorClass::Retryable {
                return Err(error);
            }
            let wait = match error.retry_after {
                Some(asked) if asked > policy.max_retry_after => return Err(error),
                Some(asked) => asked,
                None => policy
                    .base_delay
                    .saturating_mul(1u32 << (attempt - 1).min(16)),
            };
            tracing::debug!(
                platform = self.platform,
                phase = %self.phase,
                attempt,
                wait_ms = wait.as_millis() as u64,
                code = %error.code,
                "repeating a request"
            );
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }

    async fn attempt<R>(&mut self, reader: &R) -> Result<Answer, SdkError>
    where
        R: Fn(u16, &[u8]) -> ApiError + Send + Sync,
    {
        let Some(url) = self.url.clone() else {
            return Err(self.error(ErrorClass::RuleRefused, "bad_url", "the URL is not valid"));
        };
        let timeout = self
            .timeout
            .unwrap_or(self.http.inner.config.default_timeout);
        let mut request = self
            .http
            .inner
            .client
            .request(self.method.clone(), url.clone())
            .timeout(timeout)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .headers(self.headers.clone());
        if let Some(content_type) = &self.content_type {
            request = request.header(reqwest::header::CONTENT_TYPE, content_type.clone());
        }
        match &self.payload {
            Payload::Empty => {}
            Payload::Bytes(body) => request = request.body(body.clone()),
            Payload::Stream { len, .. } => {
                request = request.header(reqwest::header::CONTENT_LENGTH, *len);
            }
        }
        if let Payload::Stream { stream, .. } = &mut self.payload {
            match stream.take() {
                Some(stream) => request = request.body(reqwest::Body::wrap_stream(stream)),
                None => {
                    return Err(self.error(
                        ErrorClass::RuleRefused,
                        "stream_consumed",
                        "a streamed body can be sent only once",
                    ));
                }
            }
        }
        let host = url.host_str().unwrap_or("").to_string();
        let mut response = match request.send().await {
            Ok(response) => response,
            Err(error) => return Err(self.transport_error(&error)),
        };
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let mut body: Vec<u8> = Vec::new();
        let mut too_large = false;
        let mut read_failed = None;
        loop {
            match response.chunk().await {
                Ok(Some(piece)) => {
                    let room = MAX_BODY_BYTES - body.len();
                    if piece.len() > room {
                        body.extend_from_slice(&piece[..room]);
                        too_large = true;
                        break;
                    }
                    body.extend_from_slice(&piece);
                }
                Ok(None) => break,
                Err(error) => {
                    read_failed = Some(error);
                    break;
                }
            }
        }
        tracing::debug!(
            platform = self.platform,
            phase = %self.phase,
            method = %self.method,
            host = %host,
            status,
            "answered"
        );
        if status >= 400 {
            let info = reader(status, &body);
            let retry_after = self.retry_after(&headers).or_else(|| {
                implied_retry_after(self.platform, &info.code, self.http.inner.clock.now())
            });
            let error = SdkError::from_answer(
                self.platform,
                self.phase,
                status,
                info.hint,
                &info.code,
                &info.message,
                &self.secret_refs(),
            )
            .with_retry_after(retry_after);
            return Err(error);
        }
        if status < 300 {
            if let Some(error) = read_failed {
                return Err(self.transport_error(&error));
            }
            if too_large {
                return Err(SdkError::from_seen(
                    self.platform,
                    self.phase,
                    Seen::MalformedSuccess,
                    "answer_too_large",
                    "the answer is larger than 1 MiB",
                ));
            }
        }
        Ok(Answer {
            platform: self.platform,
            phase: self.phase,
            status,
            headers,
            body: Bytes::from(body),
        })
    }

    fn retry_after(&self, headers: &HeaderMap) -> Option<Duration> {
        let value = headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?;
        parse_retry_after(value, self.http.inner.clock.now())
    }

    fn transport_error(&self, error: &reqwest::Error) -> SdkError {
        if error.is_builder() {
            return self.error(
                ErrorClass::RuleRefused,
                "bad_request",
                "the request could not be built",
            );
        }
        let (seen, code, message) = if error.is_connect() {
            (Seen::ConnectFailed, "connect_failed", "could not connect")
        } else if error.is_timeout() {
            (Seen::TransportLost, "timeout", "the request timed out")
        } else if error.is_body() {
            (
                Seen::TransportLost,
                "transport_lost",
                "the request body could not be sent",
            )
        } else {
            (
                Seen::TransportLost,
                "transport_lost",
                "the connection was lost",
            )
        };
        tracing::debug!(
            platform = self.platform,
            phase = %self.phase,
            code,
            "request failed without an answer"
        );
        SdkError::from_seen(self.platform, self.phase, seen, code, message)
    }
}

/// The answer to a request whose status was below 400.
#[derive(Clone)]
pub struct Answer {
    pub platform: &'static str,
    pub phase: Phase,
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer")
            .field("platform", &self.platform)
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl Answer {
    /// A header value as text.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// The body as JSON. A body that is not the expected shape is `MalformedSuccess`.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, SdkError> {
        serde_json::from_slice(&self.body)
            .map_err(|_| self.malformed("answer_malformed", "the answer is not the expected JSON"))
    }

    /// The body as text, with invalid UTF-8 replaced.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// An error for a success answer that cannot be used.
    pub fn malformed(&self, code: &str, message: &str) -> SdkError {
        SdkError::from_seen(
            self.platform,
            self.phase,
            Seen::MalformedSuccess,
            code,
            message,
        )
        .with_status(self.status)
    }

    /// An error for a status the caller did not expect (a 3xx, an odd 2xx): never "refused".
    pub fn unexpected(&self) -> SdkError {
        SdkError::from_answer(
            self.platform,
            self.phase,
            self.status,
            Hint::None,
            &format!("http_{}", self.status),
            "an unexpected answer",
            &[],
        )
    }
}

/// Reads a `Retry-After` value: whole seconds, or an HTTP date (a date in the past is zero).
pub fn parse_retry_after(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if value.bytes().all(|b| b.is_ascii_digit()) {
        let seconds: u64 = value.parse().ok()?;
        return Some(Duration::from_secs(seconds).min(RETRY_AFTER_CEILING));
    }
    let date = DateTime::parse_from_rfc2822(value)
        .ok()?
        .with_timezone(&Utc);
    let wait = (date - now).to_std().unwrap_or(Duration::ZERO);
    Some(wait.min(RETRY_AFTER_CEILING))
}

/// The pause a platform's answer implies when it sent no `Retry-After`: YouTube's daily quota
/// resets at midnight Pacific Time, so a `quotaExceeded` answer says when to ask again.
fn implied_retry_after(platform: &str, code: &str, now: DateTime<Utc>) -> Option<Duration> {
    (platform == "youtube" && crate::youtube::errors::DAILY_QUOTA_CODES.contains(&code))
        .then(|| crate::youtube::errors::quota_resets_in(now))
}
