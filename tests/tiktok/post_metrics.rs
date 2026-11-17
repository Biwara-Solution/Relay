//! Metrics of one video: the request, numbers that are missing, and a missing scope.

use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use relay::tiktok::metrics::fetch_post_metrics;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::fast_http;
use crate::{ACCESS, endpoints, fixture, header, json_response, token};

const VIDEO: &str = "7123456789012345678";

async fn serving(response: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/video/query/"))
        .respond_with(response)
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn q_k13_metrics() {
    let server = serving(json_response(200, fixture("k13_video_query.json"))).await;
    let reading = fetch_post_metrics(&fast_http(), &endpoints(&server), &token(), VIDEO)
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(1200),
            likes: Some(85),
            comments: Some(0),
            shares: Some(7),
            saves: None,
            reach: None,
        })
    );
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        format!("Bearer {ACCESS}")
    );
    assert_eq!(
        seen[0].url.query(),
        Some("fields=id%2Cview_count%2Clike_count%2Ccomment_count%2Cshare_count")
    );
    let body: serde_json::Value = serde_json::from_slice(&seen[0].body).expect("json");
    assert_eq!(
        body,
        serde_json::json!({ "filters": { "video_ids": [VIDEO] } })
    );
}

#[tokio::test]
async fn q_k13_fields_the_platform_did_not_send_are_none_never_zero() {
    let server = serving(json_response(
        200,
        fixture("k13_video_query_missing_fields.json"),
    ))
    .await;
    let reading = fetch_post_metrics(&fast_http(), &endpoints(&server), &token(), VIDEO)
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(5),
            likes: None,
            comments: None,
            shares: None,
            saves: None,
            reach: None,
        })
    );
}

#[tokio::test]
async fn q_k13_a_video_not_listed_yet_is_pending() {
    let server = serving(json_response(200, fixture("k13_video_query_empty.json"))).await;
    let reading = fetch_post_metrics(&fast_http(), &endpoints(&server), &token(), VIDEO)
        .await
        .expect("reading");
    assert_eq!(reading, MetricsReading::Pending);
}

#[tokio::test]
async fn q_k13_a_missing_scope_is_unavailable_not_an_error() {
    for status in [401, 403, 200] {
        let server = serving(json_response(
            status,
            fixture("k13_error_scope_not_authorized.json"),
        ))
        .await;
        let reading = fetch_post_metrics(&fast_http(), &endpoints(&server), &token(), VIDEO)
            .await
            .unwrap_or_else(|e| panic!("{status}: {e}"));
        assert_eq!(
            reading,
            MetricsReading::Unavailable("scope_missing".to_string()),
            "{status}"
        );
    }
}

#[tokio::test]
async fn q_k13_other_errors_stay_errors() {
    let server = serving(json_response(
        401,
        fixture("k5_error_401_access_token_invalid.json"),
    ))
    .await;
    let error = fetch_post_metrics(&fast_http(), &endpoints(&server), &token(), VIDEO)
        .await
        .expect_err("401");
    assert_eq!(error.class, ErrorClass::AuthExpired);

    let server = serving(ResponseTemplate::new(429).insert_header("retry-after", "7")).await;
    let error = fetch_post_metrics(&fast_http(), &endpoints(&server), &token(), VIDEO)
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(std::time::Duration::from_secs(7)));
}
