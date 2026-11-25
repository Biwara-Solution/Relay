//! Meta webhooks: the checks every Meta platform shares (Threads, Instagram, WhatsApp).
//!
//! **The handshake** (<https://developers.facebook.com/docs/graph-api/webhooks/getting-started>): when a
//! webhook is set up, Meta sends `GET <url>?hub.mode=subscribe&hub.verify_token=<your token>&hub.challenge=<n>`
//! and expects the challenge back as the body of a `200`. [`verify_challenge`] returns the challenge
//! only when the mode is `subscribe` and the token is the one the caller chose.
//!
//! **The signature**: each notification carries `X-Hub-Signature-256: sha256=<hex>`, the HMAC-SHA256
//! of the **raw** body with the app secret as the key. [`verify_signature`] checks it in constant
//! time. The raw bytes are what counts: a body that was parsed and written out again may not match.
//! (The header name and the algorithm are Meta's long-standing webhook convention and appear in the
//! Threads and WhatsApp webhook guides; neither was fetched in the research round, so a live
//! notification should confirm them.)
//!
//! The payload shapes differ per platform and are read in the platform's own module.

use sha2::{Digest, Sha256};

const BLOCK: usize = 64;

/// HMAC-SHA256 (RFC 2104) of `message` under `key`.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner_pad = [0x36u8; BLOCK];
    let mut outer_pad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        inner_pad[i] ^= block[i];
        outer_pad[i] ^= block[i];
    }
    let mut inner = Sha256::new();
    inner.update(inner_pad);
    inner.update(message);
    let inner_hash = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(outer_pad);
    outer.update(inner_hash);
    outer.finalize().into()
}

/// True when `header` (`sha256=<hex>`) is the signature of `body` under `app_secret`. An empty secret,
/// a header that is not `sha256=` plus 64 hex digits, and any mismatch are all `false`.
pub fn verify_signature(app_secret: &str, body: &[u8], header: &str) -> bool {
    if app_secret.is_empty() {
        return false;
    }
    let Some(hex_digits) = header.trim().strip_prefix("sha256=") else {
        return false;
    };
    let Ok(given) = hex::decode(hex_digits) else {
        return false;
    };
    let expected = hmac_sha256(app_secret.as_bytes(), body);
    if given.len() != expected.len() {
        return false;
    }
    given
        .iter()
        .zip(expected.iter())
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

/// The challenge to answer a webhook set-up request with: `Some(challenge)` when `mode` is
/// `subscribe` and `token` equals `expected_token` (compared in constant time; an empty expected
/// token never matches), else `None` (answer `403`).
pub fn verify_challenge(
    mode: &str,
    token: &str,
    challenge: &str,
    expected_token: &str,
) -> Option<String> {
    if mode != "subscribe" || !crate::oauth::verify_state(expected_token, token) {
        return None;
    }
    Some(challenge.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(bytes: &[u8]) -> String {
        hex::encode(bytes)
    }

    #[test]
    fn hmac_matches_the_rfc_4231_vectors() {
        // Test case 1.
        assert_eq!(
            hex_of(&hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        // Test case 2.
        assert_eq!(
            hex_of(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // Test case 6: a key longer than the block.
        assert_eq!(
            hex_of(&hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn a_good_signature_passes_and_every_change_fails() {
        let body = br#"{"object":"threads","entry":[]}"#;
        let good = format!("sha256={}", hex_of(&hmac_sha256(b"app-secret", body)));
        assert!(verify_signature("app-secret", body, &good));
        assert!(!verify_signature("other-secret", body, &good));
        assert!(!verify_signature("app-secret", b"{}", &good));
        assert!(!verify_signature("", body, &good));
        assert!(!verify_signature(
            "app-secret",
            body,
            &good[..good.len() - 2]
        ));
        assert!(!verify_signature("app-secret", body, "sha1=abcd"));
        assert!(!verify_signature("app-secret", body, "sha256=zz"));
        assert!(!verify_signature("app-secret", body, ""));
    }

    #[test]
    fn the_challenge_is_answered_only_for_subscribe_and_the_right_token() {
        assert_eq!(
            verify_challenge("subscribe", "t0ken", "1158201444", "t0ken"),
            Some("1158201444".to_string())
        );
        assert_eq!(verify_challenge("unsubscribe", "t0ken", "1", "t0ken"), None);
        assert_eq!(verify_challenge("subscribe", "wrong", "1", "t0ken"), None);
        assert_eq!(verify_challenge("subscribe", "", "1", ""), None);
    }
}
