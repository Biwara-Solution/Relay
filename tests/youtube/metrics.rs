//! Y11: the numbers of a video.

use std::sync::Arc;
use std::time::Duration;

use relay::clock::SystemClock;
use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use relay::youtube::{YouTube, YouTubeEndpoints};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::data::{fixture, query_of, token};
use crate::support::fast_http;

async fn client(template: ResponseTemplate) -> (MockServer, YouTube) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/youtube/v3/videos"))
        .respond_with(template)
        .mount(&server)
        .await;
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    );
    (server, yt)
}

fn json(status: u16, name: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(fixture(name), "application/json")
}

#[tokio::test]
async fn q_y11_metrics_strings_and_missing_are_none() {
    let (server, yt) = client(json(200, "y11_statistics.json")).await;
    let reading = yt
        .fetch_post_metrics(&token(), "vid-1")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(1234),
            likes: Some(56),
            comments: Some(7),
            shares: None,
            saves: None,
            reach: None,
        })
    );
    let seen = server.received_requests().await.expect("recorded");
    let query = query_of(&format!("?{}", seen[0].url.query().unwrap_or("")));
    assert_eq!(query.get("part").map(String::as_str), Some("statistics"));
    assert_eq!(query.get("id").map(String::as_str), Some("vid-1"));

    // A hidden like count is absent, not zero; the deprecated favoriteCount is ignored.
    let (_server, yt) = client(json(200, "y11_statistics_partial.json")).await;
    let reading = yt
        .fetch_post_metrics(&token(), "vid-1")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(10),
            ..PostMetrics::default()
        })
    );

    // Numbers are read as numbers too; a zero stays a zero; text that is no number is absent.
    let (_server, yt) = client(json(200, "y11_statistics_numbers.json")).await;
    let reading = yt
        .fetch_post_metrics(&token(), "vid-1")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(99),
            likes: Some(0),
            comments: None,
            ..PostMetrics::default()
        })
    );
}

#[tokio::test]
async fn q_y11_no_statistics_yet_is_pending_and_no_video_is_unavailable() {
    let (_server, yt) = client(json(200, "y11_no_statistics.json")).await;
    assert_eq!(
        yt.fetch_post_metrics(&token(), "vid-1")
            .await
            .expect("reading"),
        MetricsReading::Pending
    );
    let (_server, yt) =
        client(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items": []}))).await;
    assert_eq!(
        yt.fetch_post_metrics(&token(), "vid-1")
            .await
            .expect("reading"),
        MetricsReading::Unavailable("not_found".to_string())
    );
}

#[tokio::test]
async fn q_y11_a_channel_without_access_is_unavailable_not_an_error() {
    let (_server, yt) = client(json(403, "error_insufficient.json")).await;
    assert_eq!(
        yt.fetch_post_metrics(&token(), "vid-1")
            .await
            .expect("reading"),
        MetricsReading::Unavailable("scope_missing".to_string())
    );
    let (_server, yt) = client(json(403, "error_forbidden.json")).await;
    assert_eq!(
        yt.fetch_post_metrics(&token(), "vid-1")
            .await
            .expect("reading"),
        MetricsReading::Unavailable("forbidden".to_string())
    );
}

#[tokio::test]
async fn q_y11_a_quota_answer_is_rate_limited_with_its_pause() {
    let (_server, yt) =
        client(json(403, "error_quota.json").insert_header("retry-after", "120")).await;
    let error = yt.fetch_post_metrics(&token(), "vid-1").await.unwrap_err();
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(Duration::from_secs(120)));
    // An expired token is an error as well.
    let (_server, yt) = client(json(401, "error_auth_with_secrets.json")).await;
    let error = yt.fetch_post_metrics(&token(), "vid-1").await.unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);
}
