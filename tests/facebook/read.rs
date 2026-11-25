//! Reading posts, comments and numbers.

use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use serde_json::json;
use wiremock::MockServer;

use crate::{PAGE, POST, TOKEN, client, form, json, mount, query, requests, token};

#[tokio::test]
async fn a_post_is_read_with_its_counts() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}"),
        json(
            200,
            json!({"id":POST,"message":"Hi","created_time":"2026-11-21T01:00:00+0000",
                   "permalink_url":"https://www.facebook.com/x/posts/1","status_type":"mobile_status_update",
                   "is_published":true,"shares":{"count":4},
                   "comments":{"data":[],"summary":{"total_count":7,"order":"ranked"}}}),
        ),
    )
    .await;
    let post = client(&server)
        .get_post(&token(), POST)
        .await
        .expect("post");
    assert_eq!(post.message, "Hi");
    assert_eq!(post.shares, Some(4));
    assert_eq!(post.comment_count, Some(7));
    assert_eq!(post.is_published, Some(true));
    let q = query(&requests(&server).await[0]);
    assert!(q["fields"].contains("comments.summary(true).limit(0)"));
    assert_eq!(q["access_token"], TOKEN);
}

#[tokio::test]
async fn a_post_without_shares_or_comments_keeps_none_and_one_without_an_id_is_malformed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}"),
        json(200, json!({"id":POST})),
    )
    .await;
    let post = client(&server)
        .get_post(&token(), POST)
        .await
        .expect("post");
    assert_eq!(post.shares, None);
    assert_eq!(post.comment_count, None);
    mount(
        &server,
        "GET",
        "/v27.0/9",
        json(200, json!({"message":"x"})),
    )
    .await;
    assert_eq!(
        client(&server)
            .get_post(&token(), "9")
            .await
            .expect_err("malformed")
            .code,
        "post_malformed"
    );
}

#[tokio::test]
async fn the_newest_posts_are_paged_and_the_limit_is_kept_in_range() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{PAGE}/published_posts"),
        json(
            200,
            json!({"data":[{"id":"a"},{"id":"b"},{"message":"no id"}],
                   "paging":{"cursors":{"before":"B","after":"AFTER1"},"next":"https://x/next"}}),
        ),
    )
    .await;
    let facebook = client(&server);
    let page = facebook
        .recent_posts(&token(), PAGE, 500, None)
        .await
        .expect("posts");
    assert_eq!(page.posts.len(), 2);
    assert_eq!(page.next_cursor.as_deref(), Some("AFTER1"));
    facebook
        .recent_posts(&token(), PAGE, 0, Some("AFTER1"))
        .await
        .expect("posts");
    let sent = requests(&server).await;
    assert_eq!(query(&sent[0])["limit"], "100");
    assert_eq!(query(&sent[1])["limit"], "1");
    assert_eq!(query(&sent[1])["after"], "AFTER1");
}

#[tokio::test]
async fn the_last_page_has_no_next_cursor() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{PAGE}/published_posts"),
        json(
            200,
            json!({"data":[],"paging":{"cursors":{"before":"B","after":"A"}}}),
        ),
    )
    .await;
    let page = client(&server)
        .recent_posts(&token(), PAGE, 10, None)
        .await
        .expect("posts");
    assert_eq!(page.next_cursor, None);
}

#[tokio::test]
async fn comments_are_listed_written_hidden_and_deleted() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}/comments"),
        json(
            200,
            json!({"data":[{"id":"c1","message":"Nice","created_time":"t","from":{"name":"Ana"},
                            "like_count":2,"comment_count":1}],
                   "paging":{"cursors":{"after":"C"},"next":"n"}}),
        ),
    )
    .await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{POST}/comments"),
        json(200, json!({"id":"c2"})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/v27.0/c1",
        json(200, json!({"success": true})),
    )
    .await;
    mount(
        &server,
        "DELETE",
        "/v27.0/c1",
        json(200, json!({"success": true})),
    )
    .await;
    let facebook = client(&server);
    let page = facebook
        .list_comments(&token(), POST, 25, None, true)
        .await
        .expect("comments");
    assert_eq!(page.comments[0].from_name, "Ana");
    assert_eq!(page.comments[0].like_count, Some(2));
    assert_eq!(page.next_cursor.as_deref(), Some("C"));
    assert_eq!(
        facebook
            .create_comment(&token(), POST, "Thanks")
            .await
            .expect("comment"),
        "c2"
    );
    facebook
        .hide_comment(&token(), "c1", true)
        .await
        .expect("hidden");
    facebook
        .delete_comment(&token(), "c1")
        .await
        .expect("deleted");
    let sent = requests(&server).await;
    assert_eq!(query(&sent[0])["filter"], "stream");
    assert_eq!(form(&sent[1])["message"], "Thanks");
    assert_eq!(form(&sent[2])["is_hidden"], "true");
}

#[tokio::test]
async fn an_empty_comment_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let error = client(&server)
        .create_comment(&token(), POST, " ")
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn the_numbers_of_a_post_are_mapped() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}/insights"),
        json(
            200,
            json!({"data":[
                {"name":"post_media_view","period":"lifetime","values":[{"value":500}]},
                {"name":"post_total_media_view_unique","period":"lifetime","values":[{"value":300}]},
                {"name":"post_reactions_by_type_total","period":"lifetime",
                 "values":[{"value":{"like":5,"love":2,"wow":0}}]},
                {"name":"post_clicks","period":"lifetime","values":[{"value":9}]}
            ]}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}"),
        json(
            200,
            json!({"id":POST,"shares":{"count":3},"comments":{"summary":{"total_count":6}}}),
        ),
    )
    .await;
    let reading = client(&server)
        .fetch_post_metrics(&token(), POST)
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(500),
            reach: Some(300),
            likes: Some(7),
            comments: Some(6),
            shares: Some(3),
            saves: None,
        })
    );
}

#[tokio::test]
async fn insights_that_cannot_be_read_are_unavailable_and_an_empty_answer_is_pending() {
    let cases = [
        (
            403,
            json!({"error":{"message":"p","type":"OAuthException","code":200}}),
            "scope_missing",
        ),
        (
            400,
            json!({"error":{"message":"p","type":"OAuthException","code":100,"error_subcode":2932001}}),
            "post_not_public",
        ),
        (
            400,
            json!({"error":{"message":"p","type":"OAuthException","code":100,"error_subcode":2874008}}),
            "page_too_small",
        ),
    ];
    for (status, body, why) in cases {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            &format!("/v27.0/{POST}/insights"),
            json(status, body),
        )
        .await;
        assert_eq!(
            client(&server)
                .fetch_post_metrics(&token(), POST)
                .await
                .expect("reading"),
            MetricsReading::Unavailable(why.to_string())
        );
    }
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}/insights"),
        json(200, json!({"data":[]})),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), POST)
            .await
            .expect("reading"),
        MetricsReading::Pending
    );
}

#[tokio::test]
async fn an_expired_token_and_a_rate_limit_are_errors_when_reading_numbers() {
    for (code, class) in [
        (190, ErrorClass::AuthExpired),
        (80001, ErrorClass::RateLimited),
    ] {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            &format!("/v27.0/{POST}/insights"),
            json(
                400,
                json!({"error":{"message":"x","type":"OAuthException","code":code}}),
            ),
        )
        .await;
        let error = client(&server)
            .fetch_post_metrics(&token(), POST)
            .await
            .expect_err("error");
        assert_eq!(error.class, class);
    }
}

#[tokio::test]
async fn a_video_is_read_by_its_id_with_its_status() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/vid1",
        json(
            200,
            json!({"id":"vid1","title":"T","description":"D","created_time":"t",
                   "permalink_url":"/reel/1","status":{"video_status":"ready"}}),
        ),
    )
    .await;
    let video = client(&server)
        .get_video(&token(), "vid1")
        .await
        .expect("video");
    assert_eq!(video.status, "ready");
    assert_eq!(video.title, "T");
    assert!(query(&requests(&server).await[0])["fields"].contains("status"));
}

#[tokio::test]
async fn a_missing_page_task_is_scope_missing_and_empty_values_are_pending() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}/insights"),
        json(
            400,
            json!({"error":{"message":"p","type":"OAuthException","code":1,"error_subcode":2853006}}),
        ),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), POST)
            .await
            .expect("reading"),
        MetricsReading::Unavailable("scope_missing".to_string())
    );
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}/insights"),
        json(
            200,
            json!({"data":[{"name":"post_media_view","period":"lifetime","values":[]}]}),
        ),
    )
    .await;
    assert_eq!(
        client(&server)
            .fetch_post_metrics(&token(), POST)
            .await
            .expect("reading"),
        MetricsReading::Pending
    );
}

#[tokio::test]
async fn huge_reaction_counts_do_not_overflow() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}/insights"),
        json(
            200,
            json!({"data":[{"name":"post_reactions_by_type_total","period":"lifetime",
                            "values":[{"value":{"like":9223372036854775807i64,"love":5}}]}]}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{POST}"),
        json(200, json!({"id":POST})),
    )
    .await;
    match client(&server)
        .fetch_post_metrics(&token(), POST)
        .await
        .expect("reading")
    {
        MetricsReading::Metrics(m) => assert_eq!(m.likes, Some(i64::MAX)),
        other => panic!("{other:?}"),
    }
}
