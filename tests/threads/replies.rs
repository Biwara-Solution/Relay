//! T11 and T12: reading the replies to a post, and hiding, approving and ignoring them.

use relay::error::ErrorClass;
use relay::threads::PageRequest;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::{TOKEN, client, form, json, mount, query, token};

fn replies_body() -> serde_json::Value {
    json!({"data":[
        {"id":"r1","text":"First reply","username":"alice","timestamp":"2026-11-20T02:37:09+0000",
         "permalink":"https://www.threads.com/@alice/post/x","hide_status":"NOT_HUSHED","has_replies":true},
        {"id":2,"hide_status":"HIDDEN"},
        {"text":"no id is skipped"}
    ],"paging":{"cursors":{"before":"B1","after":"A1"}}})
}

#[tokio::test]
async fn t11_the_top_level_replies_are_read_with_their_cursors() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1/replies",
        json(200, replies_body()),
    )
    .await;
    let page = client(&server)
        .list_replies(&token(), "p1", &PageRequest::default())
        .await
        .expect("page");
    assert_eq!(page.replies.len(), 2);
    let first = &page.replies[0];
    assert_eq!(first.id, "r1");
    assert_eq!(first.text, "First reply");
    assert_eq!(first.username.as_deref(), Some("alice"));
    assert_eq!(first.hide_status.as_deref(), Some("NOT_HUSHED"));
    assert!(first.has_replies);
    assert_eq!(page.replies[1].id, "2");
    assert_eq!(page.replies[1].text, "");
    assert!(!page.replies[1].has_replies);
    assert_eq!(page.after.as_deref(), Some("A1"));
    assert_eq!(page.before.as_deref(), Some("B1"));
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(
        q["fields"],
        "id,text,username,timestamp,permalink,hide_status,has_replies"
    );
    assert_eq!(q["access_token"], TOKEN);
    for absent in ["limit", "after", "reverse"] {
        assert!(!q.contains_key(absent), "{absent}");
    }
}

#[tokio::test]
async fn t11_the_page_request_is_sent_and_the_limit_is_kept_in_range() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1/replies",
        json(200, json!({"data":[]})),
    )
    .await;
    let threads = client(&server);
    let page = threads
        .list_replies(
            &token(),
            "p1",
            &PageRequest {
                limit: Some(500),
                after: Some("A1".into()),
                reverse: Some(false),
            },
        )
        .await
        .expect("page");
    assert!(page.replies.is_empty());
    assert_eq!(page.after, None);
    threads
        .list_replies(
            &token(),
            "p1",
            &PageRequest {
                limit: Some(0),
                ..PageRequest::default()
            },
        )
        .await
        .expect("page");
    let requests = server.received_requests().await.expect("recorded");
    let first = query(&requests[0]);
    assert_eq!(first["limit"], "100");
    assert_eq!(first["after"], "A1");
    assert_eq!(first["reverse"], "false");
    assert_eq!(query(&requests[1])["limit"], "1");
}

#[tokio::test]
async fn t11_the_conversation_is_a_separate_path() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1/conversation",
        json(200, replies_body()),
    )
    .await;
    let page = client(&server)
        .list_conversation(&token(), "p1", &PageRequest::default())
        .await
        .expect("page");
    assert_eq!(page.replies.len(), 2);
}

#[tokio::test]
async fn t12_pending_replies_carry_the_approval_status() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/p1/pending_replies",
        json(
            200,
            json!({"data":[{"id":"r7","text":"waiting","reply_approval_status":"pending"}]}),
        ),
    )
    .await;
    let page = client(&server)
        .list_pending_replies(&token(), "p1", &PageRequest::default(), Some("ignored"))
        .await
        .expect("page");
    assert_eq!(
        page.replies[0].reply_approval_status.as_deref(),
        Some("pending")
    );
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["approval_status"], "ignored");
    assert!(q["fields"].contains("reply_approval_status"));
}

#[tokio::test]
async fn t11_a_list_answer_without_data_is_malformed() {
    let server = MockServer::start().await;
    mount(&server, "GET", "/v1.0/p1/replies", json(200, json!({}))).await;
    let error = client(&server)
        .list_replies(&token(), "p1", &PageRequest::default())
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "replies_malformed");
}

#[tokio::test]
async fn t12_a_reply_is_hidden_and_shown_with_one_call_each() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/r1/manage_reply"))
        .respond_with(json(200, json!({"success":true})))
        .expect(2)
        .mount(&server)
        .await;
    let threads = client(&server);
    threads
        .hide_reply(&token(), "r1", true)
        .await
        .expect("hidden");
    threads
        .hide_reply(&token(), "r1", false)
        .await
        .expect("shown");
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(form(&requests[0])["hide"], "true");
    assert_eq!(form(&requests[1])["hide"], "false");
    assert_eq!(form(&requests[0])["access_token"], TOKEN);
}

#[tokio::test]
async fn t12_a_pending_reply_is_approved_or_ignored() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/r7/manage_pending_reply"))
        .respond_with(json(200, json!({"success":true})))
        .expect(2)
        .mount(&server)
        .await;
    let threads = client(&server);
    threads
        .approve_reply(&token(), "r7", true)
        .await
        .expect("approved");
    threads
        .approve_reply(&token(), "r7", false)
        .await
        .expect("ignored");
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(form(&requests[0])["approve"], "true");
    assert_eq!(form(&requests[1])["approve"], "false");
}

#[tokio::test]
async fn t12_an_answer_without_success_is_not_confirmed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v1.0/r1/manage_reply",
        json(200, json!({"success":false})),
    )
    .await;
    let error = client(&server)
        .hide_reply(&token(), "r1", true)
        .await
        .expect_err("not confirmed");
    assert_eq!(error.code, "switch_not_confirmed");
}

#[tokio::test]
async fn t12_a_missing_permission_is_a_refusal_and_a_server_error_is_unknown() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/v1.0/r1/manage_reply",
        json(
            403,
            json!({"error":{"message":"no permission","type":"THApiException","code":10}}),
        ),
    )
    .await;
    let error = client(&server)
        .hide_reply(&token(), "r1", true)
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "meta_10");

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/r1/manage_reply"))
        .respond_with(json(
            500,
            json!({"error":{"message":"x","type":"OAuthException","code":1}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let error = client(&server)
        .hide_reply(&token(), "r1", true)
        .await
        .expect_err("unknown");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
}
