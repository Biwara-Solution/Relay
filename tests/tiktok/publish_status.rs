//! Status reads by publish id: every status word, the id of a public post, and the errors.

use relay::error::ErrorClass;
use relay::tiktok::status::{PublishStatus, publish_status};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::support::fast_http;
use crate::{ACCESS, endpoints, fixture, header, json_response, token};

async fn serving(status: u16, body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/post/publish/status/fetch/"))
        .respond_with(json_response(status, body))
        .mount(&server)
        .await;
    server
}

async fn read(name: &str) -> PublishStatus {
    let server = serving(200, fixture(name)).await;
    publish_status(&fast_http(), &endpoints(&server), &token(), "pub-1")
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Recorded from the real API (2026-11-20, sandbox, a SELF_ONLY direct post of the account that
/// authorised the app): the finished post has no `publicaly_available_post_id` at all, so it
/// reads as published with no post ids.
#[tokio::test]
async fn live_a_finished_private_post_is_published_with_no_post_ids() {
    assert_eq!(
        read("live_publish_status_private.json").await,
        PublishStatus::Published { post_ids: vec![] }
    );
}

#[tokio::test]
async fn q_k10_the_request_carries_the_publish_id_as_a_string() {
    let server = serving(200, fixture("k10_status_processing_upload.json")).await;
    publish_status(
        &fast_http(),
        &endpoints(&server),
        &token(),
        "v_pub_file~v2.1",
    )
    .await
    .expect("status");
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        format!("Bearer {ACCESS}")
    );
    let body: Value = serde_json::from_slice(&seen[0].body).expect("json");
    assert_eq!(body, serde_json::json!({ "publish_id": "v_pub_file~v2.1" }));
}

#[tokio::test]
async fn q_k10_every_documented_status_word() {
    assert_eq!(
        read("k10_status_processing_upload.json").await,
        PublishStatus::Processing
    );
    assert_eq!(
        read("k10_status_processing_download.json").await,
        PublishStatus::Processing
    );
    assert_eq!(
        read("k10_status_send_to_user_inbox.json").await,
        PublishStatus::Inbox
    );
    assert_eq!(
        read("k10_status_failed.json").await,
        PublishStatus::Failed {
            reason: Some("file_format_check_failed".to_string())
        }
    );
}

#[tokio::test]
async fn q_k10_a_public_post_has_its_id_as_text_without_losing_digits() {
    assert_eq!(
        read("k10_status_published_public.json").await,
        PublishStatus::Published {
            post_ids: vec!["7123456789012345678".to_string()]
        }
    );
}

#[tokio::test]
async fn q_k10_id_absent_for_a_private_post() {
    for name in [
        "k10_status_published_private.json",
        "k10_status_published_without_id_field.json",
    ] {
        assert_eq!(
            read(name).await,
            PublishStatus::Published { post_ids: vec![] },
            "{name}"
        );
    }
}

#[tokio::test]
async fn q_k10_an_unknown_word_is_unknown_never_guessed() {
    assert_eq!(
        read("k10_status_unknown_word.json").await,
        PublishStatus::Unknown {
            word: "REVIEW_PENDING".to_string()
        }
    );
    let server = serving(
        200,
        serde_json::json!({ "data": {}, "error": { "code": "ok" } }),
    )
    .await;
    let status = publish_status(&fast_http(), &endpoints(&server), &token(), "p")
        .await
        .expect("status");
    assert_eq!(
        status,
        PublishStatus::Unknown {
            word: String::new()
        }
    );
}

#[tokio::test]
async fn q_k10_the_documented_errors() {
    let server = serving(400, fixture("k10_status_error_invalid_publish_id.json")).await;
    let error = publish_status(&fast_http(), &endpoints(&server), &token(), "nope")
        .await
        .expect_err("unknown id");
    assert_eq!(error.code, "invalid_publish_id");
    assert_eq!(error.class, ErrorClass::RuleRefused);

    let server = serving(401, fixture("k5_error_401_access_token_invalid.json")).await;
    let error = publish_status(&fast_http(), &endpoints(&server), &token(), "p")
        .await
        .expect_err("401");
    assert_eq!(error.class, ErrorClass::AuthExpired);

    let server = serving(429, fixture("k5_error_429_rate_limit.json")).await;
    let error = publish_status(&fast_http(), &endpoints(&server), &token(), "p")
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);

    // An error inside a 200 answer is an error.
    let server = serving(200, fixture("k5_error_200_too_many_posts.json")).await;
    let error = publish_status(&fast_http(), &endpoints(&server), &token(), "p")
        .await
        .expect_err("200 with an error");
    assert_eq!(error.class, ErrorClass::RateLimited);
}
