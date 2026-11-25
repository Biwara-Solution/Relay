//! Fixes from the independent review: a publish that may have worked is an unknown outcome, the
//! credential of a self-refreshing token is refreshable, a spent code is not retryable, Unified login
//! has no exchange, stories have their own insights, and ids cannot retarget a call.

use relay::error::ErrorClass;
use relay::instagram::{ContainerId, Instagram, InstagramEndpoints, REFRESH_SKEW};
use relay::metrics::MetricsReading;
use relay::oauth::TokenGrant;
use relay::secret::Secret;
use relay::token::Refresher;
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer};

use crate::{REDIRECT, USER, app, client, json, mount, token};

#[tokio::test]
async fn a_publish_that_may_have_worked_is_an_unknown_outcome_never_nothing_created() {
    for (code, sub) in [(2, 2_207_032), (2, 2_207_001), (1, 0), (2, 2_207_003)] {
        let server = MockServer::start().await;
        let error = if sub == 0 {
            json!({"message":"x","type":"OAuthException","code":code})
        } else {
            json!({"message":"x","type":"OAuthException","code":code,"error_subcode":sub})
        };
        mount(
            &server,
            "POST",
            &format!("/v27.0/{USER}/media_publish"),
            json(400, json!({ "error": error })),
        )
        .await;
        let failure = client(&server)
            .publish_container(&token(), USER, &ContainerId("c1".to_string()))
            .await
            .expect_err("error");
        assert_eq!(failure.class, ErrorClass::OutcomeUnknown, "{code} {sub}");
        assert!(!failure.nothing_created(), "{code} {sub}");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn the_same_codes_before_the_commit_are_retryable() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{USER}/media"),
        json(
            400,
            json!({"error":{"message":"x","type":"OAuthException","code":2,"error_subcode":2_207_032}}),
        ),
    )
    .await;
    let post = relay::instagram::InstagramPost::image("https://cdn.example/a.jpg", "c");
    let error = client(&server)
        .create_container(&token(), USER, &post)
        .await
        .expect_err("error");
    // The container call is retried by the HTTP layer; what comes out is still retryable.
    assert_eq!(error.class, ErrorClass::Retryable);
}

#[test]
fn the_grant_of_a_self_refreshing_token_is_stored_as_refreshable() {
    let server_less = Instagram::new(
        crate::support::fast_http(),
        InstagramEndpoints::production(),
        std::sync::Arc::new(relay::clock::SystemClock),
    );
    let grant = TokenGrant {
        access_token: Secret::new("LONG".to_string()),
        refresh_token: None,
        expires_in: Some(5_184_000),
        refresh_expires_in: None,
        scope: vec!["instagram_business_basic".to_string()],
        open_id: Some(USER.to_string()),
    };
    let (credential, meta) = server_less.credential_from_grant(grant);
    assert!(meta.refreshable);
    assert!(meta.access_expires_at.is_some());
    assert_eq!(meta.scopes, ["instagram_business_basic"]);
    let relay::token::Credential::OAuth(tokens) = credential else {
        panic!()
    };
    assert_eq!(tokens.open_id.as_deref(), Some(USER));
    assert!(tokens.refresh_token.is_none());
    // A refresh a week before the end leaves time for a retry.
    assert_eq!(REFRESH_SKEW.as_secs(), 7 * 24 * 3600);
}

#[tokio::test]
async fn a_failed_code_exchange_is_not_retryable_because_the_code_may_be_spent() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/api/oauth/access_token",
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

#[tokio::test]
async fn unified_login_has_no_code_exchange_and_no_refresh() {
    let server = MockServer::start().await;
    let mut endpoints = InstagramEndpoints::at(&server.uri());
    endpoints.unified = true;
    let unified = Instagram::new(
        crate::support::fast_http(),
        endpoints,
        std::sync::Arc::new(relay::clock::SystemClock),
    );
    let error = unified
        .exchange_code(&app(), REDIRECT, "c")
        .await
        .expect_err("refused");
    assert_eq!(error.code, "not_for_unified_login");
    let current = relay::token::Credential::OAuth(relay::token::OAuthTokens {
        access_token: token(),
        refresh_token: None,
        open_id: None,
    });
    let error = unified
        .refresher()
        .refresh(&current)
        .await
        .expect_err("refused");
    assert_eq!(error.code, "not_for_unified_login");
    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(InstagramEndpoints::unified().unified);
    assert!(!InstagramEndpoints::production().unified);
}

#[tokio::test]
async fn a_story_is_asked_for_the_story_metrics_when_the_others_are_refused() {
    let server = MockServer::start().await;
    let refused = json(
        400,
        json!({"error":{"message":"metric not supported","type":"OAuthException","code":100}}),
    );
    for set in [
        "views,reach,likes,comments,saved,shares",
        "reach,likes,comments,saved,shares",
    ] {
        Mock::given(method("GET"))
            .and(path("/v27.0/story1/insights"))
            .and(query_param("metric", set))
            .respond_with(refused.clone())
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path("/v27.0/story1/insights"))
        .and(query_param("metric", "views,reach,shares"))
        .respond_with(json(
            200,
            json!({"data":[{"name":"views","values":[{"value":40}]},{"name":"reach","values":[{"value":30}]}]}),
        ))
        .mount(&server)
        .await;
    match client(&server)
        .fetch_post_metrics(&token(), "story1")
        .await
        .expect("reading")
    {
        MetricsReading::Metrics(m) => {
            assert_eq!(m.views, Some(40));
            assert_eq!(m.reach, Some(30));
            assert_eq!(m.likes, None);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_id_that_could_retarget_the_call_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let instagram = client(&server);
    for bad in ["../me", "me/accounts?x", "1#", "", "a b"] {
        assert_eq!(
            instagram
                .get_media(&token(), bad)
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
        assert_eq!(
            instagram
                .container_status(&token(), &ContainerId(bad.to_string()))
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
        assert_eq!(
            instagram
                .publishing_limit(&token(), bad)
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}
