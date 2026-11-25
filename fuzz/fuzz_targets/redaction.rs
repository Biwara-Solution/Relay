//! Redaction of arbitrary text with arbitrary secrets: it must never panic, the result is at most
//! `MESSAGE_LIMIT` characters, and a long secret that was passed in never survives. The input is
//! split on NUL bytes: the first part is the text, the others are the secrets.
#![no_main]

use libfuzzer_sys::fuzz_target;
use relay::error::{MESSAGE_LIMIT, redact};

fuzz_target!(|data: &[u8]| {
    let mut parts = data.split(|byte| *byte == 0);
    let Some(Ok(text)) = parts.next().map(std::str::from_utf8) else {
        return;
    };
    let secrets: Vec<&str> = parts.filter_map(|part| std::str::from_utf8(part).ok()).collect();
    let redacted = redact(text, &secrets);
    assert!(redacted.chars().count() <= MESSAGE_LIMIT, "too long");
    for secret in &secrets {
        // a short secret can legitimately appear inside the marker or in the text around it
        if secret.len() >= 12 && secret.chars().all(|c| c.is_ascii_alphanumeric()) {
            assert!(!redacted.contains(secret), "a secret survived");
        }
    }
});
