//! Saves what a platform answered as a fixture, with every credential stripped.
//!
//! `sanitize` turns a response body into text that is safe to keep: the value of any key that names
//! a token, secret, password, upload address or cookie is replaced, JWTs and long opaque tokens are
//! replaced wherever they appear, and URLs are reduced to their host. `record` writes the result
//! under `target/live-fixtures/<platform>/<name>.json`, **not** under `tests/fixtures`: a person
//! reads the file, then copies it into `tests/fixtures/<platform>/` if it is wanted.
//!
//! This file is included by the live tests (feature `live`) and by `tests/recorder_sanitize.rs`,
//! which tests `sanitize` in every normal `cargo test`.
#![allow(dead_code)]

use serde_json::Value;

const REDACTED: &str = "[redacted]";

/// Keys whose value is never kept, whatever it looks like.
const SECRET_KEYS: [&str; 14] = [
    "token",
    "secret",
    "password",
    "authorization",
    "cookie",
    "upload_url",
    "uploadurl",
    "uploadinstructions",
    "location",
    "jwt",
    "signature",
    "code_verifier",
    "client_key",
    "apikey",
];

fn is_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    SECRET_KEYS.iter().any(|secret| key.contains(secret))
}

/// A JWT: three base64url segments separated by dots.
fn looks_like_jwt(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            part.len() >= 8
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

/// A long run of token characters with no spaces: an access token, a refresh token, a key.
fn looks_like_opaque_token(text: &str) -> bool {
    text.len() >= 40
        && !text.contains(' ')
        && text.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=' | b'!')
        })
}

/// One word with a token inside it replaced: the punctuation around a token stays.
fn clean_word(word: &str) -> String {
    let edge = |c: char| {
        matches!(
            c,
            ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '<' | '>'
        )
    };
    let core = word.trim_matches(edge);
    if core.is_empty() || !(looks_like_jwt(core) || looks_like_opaque_token(core)) {
        return word.to_string();
    }
    word.replacen(core, REDACTED, 1)
}

fn clean_text(text: &str) -> String {
    // Tokens anywhere in a sentence, then Bearer values, URLs reduced to their host and
    // `name=value` secrets.
    let words: Vec<String> = text.split(' ').map(clean_word).collect();
    relay::error::redact(&words.join(" "), &[])
}

fn clean(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    if is_secret_key(key)
                        && !value.is_object()
                        && !value.is_array()
                        && !value.is_null()
                    {
                        (key.clone(), Value::String(REDACTED.to_string()))
                    } else {
                        (key.clone(), clean(value))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(clean).collect()),
        Value::String(text) => Value::String(clean_text(text)),
        other => other.clone(),
    }
}

/// `body` with every credential removed. JSON keeps its shape; anything else is treated as text.
pub fn sanitize(body: &str) -> String {
    match serde_json::from_str::<Value>(body) {
        Ok(value) => {
            serde_json::to_string_pretty(&clean(&value)).unwrap_or_else(|_| clean_text(body))
        }
        Err(_) => clean_text(body),
    }
}

/// Writes one sanitized answer to `target/live-fixtures/<platform>/<name>.json` and returns the path.
pub fn record(
    platform: &str,
    name: &str,
    status: u16,
    body: &str,
) -> std::io::Result<std::path::PathBuf> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("live-fixtures")
        .join(platform);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{name}.json"));
    let wrapped = serde_json::json!({
        "status": status,
        "body": serde_json::from_str::<Value>(&sanitize(body)).unwrap_or(Value::String(sanitize(body))),
    });
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&wrapped).unwrap_or_default(),
    )?;
    Ok(path)
}
