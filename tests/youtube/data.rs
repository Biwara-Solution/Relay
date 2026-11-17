//! Fixtures and small helpers shared by the YouTube tests.

use std::collections::BTreeMap;

use relay::secret::Secret;

/// The access token every test uses. It must never appear in an error, a log or a stored field.
pub const TOKEN: &str = "tok-SECRET-youtube-123";

pub fn token() -> Secret<String> {
    Secret::new(TOKEN.to_string())
}

pub fn bearer() -> String {
    format!("Bearer {TOKEN}")
}

/// A fixture file of `tests/fixtures/youtube`.
pub fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/youtube/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap_or_else(|error| panic!("fixture {name}: {error}"))
}

pub fn fixture_json(name: &str) -> serde_json::Value {
    serde_json::from_str(&fixture(name)).unwrap_or_else(|error| panic!("fixture {name}: {error}"))
}

/// The query parameters of a `path?query` string.
pub fn query_of(path_and_query: &str) -> BTreeMap<String, String> {
    let query = path_and_query.split_once('?').map_or("", |(_, q)| q);
    url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect()
}

/// Nothing secret is in `text`.
pub fn assert_no_secrets(text: &str) {
    for secret in [
        TOKEN,
        crate::fake::UPLOAD_ID,
        "googleapis.com/upload",
        "uploadType",
    ] {
        assert!(!text.contains(secret), "{secret} leaked into: {text}");
    }
}
