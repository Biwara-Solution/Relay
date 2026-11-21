//! Posting, threads, deleting, reading, and the error table.

use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use relay::x::{XPost, check_post};
use serde_json::json;
use wiremock::MockServer;

use crate::{TOKEN, bodies, client, json, mount, query, requests, token};

fn created(id: &str, text: &str) -> wiremock::ResponseTemplate {
    json(
        201,
        json!({"data":{"id":id,"text":text,"edit_history_post_ids":[id]}}),
    )
}

#[tokio::test]
async fn a_post_is_sent_as_json_with_a_bearer_token_and_answers_201() {
    let server = MockServer::start().await;
    mount(&server, "POST", "/2/tweets", created("1001", "Hello")).await;
    let made = client(&server)
        .create_post(&token(), &XPost::text("Hello"))
        .await
        .expect("posted");
    assert_eq!(made.id, "1001");
    assert_eq!(made.text, "Hello");
    assert_eq!(bodies(&server).await[0], json!({"text":"Hello"}));
    assert_eq!(
        requests(&server).await[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("Bearer {TOKEN}")
    );
}

#[tokio::test]
async fn a_reply_media_a_poll_and_reply_settings_have_their_documented_shape() {
    let reply = XPost::text("r").reply_to("55").with_media(&["m1", "m2"]);
    assert_eq!(
        reply.to_json(),
        json!({"text":"r","reply":{"in_reply_to_tweet_id":"55"},"media":{"media_ids":["m1","m2"]}})
    );
    let mut poll = XPost::text("q").with_poll(&["a", "b"], 60);
    poll.reply_settings = Some("following".to_string());
    assert_eq!(
        poll.to_json(),
        json!({"text":"q","poll":{"options":["a","b"],"duration_minutes":60},"reply_settings":"following"})
    );
    // Media alone is a post (the text is optional then).
    assert_eq!(
        XPost::default().with_media(&["m1"]).to_json(),
        json!({"media":{"media_ids":["m1"]}})
    );
}

#[test]
fn a_post_x_would_refuse_is_refused_before_any_request() {
    let code = |p: &XPost| check_post(p).unwrap_err().code;
    assert_eq!(code(&XPost::text(" ")), "post_empty");
    assert_eq!(code(&XPost::text(&"x".repeat(281))), "text_too_long");
    assert!(check_post(&XPost::text(&"x".repeat(280))).is_ok());
    // A long link counts as 23 characters, so a post that is long only by its URL is allowed.
    let link = format!("hello https://example.com/{}", "a".repeat(200));
    assert!(check_post(&XPost::text(&link)).is_ok());
    let mut long = XPost::text(&"x".repeat(1000));
    long.long_text = true;
    assert!(check_post(&long).is_ok());
    assert_eq!(
        code(&XPost::text("x").with_media(&["1", "2", "3", "4", "5"])),
        "media_count"
    );
    assert_eq!(
        code(
            &XPost::text("x")
                .with_media(&["1"])
                .with_poll(&["a", "b"], 10)
        ),
        "poll_with_media"
    );
    assert_eq!(
        code(&XPost::text("x").with_poll(&["a"], 10)),
        "poll_options"
    );
    assert_eq!(
        code(&XPost::text("x").with_poll(&["a", &"b".repeat(26)], 10)),
        "poll_option_length"
    );
    assert_eq!(
        code(&XPost::text("x").with_poll(&["a", "b"], 4)),
        "poll_duration"
    );
    assert_eq!(
        code(&XPost::text("x").with_poll(&["a", "b"], 10_081)),
        "poll_duration"
    );
    let mut bad = XPost::text("x");
    bad.reply_settings = Some("everyone".to_string());
    assert_eq!(code(&bad), "reply_settings_invalid");
}

#[tokio::test]
async fn a_thread_chains_each_post_as_a_reply_to_the_one_before() {
    let server = MockServer::start().await;
    mount(&server, "POST", "/2/tweets", created("2001", "x")).await;
    let posted = client(&server)
        .publish_thread(
            &token(),
            &[XPost::text("one"), XPost::text("two"), XPost::text("three")],
        )
        .await
        .expect("thread");
    assert_eq!(posted.len(), 3);
    let sent = bodies(&server).await;
    assert!(sent[0].get("reply").is_none());
    assert_eq!(sent[1]["reply"]["in_reply_to_tweet_id"], "2001");
    assert_eq!(sent[2]["reply"]["in_reply_to_tweet_id"], "2001");
}

#[tokio::test]
async fn a_thread_that_stops_says_which_posts_were_made() {
    use wiremock::Mock;
    use wiremock::matchers::{body_partial_json, method, path};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/2/tweets"))
        .and(body_partial_json(json!({"text":"two"})))
        .respond_with(json(
            403,
            json!({"title":"Forbidden","detail":"You are not allowed to create a Tweet with duplicate content.","type":"about:blank","status":403}),
        ))
        .mount(&server)
        .await;
    mount(&server, "POST", "/2/tweets", created("3001", "x")).await;
    let failure = client(&server)
        .publish_thread(
            &token(),
            &[XPost::text("one"), XPost::text("two"), XPost::text("three")],
        )
        .await
        .expect_err("stopped");
    assert_eq!(failure.posted.len(), 1);
    assert_eq!(failure.failed_index, 1);
    assert_eq!(failure.error.class, ErrorClass::RuleRefused);
    assert_eq!(requests(&server).await.len(), 2);
    // A thread with a post X would refuse sends nothing at all.
    let server = MockServer::start().await;
    let failure = client(&server)
        .publish_thread(&token(), &[XPost::text("ok"), XPost::text(" ")])
        .await
        .expect_err("refused");
    assert_eq!(failure.failed_index, 1);
    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn a_server_error_while_posting_is_an_unknown_outcome_and_sent_once() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/tweets",
        json(
            503,
            json!({"title":"Service Unavailable","type":"about:blank","status":503}),
        ),
    )
    .await;
    let error = client(&server)
        .create_post(&token(), &XPost::text("x"))
        .await
        .expect_err("error");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn an_answer_without_a_post_id_is_malformed() {
    let server = MockServer::start().await;
    mount(&server, "POST", "/2/tweets", json(201, json!({"data":{}}))).await;
    let error = client(&server)
        .create_post(&token(), &XPost::text("x"))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "post_id_missing");
}

#[tokio::test]
async fn the_error_shapes_and_classes() {
    let cases = [
        (
            401,
            json!({"title":"Unauthorized","type":"about:blank","status":401,"detail":"Unauthorized"}),
            ErrorClass::AuthExpired,
            "unauthorized",
        ),
        (
            429,
            json!({"errors":[{"code":88,"message":"Rate limit exceeded"}]}),
            ErrorClass::RateLimited,
            "x_88",
        ),
        (
            429,
            json!({"title":"Too Many Requests","type":"https://api.x.com/2/problems/rate-limit-exceeded","detail":"Too Many Requests"}),
            ErrorClass::RateLimited,
            "rate_limit_exceeded",
        ),
        (
            402,
            json!({"title":"UsageCapExceeded","type":"https://api.x.com/2/problems/usage-capped","detail":"Usage cap exceeded"}),
            ErrorClass::RateLimited,
            "usage_capped",
        ),
        (
            403,
            json!({"title":"Forbidden","detail":"duplicate","type":"about:blank","status":403}),
            ErrorClass::RuleRefused,
            "forbidden",
        ),
        (
            400,
            json!({"title":"Invalid Request","detail":"bad","type":"https://api.x.com/2/problems/invalid-request"}),
            ErrorClass::RuleRefused,
            "invalid_request",
        ),
    ];
    for (status, body, class, code) in cases {
        let server = MockServer::start().await;
        mount(&server, "POST", "/2/tweets", json(status, body)).await;
        let error = client(&server)
            .create_post(&token(), &XPost::text("x"))
            .await
            .expect_err("error");
        assert_eq!(error.class, class, "{status} {code}");
        assert_eq!(error.code, code);
    }
}

#[tokio::test]
async fn a_post_is_deleted_and_a_bad_id_sends_no_request() {
    let server = MockServer::start().await;
    mount(
        &server,
        "DELETE",
        "/2/tweets/1001",
        json(200, json!({"data":{"deleted":true}})),
    )
    .await;
    let x = client(&server);
    x.delete_post(&token(), "1001").await.expect("deleted");
    assert_eq!(
        x.delete_post(&token(), "../1")
            .await
            .expect_err("refused")
            .code,
        "post_id_invalid"
    );
    mount(
        &server,
        "DELETE",
        "/2/tweets/9",
        json(200, json!({"data":{"deleted":false}})),
    )
    .await;
    assert_eq!(
        x.delete_post(&token(), "9")
            .await
            .expect_err("not deleted")
            .code,
        "delete_not_confirmed"
    );
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn a_post_is_read_with_its_public_numbers() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/2/tweets/1001",
        json(
            200,
            json!({"data":{"id":"1001","text":"Hello","created_at":"2026-11-21T01:00:00.000Z",
                           "conversation_id":"1001",
                           "public_metrics":{"repost_count":2,"reply_count":3,"like_count":10,
                                             "quote_count":1,"bookmark_count":4,"impression_count":900}}}),
        ),
    )
    .await;
    let x = client(&server);
    let info = x.get_post(&token(), "1001").await.expect("post");
    assert_eq!(info.text, "Hello");
    assert_eq!(
        info.metrics,
        PostMetrics {
            views: Some(900),
            likes: Some(10),
            comments: Some(3),
            shares: Some(2),
            saves: Some(4),
            reach: None,
        }
    );
    assert_eq!(
        query(&requests(&server).await[0])["post.fields"],
        "created_at,public_metrics,conversation_id"
    );
    assert!(matches!(
        x.fetch_post_metrics(&token(), "1001")
            .await
            .expect("reading"),
        MetricsReading::Metrics(_)
    ));
}

#[tokio::test]
async fn a_post_without_numbers_is_pending_and_a_gone_post_is_unavailable() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/2/tweets/5",
        json(200, json!({"data":{"id":"5","text":"t"}})),
    )
    .await;
    mount(
        &server,
        "GET",
        "/2/tweets/6",
        json(404, json!({"title":"Not Found Error","type":"https://api.x.com/2/problems/resource-not-found","status":404})),
    )
    .await;
    mount(
        &server,
        "GET",
        "/2/tweets/7",
        json(429, json!({"errors":[{"code":88,"message":"x"}]})),
    )
    .await;
    let x = client(&server);
    assert_eq!(
        x.fetch_post_metrics(&token(), "5").await.expect("reading"),
        MetricsReading::Pending
    );
    assert_eq!(
        x.fetch_post_metrics(&token(), "6").await.expect("reading"),
        MetricsReading::Unavailable("post_unavailable".to_string())
    );
    assert_eq!(
        x.fetch_post_metrics(&token(), "7")
            .await
            .expect_err("limited")
            .class,
        ErrorClass::RateLimited
    );
    assert_eq!(
        x.get_post(&token(), "a/b").await.expect_err("refused").code,
        "post_id_invalid"
    );
}
