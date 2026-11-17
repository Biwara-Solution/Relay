//! S3 and S7: the error table, retries, `Retry-After`, and what a lost answer means.

use std::time::Duration;

use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::read::get_record;
use relay::error::{ErrorClass, Phase};
use wiremock::MockServer;

use crate::common::{POST_URI, answer, count, credential, mount};
use crate::support::fast_http;

const CREATE_RECORD: &str = "com.atproto.repo.createRecord";
const GET_RECORD: &str = "com.atproto.repo.getRecord";

struct Row {
    status: u16,
    body: &'static str,
    code: &'static str,
    /// The class in the Read phase (a GET) and in the Commit phase (createRecord).
    read: ErrorClass,
    commit: ErrorClass,
}

fn table() -> Vec<Row> {
    use ErrorClass::*;
    let row = |status, body, code, read, commit| Row {
        status,
        body,
        code,
        read,
        commit,
    };
    vec![
        row(
            400,
            fixture!("s3_invalid_request.json"),
            "invalid_request",
            RuleRefused,
            RuleRefused,
        ),
        row(
            401,
            fixture!("s3_authentication_required.json"),
            "authentication_required",
            AuthExpired,
            AuthExpired,
        ),
        row(
            400,
            fixture!("s3_expired_token.json"),
            "expired_token",
            AuthExpired,
            AuthExpired,
        ),
        row(
            400,
            r#"{"error":"InvalidToken"}"#,
            "invalid_token",
            AuthExpired,
            AuthExpired,
        ),
        row(401, r#"{}"#, "http_401", AuthExpired, AuthExpired),
        row(
            403,
            r#"{"error":"Forbidden"}"#,
            "forbidden",
            RuleRefused,
            RuleRefused,
        ),
        row(
            404,
            r#"{"error":"NotFound"}"#,
            "not_found",
            RuleRefused,
            RuleRefused,
        ),
        row(
            413,
            r#"{"error":"PayloadTooLarge"}"#,
            "payload_too_large",
            RuleRefused,
            RuleRefused,
        ),
        row(
            400,
            fixture!("s3_account_takedown.json"),
            "account_takedown",
            RuleRefused,
            RuleRefused,
        ),
        row(
            429,
            fixture!("s3_rate_limit.json"),
            "rate_limit_exceeded",
            RateLimited,
            RateLimited,
        ),
        row(
            500,
            r#"{"error":"InternalServerError"}"#,
            "internal_server_error",
            Retryable,
            OutcomeUnknown,
        ),
        row(
            502,
            fixture!("s3_html_gateway.html"),
            "http_502",
            Retryable,
            OutcomeUnknown,
        ),
        row(
            503,
            r#"{"error":"ServiceUnavailable"}"#,
            "service_unavailable",
            Retryable,
            OutcomeUnknown,
        ),
        row(
            504,
            r#"{"error":"GatewayTimeout"}"#,
            "gateway_timeout",
            Retryable,
            OutcomeUnknown,
        ),
        row(
            501,
            r#"{"error":"MethodNotImplemented"}"#,
            "method_not_implemented",
            RuleRefused,
            RuleRefused,
        ),
        row(501, r#"{}"#, "http_501", RuleRefused, RuleRefused),
    ]
}

#[tokio::test]
async fn q_s3_error_table() {
    for row in table() {
        // Read phase: a GET
        let server = MockServer::start().await;
        mount(&server, "GET", GET_RECORD, answer(row.status, row.body)).await;
        let error = get_record(&fast_http(), &server.uri(), POST_URI)
            .await
            .expect_err("an error answer");
        assert_eq!(error.class, row.read, "read {} {}", row.status, row.code);
        assert_eq!(error.code, row.code, "read {}", row.status);
        assert_eq!(error.status, Some(row.status));
        assert_eq!(error.phase, Phase::Read);

        // Commit phase: createRecord
        let server = MockServer::start().await;
        mount(&server, "POST", CREATE_RECORD, answer(row.status, row.body)).await;
        let session = credential(&server.uri(), 3600, 86_400);
        let error = create_post(&fast_http(), &session, &PostRecord::new("hi"))
            .await
            .expect_err("an error answer");
        assert_eq!(
            error.class, row.commit,
            "commit {} {}",
            row.status, row.code
        );
        assert_eq!(error.code, row.code, "commit {}", row.status);
        assert_eq!(error.phase, Phase::Commit);
        assert_eq!(
            count(&server, CREATE_RECORD).await,
            1,
            "a create is sent once ({})",
            row.status
        );
    }
}

#[tokio::test]
async fn q_s3_501_is_never_retried_and_5xx_reads_are() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_RECORD,
        answer(501, r#"{"error":"MethodNotImplemented"}"#),
    )
    .await;
    get_record(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect_err("501");
    assert_eq!(count(&server, GET_RECORD).await, 1);

    for status in [500u16, 502, 503, 504] {
        let server = MockServer::start().await;
        mount(&server, "GET", GET_RECORD, answer(status, "{}")).await;
        get_record(&fast_http(), &server.uri(), POST_URI)
            .await
            .expect_err("5xx");
        assert_eq!(
            count(&server, GET_RECORD).await,
            3,
            "{status}: three attempts in all"
        );
    }
}

#[tokio::test]
async fn q_s3_429_with_and_without_retry_after() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_RECORD,
        answer(429, fixture!("s3_rate_limit.json")).insert_header("retry-after", "7"),
    )
    .await;
    let error = get_record(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(Duration::from_secs(7)));
    assert_eq!(
        count(&server, GET_RECORD).await,
        1,
        "a rate limit is not retried"
    );

    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_RECORD,
        answer(429, fixture!("s3_rate_limit.json")),
    )
    .await;
    let error = get_record(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, None);
    assert_eq!(count(&server, GET_RECORD).await, 1);
}

#[tokio::test]
async fn q_s7_429_is_rate_limited() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE_RECORD,
        answer(429, fixture!("s3_rate_limit.json")).insert_header("retry-after", "30"),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = create_post(&fast_http(), &session, &PostRecord::new("hi"))
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.status, Some(429));
    assert_eq!(error.retry_after, Some(Duration::from_secs(30)));
    assert!(error.nothing_created());
    assert_eq!(count(&server, CREATE_RECORD).await, 1);
}

#[tokio::test]
async fn a_500_on_create_record_is_one_request_and_leaves_the_outcome_unknown() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE_RECORD,
        answer(500, r#"{"error":"InternalServerError"}"#),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = create_post(&fast_http(), &session, &PostRecord::new("hi"))
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    assert_eq!(count(&server, CREATE_RECORD).await, 1);
}

#[tokio::test]
async fn a_create_answer_that_cannot_be_read_leaves_the_outcome_unknown() {
    for body in [
        r#"{}"#,
        r#"{"uri":"https://not-an-at-uri","cid":"c"}"#,
        "not json",
    ] {
        let server = MockServer::start().await;
        mount(&server, "POST", CREATE_RECORD, answer(200, body)).await;
        let session = credential(&server.uri(), 3600, 86_400);
        let error = create_post(&fast_http(), &session, &PostRecord::new("hi"))
            .await
            .expect_err("unusable");
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{body}");
        assert_eq!(count(&server, CREATE_RECORD).await, 1);
    }
}

#[tokio::test]
async fn a_server_that_cannot_be_reached_before_any_byte_is_a_connect_failure() {
    // a port nobody listens on
    let session = credential("http://127.0.0.1:1", 3600, 86_400);
    let error = create_post(&fast_http(), &session, &PostRecord::new("hi"))
        .await
        .expect_err("no server");
    assert!(error.connect_failed);
    assert!(error.nothing_created());
}
