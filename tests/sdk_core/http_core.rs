//! The HTTP layer against local fake servers: headers, redirects, retries, bounds, timeouts.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{TimeZone, Utc};
use relay::clock::SystemClock;
use relay::error::{ErrorClass, Hint, Phase};
use relay::http::{
    ApiError, Http, HttpConfig, MAX_BODY_BYTES, RetryPolicy, USER_AGENT, generic_error,
    parse_retry_after,
};
use relay::media::MediaSource;
use relay::secret::Secret;
use reqwest::Method;
use wiremock::matchers::{any, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::fast_http;
use crate::support::source::{GeneratedSource, matches_pattern};

async fn count(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .expect("recording is on")
        .len()
}

#[test]
fn the_user_agent_names_the_crate_and_its_version() {
    assert_eq!(USER_AGENT, concat!("relay/", env!("CARGO_PKG_VERSION")));
}

#[tokio::test]
async fn every_request_carries_the_user_agent_and_the_bearer_token() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true})))
        .mount(&server)
        .await;
    let token = Secret::new("tok-abc".to_string());
    let answer = fast_http()
        .request(
            "youtube",
            Phase::Read,
            Method::GET,
            &format!("{}/v3/x", server.uri()),
        )
        .bearer(&token)
        .query(&[("part", "snippet,status"), ("mine", "true")])
        .send(generic_error)
        .await
        .expect("200");
    assert_eq!(answer.status, 200);
    let value: serde_json::Value = answer.json().expect("json");
    assert_eq!(value["ok"], true);
    let seen = server.received_requests().await.expect("recorded");
    let request = &seen[0];
    assert_eq!(
        request
            .headers
            .get("user-agent")
            .expect("agent")
            .to_str()
            .expect("text"),
        USER_AGENT
    );
    assert_eq!(
        request
            .headers
            .get("authorization")
            .expect("auth")
            .to_str()
            .expect("text"),
        "Bearer tok-abc"
    );
    assert_eq!(request.url.query(), Some("part=snippet%2Cstatus&mine=true"));
}

#[tokio::test]
async fn json_and_form_bodies_are_sent_with_their_content_types() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let http = fast_http();
    http.request("tiktok", Phase::Read, Method::POST, &server.uri())
        .json(&serde_json::json!({"a": 1}))
        .send(generic_error)
        .await
        .expect("json");
    http.request("tiktok", Phase::Read, Method::POST, &server.uri())
        .form(&[("grant_type", "refresh_token"), ("refresh_token", "1//a b")])
        .send(generic_error)
        .await
        .expect("form");
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(
        seen[0]
            .headers
            .get("content-type")
            .expect("type")
            .to_str()
            .expect("text"),
        "application/json"
    );
    assert_eq!(seen[0].body, br#"{"a":1}"#);
    assert_eq!(
        seen[1]
            .headers
            .get("content-type")
            .expect("type")
            .to_str()
            .expect("text"),
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        seen[1].body,
        b"grant_type=refresh_token&refresh_token=1%2F%2Fa+b"
    );
}

#[tokio::test]
async fn a_redirect_is_returned_and_never_followed() {
    let elsewhere = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&elsewhere)
        .await;
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/stolen", elsewhere.uri()).as_str()),
        )
        .mount(&server)
        .await;
    let token = Secret::new("tok-abc".to_string());
    let answer = fast_http()
        .request("linkedin", Phase::Read, Method::GET, &server.uri())
        .bearer(&token)
        .send(generic_error)
        .await
        .expect("a 302 is an answer, not an error");
    assert_eq!(answer.status, 302);
    assert!(
        answer
            .header("location")
            .expect("location")
            .ends_with("/stolen")
    );
    assert_eq!(count(&elsewhere).await, 0);
    assert_eq!(count(&server).await, 1);
    assert_eq!(answer.unexpected().class, ErrorClass::Retryable);
}

#[tokio::test]
async fn a_read_is_repeated_up_to_three_times_then_succeeds() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let answer = fast_http()
        .request("youtube", Phase::Read, Method::GET, &server.uri())
        .send(generic_error)
        .await
        .expect("third attempt");
    assert_eq!(answer.status, 200);
    assert_eq!(count(&server).await, 3);
}

#[tokio::test]
async fn a_read_that_keeps_failing_gives_up_after_three_attempts() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let error = fast_http()
        .request("youtube", Phase::Read, Method::GET, &server.uri())
        .send(generic_error)
        .await
        .expect_err("500 every time");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(count(&server).await, 3);
}

#[tokio::test]
async fn an_upload_with_a_body_in_memory_is_repeated_but_a_stream_is_not() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let http = fast_http();
    let error = http
        .request("linkedin", Phase::Upload, Method::PUT, &server.uri())
        .bytes(Bytes::from_static(b"abc"), "application/octet-stream")
        .send(generic_error)
        .await
        .expect_err("503");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert_eq!(count(&server).await, 3);
    server.reset().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let source = GeneratedSource::new(1000, "image/png");
    http.request("linkedin", Phase::Upload, Method::PUT, &server.uri())
        .stream(
            source.open().await.expect("open"),
            source.size(),
            "image/png",
        )
        .send(generic_error)
        .await
        .expect_err("503");
    assert_eq!(count(&server).await, 1);
}

#[tokio::test]
async fn a_commit_request_is_never_repeated() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let error = fast_http()
        .request("bluesky", Phase::Commit, Method::POST, &server.uri())
        .json(&serde_json::json!({}))
        .send(generic_error)
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    assert_eq!(count(&server).await, 1);
}

#[tokio::test]
async fn a_rate_limit_is_not_repeated_and_carries_the_pause() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "7"))
        .mount(&server)
        .await;
    let error = fast_http()
        .request("tiktok", Phase::Read, Method::GET, &server.uri())
        .send(generic_error)
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(Duration::from_secs(7)));
    assert_eq!(count(&server).await, 1);
}

#[tokio::test]
async fn retry_after_is_honoured_up_to_the_limit() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    fast_http()
        .request("youtube", Phase::Read, Method::GET, &server.uri())
        .send(generic_error)
        .await
        .expect("retried after a zero pause");
    assert_eq!(count(&server).await, 2);

    let long = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "120"))
        .mount(&long)
        .await;
    let error = fast_http()
        .request("youtube", Phase::Read, Method::GET, &long.uri())
        .send(generic_error)
        .await
        .expect_err("a pause above 30 s ends the retries");
    assert_eq!(error.retry_after, Some(Duration::from_secs(120)));
    assert_eq!(count(&long).await, 1);
}

#[test]
fn retry_after_in_seconds_or_as_a_date() {
    let now = Utc.with_ymd_and_hms(2015, 10, 21, 7, 27, 0).unwrap();
    assert_eq!(
        parse_retry_after("120", now),
        Some(Duration::from_secs(120))
    );
    assert_eq!(parse_retry_after(" 5 ", now), Some(Duration::from_secs(5)));
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now),
        Some(Duration::from_secs(60))
    );
    assert_eq!(
        parse_retry_after("Wed, 21 Oct 2015 07:00:00 GMT", now),
        Some(Duration::ZERO)
    );
    assert_eq!(parse_retry_after("soon", now), None);
    assert_eq!(parse_retry_after("-5", now), None);
    assert_eq!(parse_retry_after("", now), None);
}

#[tokio::test]
async fn a_success_answer_over_one_mebibyte_is_malformed() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'a'; MAX_BODY_BYTES + 10]))
        .mount(&server)
        .await;
    let error = fast_http()
        .request("bluesky", Phase::Commit, Method::POST, &server.uri())
        .send(generic_error)
        .await
        .expect_err("too large");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.code, "answer_too_large");
}

#[tokio::test]
async fn an_error_answer_over_one_mebibyte_is_still_an_error_with_short_text() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(400).set_body_bytes(vec![b'a'; 2 * MAX_BODY_BYTES]))
        .mount(&server)
        .await;
    let error = fast_http()
        .request("bluesky", Phase::Commit, Method::POST, &server.uri())
        .send(|status, body: &[u8]| ApiError {
            code: "too_big".to_string(),
            message: String::from_utf8_lossy(body).into_owned(),
            hint: if status == 400 {
                Hint::Refused
            } else {
                Hint::None
            },
        })
        .await
        .expect_err("400");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.message.chars().count() <= 300);
}

#[tokio::test]
async fn a_closed_port_is_a_connect_failure_that_proves_nothing_was_sent() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let error = fast_http()
        .request(
            "youtube",
            Phase::Commit,
            Method::POST,
            &format!("http://127.0.0.1:{port}/"),
        )
        .send(generic_error)
        .await
        .expect_err("nobody listens");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.connect_failed);
    assert!(error.nothing_created());
}

#[tokio::test]
async fn a_timeout_is_unsure_and_in_commit_it_may_have_created_the_post() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(20)))
        .mount(&server)
        .await;
    let http = fast_http();
    let commit = http
        .request("tiktok", Phase::Commit, Method::POST, &server.uri())
        .timeout(Duration::from_millis(100))
        .send(generic_error)
        .await
        .expect_err("timed out");
    assert_eq!(commit.class, ErrorClass::OutcomeUnknown);
    assert_eq!(commit.code, "timeout");
    assert!(!commit.nothing_created());
    let read = http
        .request("tiktok", Phase::Read, Method::GET, &server.uri())
        .timeout(Duration::from_millis(100))
        .no_retry()
        .send(generic_error)
        .await
        .expect_err("timed out");
    assert_eq!(read.class, ErrorClass::Retryable);
}

#[tokio::test]
async fn a_body_that_is_not_the_expected_json_is_malformed_not_a_panic() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
        .mount(&server)
        .await;
    let answer = fast_http()
        .request("linkedin", Phase::Commit, Method::GET, &server.uri())
        .send(generic_error)
        .await
        .expect("200");
    let error = answer.json::<serde_json::Value>().expect_err("not json");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.status, Some(200));
}

#[tokio::test]
async fn the_platform_reader_decides_the_hint() {
    fn reader(_status: u16, _body: &[u8]) -> ApiError {
        ApiError {
            code: "quotaExceeded".to_string(),
            message: "daily quota".to_string(),
            hint: Hint::RateLimited,
        }
    }
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let error = fast_http()
        .request("youtube", Phase::Commit, Method::POST, &server.uri())
        .send(reader)
        .await
        .expect_err("403");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.code, "quota_exceeded");
    assert_eq!(error.status, Some(403));
}

#[tokio::test]
async fn the_generic_reader_understands_the_common_shapes() {
    let google = br#"{"error":{"code":403,"message":"The request cannot be completed","errors":[{"reason":"quotaExceeded"}],"status":"PERMISSION_DENIED"}}"#;
    let info = generic_error(403, google);
    assert_eq!(info.code, "quotaExceeded");
    assert_eq!(info.message, "The request cannot be completed");
    let oauth =
        br#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#;
    let info = generic_error(400, oauth);
    assert_eq!(info.code, "invalid_grant");
    assert_eq!(info.message, "Token has been expired or revoked.");
    let bluesky = br#"{"error":"ExpiredToken","message":"Token has expired"}"#;
    assert_eq!(generic_error(400, bluesky).code, "ExpiredToken");
    let linkedin = br#"{"message":"Not enough permissions","status":403,"code":"ACCESS_DENIED"}"#;
    assert_eq!(generic_error(403, linkedin).code, "ACCESS_DENIED");
    let info = generic_error(502, b"<html>bad gateway</html>");
    assert_eq!(info.code, "http_502");
    assert_eq!(info.hint, Hint::None);
}

#[tokio::test]
async fn a_url_that_does_not_parse_is_refused_without_echoing_it() {
    let error = fast_http()
        .request(
            "youtube",
            Phase::Upload,
            Method::PUT,
            "not a url with a secret-session",
        )
        .send(generic_error)
        .await
        .expect_err("bad url");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "bad_url");
    assert!(!error.to_string().contains("secret-session"));
}

#[tokio::test]
async fn a_streamed_body_has_a_content_length_and_arrives_whole() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/up"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let source = GeneratedSource::new(1_000_000, "video/mp4");
    fast_http()
        .request(
            "linkedin",
            Phase::Upload,
            Method::PUT,
            &format!("{}/up", server.uri()),
        )
        .stream(
            source.open().await.expect("open"),
            source.size(),
            "video/mp4",
        )
        .header("content-range", "bytes 0-999999/1000000")
        .send(generic_error)
        .await
        .expect("200");
    let seen = server.received_requests().await.expect("recorded");
    let request = &seen[0];
    assert_eq!(
        request
            .headers
            .get("content-length")
            .expect("length")
            .to_str()
            .expect("text"),
        "1000000"
    );
    assert!(request.headers.get("transfer-encoding").is_none());
    assert_eq!(
        request
            .headers
            .get("content-type")
            .expect("type")
            .to_str()
            .expect("text"),
        "video/mp4"
    );
    assert_eq!(
        request
            .headers
            .get("content-range")
            .expect("range")
            .to_str()
            .expect("text"),
        "bytes 0-999999/1000000"
    );
    assert_eq!(request.body.len(), 1_000_000);
    assert!(matches_pattern(&request.body, 0));
}

#[tokio::test]
async fn query_parameters_reach_the_server() {
    let server = MockServer::start().await;
    Mock::given(query_param("uploadType", "resumable"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    fast_http()
        .request("youtube", Phase::Upload, Method::POST, &server.uri())
        .query(&[("uploadType", "resumable"), ("part", "snippet,status")])
        .send(generic_error)
        .await
        .expect("matched");
}

#[tokio::test]
async fn the_default_policy_is_three_attempts_with_half_a_second() {
    let policy = RetryPolicy::default();
    assert_eq!(policy.attempts, 3);
    assert_eq!(policy.base_delay, Duration::from_millis(500));
    assert_eq!(policy.max_retry_after, Duration::from_secs(30));
    let config = HttpConfig::default();
    assert_eq!(config.connect_timeout, Duration::from_secs(10));
    assert_eq!(config.default_timeout, Duration::from_secs(30));
    assert!(Http::new(config, Arc::new(SystemClock)).is_ok());
}
