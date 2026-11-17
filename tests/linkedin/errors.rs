//! N11: the error table, per status, for the Commit-phase request and for reads.

use std::time::Duration;

use relay::error::{ErrorClass, Phase};
use relay::linkedin::publish::{PostContent, PostRequest};
use wiremock::ResponseTemplate;

use crate::common::{PERSON, POST, TOKEN, api_at, error_answer, fake, fixture, seen};

fn request() -> PostRequest {
    PostRequest {
        author: PERSON.to_string(),
        commentary: "x".to_string(),
        content: PostContent::TextOnly,
    }
}

fn is_post(request: &wiremock::Request) -> bool {
    request.method.as_str() == "POST" && request.url.path() == "/rest/posts"
}

#[tokio::test]
async fn q_n11_error_table() {
    // status, body fixture, class, code, whether the platform provably holds no post
    let table = [
        (
            401,
            "n11_401.json",
            ErrorClass::AuthExpired,
            "empty_access_token",
            true,
        ),
        (
            403,
            "n11_403.json",
            ErrorClass::RuleRefused,
            "access_denied",
            true,
        ),
        (
            400,
            "n11_400.json",
            ErrorClass::RuleRefused,
            "invalid_urn_id",
            true,
        ),
        (
            404,
            "n11_404.json",
            ErrorClass::RuleRefused,
            "not_found",
            true,
        ),
        (
            422,
            "n11_422.json",
            ErrorClass::RuleRefused,
            "unprocessable_entity",
            true,
        ),
        (
            429,
            "n11_429.json",
            ErrorClass::RateLimited,
            "too_many_requests",
            true,
        ),
        (
            409,
            "n11_409.json",
            ErrorClass::OutcomeUnknown,
            "conflict",
            false,
        ),
        (
            500,
            "n11_500.json",
            ErrorClass::OutcomeUnknown,
            "http_500",
            false,
        ),
        (
            503,
            "n11_503.json",
            ErrorClass::OutcomeUnknown,
            "service_unavailable",
            false,
        ),
    ];
    for (status, name, class, code, nothing_created) in table {
        let server = fake(move |r| is_post(r).then(|| error_answer(status, fixture(name)))).await;
        let error = api_at(&server.uri())
            .create_post(&request())
            .await
            .expect_err(name);
        assert_eq!(error.class, class, "{status}");
        assert_eq!(error.code, code, "{status}");
        assert_eq!(error.status, Some(status), "{status}");
        assert_eq!(error.phase, Phase::Commit);
        assert_eq!(error.nothing_created(), nothing_created, "{status}");
        // A Commit-phase request is sent once, whatever the answer.
        assert_eq!(seen(&server).await.len(), 1, "{status}");
    }
}

#[tokio::test]
async fn q_n11_403_access_denied_is_a_refusal_not_an_expired_sign_in() {
    let server = fake(|r| is_post(r).then(|| error_answer(403, fixture("n11_403.json")))).await;
    let error = api_at(&server.uri())
        .create_post(&request())
        .await
        .expect_err("denied");
    // Only AuthExpired makes the service flag the account for reconnecting.
    assert_ne!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.class, ErrorClass::RuleRefused);
}

#[tokio::test]
async fn q_n11_429_carries_its_retry_after() {
    let server = fake(|r| {
        is_post(r).then(|| {
            ResponseTemplate::new(429)
                .insert_header("retry-after", "42")
                .set_body_raw(fixture("n11_429.json"), "application/json")
        })
    })
    .await;
    let error = api_at(&server.uri())
        .create_post(&request())
        .await
        .expect_err("limited");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(Duration::from_secs(42)));
}

#[tokio::test]
async fn q_n11_a_bare_403_is_access_denied() {
    let server =
        fake(|r| is_post(r).then(|| error_answer(403, fixture("n11_403_bare.json")))).await;
    let error = api_at(&server.uri())
        .create_post(&request())
        .await
        .expect_err("denied");
    assert_eq!(error.code, "access_denied");
}

#[tokio::test]
async fn q_n11_409_on_a_read_is_retried_as_a_read() {
    let server =
        fake(|r| (r.method.as_str() == "GET").then(|| error_answer(409, fixture("n11_409.json"))))
            .await;
    let error = api_at(&server.uri())
        .read_post(POST)
        .await
        .expect_err("conflict");
    // Not the Commit phase: not "unknown", and the Http layer asked three times.
    assert_eq!(error.class, ErrorClass::Retryable);
    assert_eq!(seen(&server).await.len(), 3);
}

#[tokio::test]
async fn no_error_text_contains_a_token_or_an_upload_url() {
    let server = fake(|r| {
        is_post(r).then(|| {
            let body = serde_json::json!({
                "message": format!(
                    "rejected Bearer {TOKEN} for https://www.linkedin.com/dms-uploads/X?sau=SIG access_token={TOKEN}"
                ),
                "status": 400,
                "code": "INVALID_VALUE_FOR_FIELD",
            });
            error_answer(400, body.to_string())
        })
    })
    .await;
    let error = api_at(&server.uri())
        .create_post(&request())
        .await
        .expect_err("refused");
    let text = format!("{error} {error:?}");
    assert!(!text.contains(TOKEN), "{text}");
    assert!(!text.contains("sau=SIG"), "{text}");
    assert_eq!(error.code, "invalid_value_for_field");
}
