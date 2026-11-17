//! Creator information: the request, the fields, and the errors that arrive with HTTP 200.

use relay::error::{ErrorClass, Phase};
use relay::tiktok::creator::{creator_info, fetch_profile};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::support::fast_http;
use crate::{ACCESS, endpoints, fixture, header, json_response, token};

async fn serving(status: u16, fixture_name: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/post/publish/creator_info/query/"))
        .respond_with(json_response(status, fixture(fixture_name)))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn q_k5_the_request_is_a_bearer_post_with_no_body() {
    let server = serving(200, "k5_creator_info_ok.json").await;
    let info = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect("creator info");
    assert_eq!(info.username.as_deref(), Some("creator_one"));
    assert_eq!(info.nickname.as_deref(), Some("Creator One"));
    assert_eq!(
        info.privacy_level_options,
        vec!["PUBLIC_TO_EVERYONE", "MUTUAL_FOLLOW_FRIENDS", "SELF_ONLY"]
    );
    assert!(!info.comment_disabled);
    assert!(!info.duet_disabled);
    assert!(info.stitch_disabled);
    assert_eq!(info.max_video_post_duration_sec, Some(300));
    assert_eq!(info.handle().as_deref(), Some("@creator_one"));
    assert!(info.offers("SELF_ONLY"));
    assert!(!info.offers("FOLLOWER_OF_CREATOR"));

    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        format!("Bearer {ACCESS}")
    );
    assert_eq!(
        header(&seen[0], "content-type"),
        "application/json; charset=UTF-8"
    );
    assert!(seen[0].body.is_empty());
}

#[tokio::test]
async fn q_k5_a_private_account_has_its_own_options() {
    let server = serving(200, "k5_creator_info_private_account.json").await;
    let info = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect("creator info");
    assert!(info.offers("FOLLOWER_OF_CREATOR"));
    assert!(!info.offers("PUBLIC_TO_EVERYONE"));
    assert!(info.comment_disabled && info.duet_disabled && info.stitch_disabled);
    assert_eq!(info.handle().as_deref(), Some("@private.one"));
}

#[tokio::test]
async fn q_k5_http_200_errors_are_not_success() {
    for (name, code, class) in [
        (
            "k5_error_200_too_many_posts.json",
            "spam_risk_too_many_posts",
            ErrorClass::RateLimited,
        ),
        (
            "k5_error_200_user_banned.json",
            "spam_risk_user_banned_from_posting",
            ErrorClass::RuleRefused,
        ),
        (
            "k5_error_200_active_user_cap.json",
            "reached_active_user_cap",
            ErrorClass::RuleRefused,
        ),
    ] {
        let server = serving(200, name).await;
        let error = creator_info(&fast_http(), &endpoints(&server), &token())
            .await
            .expect_err(name);
        assert_eq!(error.code, code, "{name}");
        assert_eq!(error.class, class, "{name}");
        assert_eq!(error.status, Some(200), "{name}");
        assert_eq!(error.phase, Phase::Read);
        assert!(error.nothing_created(), "{name}");
        assert_eq!(
            server.received_requests().await.expect("recorded").len(),
            1,
            "an error in a 200 answer is not retried: {name}"
        );
    }
}

#[tokio::test]
async fn q_k5_a_401_and_a_429_are_read_by_their_codes() {
    let server = serving(401, "k5_error_401_access_token_invalid.json").await;
    let error = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect_err("401");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "access_token_invalid");

    let server = serving(429, "k5_error_429_rate_limit.json").await;
    let error = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.code, "rate_limit_exceeded");
}

#[tokio::test]
async fn q_k5_an_answer_without_error_code_is_malformed_not_success() {
    let server = serving(200, "k5_answer_without_error_code.json").await;
    let error = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "answer_without_error_code");
    assert_eq!(error.class, ErrorClass::Retryable);
}

#[tokio::test]
async fn q_k5_the_error_text_carries_no_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            401,
            serde_json::json!({
                "data": {},
                "error": {
                    "code": "access_token_invalid",
                    "message": format!("bad token {ACCESS} and Bearer {ACCESS}"),
                    "log_id": "x"
                }
            }),
        ))
        .mount(&server)
        .await;
    let error = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect_err("401");
    let text = format!("{error} | {error:?}");
    assert!(!text.contains(ACCESS), "{text}");
}

#[tokio::test]
async fn the_profile_is_the_nickname_and_the_handle() {
    let server = serving(200, "k5_creator_info_ok.json").await;
    let (name, handle) = fetch_profile(&fast_http(), &endpoints(&server), &token()).await;
    assert_eq!(name.as_deref(), Some("Creator One"));
    assert_eq!(handle.as_deref(), Some("@creator_one"));
}

#[tokio::test]
async fn a_profile_that_cannot_be_read_is_empty_and_stops_nothing() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(wiremock::ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let (name, handle) = fetch_profile(&fast_http(), &endpoints(&server), &token()).await;
    assert_eq!((name, handle), (None, None));
}

#[tokio::test]
async fn a_creator_without_a_username_has_no_handle() {
    let server = serving(200, "k5_creator_info_no_username.json").await;
    let (name, handle) = fetch_profile(&fast_http(), &endpoints(&server), &token()).await;
    assert_eq!(name.as_deref(), Some("Creator One"));
    assert_eq!(handle, None);
}

#[tokio::test]
async fn a_username_that_is_not_safe_in_a_url_gives_no_handle() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            200,
            serde_json::json!({
                "data": { "creator_username": "a/b?c", "creator_nickname": "N" },
                "error": { "code": "ok" }
            }),
        ))
        .mount(&server)
        .await;
    let (_, handle) = fetch_profile(&fast_http(), &endpoints(&server), &token()).await;
    assert_eq!(handle, None);
}
