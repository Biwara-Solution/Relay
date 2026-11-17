//! YouTube depth: the tags, description and made-for-kids answer in the insert body (Y13, Y14),
//! the custom thumbnail (Y15, Y16), the first comment (Y17) and the scopes asked at every
//! connect. Every test talks to a local fake that records what it was sent.

#[path = "support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use bytes::Bytes;
use relay::clock::SystemClock;
use relay::error::{ErrorClass, Phase};
use relay::oauth::OAuthApp;
use relay::rules::MediaFacts;
use relay::secret::Secret;
use relay::youtube::rules::{TAGS_MAX_LENGTH, check, upload_request};
use relay::youtube::{
    COMMENT_MAX_CHARS, CommentId, DEFAULT_CHUNK, SCOPE_FORCE_SSL, SCOPE_READONLY, SCOPE_UPLOAD,
    SCOPES, SinkError, THUMBNAIL_MAX_BYTES, UploadOutcome, UploadSession, UploadSessionSink,
    YouTube, YouTubeEndpoints, tags_length,
};
use serde_json::{Value, json};

use support::fast_http;
use support::source::{GeneratedSource, matches_pattern};

const TOKEN: &str = "tok-SECRET-depth";
const MIB: u64 = 1024 * 1024;

/* ------------------------------------------------------------ the fake ---- */

#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn param(&self, name: &str) -> Option<String> {
        self.query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| value.to_string())
        })
    }
}

#[derive(Clone)]
enum Reply {
    Json(u16, String),
    /// The answer starts and then the connection breaks.
    Lost,
}

struct Shared {
    addr: SocketAddr,
    seen: Mutex<Vec<Seen>>,
    replies: Mutex<HashMap<String, Reply>>,
}

struct Fake {
    shared: Arc<Shared>,
}

fn json_reply(status: u16, body: &str) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("response")
}

async fn handle(State(shared): State<Arc<Shared>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let path = parts.uri.path().to_string();
    let seen = Seen {
        method: parts.method.to_string(),
        path: path.clone(),
        query: parts.uri.query().unwrap_or("").to_string(),
        headers: parts
            .headers
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str().to_string(),
                    value.to_str().unwrap_or("").to_string(),
                )
            })
            .collect(),
        body: bytes.to_vec(),
    };
    let method = seen.method.clone();
    shared.seen.lock().expect("seen lock").push(seen);
    let scripted = shared
        .replies
        .lock()
        .expect("replies lock")
        .get(&path)
        .cloned();
    match scripted {
        Some(Reply::Json(status, body)) => return json_reply(status, &body),
        Some(Reply::Lost) => {
            let broken = futures::stream::iter(vec![Err::<Bytes, std::io::Error>(
                std::io::Error::other("reset"),
            )]);
            return Response::builder()
                .status(200)
                .body(Body::from_stream(broken))
                .expect("response");
        }
        None => {}
    }
    match (method.as_str(), path.as_str()) {
        ("POST", "/upload/youtube/v3/videos") => Response::builder()
            .status(200)
            .header(
                "location",
                format!("http://{}/session/s1?upload_id=ID", shared.addr),
            )
            .body(Body::empty())
            .expect("response"),
        ("PUT", "/session/s1") => json_reply(201, r#"{"id":"vid-1"}"#),
        ("POST", "/upload/youtube/v3/thumbnails/set") => json_reply(
            200,
            r#"{"kind":"youtube#thumbnailSetResponse","items":[{}]}"#,
        ),
        ("POST", "/youtube/v3/commentThreads") => json_reply(
            200,
            r#"{"kind":"youtube#commentThread","id":"Ugx-comment-1"}"#,
        ),
        _ => json_reply(404, "{}"),
    }
}

impl Fake {
    async fn start() -> Fake {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("address");
        let shared = Arc::new(Shared {
            addr,
            seen: Mutex::new(Vec::new()),
            replies: Mutex::new(HashMap::new()),
        });
        let app = Router::new().fallback(handle).with_state(shared.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.ok();
        });
        Fake { shared }
    }

    fn client(&self) -> YouTube {
        YouTube::new(
            fast_http(),
            YouTubeEndpoints::at(&format!("http://{}", self.shared.addr)),
            Arc::new(SystemClock),
        )
    }

    /// Every request to `path` from now on gets this answer.
    fn script(&self, path: &str, reply: Reply) {
        self.shared
            .replies
            .lock()
            .expect("replies lock")
            .insert(path.to_string(), reply);
    }

    fn seen(&self) -> Vec<Seen> {
        self.shared.seen.lock().expect("seen lock").clone()
    }

    fn seen_at(&self, path: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|request| request.path == path)
            .collect()
    }
}

fn token() -> Secret<String> {
    Secret::new(TOKEN.to_string())
}

fn failure(code: u16, reason: &str) -> Reply {
    Reply::Json(
        code,
        json!({"error": {"code": code, "message": "a message",
                         "errors": [{"reason": reason, "domain": "youtube.thumbnail"}]}})
        .to_string(),
    )
}

struct NullSink;

#[async_trait]
impl UploadSessionSink for NullSink {
    async fn session_started(&self, _session: &UploadSession) -> Result<(), SinkError> {
        Ok(())
    }
}

fn video() -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: 10,
        width: Some(1080),
        height: Some(1920),
        duration_ms: Some(15_000),
    }
}

fn options() -> Value {
    json!({ "title": "Hi", "privacy": "public", "madeForKids": false })
}

fn with(extra: Value) -> Value {
    let mut base = options();
    for (key, value) in extra.as_object().expect("an object").clone() {
        base[key] = value;
    }
    base
}

fn name_of(options: &Value, caption: &str) -> String {
    upload_request(options, caption, "video/mp4")
        .expect_err("refused")
        .name
        .to_string()
}

fn tags(list: &[&str]) -> Vec<String> {
    list.iter().map(|tag| tag.to_string()).collect()
}

/// Uploads a small video with `options` and `caption` and returns the body of the init request.
async fn init_body(options: &Value, caption: &str) -> Value {
    let fake = Fake::start().await;
    let request = upload_request(options, caption, "video/mp4").expect("a valid request");
    let source = GeneratedSource::new(1000, "video/mp4");
    let outcome = fake
        .client()
        .upload_video(&token(), &request, &source, &NullSink, DEFAULT_CHUNK)
        .await
        .expect("uploaded");
    assert_eq!(
        outcome,
        UploadOutcome::Done {
            video_id: "vid-1".to_string()
        }
    );
    fake.seen_at("/upload/youtube/v3/videos")[0].json()
}

/* ------------------------------------------------------ Y13 and Y14 ---- */

#[tokio::test]
async fn q_y13_tags_title_description_in_the_insert_body() {
    // Tags in order, the description falls back to the caption.
    let body = init_body(
        &with(json!({
            "title": "A title", "privacy": "unlisted",
            "tags": ["rust", "web dev", "Caf\u{e9}"], "parts": [], "v": 1, "platform": "youtube"
        })),
        "the caption",
    )
    .await;
    assert_eq!(
        body,
        json!({
            "snippet": {
                "title": "A title",
                "description": "the caption",
                "tags": ["rust", "web dev", "Caf\u{e9}"],
            },
            "status": { "privacyStatus": "unlisted", "selfDeclaredMadeForKids": false },
        })
    );

    // A description of its own wins; no tags means no `tags` key at all.
    let body = init_body(&with(json!({ "description": "Own words" })), "the caption").await;
    assert_eq!(
        body,
        json!({
            "snippet": { "title": "Hi", "description": "Own words" },
            "status": { "privacyStatus": "public", "selfDeclaredMadeForKids": false },
        })
    );
    let body = init_body(&with(json!({ "tags": [] })), "c").await;
    assert!(body["snippet"].get("tags").is_none(), "{body}");
}

#[test]
fn q_y13_limits_by_code_points_bytes_and_tag_formula() {
    let check_with = |options: Value, caption: &str| check(caption, &[video()], &options);
    let refused = |options: Value, caption: &str| {
        check_with(options, caption)
            .expect_err("refused")
            .name
            .to_string()
    };

    // The title: 100 code points pass (an emoji is one, and four bytes), 101 do not.
    assert!(check_with(with(json!({"title": "a".repeat(100)})), "x").is_ok());
    assert!(check_with(with(json!({"title": "\u{1F600}".repeat(100)})), "x").is_ok());
    assert_eq!(
        refused(with(json!({"title": "\u{1F600}".repeat(101)})), "x"),
        "youtubeTitleTooLong"
    );

    // The description: bytes. 5000 pass, 5001 do not; two-byte and three-byte letters count so.
    assert!(check_with(with(json!({"description": "a".repeat(5000)})), "x").is_ok());
    assert_eq!(
        refused(with(json!({"description": "a".repeat(5001)})), "x"),
        "descriptionOverBytes"
    );
    assert!(check_with(with(json!({"description": "\u{0E01}".repeat(1666)})), "x").is_ok());
    assert_eq!(
        refused(with(json!({"description": "\u{0E01}".repeat(1667)})), "x"),
        "descriptionOverBytes"
    );
    // The caption that becomes the description is held to the same limit.
    assert_eq!(
        refused(options(), &"\u{e9}".repeat(2501)),
        "descriptionOverBytes"
    );
    assert!(check_with(options(), &"\u{e9}".repeat(2500)).is_ok());

    // Neither the title, nor the description, nor the caption standing in for it takes `<` `>`.
    assert_eq!(
        refused(with(json!({"title": "a<b"})), "x"),
        "youtubeTitleInvalid"
    );
    assert_eq!(
        refused(with(json!({"description": "a>b"})), "x"),
        "youtubeDescriptionInvalid"
    );
    assert_eq!(refused(options(), "a < b"), "youtubeDescriptionInvalid");
    assert_eq!(name_of(&options(), "a > b"), "youtubeDescriptionInvalid");

    // The tag formula: characters, two more for a space, a comma between tags.
    assert_eq!(tags_length(&tags(&[])), 0);
    assert_eq!(tags_length(&tags(&["Foo-Baz"])), 7);
    assert_eq!(tags_length(&tags(&["Foo Baz"])), 9);
    assert_eq!(tags_length(&tags(&["a", "b"])), 3);
    assert_eq!(tags_length(&tags(&["a b", "c"])), 3 + 2 + 1 + 1);
    assert_eq!(tags_length(&tags(&["\u{e9}\u{e9}"])), 2);
    assert_eq!(TAGS_MAX_LENGTH, 500);
    assert!(check_with(with(json!({"tags": ["x".repeat(500)]})), "x").is_ok());
    let violation = check_with(with(json!({"tags": ["x".repeat(501)]})), "x").unwrap_err();
    assert_eq!(violation.name, "youtubeTagsTooLong");
    assert_eq!(violation.param("length"), Some("501"));
    assert_eq!(violation.param("limit"), Some("500"));
    // 249 + 250 + comma = 500; 250 + 250 + comma = 501.
    assert!(
        check_with(
            with(json!({"tags": ["x".repeat(249), "y".repeat(250)]})),
            "x"
        )
        .is_ok()
    );
    assert_eq!(
        refused(
            with(json!({"tags": ["x".repeat(250), "y".repeat(250)]})),
            "x"
        ),
        "youtubeTagsTooLong"
    );
    // 249 + space + 248 = 498, plus the two quotation marks = 500; one more letter is 501.
    let spaced = format!("{} {}", "x".repeat(249), "y".repeat(248));
    assert!(check_with(with(json!({"tags": [spaced]})), "x").is_ok());
    let spaced = format!("{} {}", "x".repeat(249), "y".repeat(249));
    assert_eq!(
        refused(with(json!({"tags": [spaced]})), "x"),
        "youtubeTagsTooLong"
    );
    // A blank tag, a repeat in any case, and a tag that is not text.
    assert_eq!(
        refused(with(json!({"tags": ["rust", " "]})), "x"),
        "youtubeTagsInvalid"
    );
    assert_eq!(
        refused(with(json!({"tags": ["Caf\u{e9}", "caf\u{c9}"]})), "x"),
        "youtubeTagsInvalid"
    );
    assert_eq!(
        refused(with(json!({"tags": ["a", 5]})), "x"),
        "youtubeChoose"
    );
    assert_eq!(refused(with(json!({"tags": "a,b"})), "x"), "youtubeChoose");
}

#[tokio::test]
async fn q_y14_made_for_kids_is_always_sent_and_never_defaulted() {
    for answer in [true, false] {
        let body = init_body(&with(json!({"madeForKids": answer})), "c").await;
        assert_eq!(body["status"]["selfDeclaredMadeForKids"], json!(answer));
    }
    // No answer, or an answer that is not a yes or a no, is refused and nothing is built.
    let mut missing = options();
    missing
        .as_object_mut()
        .expect("an object")
        .remove("madeForKids");
    for bad in [
        missing,
        with(json!({"madeForKids": null})),
        with(json!({"madeForKids": "no"})),
    ] {
        assert_eq!(name_of(&bad, "c"), "youtubeChoose");
        assert_eq!(
            check("c", &[video()], &bad).unwrap_err().name,
            "youtubeChoose"
        );
    }
}

/* ------------------------------------------------------------ Y15, Y16 ---- */

#[tokio::test]
async fn q_y15_thumbnail_request_shape() {
    let fake = Fake::start().await;
    let source = GeneratedSource::new(1000, "image/jpeg");
    fake.client()
        .set_thumbnail(&token(), "vid-1", &source, "image/jpeg")
        .await
        .expect("set");
    let requests = fake.seen();
    assert_eq!(requests.len(), 1, "one request");
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/upload/youtube/v3/thumbnails/set");
    assert_eq!(request.param("videoId").as_deref(), Some("vid-1"));
    assert_eq!(request.param("uploadType").as_deref(), Some("media"));
    assert_eq!(request.header("content-type"), Some("image/jpeg"));
    // Streamed with its known length, not chunked.
    assert_eq!(request.header("content-length"), Some("1000"));
    assert!(request.header("transfer-encoding").is_none());
    assert_eq!(request.body.len(), 1000);
    assert!(matches_pattern(&request.body, 0), "the bytes are the image");
    // The member's own token, no other scope or key: the thumbnail needs none beyond the upload
    // scope that every connect asks.
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );

    // A PNG is sent as a PNG.
    let png = GeneratedSource::new(500, "image/png");
    fake.client()
        .set_thumbnail(&token(), "vid-2", &png, "image/png")
        .await
        .expect("set");
    assert_eq!(fake.seen()[1].header("content-type"), Some("image/png"));
    assert_eq!(fake.seen()[1].param("videoId").as_deref(), Some("vid-2"));
}

#[tokio::test]
async fn q_y15_thumbnail_is_refused_locally_before_any_request() {
    let fake = Fake::start().await;
    let client = fake.client();
    let cases: Vec<(&str, GeneratedSource, &str, &str)> = vec![
        (
            "vid-1",
            GeneratedSource::new(1000, "image/webp"),
            "image/webp",
            "file_type",
        ),
        (
            "vid-1",
            GeneratedSource::new(1000, "image/gif"),
            "image/gif",
            "file_type",
        ),
        (
            "vid-1",
            GeneratedSource::new(0, "image/png"),
            "image/png",
            "empty_media",
        ),
        (
            "vid-1",
            GeneratedSource::new(THUMBNAIL_MAX_BYTES + 1, "image/jpeg"),
            "image/jpeg",
            "image_too_big",
        ),
        (
            "",
            GeneratedSource::new(10, "image/png"),
            "image/png",
            "video_id_missing",
        ),
    ];
    for (video_id, source, mime, code) in cases {
        let error = client
            .set_thumbnail(&token(), video_id, &source, mime)
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
        assert_eq!(error.class, ErrorClass::RuleRefused);
        assert_eq!(error.status, None, "a local refusal carries no status");
    }
    assert!(fake.seen().is_empty(), "not one request was made");

    // Exactly the cap passes.
    let exact = GeneratedSource::new(THUMBNAIL_MAX_BYTES, "image/jpeg");
    client
        .set_thumbnail(&token(), "vid-1", &exact, "image/jpeg")
        .await
        .expect("10 MiB is accepted");
    assert_eq!(fake.seen()[0].body.len() as u64, THUMBNAIL_MAX_BYTES);
    assert_eq!(THUMBNAIL_MAX_BYTES, 10 * MIB);
}

#[tokio::test]
async fn q_y16_error_table() {
    // (status, reason, class, code)
    let table: [(u16, &str, ErrorClass, &str); 9] = [
        (
            400,
            "invalidImage",
            ErrorClass::RuleRefused,
            "invalid_image",
        ),
        (
            400,
            "mediaBodyRequired",
            ErrorClass::RuleRefused,
            "media_body_required",
        ),
        (
            403,
            "forbidden",
            ErrorClass::RuleRefused,
            "thumbnail_not_allowed",
        ),
        (
            404,
            "videoNotFound",
            ErrorClass::RuleRefused,
            "video_not_found",
        ),
        (
            429,
            "uploadRateLimitExceeded",
            ErrorClass::RateLimited,
            "upload_rate_limit_exceeded",
        ),
        (
            403,
            "quotaExceeded",
            ErrorClass::RateLimited,
            "quota_exceeded",
        ),
        (401, "authError", ErrorClass::AuthExpired, "auth_error"),
        // The request carries a stream, which is never sent twice: a server error is one request,
        // `Retryable` with nothing created, because setting a thumbnail creates nothing.
        (500, "backendError", ErrorClass::Retryable, "backend_error"),
        (503, "backendError", ErrorClass::Retryable, "backend_error"),
    ];
    for (status, reason, class, code) in table {
        let fake = Fake::start().await;
        fake.script("/upload/youtube/v3/thumbnails/set", failure(status, reason));
        let source = GeneratedSource::new(1000, "image/jpeg");
        let error = fake
            .client()
            .set_thumbnail(&token(), "vid-1", &source, "image/jpeg")
            .await
            .unwrap_err();
        assert_eq!(error.class, class, "{status} {reason}");
        assert_eq!(error.code, code, "{status} {reason}");
        assert_eq!(error.status, Some(status));
        assert_eq!(error.phase, Phase::Upload);
        assert_eq!(fake.seen().len(), 1, "{status} {reason}: sent once");
        assert!(!format!("{error:?}").contains(TOKEN));
        if matches!(status, 500 | 503) {
            assert!(error.nothing_created());
        }
    }
}

#[tokio::test]
async fn q_y16_a_403_is_a_refusal_of_this_request_not_a_bad_sign_in() {
    let fake = Fake::start().await;
    fake.script(
        "/upload/youtube/v3/thumbnails/set",
        failure(403, "forbidden"),
    );
    let source = GeneratedSource::new(1000, "image/jpeg");
    let error = fake
        .client()
        .set_thumbnail(&token(), "vid-1", &source, "image/jpeg")
        .await
        .unwrap_err();
    // Only a `401` is `AuthExpired`: that is what flags an account, and this is not it.
    assert_ne!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(403));
    assert_eq!(error.code, "thumbnail_not_allowed");
}

#[tokio::test]
async fn q_y15_only_a_failed_connection_is_a_connect_failure() {
    // Nothing listens here: not one byte left the machine.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    drop(listener);
    let client = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&format!("http://{addr}")),
        Arc::new(SystemClock),
    );
    let source = GeneratedSource::new(1000, "image/jpeg");
    let error = client
        .set_thumbnail(&token(), "vid-1", &source, "image/jpeg")
        .await
        .unwrap_err();
    assert!(error.connect_failed);
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
}

/* --------------------------------------------------------------- Y17 ---- */

#[tokio::test]
async fn q_y17_comment_request_shape() {
    let fake = Fake::start().await;
    let id = fake
        .client()
        .insert_comment(&token(), "UC-channel", "vid-1", "First! \u{e9}")
        .await
        .expect("commented");
    assert_eq!(id, CommentId("Ugx-comment-1".to_string()));
    let requests = fake.seen();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/youtube/v3/commentThreads");
    assert_eq!(request.param("part").as_deref(), Some("snippet"));
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(
        request.json(),
        json!({
            "snippet": {
                "channelId": "UC-channel",
                "videoId": "vid-1",
                "topLevelComment": { "snippet": { "textOriginal": "First! \u{e9}" } },
            }
        })
    );
}

#[tokio::test]
async fn q_y17_comment_is_refused_locally_before_any_request() {
    let fake = Fake::start().await;
    let client = fake.client();
    let too_long = "a".repeat(COMMENT_MAX_CHARS + 1);
    for (channel, video, text, code) in [
        ("UC", "v", "", "comment_text_required"),
        ("UC", "v", "   \n", "comment_text_required"),
        ("UC", "v", too_long.as_str(), "comment_text_too_long"),
        ("", "v", "hi", "channel_or_video_id_missing"),
        ("UC", " ", "hi", "channel_or_video_id_missing"),
    ] {
        let error = client
            .insert_comment(&token(), channel, video, text)
            .await
            .unwrap_err();
        assert_eq!(error.code, code);
        assert_eq!(error.class, ErrorClass::RuleRefused);
        assert_eq!(error.status, None);
    }
    assert!(fake.seen().is_empty());
    // The characters are counted, not the bytes: 10 000 two-byte letters pass.
    client
        .insert_comment(&token(), "UC", "v", &"\u{e9}".repeat(COMMENT_MAX_CHARS))
        .await
        .expect("10 000 characters");
}

#[tokio::test]
async fn q_y17_error_table() {
    let table: [(u16, &str, ErrorClass, &str); 12] = [
        (
            400,
            "channelOrVideoIdMissing",
            ErrorClass::RuleRefused,
            "channel_or_video_id_missing",
        ),
        (
            400,
            "commentTextRequired",
            ErrorClass::RuleRefused,
            "comment_text_required",
        ),
        (
            400,
            "commentTextTooLong",
            ErrorClass::RuleRefused,
            "comment_text_too_long",
        ),
        (
            400,
            "invalidCommentThreadMetadata",
            ErrorClass::RuleRefused,
            "invalid_comment_thread_metadata",
        ),
        (
            400,
            "processingFailure",
            ErrorClass::RuleRefused,
            "processing_failure",
        ),
        (403, "forbidden", ErrorClass::RuleRefused, "forbidden"),
        (
            403,
            "ineligibleAccount",
            ErrorClass::RuleRefused,
            "ineligible_account",
        ),
        (
            404,
            "channelNotFound",
            ErrorClass::RuleRefused,
            "channel_not_found",
        ),
        (
            404,
            "videoNotFound",
            ErrorClass::RuleRefused,
            "video_not_found",
        ),
        (
            403,
            "quotaExceeded",
            ErrorClass::RateLimited,
            "quota_exceeded",
        ),
        (
            429,
            "rateLimitExceeded",
            ErrorClass::RateLimited,
            "rate_limit_exceeded",
        ),
        (401, "authError", ErrorClass::AuthExpired, "auth_error"),
    ];
    for (status, reason, class, code) in table {
        let fake = Fake::start().await;
        fake.script("/youtube/v3/commentThreads", failure(status, reason));
        let error = fake
            .client()
            .insert_comment(&token(), "UC", "vid-1", "hello")
            .await
            .unwrap_err();
        assert_eq!(error.class, class, "{status} {reason}");
        assert_eq!(error.code, code, "{status} {reason}");
        assert_eq!(error.status, Some(status));
        assert_eq!(error.phase, Phase::Commit);
        assert_eq!(fake.seen().len(), 1, "{status} {reason}: sent once");
        assert!(!format!("{error:?}").contains(TOKEN));
    }
}

#[tokio::test]
async fn q_y17_500_on_comment_is_one_request_and_unknown() {
    // A server error, an answer that is not JSON, one without an id, and a lost connection: the
    // comment may exist and nothing can read it back, so each is unknown after ONE request.
    let cases = [
        Reply::Json(
            500,
            r#"{"error":{"errors":[{"reason":"backendError"}]}}"#.to_string(),
        ),
        Reply::Json(503, "{}".to_string()),
        Reply::Json(200, "not json".to_string()),
        Reply::Json(200, r#"{"kind":"youtube#commentThread"}"#.to_string()),
        Reply::Lost,
    ];
    for reply in cases {
        let fake = Fake::start().await;
        fake.script("/youtube/v3/commentThreads", reply);
        let error = fake
            .client()
            .insert_comment(&token(), "UC", "vid-1", "hello")
            .await
            .unwrap_err();
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
        assert_eq!(error.phase, Phase::Commit);
        assert!(!error.nothing_created());
        assert_eq!(fake.seen().len(), 1, "never repeated: {error}");
    }
}

/* ---------------------------------------------------- scopes at connect ---- */

#[test]
fn q_y17_every_connect_requests_all_scopes() {
    assert_eq!(
        SCOPES,
        [SCOPE_UPLOAD, SCOPE_READONLY, SCOPE_FORCE_SSL],
        "all three, always"
    );
    assert!(SCOPE_FORCE_SSL.ends_with("/auth/youtube.force-ssl"));
    let client = YouTube::new(
        fast_http(),
        YouTubeEndpoints::production(),
        Arc::new(SystemClock),
    );
    let app = OAuthApp {
        client_id: "cid".to_string(),
        client_secret: Secret::new("secret".to_string()),
    };
    // The only way to build the address: an app, a redirect and a state. There is no parameter
    // that could take a scope out.
    let url = client
        .authorize_url(&app, "https://app.example/cb", "st")
        .expect("url");
    let query = url.split_once('?').expect("a query").1;
    let scope = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("scope="))
        .expect("a scope parameter");
    for wanted in [SCOPE_UPLOAD, SCOPE_READONLY, SCOPE_FORCE_SSL] {
        let name = wanted.rsplit('/').next().expect("a name");
        assert!(
            scope.contains(&format!("%2Fauth%2F{name}")),
            "{name} missing from {scope}"
        );
    }
    assert_eq!(scope.matches("%2Fauth%2F").count(), 3);
}
