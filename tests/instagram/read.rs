//! I8 to I10: reading a media, the newest media, the publishing limit and the numbers.

use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer};

use crate::{TOKEN, USER, client, json, mount, query, seen, token};

#[tokio::test]
async fn i8_a_media_is_read_with_its_fields() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/m1",
        json(
            200,
            json!({"id":"m1","caption":"Hello","media_type":"VIDEO","media_product_type":"REELS",
                   "permalink":"https://www.instagram.com/reel/abc/","timestamp":"2026-11-20T02:37:09+0000",
                   "like_count":3,"comments_count":"1"}),
        ),
    )
    .await;
    let media = client(&server)
        .get_media(&token(), "m1")
        .await
        .expect("media");
    assert_eq!(media.caption, "Hello");
    assert_eq!(media.media_type, "VIDEO");
    assert_eq!(media.media_product_type, "REELS");
    assert_eq!(media.like_count, Some(3));
    assert_eq!(media.comments_count, Some(1));
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert!(q["fields"].contains("media_product_type"));
    assert_eq!(q["access_token"], TOKEN);
}

#[tokio::test]
async fn i8_a_media_that_hides_its_likes_has_no_like_count() {
    let server = MockServer::start().await;
    mount(&server, "GET", "/v27.0/m2", json(200, json!({"id":22}))).await;
    let media = client(&server)
        .get_media(&token(), "m2")
        .await
        .expect("media");
    assert_eq!(media.id, "22");
    assert_eq!(media.caption, "");
    assert_eq!(media.like_count, None);
    mount(
        &server,
        "GET",
        "/v27.0/m3",
        json(200, json!({"caption":"x"})),
    )
    .await;
    assert_eq!(
        client(&server)
            .get_media(&token(), "m3")
            .await
            .expect_err("malformed")
            .code,
        "media_malformed"
    );
}

#[tokio::test]
async fn i8_the_newest_media_are_listed_and_the_limit_is_kept_in_range() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/17841400000000000/media",
        json(
            200,
            json!({"data":[{"id":"1"},{"id":"2"},{"caption":"no id"}]}),
        ),
    )
    .await;
    let instagram = client(&server);
    let media = instagram
        .recent_media(&token(), USER, 500)
        .await
        .expect("media");
    assert_eq!(media.len(), 2);
    instagram
        .recent_media(&token(), USER, 0)
        .await
        .expect("media");
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(query(&requests[0])["limit"], "100");
    assert_eq!(query(&requests[1])["limit"], "1");
    mount(&server, "GET", "/v27.0/9/media", json(200, json!({}))).await;
    assert_eq!(
        instagram
            .recent_media(&token(), "9", 5)
            .await
            .expect_err("malformed")
            .code,
        "media_list_malformed"
    );
}

#[tokio::test]
async fn i9_the_publishing_limit_is_read_never_assumed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/17841400000000000/content_publishing_limit",
        json(
            200,
            json!({"data":[{"quota_usage":4,"config":{"quota_total":50,"quota_duration":86400}}]}),
        ),
    )
    .await;
    let quota = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect("quota");
    assert_eq!(quota.used, 4);
    assert_eq!(quota.total, 50);
    assert_eq!(quota.window_seconds, 86_400);
    assert_eq!(quota.remaining(), 46);
    assert_eq!(
        query(&server.received_requests().await.expect("recorded")[0])["fields"],
        "quota_usage,config"
    );
}

#[tokio::test]
async fn i9_a_limit_answer_without_a_quota_is_malformed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/17841400000000000/content_publishing_limit",
        json(200, json!({"data":[]})),
    )
    .await;
    let error = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "limit_malformed");
}

#[tokio::test]
async fn i10_the_numbers_of_a_media_are_mapped() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/m1/insights",
        json(
            200,
            json!({"data":[
                {"name":"views","period":"lifetime","values":[{"value":120}]},
                {"name":"reach","period":"lifetime","values":[{"value":90}]},
                {"name":"likes","period":"lifetime","values":[{"value":7}]},
                {"name":"comments","period":"lifetime","values":[{"value":0}]},
                {"name":"saved","period":"lifetime","values":[{"value":2}]},
                {"name":"shares","period":"lifetime","values":[{"value":1}]}
            ]}),
        ),
    )
    .await;
    let reading = client(&server)
        .fetch_post_metrics(&token(), "m1")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(120),
            likes: Some(7),
            comments: Some(0),
            shares: Some(1),
            saves: Some(2),
            reach: Some(90),
        })
    );
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["metric"], "views,reach,likes,comments,saved,shares");
}

#[tokio::test]
async fn i10_a_media_type_that_refuses_the_full_set_is_asked_for_the_common_one() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v27.0/m1/insights"))
        .and(query_param("metric", "reach,likes,comments,saved,shares"))
        .respond_with(json(
            200,
            json!({"data":[{"name":"reach","values":[{"value":5}]}]}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v27.0/m1/insights"))
        .respond_with(json(
            400,
            json!({"error":{"message":"metric not supported","type":"OAuthException","code":100}}),
        ))
        .mount(&server)
        .await;
    let reading = client(&server)
        .fetch_post_metrics(&token(), "m1")
        .await
        .expect("reading");
    match reading {
        MetricsReading::Metrics(m) => {
            assert_eq!(m.reach, Some(5));
            assert_eq!(m.views, None);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(seen(&server).await.len(), 2);
}

#[tokio::test]
async fn i10_a_missing_permission_is_unavailable_and_too_few_story_viewers_is_pending() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/m1/insights",
        json(
            403,
            json!({"error":{"message":"permission","type":"OAuthException","code":200}}),
        ),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), "m1")
            .await
            .expect("reading"),
        MetricsReading::Unavailable("scope_missing".to_string())
    );
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/m1/insights",
        json(
            400,
            json!({"error":{"message":"Not enough viewers for the media to show insights","type":"OAuthException","code":10}}),
        ),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), "m1")
            .await
            .expect("reading"),
        MetricsReading::Pending
    );
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/m1/insights",
        json(200, json!({"data":[]})),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), "m1")
            .await
            .expect("reading"),
        MetricsReading::Pending
    );
}

#[tokio::test]
async fn i10_an_expired_token_and_a_rate_limit_are_errors() {
    for (code, class) in [(190, ErrorClass::AuthExpired), (4, ErrorClass::RateLimited)] {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            "/v27.0/m1/insights",
            json(
                400,
                json!({"error":{"message":"x","type":"OAuthException","code":code}}),
            ),
        )
        .await;
        let error = client(&server)
            .fetch_post_metrics(&token(), "m1")
            .await
            .expect_err("error");
        assert_eq!(error.class, class);
    }
}
