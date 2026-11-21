//! The WhatsApp error table: what each code says about the credential, the limits and a retry.

use relay::error::ErrorClass;
use relay::whatsapp::OutgoingMessage;
use serde_json::json;
use wiremock::MockServer;

use crate::{SENDER, TOKEN, client, json, mount, token};

async fn failure(status: u16, code: i64) -> relay::SdkError {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{SENDER}/messages"),
        json(
            status,
            json!({"error":{"message":"(#x) text","type":"OAuthException","code":code,"fbtrace_id":"t"}}),
        ),
    )
    .await;
    client(&server)
        .send(&token(), SENDER, &OutgoingMessage::text("1", "x"))
        .await
        .expect_err("error")
}

#[tokio::test]
async fn a_dead_token_is_auth_expired() {
    for code in [0, 190] {
        let error = failure(401, code).await;
        assert_eq!(error.class, ErrorClass::AuthExpired, "{code}");
        assert_eq!(error.code, format!("meta_{code}"));
        assert!(!error.message.contains(TOKEN));
    }
}

#[tokio::test]
async fn a_limit_is_rate_limited() {
    for code in [130_429, 131_056, 131_064, 80_007] {
        assert_eq!(
            failure(400, code).await.class,
            ErrorClass::RateLimited,
            "{code}"
        );
    }
}

#[tokio::test]
async fn the_documented_refusals_are_not_retried() {
    for code in [
        131_047, 131_026, 131_050, 131_009, 131_008, 132_001, 132_000, 132_015, 131_042, 368, 10,
        131_049,
    ] {
        assert_eq!(
            failure(400, code).await.class,
            ErrorClass::RuleRefused,
            "{code}"
        );
    }
}

#[tokio::test]
async fn a_service_that_is_down_is_retryable() {
    for code in [131_016, 131_057, 133_004] {
        assert_eq!(
            failure(400, code).await.class,
            ErrorClass::Retryable,
            "{code}"
        );
    }
}

#[tokio::test]
async fn the_unknown_error_is_an_unknown_outcome_when_sending() {
    assert_eq!(
        failure(400, 131_000).await.class,
        ErrorClass::OutcomeUnknown
    );
}
