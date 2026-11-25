//! Bluesky depth (stage 5, Task 9): replies as the parts of a thread. Rows S10 to S12 of the
//! plan. Every test talks to a local fake of the member's server; nothing here reaches a real
//! platform. The adapter side (alt texts, the converted image, a thread end to end) lives in
//! the host application that wraps this crate.

#[path = "support/mod.rs"]
mod support;

#[allow(dead_code)]
#[path = "bluesky/common.rs"]
mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::reply::{ReplyRef, StrongRef, create, strong_ref};
use relay::error::{ErrorClass, SdkError};
use serde_json::{Value, json};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer};

use common::{DID, answer, body_json, credential, query_value, requests_to};
use support::fast_http;

const GET_RECORD: &str = "com.atproto.repo.getRecord";
const CREATE_RECORD: &str = "com.atproto.repo.createRecord";

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bluesky/",
            $name
        ))
    };
}

fn uri(rkey: &str) -> String {
    format!("at://{DID}/app.bsky.feed.post/{rkey}")
}

/// The record `rkey` answers `getRecord` with the content hash `cid`.
async fn mount_record(server: &MockServer, rkey: &str, cid: &str) {
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{GET_RECORD}")))
        .and(query_param("rkey", rkey))
        .respond_with(answer(
            200,
            &json!({ "uri": uri(rkey), "cid": cid, "value": {} }).to_string(),
        ))
        .mount(server)
        .await;
}

async fn mount_create(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path(format!("/xrpc/{CREATE_RECORD}")))
        .respond_with(answer(200, fixture!("depth_create_reply.json")))
        .mount(server)
        .await;
}

/// Every request the server saw, as `(method, nsid)` in arrival order.
async fn sequence(server: &MockServer) -> Vec<(String, String)> {
    server
        .received_requests()
        .await
        .expect("requests are recorded")
        .into_iter()
        .map(|request| {
            (
                request.method.to_string(),
                request.url.path().trim_start_matches("/xrpc/").to_string(),
            )
        })
        .collect()
}

fn read() -> (String, String) {
    ("GET".to_string(), GET_RECORD.to_string())
}

fn write() -> (String, String) {
    ("POST".to_string(), CREATE_RECORD.to_string())
}

#[test]
fn a_post_record_without_a_reply_has_no_reply_field() {
    let record = PostRecord::new("hello");
    assert!(record.reply.is_none());
    let value = record.to_json(chrono::Utc::now());
    assert!(value.get("reply").is_none());
}

#[test]
fn the_reply_field_is_the_two_strong_references() {
    let mut record = PostRecord::new("second");
    let first = StrongRef {
        uri: uri("3kroot"),
        cid: "bafyroot".to_string(),
    };
    let previous = StrongRef {
        uri: uri("3kprev"),
        cid: "bafyprev".to_string(),
    };
    record.reply = Some(ReplyRef {
        root: first,
        parent: previous,
    });
    let value = record.to_json(chrono::Utc::now());
    assert_eq!(
        value["reply"],
        json!({
            "root": { "uri": uri("3kroot"), "cid": "bafyroot" },
            "parent": { "uri": uri("3kprev"), "cid": "bafyprev" },
        })
    );
    assert_eq!(value["$type"], "app.bsky.feed.post");
}

#[tokio::test]
async fn q_s10_reply_record_shape() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    mount_record(&server, "3kprev", "bafyprev").await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);

    // a first reply: root and parent are the same post
    let created = create(
        &fast_http(),
        &session,
        "first reply",
        &uri("3kroot"),
        &uri("3kroot"),
    )
    .await
    .expect("created");
    assert_eq!(created.uri, uri("3kreply1"));
    assert_eq!(created.cid, "bafyreireplycid1");

    // a deeper reply: root is the first post, parent the previous reply
    create(
        &fast_http(),
        &session,
        "second reply",
        &uri("3kroot"),
        &uri("3kprev"),
    )
    .await
    .expect("created");

    let writes = requests_to(&server, CREATE_RECORD).await;
    assert_eq!(writes.len(), 2);
    let first = body_json(&writes[0]);
    assert_eq!(first["repo"], DID);
    assert_eq!(first["collection"], "app.bsky.feed.post");
    assert_eq!(first["record"]["$type"], "app.bsky.feed.post");
    assert_eq!(first["record"]["text"], "first reply");
    assert_eq!(
        first["record"]["reply"],
        json!({
            "root": { "uri": uri("3kroot"), "cid": "bafyroot" },
            "parent": { "uri": uri("3kroot"), "cid": "bafyroot" },
        })
    );
    let second = body_json(&writes[1]);
    assert_eq!(
        second["record"]["reply"],
        json!({
            "root": { "uri": uri("3kroot"), "cid": "bafyroot" },
            "parent": { "uri": uri("3kprev"), "cid": "bafyprev" },
        })
    );
    assert!(second["record"].get("embed").is_none(), "text only");
    assert!(
        second["record"]["createdAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z'))
    );
}

#[tokio::test]
async fn q_s10_cid_is_read_not_assumed() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot-from-the-read").await;
    mount_record(&server, "3kprev", "bafyprev-from-the-read").await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);

    create(&fast_http(), &session, "a", &uri("3kroot"), &uri("3kroot"))
        .await
        .expect("created");
    // same post twice: one read
    assert_eq!(sequence(&server).await, vec![read(), write()]);

    create(&fast_http(), &session, "b", &uri("3kroot"), &uri("3kprev"))
        .await
        .expect("created");
    // two posts: both are read, and the reads come before the write
    assert_eq!(
        sequence(&server).await,
        vec![read(), write(), read(), read(), write()]
    );
    let reads = requests_to(&server, GET_RECORD).await;
    assert_eq!(query_value(&reads[0], "repo").as_deref(), Some(DID));
    assert_eq!(
        query_value(&reads[0], "collection").as_deref(),
        Some("app.bsky.feed.post")
    );
    assert_eq!(query_value(&reads[0], "rkey").as_deref(), Some("3kroot"));
    assert_eq!(query_value(&reads[2], "rkey").as_deref(), Some("3kprev"));

    // the hashes in the write are what the reads answered
    let writes = requests_to(&server, CREATE_RECORD).await;
    let record: Value = body_json(&writes[1])["record"].clone();
    assert_eq!(record["reply"]["root"]["cid"], "bafyroot-from-the-read");
    assert_eq!(record["reply"]["parent"]["cid"], "bafyprev-from-the-read");
}

/// A refusal that sent nothing: local, no HTTP status, so the provider maps it to "not sent".
fn assert_not_sent(error: &SdkError, code: &str) {
    assert_eq!(error.class, ErrorClass::RuleRefused, "{error}");
    assert_eq!(error.status, None, "{error}");
    assert_eq!(error.code, code, "{error}");
    assert!(error.nothing_created());
}

#[tokio::test]
async fn q_s10_no_write_when_a_read_fails() {
    // the post is gone
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{GET_RECORD}")))
        .respond_with(answer(400, fixture!("depth_record_not_found.json")))
        .mount(&server)
        .await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = create(&fast_http(), &session, "a", &uri("3kroot"), &uri("3kroot"))
        .await
        .expect_err("not found");
    assert_not_sent(&error, "parent_not_found");
    assert!(requests_to(&server, CREATE_RECORD).await.is_empty());

    // the server fails on the read: retried as a read, still no write
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{GET_RECORD}")))
        .respond_with(answer(500, r#"{"error":"InternalServerError"}"#))
        .mount(&server)
        .await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = create(&fast_http(), &session, "a", &uri("3kroot"), &uri("3kroot"))
        .await
        .expect_err("server error");
    // the read keeps the class of what happened (a server error is retryable), not a refusal
    assert_eq!(error.class, ErrorClass::Retryable, "{error}");
    assert_eq!(error.status, Some(500), "{error}");
    assert!(error.nothing_created(), "{error}");
    assert!(requests_to(&server, CREATE_RECORD).await.is_empty());

    // the root reads fine but the parent does not: still no write
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{GET_RECORD}")))
        .and(query_param("rkey", "3kprev"))
        .respond_with(answer(400, fixture!("depth_record_not_found.json")))
        .mount(&server)
        .await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = create(&fast_http(), &session, "b", &uri("3kroot"), &uri("3kprev"))
        .await
        .expect_err("parent gone");
    assert_not_sent(&error, "parent_not_found");
    assert!(requests_to(&server, CREATE_RECORD).await.is_empty());

    // an answer without a content hash is not guessed at
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{GET_RECORD}")))
        .respond_with(answer(200, fixture!("depth_get_record_no_cid.json")))
        .mount(&server)
        .await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = create(&fast_http(), &session, "a", &uri("3kroot"), &uri("3kroot"))
        .await
        .expect_err("no cid");
    assert_not_sent(&error, "parent_cid_missing");
    assert!(requests_to(&server, CREATE_RECORD).await.is_empty());
}

#[tokio::test]
async fn an_address_that_is_not_a_post_of_this_account_is_refused_before_any_request() {
    let server = MockServer::start().await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    for (root, code) in [
        ("not an address", "bad_record_id"),
        (
            "at://did:plc:alice123/app.bsky.feed.like/3klike",
            "bad_record_id",
        ),
        (
            "at://did:plc:bob456/app.bsky.feed.post/3kroot",
            "account_mismatch",
        ),
    ] {
        let error = strong_ref(&fast_http(), &session, root)
            .await
            .expect_err(root);
        assert_not_sent(&error, code);
        let error = create(&fast_http(), &session, "x", root, root)
            .await
            .expect_err(root);
        assert_not_sent(&error, code);
    }
    assert!(sequence(&server).await.is_empty());
}

#[tokio::test]
async fn the_strong_reference_is_the_address_asked_for_with_the_hash_read() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    let session = credential(&server.uri(), 3600, 86_400);
    let found = strong_ref(&fast_http(), &session, &uri("3kroot"))
        .await
        .expect("read");
    assert_eq!(
        found,
        StrongRef {
            uri: uri("3kroot"),
            cid: "bafyroot".to_string()
        }
    );
    // a reading takes no sign-in
    let reads = requests_to(&server, GET_RECORD).await;
    assert_eq!(reads.len(), 1);
    assert!(common::header(&reads[0], "authorization").is_none());
}

fn combining(count: usize, marks: usize) -> String {
    // `a` followed by `marks` acute accents (2 bytes each) is one grapheme of 1 + 2 * marks bytes
    let one = format!("a{}", "\u{301}".repeat(marks));
    one.repeat(count)
}

#[tokio::test]
async fn q_s11_each_reply_obeys_300_graphemes_3000_bytes() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let root = uri("3kroot");
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
    assert_eq!(family.len(), 25);

    // within both limits
    for text in [
        "x".repeat(300),
        // 300 graphemes of 9 bytes: 2700 bytes
        combining(300, 4),
        // 120 families: 120 graphemes and exactly 3000 bytes
        family.repeat(120),
    ] {
        create(&fast_http(), &session, &text, &root, &root)
            .await
            .unwrap_or_else(|error| panic!("{error}"));
    }
    let sent = requests_to(&server, CREATE_RECORD).await.len();
    assert_eq!(sent, 3);

    // over the grapheme limit
    for text in ["x".repeat(301), combining(301, 1)] {
        let error = create(&fast_http(), &session, &text, &root, &root)
            .await
            .expect_err("301 graphemes");
        assert_not_sent(&error, "too_long");
    }
    // within 300 graphemes but over 3000 bytes
    for text in [combining(300, 5), family.repeat(121)] {
        assert!(text.len() > 3000);
        let error = create(&fast_http(), &session, &text, &root, &root)
            .await
            .expect_err("over 3000 bytes");
        assert_not_sent(&error, "caption_bytes");
    }
    // a reply is not empty
    let error = create(&fast_http(), &session, "", &root, &root)
        .await
        .expect_err("empty");
    assert_not_sent(&error, "empty");
    // a refused text sent not one request: the 3 posts above are all the server saw
    assert_eq!(requests_to(&server, CREATE_RECORD).await.len(), sent);
    assert_eq!(requests_to(&server, GET_RECORD).await.len(), 3);
}

#[tokio::test]
async fn q_s11_facets_use_byte_offsets_in_replies() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let root = uri("3kroot");
    let text = "\u{1F600} caf\u{e9} \u{65e5}\u{672c} https://example.com/a?b=1 and more";
    create(&fast_http(), &session, text, &root, &root)
        .await
        .expect("created");
    let writes = requests_to(&server, CREATE_RECORD).await;
    let record = body_json(&writes[0])["record"].clone();
    assert_eq!(record["text"], text);
    let link = "https://example.com/a?b=1";
    let start = text.find(link).expect("the link is in the text");
    assert_ne!(
        start,
        text.chars().take_while(|c| *c != 'h').count(),
        "the offset is bytes, not characters"
    );
    assert_eq!(
        record["facets"],
        json!([{
            "index": { "byteStart": start, "byteEnd": start + link.len() },
            "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": link }],
        }])
    );
    // a reply with no link has no facets
    create(&fast_http(), &session, "plain words", &root, &root)
        .await
        .expect("created");
    let writes = requests_to(&server, CREATE_RECORD).await;
    assert!(body_json(&writes[1])["record"].get("facets").is_none());
}

#[tokio::test]
async fn q_s12_500_on_reply_is_one_request_and_unknown() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    Mock::given(method("POST"))
        .and(path(format!("/xrpc/{CREATE_RECORD}")))
        .respond_with(answer(500, r#"{"error":"InternalServerError"}"#))
        .mount(&server)
        .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let root = uri("3kroot");
    let error = create(&fast_http(), &session, "a", &root, &root)
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    // one read, one write, no second write
    assert_eq!(sequence(&server).await, vec![read(), write()]);

    // 502 and 503 are the same: the record may exist
    for status in [502u16, 503] {
        let server = MockServer::start().await;
        mount_record(&server, "3kroot", "bafyroot").await;
        Mock::given(method("POST"))
            .and(path(format!("/xrpc/{CREATE_RECORD}")))
            .respond_with(answer(status, r#"{"error":"Upstream"}"#))
            .mount(&server)
            .await;
        let session = credential(&server.uri(), 3600, 86_400);
        let error = create(&fast_http(), &session, "a", &root, &root)
            .await
            .expect_err("gateway");
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{status}");
        assert_eq!(requests_to(&server, CREATE_RECORD).await.len(), 1);
    }
}

/// A server that answers `getRecord` and, for `createRecord`, reads the request and then drops
/// the connection without a word: the answer is lost, so no address is known.
fn lost_answer_server(creates: Arc<AtomicUsize>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let creates = creates.clone();
            std::thread::spawn(move || {
                let mut seen: Vec<u8> = Vec::new();
                let mut buffer = [0u8; 65536];
                let mut total: Option<usize> = None;
                loop {
                    let n = match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    seen.extend_from_slice(&buffer[..n]);
                    if total.is_none()
                        && let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        let head = String::from_utf8_lossy(&seen[..end]).to_ascii_lowercase();
                        let length = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        total = Some(end + 4 + length);
                    }
                    if total.is_some_and(|total| seen.len() >= total) {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&seen).to_string();
                if head.starts_with("POST ") && head.contains(CREATE_RECORD) {
                    creates.fetch_add(1, Ordering::SeqCst);
                    // the answer is lost
                    return;
                }
                let body = json!({
                    "uri": format!("at://{DID}/app.bsky.feed.post/3kroot"),
                    "cid": "bafyroot",
                    "value": {},
                })
                .to_string();
                let text = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(text.as_bytes());
                let _ = stream.flush();
            });
        }
    });
    addr
}

#[tokio::test]
async fn q_s12_lost_answer_has_no_uri() {
    let creates = Arc::new(AtomicUsize::new(0));
    let addr = lost_answer_server(creates.clone());
    let session = credential(&format!("http://{addr}"), 3600, 86_400);
    let root = uri("3kroot");
    let result = create(&fast_http(), &session, "a", &root, &root).await;
    let error = result.expect_err("the answer was lost: no address");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
    assert!(!error.nothing_created());
    assert_eq!(
        creates.load(Ordering::SeqCst),
        1,
        "the write is never repeated"
    );
}

#[tokio::test]
async fn q_s12_an_answer_without_a_usable_address_is_unknown_too() {
    for body in ["{}", r#"{"uri":"https://not-an-at-uri","cid":"c"}"#, "nope"] {
        let server = MockServer::start().await;
        mount_record(&server, "3kroot", "bafyroot").await;
        Mock::given(method("POST"))
            .and(path(format!("/xrpc/{CREATE_RECORD}")))
            .respond_with(answer(200, body))
            .mount(&server)
            .await;
        let session = credential(&server.uri(), 3600, 86_400);
        let root = uri("3kroot");
        let error = create(&fast_http(), &session, "a", &root, &root)
            .await
            .expect_err(body);
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{body}");
        assert_eq!(requests_to(&server, CREATE_RECORD).await.len(), 1);
    }
}

#[tokio::test]
async fn a_rejected_reply_is_a_refusal_the_platform_answered() {
    let server = MockServer::start().await;
    mount_record(&server, "3kroot", "bafyroot").await;
    Mock::given(method("POST"))
        .and(path(format!("/xrpc/{CREATE_RECORD}")))
        .respond_with(answer(
            400,
            r#"{"error":"InvalidRequest","message":"Record/reply/root"}"#,
        ))
        .mount(&server)
        .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let root = uri("3kroot");
    let error = create(&fast_http(), &session, "a", &root, &root)
        .await
        .expect_err("400");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(400));
    assert_eq!(error.code, "invalid_request");
    assert_eq!(requests_to(&server, CREATE_RECORD).await.len(), 1);
}

#[tokio::test]
async fn create_post_still_sends_a_plain_post_without_a_reply() {
    let server = MockServer::start().await;
    mount_create(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    create_post(&fast_http(), &session, &PostRecord::new("hello"))
        .await
        .expect("created");
    let writes = requests_to(&server, CREATE_RECORD).await;
    assert!(body_json(&writes[0])["record"].get("reply").is_none());
}
