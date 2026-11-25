//! Secrets never reach an error, a log line or a stored message.

use std::io;
use std::sync::{Arc, Mutex};

use relay::error::{ErrorClass, Phase, SdkError, redact};
use relay::http::generic_error;
use relay::secret::Secret;
use reqwest::Method;
use tracing_subscriber::fmt::MakeWriter;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::fast_http;

#[test]
fn a_bearer_token_is_removed() {
    let out = redact(
        "401 for Authorization: Bearer ya29.A0AbCdEfGh and more",
        &[],
    );
    assert!(!out.contains("ya29"), "{out}");
    assert!(out.contains("Bearer"), "{out}");
}

#[test]
fn form_values_are_removed() {
    let body = "client_id=abc&client_secret=s3cr3t-value&grant_type=refresh_token&refresh_token=1//0gTokenValue";
    let out = redact(body, &[]);
    assert!(!out.contains("s3cr3t-value"), "{out}");
    assert!(!out.contains("0gTokenValue"), "{out}");
    assert!(out.contains("grant_type=refresh_token"), "{out}");
    assert!(out.contains("client_id=abc"), "{out}");
}

#[test]
fn json_values_are_removed() {
    let body = r#"{"access_token":"ya29.secret-one","refresh_token":"1//secret-two","expires_in":3599,"accessJwt":"eyJ.secret.three"}"#;
    let out = redact(body, &[]);
    for leaked in ["secret-one", "secret-two", "secret.three"] {
        assert!(!out.contains(leaked), "{out}");
    }
    assert!(out.contains("expires_in"), "{out}");
}

#[test]
fn a_password_is_removed_in_both_spellings() {
    let json = redact(
        r#"{"identifier":"a.bsky.social","password":"abcd-efgh-ijkl-mnop"}"#,
        &[],
    );
    assert!(!json.contains("abcd-efgh"), "{json}");
    let form = redact("identifier=a&password=hunter2&x=1", &[]);
    assert!(!form.contains("hunter2"), "{form}");
}

#[test]
fn a_resumable_upload_url_is_reduced_to_its_host() {
    let url = "https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&upload_id=AEnB2UrSecretId";
    let out = redact(&format!("PUT {url} failed"), &[]);
    assert!(!out.contains("AEnB2UrSecretId"), "{out}");
    assert!(!out.contains("/upload/youtube"), "{out}");
    assert!(out.contains("www.googleapis.com"), "{out}");
    assert!(out.contains("failed"), "{out}");
}

#[test]
fn a_tiktok_upload_url_is_removed() {
    let body = r#"{"data":{"publish_id":"v_pub_1","upload_url":"https://open-upload.tiktokapis.com/video/?upload_id=67890&upload_token=Xj3KdSecret"},"error":{"code":"ok"}}"#;
    let out = redact(body, &[]);
    assert!(!out.contains("Xj3KdSecret"), "{out}");
    assert!(!out.contains("67890"), "{out}");
}

#[test]
fn supplied_secrets_are_removed_also_when_form_encoded() {
    let out = redact(
        "the value tok-123 and the encoded a+b%26c were seen",
        &["tok-123", "a b&c"],
    );
    assert!(!out.contains("tok-123"), "{out}");
    assert!(!out.contains("a+b%26c"), "{out}");
    assert_eq!(redact("nothing here", &[""]), "nothing here");
}

#[test]
fn a_redacted_marker_is_not_doubled() {
    let out = redact("Authorization: Bearer abc123", &["abc123"]);
    assert_eq!(out.matches("[redacted]").count(), 1, "{out}");
    assert!(!out.contains("]]"), "{out}");
}

#[test]
fn text_is_cut_at_300_characters_on_a_character_boundary() {
    let long = "é".repeat(1000);
    let out = redact(&long, &[]);
    assert_eq!(out.chars().count(), 300);
    let emoji = "😀".repeat(400);
    let out = redact(&emoji, &[]);
    assert_eq!(out.chars().count(), 300);
    assert_eq!(redact("short", &[]), "short");
}

#[test]
fn a_megabyte_of_urls_is_redacted_in_a_blink() {
    // Many `http://` tokens and no `https://` used to cost a rescan of the whole text per token.
    let body = "http://a ".repeat(120_000);
    assert!(body.len() > 1_000_000);
    let started = std::time::Instant::now();
    let out = redact(&body, &[]);
    assert!(
        // Fast code needs milliseconds; the rescan per token took minutes. The bound only has
        // to tell those two apart, so a loaded machine cannot reach it.
        started.elapsed() < std::time::Duration::from_secs(30),
        "took {:?}",
        started.elapsed()
    );
    assert_eq!(out.chars().count(), 300);
    assert!(out.starts_with("http://a http://a "), "{out}");
}

#[test]
fn a_secret_inside_a_huge_text_is_still_removed() {
    let secret = "S3CRET-TOKEN-VALUE";
    // Before, straddling and after the window the passes look at.
    let body = format!(
        "{}{secret} {}password={} and {secret}",
        "y".repeat(2390),
        "z".repeat(100),
        "p".repeat(500_000)
    );
    let out = redact(&body, &[secret]);
    assert!(!out.contains(secret), "{out}");
    assert!(!out.contains("pppp"), "{out}");
    let short = format!("password={} then {secret}", "p".repeat(500_000));
    let out = redact(&short, &[secret]);
    assert_eq!(out, "password=[redacted]");
}

#[test]
fn debug_of_a_secret_hides_the_value() {
    let secret = Secret::new("hunter2-very-secret".to_string());
    let text = format!("{secret:?}");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("redacted"), "{text}");
    assert_eq!(secret.expose(), "hunter2-very-secret");
}

#[test]
fn an_error_built_from_a_body_with_secrets_shows_none_in_display_or_debug() {
    let body = r#"{"error":"bad","detail":"Bearer ya29.leak refresh_token=1//leak client_secret=leak password=leak https://x.example/upload/leak?id=leak"}"#;
    let error = SdkError::new(
        "youtube",
        Phase::Commit,
        ErrorClass::OutcomeUnknown,
        "bad",
        body,
        &["session-secret"],
    );
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains("leak"), "{text}");
    }
    assert!(error.message.chars().count() <= 300);
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl io::Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("capture lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = CaptureWriter;

    fn make_writer(&'a self) -> CaptureWriter {
        CaptureWriter(self.0.clone())
    }
}

#[test]
fn a_failing_call_leaves_no_secret_in_the_error_or_the_log() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(capture.clone())
        .finish();
    let (error, uri) = tracing::subscriber::with_default(subscriber, || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            let server = MockServer::start().await;
            let body = r#"{"error":{"code":"boom","message":"failed for Bearer tok-SECRET-123 at https://example.com/upload/sess-SECRET-URL?x=1"}}"#;
            Mock::given(any())
                .respond_with(ResponseTemplate::new(500).set_body_string(body))
                .mount(&server)
                .await;
            let session = format!("{}/upload/sess-SECRET-URL", server.uri());
            let token = Secret::new("tok-SECRET-123".to_string());
            let error = fast_http()
                .request("youtube", Phase::Commit, Method::PUT, &session)
                .bearer(&token)
                .secret(&session)
                .send(generic_error)
                .await
                .expect_err("the platform answered 500");
            (error, server.uri())
        })
    });
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    let captured =
        String::from_utf8(capture.0.lock().expect("capture lock").clone()).expect("utf8");
    for text in [error.to_string(), format!("{error:?}"), captured] {
        assert!(!text.contains("SECRET"), "{text}");
    }
    assert!(!error.message.contains(&uri));
}

/// The input the fuzzer found: a text and secrets (split on NUL) whose letters are in the marker.
const FUZZ_OOM: [u8; 219] = [
    8, 0, 16, 0, 8, 48, 0, 8, 0, 0, 0, 0, 0, 156, 255, 0, 100, 0, 114, 101, 76, 76, 76, 76, 76, 59,
    76, 76, 76, 8, 0, 16, 0, 8, 48, 0, 8, 0, 0, 0, 0, 0, 156, 255, 0, 100, 0, 114, 101, 76, 76, 76,
    76, 76, 59, 76, 76, 76, 114, 108, 91, 114, 101, 100, 97, 99, 116, 0, 0, 8, 0, 0, 0, 0, 0, 100,
    0, 0, 100, 0, 0, 0, 116, 0, 72, 0, 100, 0, 100, 0, 0, 100, 0, 0, 0, 100, 255, 255, 191, 255,
    255, 255, 255, 1, 100, 0, 0, 0, 116, 0, 72, 0, 100, 0, 100, 0, 0, 100, 0, 0, 0, 108, 0, 100,
    16, 0, 100, 0, 0, 0, 100, 0, 100, 16, 0, 0, 100, 0, 114, 108, 91, 114, 101, 100, 97, 99, 116,
    0, 0, 8, 0, 0, 0, 0, 0, 100, 0, 0, 100, 0, 0, 0, 116, 0, 72, 0, 100, 0, 100, 0, 0, 100, 0, 0,
    0, 100, 255, 255, 191, 255, 255, 255, 255, 1, 100, 0, 0, 0, 116, 0, 72, 0, 100, 0, 100, 0, 0,
    100, 0, 0, 0, 108, 0, 100, 16, 0, 100, 0, 0, 0, 100, 0, 100, 16, 0, 0, 100, 0, 72,
];

#[test]
fn secrets_that_appear_in_the_marker_cannot_make_the_text_grow() {
    // `redact` replaced the secrets one after another on the text already redacted, so a secret
    // such as `d` matched inside `[redacted]` again and the text grew exponentially (2 GB from
    // 219 bytes). All secrets are now replaced in one pass over the original text.
    let mut parts = FUZZ_OOM.split(|byte| *byte == 0);
    let text = String::from_utf8_lossy(parts.next().expect("a text")).to_string();
    let secrets: Vec<String> = parts
        .filter_map(|part| std::str::from_utf8(part).ok().map(str::to_string))
        .collect();
    let refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let started = std::time::Instant::now();
    let redacted = relay::error::redact(&text, &refs);
    assert!(redacted.chars().count() <= relay::error::MESSAGE_LIMIT);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "it is not slow either"
    );

    // the same shape, spelled out: many secrets, all letters of the marker, a long text
    let letters: Vec<&str> = ["d", "e", "r", "a", "c", "t", "[", "]"]
        .into_iter()
        .cycle()
        .take(96)
        .collect();
    let long = "reacted [d] ".repeat(2000);
    let started = std::time::Instant::now();
    let redacted = relay::error::redact(&long, &letters);
    assert!(redacted.chars().count() <= relay::error::MESSAGE_LIMIT);
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn a_secret_is_replaced_once_and_the_longest_match_wins() {
    let out = relay::error::redact("token=abc-SECRET-123 and abc", &["abc", "abc-SECRET-123"]);
    assert!(!out.contains("SECRET"), "{out}");
    assert!(!out.contains("abc"), "{out}");
    // a form-encoded spelling goes in the same pass
    let out = relay::error::redact("q=a+b%26c and a b&c", &["a b&c"]);
    assert!(!out.contains("a+b"), "{out}");
    assert!(!out.contains("a b&c"), "{out}");
}
