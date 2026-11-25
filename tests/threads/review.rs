//! Fixes from the independent review: the credential of a self-refreshing token is refreshable, a
//! spent code is not retryable, a chain failure says when the failed post may exist, and ids cannot
//! retarget a call.

use relay::error::ErrorClass;
use relay::oauth::TokenGrant;
use relay::secret::Secret;
use relay::threads::{ContainerRecord, ContainerSink, REFRESH_SKEW, SinkError, ThreadsPost};
use serde_json::json;
use wiremock::MockServer;

use crate::{REDIRECT, USER, app, client, json, mount, quick_wait, token};

#[test]
fn the_grant_of_a_self_refreshing_token_is_stored_as_refreshable() {
    let threads = relay::threads::Threads::new(
        crate::support::fast_http(),
        relay::threads::ThreadsEndpoints::production(),
        std::sync::Arc::new(relay::clock::SystemClock),
    );
    let grant = TokenGrant {
        access_token: Secret::new("LONG".to_string()),
        refresh_token: None,
        expires_in: Some(5_184_000),
        refresh_expires_in: None,
        scope: Vec::new(),
        open_id: Some(USER.to_string()),
    };
    let (credential, meta) = threads.credential_from_grant(grant);
    assert!(meta.refreshable);
    assert!(meta.access_expires_at.is_some());
    let relay::token::Credential::OAuth(tokens) = credential else {
        panic!()
    };
    assert_eq!(tokens.open_id.as_deref(), Some(USER));
    assert_eq!(REFRESH_SKEW.as_secs(), 7 * 24 * 3600);
}

#[tokio::test]
async fn a_failed_code_exchange_is_not_retryable_because_the_code_may_be_spent() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/oauth/access_token",
        json(
            503,
            json!({"error_type":"x","code":2,"error_message":"temporary"}),
        ),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "the-code")
        .await
        .expect_err("error");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

struct Silent;

#[async_trait::async_trait]
impl ContainerSink for Silent {
    async fn container_made(&self, _record: &ContainerRecord) -> Result<(), SinkError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_chain_that_stops_on_an_unknown_publish_says_the_failed_post_may_exist() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v1.0/{USER}/threads"),
        json(200, json!({"id":"c1"})),
    )
    .await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"FINISHED"})),
    )
    .await;
    mount(
        &server,
        "POST",
        &format!("/v1.0/{USER}/threads_publish"),
        json(
            503,
            json!({"error":{"message":"x","type":"OAuthException","code":2}}),
        ),
    )
    .await;
    let failure = client(&server)
        .publish_chain(
            &token(),
            USER,
            &[ThreadsPost::text("one"), ThreadsPost::text("two")],
            &quick_wait(),
            &Silent,
        )
        .await
        .expect_err("stopped");
    assert!(failure.published.is_empty());
    assert!(failure.outcome_unknown());
    assert_eq!(failure.failure.container_id.as_deref(), Some("c1"));
}

#[tokio::test]
async fn an_id_that_could_retarget_the_call_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let threads = client(&server);
    for bad in ["123/../me", "1?fields=x", "", "a b"] {
        assert_eq!(
            threads
                .delete_post(&token(), bad)
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
        assert_eq!(
            threads
                .get_post(&token(), bad)
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
