//! Typed errors of the platform clients: what a failed request proves about the post.
//!
//! Every request is made in one of three phases ([`Phase`]) and the phase decides what a failure
//! proves ([`classify`]). Error text is redacted ([`redact`]) and cut to 300 characters before it
//! is stored, so an error never carries a token, a password or a resumable-upload URL.

use std::fmt;
use std::time::Duration;

use crate::media::MediaError;

/// How a failure is to be treated by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorClass {
    /// Nothing is known to be wrong with the request itself; trying again may work.
    Retryable,
    /// The platform no longer accepts the member's credential.
    AuthExpired,
    /// The platform answered that a quota or rate limit was hit.
    RateLimited,
    /// The platform (or a local rule) refused the request for good.
    RuleRefused,
    /// A request that may have created the post failed in a way that does not say whether it did.
    OutcomeUnknown,
}

impl ErrorClass {
    /// The lower-case name, for logs.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorClass::Retryable => "retryable",
            ErrorClass::AuthExpired => "auth_expired",
            ErrorClass::RateLimited => "rate_limited",
            ErrorClass::RuleRefused => "rule_refused",
            ErrorClass::OutcomeUnknown => "outcome_unknown",
        }
    }
}

impl fmt::Display for ErrorClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Read: no side effect. Upload: bytes go to storage, no post can exist yet.
/// Commit: any request after which the platform may hold the post (the create call, every chunk of
/// a resumable upload once the session exists, TikTok's chunks after init, LinkedIn's
/// `POST /rest/posts`, Bluesky `createRecord`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Phase {
    Read,
    Upload,
    Commit,
}

impl Phase {
    /// The lower-case name, for logs.
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Read => "read",
            Phase::Upload => "upload",
            Phase::Commit => "commit",
        }
    }
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the platform module read out of an answer's body (its own error-code table); `None` when
/// it has no opinion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Hint {
    None,
    AuthExpired,
    RateLimited,
    Refused,
    /// The platform says the call may or may not have worked (a temporary or unknown error): a
    /// retryable error before anything is committed, an unknown outcome while committing.
    Unknown,
}

/// What happened to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Seen {
    /// Not one request byte left the machine.
    ConnectFailed,
    /// Timeout, reset, or a body that could not be read to its end.
    TransportLost,
    /// A success status whose body could not be understood.
    MalformedSuccess,
    /// The platform answered.
    Status { status: u16, hint: Hint },
}

/// Turns what was seen in a phase into a class.
pub fn classify(phase: Phase, seen: Seen) -> ErrorClass {
    use ErrorClass::*;
    let unsure = |p: Phase| {
        if p == Phase::Commit {
            OutcomeUnknown
        } else {
            Retryable
        }
    };
    match seen {
        Seen::ConnectFailed => Retryable,
        Seen::TransportLost | Seen::MalformedSuccess => unsure(phase),
        // A server error while the post is being created does not say whether it was created, so
        // no hint of the platform can turn it into "refused" (or "expired" or "limited"). `501`
        // is the exception: the server does not implement the call at all, so nothing was done.
        Seen::Status { status, .. }
            if phase == Phase::Commit && (500..=599).contains(&status) && status != 501 =>
        {
            OutcomeUnknown
        }
        Seen::Status { status, hint } => match hint {
            Hint::AuthExpired => AuthExpired,
            Hint::RateLimited => RateLimited,
            Hint::Refused => RuleRefused,
            Hint::Unknown => unsure(phase),
            Hint::None => match status {
                401 => AuthExpired,
                429 => RateLimited,
                409 | 408 => unsure(phase),
                400 | 402 | 403 | 404 | 405 | 410 | 413 | 415 | 416 | 422 => RuleRefused,
                500..=599 => unsure(phase),
                // 3xx and anything unexpected: never guess "refused".
                _ => unsure(phase),
            },
        },
    }
}

/// The longest error text that is stored.
pub const MESSAGE_LIMIT: usize = 300;

/// A failed call to a platform. All text is redacted and bounded when the error is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdkError {
    /// `youtube`, `tiktok`, `linkedin`, `bluesky`, `threads`, `instagram`, `whatsapp`, `facebook`, `x` or `telegram`.
    pub platform: &'static str,
    pub phase: Phase,
    pub class: ErrorClass,
    pub status: Option<u16>,
    /// The platform's own code in snake_case (`quota_exceeded`), or one of ours.
    pub code: String,
    /// Redacted, at most [`MESSAGE_LIMIT`] characters.
    pub message: String,
    pub retry_after: Option<Duration>,
    /// True when not one request byte left the machine.
    pub connect_failed: bool,
}

impl SdkError {
    /// An error with redacted text. `secrets` are values that must not appear in `message`
    /// (the token that was sent, a session URL, a password).
    pub fn new(
        platform: &'static str,
        phase: Phase,
        class: ErrorClass,
        code: &str,
        message: &str,
        secrets: &[&str],
    ) -> SdkError {
        SdkError {
            platform,
            phase,
            class,
            status: None,
            code: snake_case(code),
            message: redact(message, secrets),
            retry_after: None,
            connect_failed: false,
        }
    }

    /// An error for an answer the platform gave: the class comes from [`classify`].
    pub fn from_answer(
        platform: &'static str,
        phase: Phase,
        status: u16,
        hint: Hint,
        code: &str,
        message: &str,
        secrets: &[&str],
    ) -> SdkError {
        let class = classify(phase, Seen::Status { status, hint });
        let mut error = SdkError::new(platform, phase, class, code, message, secrets);
        error.status = Some(status);
        error
    }

    /// An error for a request that failed without an answer.
    pub fn from_seen(
        platform: &'static str,
        phase: Phase,
        seen: Seen,
        code: &str,
        message: &str,
    ) -> SdkError {
        let class = classify(phase, seen);
        let mut error = SdkError::new(platform, phase, class, code, message, &[]);
        error.connect_failed = seen == Seen::ConnectFailed;
        error
    }

    /// A refusal decided here, before or without asking the platform: provably nothing created.
    pub fn refused(platform: &'static str, phase: Phase, code: &str, message: &str) -> SdkError {
        SdkError::new(platform, phase, ErrorClass::RuleRefused, code, message, &[])
    }

    /// The error for a media stream that did not behave. A stream that fails after Commit-phase
    /// requests were made leaves the outcome unknown; before that, nothing exists on the platform.
    pub fn from_media(platform: &'static str, phase: Phase, error: &MediaError) -> SdkError {
        match error {
            MediaError::LengthMismatch { .. } => SdkError::refused(
                platform,
                phase,
                "media_length_mismatch",
                "the media did not have the size it was declared with",
            ),
            MediaError::Io(_) => {
                let class = if phase == Phase::Commit {
                    ErrorClass::OutcomeUnknown
                } else {
                    ErrorClass::Retryable
                };
                SdkError::new(
                    platform,
                    phase,
                    class,
                    "media_unreadable",
                    "the media could not be read",
                    &[],
                )
            }
        }
    }

    /// Sets the pause the platform asked for.
    pub fn with_retry_after(mut self, retry_after: Option<Duration>) -> SdkError {
        self.retry_after = retry_after;
        self
    }

    /// Sets the HTTP status.
    pub fn with_status(mut self, status: u16) -> SdkError {
        self.status = Some(status);
        self
    }

    /// True only when the platform provably holds no post: a refusal it answered, or a failure
    /// before Commit.
    pub fn nothing_created(&self) -> bool {
        matches!(
            self.class,
            ErrorClass::RuleRefused | ErrorClass::AuthExpired | ErrorClass::RateLimited
        ) || (self.class == ErrorClass::Retryable && self.phase != Phase::Commit)
            || (self.class == ErrorClass::Retryable && self.connect_failed)
    }
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} in the {} phase",
            self.platform, self.class, self.phase
        )?;
        if let Some(status) = self.status {
            write!(f, " (HTTP {status})")?;
        }
        write!(f, ": {}", self.code)?;
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

impl std::error::Error for SdkError {}

/// The longest code that is kept.
const CODE_LIMIT: usize = 64;

/// Turns a platform code into snake_case: `quotaExceeded` -> `quota_exceeded`, `ACCESS_DENIED` ->
/// `access_denied`, `ExpiredToken` -> `expired_token`, `HTTPError` -> `http_error`. Anything that
/// is not a letter or digit becomes `_`; at most 64 characters are kept.
pub fn snake_case(raw: &str) -> String {
    let chars: Vec<char> = raw.trim().chars().collect();
    let mut out = String::with_capacity(chars.len() + 4);
    for (index, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !out.is_empty() && !out.ends_with('_') {
                out.push('_');
            }
            continue;
        }
        if c.is_ascii_uppercase() {
            let prev = index.checked_sub(1).map(|i| chars[i]);
            let next = chars.get(index + 1).copied();
            let boundary = match prev {
                Some(p) if p.is_ascii_lowercase() || p.is_ascii_digit() => true,
                Some(p) if p.is_ascii_uppercase() => next.is_some_and(|n| n.is_ascii_lowercase()),
                _ => false,
            };
            if boundary && !out.ends_with('_') {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
    }
    while out.ends_with('_') {
        out.pop();
    }
    out.truncate(CODE_LIMIT);
    if out.is_empty() {
        out.push_str("unknown");
    }
    out
}

const REDACTED: &str = "[redacted]";

/// Names whose value is removed from text: `name=value`, `name: value`, `"name":"value"`.
/// Longer names come first so that `access_token` wins over `token`.
const SECRET_NAMES: [&str; 14] = [
    "client_secret",
    "access_token",
    "refresh_token",
    "upload_token",
    "uploadtoken",
    "upload_url",
    "uploadurl",
    "accessjwt",
    "refreshjwt",
    "id_token",
    "password",
    "secret",
    "token",
    "code_verifier",
];

/// Removes secrets from text that may be stored or logged, and cuts it to 300 characters:
/// the supplied `secrets` (also in their form-encoded spelling), anything after `Bearer ` or
/// `Basic `, the value of `client_secret`, `access_token`, `refresh_token`, `password` and their
/// kin, and every URL path and query (a URL is reduced to its scheme and host).
pub fn redact(body: &str, secrets: &[&str]) -> String {
    // Every secret, and its form-encoded spelling, is replaced in ONE pass over the original text,
    // longest first at each position. Replacing them one after another on the text already
    // redacted lets a secret match inside the marker of an earlier replacement (a secret of `d`
    // matches the `d` of `[redacted]`), and the text then grows without bound.
    let mut needles: Vec<String> = Vec::new();
    for secret in secrets.iter().copied().filter(|s| !s.is_empty()) {
        needles.push(secret.to_string());
        let encoded: String = url::form_urlencoded::byte_serialize(secret.as_bytes()).collect();
        if encoded != secret {
            needles.push(encoded);
        }
    }
    needles.sort_by_key(|needle| std::cmp::Reverse(needle.len()));
    needles.dedup();
    let mut text = replace_secrets(body, &needles);
    text = bounded(text);
    text = redact_after(&text, "bearer ");
    text = redact_after(&text, "basic ");
    text = redact_urls(&text);
    text = redact_assignments(&text);
    text.chars().take(MESSAGE_LIMIT).collect()
}

/// `text` with every `needles` match (longest first) replaced by the marker, in one pass: the
/// result is at most `REDACTED.len()` times the length of `text`, whatever the needles are.
fn replace_secrets(text: &str, needles: &[String]) -> String {
    if needles.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        if let Some(needle) = needles
            .iter()
            .find(|needle| rest.starts_with(needle.as_str()))
        {
            out.push_str(REDACTED);
            at += needle.len();
        } else if let Some(c) = rest.chars().next() {
            out.push(c);
            at += c.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// How much text the passes after the replacement of the supplied secrets look at. The stored
/// message keeps [`MESSAGE_LIMIT`] characters and a redaction never makes the text more than a
/// few times longer, so a window of eight times that decides the stored text the same way, and
/// the cost of the passes (some rescan the rest of the text for each match) stays bounded however
/// large the platform's answer was. The supplied secrets are replaced in the whole text first, so
/// one that straddles the cut is already gone.
const REDACT_WINDOW: usize = MESSAGE_LIMIT * 8;

/// `text` cut to [`REDACT_WINDOW`] characters on a character boundary.
fn bounded(text: String) -> String {
    match text.char_indices().nth(REDACT_WINDOW) {
        Some((at, _)) => text[..at].to_string(),
        None => text,
    }
}

/// Characters that end an unquoted value.
fn ends_value(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\'' | ',' | ';' | ')' | ']' | '}' | '<' | '>' | '&'
        )
}

/// Replaces the run after every `marker` (matched without regard to case).
fn redact_after(text: &str, marker: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(found) = lower[cursor..].find(marker) {
        let value_start = cursor + found + marker.len();
        out.push_str(&text[cursor..value_start]);
        let rest = &text[value_start..];
        let value_len: usize = if rest.starts_with(REDACTED) {
            REDACTED.len()
        } else {
            rest.chars()
                .take_while(|c| !ends_value(*c))
                .map(char::len_utf8)
                .sum()
        };
        if value_len > 0 {
            out.push_str(REDACTED);
        }
        cursor = value_start + value_len;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Reduces every `http://` or `https://` URL to its scheme and host.
fn redact_urls(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    loop {
        let next = ["https://", "http://"]
            .iter()
            .filter_map(|scheme| {
                lower[cursor..]
                    .find(scheme)
                    .map(|at| (cursor + at, scheme.len()))
            })
            .min();
        let Some((start, scheme_len)) = next else {
            break;
        };
        let after_scheme = start + scheme_len;
        let run_len: usize = text[after_scheme..]
            .chars()
            .take_while(|c| {
                !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}' | ',')
            })
            .map(char::len_utf8)
            .sum();
        let run = &text[after_scheme..after_scheme + run_len];
        let host_end = run.find(['/', '?', '#']).unwrap_or(run.len());
        let authority = &run[..host_end];
        let host = authority.rsplit('@').next().unwrap_or(authority);
        out.push_str(&text[cursor..after_scheme]);
        out.push_str(host);
        if run.len() - host_end > 1 {
            out.push_str("/[url]");
        } else {
            out.push_str(&run[host_end..]);
        }
        cursor = after_scheme + run_len;
    }
    out.push_str(&text[cursor..]);
    out
}

/// How many bytes of `rest` (which follows a secret name) belong to the name's closing quote, the
/// separator and the whitespace around it; `None` when the name is not followed by a separator.
fn separator_len(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices().peekable();
    let mut end = 0;
    if let Some(&(_, c)) = chars.peek()
        && (c == '"' || c == '\'')
    {
        end += c.len_utf8();
        chars.next();
    }
    while let Some(&(_, c)) = chars.peek() {
        if c == ' ' || c == '\t' {
            end += c.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    match chars.next() {
        Some((_, c)) if c == '=' || c == ':' => end += c.len_utf8(),
        _ => return None,
    }
    while let Some(&(_, c)) = chars.peek() {
        if c == ' ' || c == '\t' {
            end += c.len_utf8();
            chars.next();
        } else {
            break;
        }
    }
    Some(end)
}

/// Replaces the value of every `name=value`, `name: value` and `"name":"value"`.
fn redact_assignments(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let name = SECRET_NAMES
            .iter()
            .find(|name| lower[i..].starts_with(**name));
        if let Some(name) = name
            && let Some(sep) = separator_len(&text[i + name.len()..])
        {
            let value_start = i + name.len() + sep;
            out.push_str(&text[i..value_start]);
            let rest = &text[value_start..];
            let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'');
            let value_len = match quote {
                Some(q) => {
                    let inner = &rest[q.len_utf8()..];
                    let close = inner.find(q).unwrap_or(inner.len());
                    out.push(q);
                    out.push_str(REDACTED);
                    if close < inner.len() {
                        out.push(q);
                        q.len_utf8() + close + q.len_utf8()
                    } else {
                        q.len_utf8() + close
                    }
                }
                None => {
                    let len: usize = if rest.starts_with(REDACTED) {
                        REDACTED.len()
                    } else {
                        rest.chars()
                            .take_while(|c| !ends_value(*c))
                            .map(char::len_utf8)
                            .sum()
                    };
                    if len > 0 {
                        out.push_str(REDACTED);
                    }
                    len
                }
            };
            i = value_start + value_len;
            continue;
        }
        let Some(c) = text[i..].chars().next() else {
            break;
        };
        out.push(c);
        i += c.len_utf8();
    }
    out
}
