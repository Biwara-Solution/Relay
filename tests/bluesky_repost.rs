//! Bluesky reposts: the record shape, the hash that is read and not assumed, and one write that
//! is never repeated. Every test talks to a local fake of the member's server; nothing here
//! reaches a real platform.

#[path = "support/mod.rs"]
mod support;

#[allow(dead_code)]
#[path = "bluesky/common.rs"]
mod common;

use relay::bluesky::repost::{REPOST_COLLECTION, create};
use relay::error::{ErrorClass, Phase, SdkError};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer};

use common::{DID, answer, body_json, credential, requests_to};
use support::{Turn, fast_http, scripted_server};

const GET_RECORD: &str = "com.atproto.repo.getRecord";
const CREATE_RECORD: &str = "com.atproto.repo.createRecord";

fn uri(rkey: &str) -> String {
    format!("at://{DID}/app.bsky.feed.post/{rkey}")
}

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

async fn mount_create(server: &MockServer, status: u16, body: &str) {
    Mock::given(method("POST"))
        .and(path(format!("/xrpc/{CREATE_RECORD}")))
        .respond_with(answer(status, body))
        .mount(server)
        .await;
}

const CREATED: &str =
    r#"{"uri":"at://did:plc:alice123/app.bsky.feed.repost/3krepost1","cid":"bafyrepostcid1"}"#;

#[tokio::test]
async fn the_repost_record_is_a_strong_reference_to_the_post() {
    let server = MockServer::start().await;
    mount_record(&server, "3kpost", "bafypost-from-the-read").await;
    mount_create(&server, 200, CREATED).await;
    let session = credential(&server.uri(), 3600, 86_400);

    let created = create(&fast_http(), &session, &uri("3kpost"))
        .await
        .expect("created");
    assert_eq!(
        created.uri,
        "at://did:plc:alice123/app.bsky.feed.repost/3krepost1"
    );
    assert_eq!(created.cid, "bafyrepostcid1");

    let writes = requests_to(&server, CREATE_RECORD).await;
    assert_eq!(writes.len(), 1);
    let body = body_json(&writes[0]);
    assert_eq!(body["repo"], DID);
    assert_eq!(body["collection"], REPOST_COLLECTION);
    assert_eq!(body["record"]["$type"], REPOST_COLLECTION);
    // the hash in the write is what the read answered, never an assumed one
    assert_eq!(
        body["record"]["subject"],
        json!({ "uri": uri("3kpost"), "cid": "bafypost-from-the-read" })
    );
    assert!(
        body["record"]["createdAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z'))
    );
    assert!(
        body["record"].get("text").is_none(),
        "a repost carries no text"
    );
}

fn assert_not_sent(error: &SdkError, code: &str) {
    assert_eq!(error.class, ErrorClass::RuleRefused, "{error}");
    assert_eq!(error.status, None, "{error}");
    assert_eq!(error.code, code, "{error}");
    assert!(error.nothing_created());
}

#[tokio::test]
async fn nothing_is_written_when_the_post_cannot_be_read() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{GET_RECORD}")))
        .respond_with(answer(
            400,
            r#"{"error":"RecordNotFound","message":"Could not locate record"}"#,
        ))
        .mount(&server)
        .await;
    mount_create(&server, 200, CREATED).await;
    let session = credential(&server.uri(), 3600, 86_400);

    let error = create(&fast_http(), &session, &uri("3kgone"))
        .await
        .expect_err("not found");
    assert_not_sent(&error, "parent_not_found");
    assert!(requests_to(&server, CREATE_RECORD).await.is_empty());
}

#[tokio::test]
async fn a_post_of_another_account_is_refused_before_any_request() {
    let server = MockServer::start().await;
    mount_create(&server, 200, CREATED).await;
    let session = credential(&server.uri(), 3600, 86_400);

    let foreign = "at://did:plc:someone-else/app.bsky.feed.post/3kpost";
    let error = create(&fast_http(), &session, foreign)
        .await
        .expect_err("another account");
    assert_not_sent(&error, "account_mismatch");
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );

    let error = create(&fast_http(), &session, "https://example.com/post")
        .await
        .expect_err("not an address");
    assert_not_sent(&error, "bad_record_id");
}

#[tokio::test]
async fn a_failed_write_is_sent_once_and_never_repeated() {
    let server = MockServer::start().await;
    mount_record(&server, "3kpost", "bafypost").await;
    mount_create(&server, 500, r#"{"error":"InternalServerError"}"#).await;
    let session = credential(&server.uri(), 3600, 86_400);

    let error = create(&fast_http(), &session, &uri("3kpost"))
        .await
        .expect_err("server error");
    // the request may have reached the platform: not a local refusal
    assert!(!error.nothing_created(), "{error}");
    assert_eq!(requests_to(&server, CREATE_RECORD).await.len(), 1);
}

#[tokio::test]
async fn an_answer_that_is_not_an_address_is_malformed() {
    let server = MockServer::start().await;
    mount_record(&server, "3kpost", "bafypost").await;
    mount_create(&server, 200, r#"{"uri":"not-an-address","cid":"bafy"}"#).await;
    let session = credential(&server.uri(), 3600, 86_400);

    let error = create(&fast_http(), &session, &uri("3kpost"))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "record_malformed");
}

#[tokio::test]
async fn a_failed_read_of_the_post_keeps_its_real_class_and_writes_nothing() {
    let cases = [
        (
            500,
            r#"{"error":"InternalServerError"}"#,
            ErrorClass::Retryable,
        ),
        (
            429,
            r#"{"error":"RateLimitExceeded"}"#,
            ErrorClass::RateLimited,
        ),
        (
            401,
            r#"{"error":"AuthenticationRequired"}"#,
            ErrorClass::AuthExpired,
        ),
    ];
    for (status, body, class) in cases {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/xrpc/{GET_RECORD}")))
            .respond_with(answer(status, body))
            .mount(&server)
            .await;
        mount_create(&server, 200, CREATED).await;
        let session = credential(&server.uri(), 3600, 86_400);

        let error = create(&fast_http(), &session, &uri("3kpost"))
            .await
            .expect_err("the read fails");
        assert_eq!(error.class, class, "{status}: {error}");
        assert_eq!(error.status, Some(status), "{status}: {error}");
        assert_eq!(error.phase, Phase::Read, "{status}: {error}");
        assert!(error.nothing_created(), "{status}: {error}");
        assert!(
            requests_to(&server, CREATE_RECORD).await.is_empty(),
            "{status}: a failed read writes nothing"
        );
    }
}

#[tokio::test]
async fn a_lost_answer_to_the_write_is_unknown_and_the_write_is_sent_once() {
    let record = json!({ "uri": uri("3kpost"), "cid": "bafypost", "value": {} }).to_string();
    let (addr, log) = scripted_server(vec![
        Turn::Reply {
            status: 200,
            body: record,
        },
        Turn::DropAfterRequest,
    ]);
    let session = credential(&format!("http://{addr}"), 3600, 86_400);

    let error = create(&fast_http(), &session, &uri("3kpost"))
        .await
        .expect_err("the answer is lost");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
    assert!(!error.nothing_created(), "{error}");
    let log = log.lock().expect("log lock");
    let writes = log
        .iter()
        .filter(|line| line.contains("createRecord"))
        .count();
    assert_eq!(writes, 1, "the write is never repeated: {log:?}");
}

#[tokio::test]
#[ignore = "bug (l): a repost is not idempotent; fixed in Tier 4"]
async fn a_post_that_is_already_reposted_is_not_reposted_again() {
    let server = MockServer::start().await;
    mount_record(&server, "3kpost", "bafypost").await;
    mount_create(&server, 200, CREATED).await;
    let session = credential(&server.uri(), 3600, 86_400);

    let _first = create(&fast_http(), &session, &uri("3kpost")).await;
    let _second = create(&fast_http(), &session, &uri("3kpost")).await;
    assert_eq!(
        requests_to(&server, CREATE_RECORD).await.len(),
        1,
        "the second call finds the repost and writes nothing"
    );
}
