//! T8 to T10: reading a post, the newest posts, the publishing limits and the numbers.

use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer};

use crate::{TOKEN, USER, client, json, mount, query, token};

#[tokio::test]
async fn t8_a_post_is_read_with_its_fields() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1",
        json(
            200,
            json!({"id":"p1","media_product_type":"THREADS","media_type":"TEXT_POST",
                   "permalink":"https://www.threads.com/@relay_test/post/abc",
                   "text":"Today Is Monday","timestamp":"2026-11-20T02:37:09+0000"}),
        ),
    )
    .await;
    let post = client(&server)
        .get_post(&token(), "p1")
        .await
        .expect("post");
    assert_eq!(post.id, "p1");
    assert_eq!(post.text, "Today Is Monday");
    assert_eq!(post.media_type, "TEXT_POST");
    assert_eq!(
        post.permalink.as_deref(),
        Some("https://www.threads.com/@relay_test/post/abc")
    );
    assert_eq!(post.timestamp.as_deref(), Some("2026-11-20T02:37:09+0000"));
    let request = &server.received_requests().await.expect("recorded")[0];
    let q = query(request);
    assert_eq!(q["fields"], "id,text,media_type,permalink,timestamp");
    assert_eq!(q["access_token"], TOKEN);
}

#[tokio::test]
async fn t8_a_post_without_text_or_permalink_has_empty_text_and_no_permalink() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p2",
        json(
            200,
            json!({"id":12312312312123u64,"media_type":"REPOST_FACADE"}),
        ),
    )
    .await;
    let post = client(&server)
        .get_post(&token(), "p2")
        .await
        .expect("post");
    assert_eq!(post.id, "12312312312123");
    assert_eq!(post.text, "");
    assert_eq!(post.media_type, "REPOST_FACADE");
    assert_eq!(post.permalink, None);
}

#[tokio::test]
async fn t8_a_post_answer_without_an_id_is_malformed() {
    let server = MockServer::start().await;
    mount(&server, "GET", "/v1.0/p3", json(200, json!({"text":"x"}))).await;
    let error = client(&server)
        .get_post(&token(), "p3")
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "post_malformed");
}

#[tokio::test]
async fn t8_the_newest_posts_are_listed_and_the_limit_is_kept_in_range() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads",
        json(
            200,
            json!({"data":[{"id":"1","text":"newest","media_type":"TEXT_POST"},
                           {"id":"2","text":"older","media_type":"TEXT_POST"},
                           {"text":"no id is skipped"}],
                   "paging":{"cursors":{"before":"B","after":"A"}}}),
        ),
    )
    .await;
    let threads = client(&server);
    let posts = threads
        .recent_posts(&token(), USER, 500)
        .await
        .expect("posts");
    assert_eq!(
        posts.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["1", "2"]
    );
    threads
        .recent_posts(&token(), USER, 0)
        .await
        .expect("posts");
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(query(&requests[0])["limit"], "100");
    assert_eq!(query(&requests[1])["limit"], "1");
}

#[tokio::test]
async fn t8_a_list_answer_without_data_is_malformed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads",
        json(200, json!({})),
    )
    .await;
    let error = client(&server)
        .recent_posts(&token(), USER, 5)
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "posts_malformed");
}

#[tokio::test]
async fn t9_the_publishing_limit_is_read_from_the_documented_answer() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads_publishing_limit",
        json(
            200,
            json!({"data":[{"quota_usage":3,"config":{"quota_total":250,"quota_duration":86400},
                            "reply_quota_usage":1,"reply_config":{"quota_total":1000,"quota_duration":86400},
                            "delete_quota_usage":0,"delete_config":{"quota_total":100,"quota_duration":86400}}]}),
        ),
    )
    .await;
    let limit = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect("limit");
    assert_eq!(limit.posts.used, 3);
    assert_eq!(limit.posts.total, 250);
    assert_eq!(limit.posts.window_seconds, 86_400);
    assert_eq!(limit.posts.remaining(), 247);
    assert_eq!(limit.replies.expect("replies").total, 1000);
    assert_eq!(limit.deletes.expect("deletes").used, 0);
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert!(q["fields"].contains("quota_usage"));
}

#[tokio::test]
async fn t9_a_limit_answer_with_only_the_post_figures_has_no_reply_or_delete_figures() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads_publishing_limit",
        json(
            200,
            json!({"data":[{"quota_usage":250,"config":{"quota_total":250}}]}),
        ),
    )
    .await;
    let limit = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect("limit");
    assert_eq!(limit.posts.remaining(), 0);
    assert_eq!(limit.posts.window_seconds, 86_400);
    assert!(limit.replies.is_none());
    assert!(limit.deletes.is_none());
}

#[tokio::test]
async fn t9_an_answer_without_post_figures_is_malformed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads_publishing_limit",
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
async fn t10_the_numbers_of_a_post_are_mapped() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1/insights",
        json(
            200,
            json!({"data":[
                {"name":"views","period":"lifetime","values":[{"value":120}]},
                {"name":"likes","period":"lifetime","values":[{"value":7}]},
                {"name":"replies","period":"lifetime","values":[{"value":0}]},
                {"name":"reposts","period":"lifetime","values":[{"value":2}]},
                {"name":"quotes","period":"lifetime","values":[{"value":1}]}
            ]}),
        ),
    )
    .await;
    let reading = client(&server)
        .fetch_post_metrics(&token(), "p1")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(120),
            likes: Some(7),
            comments: Some(0),
            shares: Some(3),
            saves: None,
            reach: None,
        })
    );
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["metric"], "views,likes,replies,reposts,quotes");
}

#[tokio::test]
async fn t10_an_empty_answer_is_pending() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1/insights",
        json(200, json!({"data":[]})),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), "p1")
            .await
            .expect("reading"),
        MetricsReading::Pending
    );
}

#[tokio::test]
async fn t10_a_missing_insights_permission_is_unavailable_not_an_error() {
    for code in [10, 200, 283] {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            "/v1.0/p1/insights",
            json(
                403,
                json!({"error":{"message":"permission","type":"OAuthException","code":code}}),
            ),
        )
        .await;
        assert_eq!(
            client(&server)
                .fetch_post_metrics(&token(), "p1")
                .await
                .expect("reading"),
            MetricsReading::Unavailable("scope_missing".to_string()),
            "code {code}"
        );
    }
}

#[tokio::test]
async fn t10_an_expired_token_and_a_rate_limit_are_errors() {
    for (code, class) in [(190, ErrorClass::AuthExpired), (4, ErrorClass::RateLimited)] {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            "/v1.0/p1/insights",
            json(
                400,
                json!({"error":{"message":"x","type":"OAuthException","code":code}}),
            ),
        )
        .await;
        let error = client(&server)
            .fetch_post_metrics(&token(), "p1")
            .await
            .expect_err("error");
        assert_eq!(error.class, class);
    }
}

/// Seen live on 2026-11-20: a token without `threads_delete` (and the reply permission) gets the
/// whole limit call refused with code 10 when the delete figures are asked for.
#[tokio::test]
async fn t9_a_refused_full_limit_call_is_answered_with_the_post_figures_alone() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/8675309/threads_publishing_limit"))
        .and(query_param("fields", "quota_usage,config"))
        .respond_with(json(
            200,
            json!({"data":[{"quota_usage":2,"config":{"quota_total":250,"quota_duration":86400}}]}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/8675309/threads_publishing_limit"))
        .respond_with(json(
            403,
            json!({"error":{"message":"Application does not have permission for this action",
                            "type":"THApiException","code":10}}),
        ))
        .mount(&server)
        .await;
    let limit = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect("the post figures");
    assert_eq!(limit.posts.used, 2);
    assert_eq!(limit.posts.remaining(), 248);
    assert!(limit.replies.is_none());
    assert!(limit.deletes.is_none());
    assert_eq!(crate::seen(&server).await.len(), 2);
}

#[tokio::test]
async fn t9_a_refusal_of_the_post_figures_too_is_an_error() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads_publishing_limit",
        json(
            403,
            json!({"error":{"message":"no permission","type":"THApiException","code":10}}),
        ),
    )
    .await;
    let error = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "meta_10");
}

#[tokio::test]
async fn t9_other_errors_are_not_answered_with_a_second_call() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads_publishing_limit",
        json(
            400,
            json!({"error":{"message":"expired","type":"OAuthException","code":190}}),
        ),
    )
    .await;
    let error = client(&server)
        .publishing_limit(&token(), USER)
        .await
        .expect_err("expired");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(crate::seen(&server).await.len(), 1);
}

#[tokio::test]
async fn t13_the_numbers_of_an_account_come_from_two_calls() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/8675309/threads_insights"))
        .and(query_param("metric", "followers_count"))
        .respond_with(json(
            200,
            json!({"data":[{"name":"followers_count","total_value":{"value":321}}]}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/8675309/threads_insights"))
        .respond_with(json(
            200,
            json!({"data":[
                {"name":"views","values":[{"value":10,"end_time":"a"},{"value":5,"end_time":"b"}]},
                {"name":"likes","total_value":{"value":7}},
                {"name":"replies","total_value":{"value":0}},
                {"name":"reposts","total_value":{"value":2}},
                {"name":"quotes","total_value":{"value":1}},
                {"name":"clicks","link_total_values":[
                    {"link_url":"https://example.com/a","value":4},
                    {"link_url":"https://example.com/b","value":1}]}
            ]}),
        ))
        .mount(&server)
        .await;
    let metrics = client(&server)
        .fetch_account_metrics(&token(), USER, Some("2026-11-01"), Some("2026-11-20"))
        .await
        .expect("metrics");
    assert_eq!(metrics.views, Some(15));
    assert_eq!(metrics.likes, Some(7));
    assert_eq!(metrics.replies, Some(0));
    assert_eq!(metrics.reposts, Some(2));
    assert_eq!(metrics.quotes, Some(1));
    assert_eq!(metrics.followers, Some(321));
    assert_eq!(
        metrics.clicks,
        vec![
            ("https://example.com/a".to_string(), 4),
            ("https://example.com/b".to_string(), 1)
        ]
    );
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 2);
    let first = query(&requests[0]);
    assert_eq!(first["since"], "2026-11-01");
    assert_eq!(first["until"], "2026-11-20");
    assert_eq!(first["metric"], "views,likes,replies,reposts,quotes,clicks");
    let second = query(&requests[1]);
    assert!(
        !second.contains_key("since"),
        "followers_count takes no period"
    );
}

#[tokio::test]
async fn t13_a_refused_follower_call_leaves_followers_empty() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1.0/8675309/threads_insights"))
        .and(query_param("metric", "followers_count"))
        .respond_with(json(
            400,
            json!({"error":{"message":"not enough followers","type":"THApiException","code":100}}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1.0/8675309/threads_insights"))
        .respond_with(json(
            200,
            json!({"data":[{"name":"likes","total_value":{"value":3}}]}),
        ))
        .mount(&server)
        .await;
    let metrics = client(&server)
        .fetch_account_metrics(&token(), USER, None, None)
        .await
        .expect("metrics");
    assert_eq!(metrics.likes, Some(3));
    assert_eq!(metrics.followers, None);
    assert_eq!(metrics.views, None);
    assert!(metrics.clicks.is_empty());
}

#[tokio::test]
async fn t13_an_expired_token_is_an_error_not_an_empty_answer() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/8675309/threads_insights",
        json(
            400,
            json!({"error":{"message":"expired","type":"OAuthException","code":190}}),
        ),
    )
    .await;
    let error = client(&server)
        .fetch_account_metrics(&token(), USER, None, None)
        .await
        .expect_err("expired");
    assert_eq!(error.class, ErrorClass::AuthExpired);
}
