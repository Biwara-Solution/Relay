//! The Pages and their tokens, publishing, deleting, and the error table.

use relay::error::ErrorClass;
use relay::facebook::{FacebookPost, check_post};
use serde_json::json;
use wiremock::MockServer;

use crate::{
    PAGE, POST, TOKEN, client, form, json, mount, query, quick_wait, requests, seen, token,
};

fn feed() -> String {
    format!("/v27.0/{PAGE}/feed")
}

#[tokio::test]
async fn the_pages_come_with_their_own_tokens_and_tasks() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/me/accounts",
        json(
            200,
            json!({"data":[
                {"id":PAGE,"name":"Biwara","category":"Software company",
                 "tasks":["CREATE_CONTENT","MODERATE"],"access_token":"PAGE-TOKEN-1"},
                {"id":"2","name":"No token"},
                {"name":"No id","access_token":"x"}
            ]}),
        ),
    )
    .await;
    let pages = client(&server).pages(&token()).await.expect("pages");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].id, PAGE);
    assert_eq!(pages[0].access_token.expose(), "PAGE-TOKEN-1");
    assert!(pages[0].can("MODERATE"));
    assert!(!pages[0].can("ANALYZE"));
    // The Page token is a secret: it is not in the debug text.
    assert!(!format!("{:?}", pages[0]).contains("PAGE-TOKEN-1"));
    let q = query(&requests(&server).await[0]);
    assert_eq!(q["fields"], "id,name,category,tasks,access_token");
}

#[tokio::test]
async fn a_text_post_and_a_link_post() {
    let server = MockServer::start().await;
    mount(&server, "POST", &feed(), json(200, json!({"id": POST}))).await;
    let facebook = client(&server);
    let made = facebook
        .publish(&token(), PAGE, &FacebookPost::text("Hello"))
        .await
        .expect("post");
    assert_eq!(made.id, POST);
    facebook
        .publish(
            &token(),
            PAGE,
            &FacebookPost::link("https://example.com/a", ""),
        )
        .await
        .expect("link");
    let sent = requests(&server).await;
    let first = form(&sent[0]);
    assert_eq!(first["message"], "Hello");
    assert_eq!(first["access_token"], TOKEN);
    assert!(!first.contains_key("link"));
    let second = form(&sent[1]);
    assert_eq!(second["link"], "https://example.com/a");
    assert!(!second.contains_key("message"));
}

#[tokio::test]
async fn a_photo_post_answers_the_post_and_the_photo() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{PAGE}/photos"),
        json(200, json!({"id":"555","post_id":POST})),
    )
    .await;
    let made = client(&server)
        .publish(
            &token(),
            PAGE,
            &FacebookPost::photo("https://example.com/a.jpg", "cap"),
        )
        .await
        .expect("photo");
    assert_eq!(made.id, POST);
    assert_eq!(made.photo_id.as_deref(), Some("555"));
    let body = form(&requests(&server).await[0]);
    assert_eq!(body["url"], "https://example.com/a.jpg");
    assert_eq!(body["caption"], "cap");
}

#[tokio::test]
async fn several_photos_are_uploaded_unpublished_and_attached_to_one_post() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{PAGE}/photos"),
        json(200, json!({"id":"p1"})),
    )
    .await;
    mount(&server, "POST", &feed(), json(200, json!({"id": POST}))).await;
    let made = client(&server)
        .publish(
            &token(),
            PAGE,
            &FacebookPost::photos(
                &["https://example.com/1.jpg", "https://example.com/2.jpg"],
                "two",
            ),
        )
        .await
        .expect("photos");
    assert_eq!(made.id, POST);
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 3);
    assert_eq!(form(&sent[0])["published"], "false");
    let last = form(&sent[2]);
    assert_eq!(last["message"], "two");
    assert_eq!(last["attached_media[0]"], r#"{"media_fbid":"p1"}"#);
    assert_eq!(last["attached_media[1]"], r#"{"media_fbid":"p1"}"#);
}

#[tokio::test]
async fn a_video_goes_to_the_video_host_by_url() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{PAGE}/videos"),
        json(200, json!({"id":"vid1"})),
    )
    .await;
    let made = client(&server)
        .publish(
            &token(),
            PAGE,
            &FacebookPost::video("https://example.com/v.mp4", "T", "D"),
        )
        .await
        .expect("video");
    assert_eq!(made.id, "vid1");
    let body = form(&requests(&server).await[0]);
    assert_eq!(body["file_url"], "https://example.com/v.mp4");
    assert_eq!(body["title"], "T");
    assert_eq!(body["description"], "D");
}

#[tokio::test]
async fn a_scheduled_post_is_created_unpublished_with_its_time() {
    let server = MockServer::start().await;
    mount(&server, "POST", &feed(), json(200, json!({"id": POST}))).await;
    let at = chrono::Utc::now().timestamp() + 3600;
    client(&server)
        .publish(
            &token(),
            PAGE,
            &FacebookPost::text("later").scheduled_at(at),
        )
        .await
        .expect("scheduled");
    let body = form(&requests(&server).await[0]);
    assert_eq!(body["published"], "false");
    assert_eq!(body["scheduled_publish_time"], at.to_string());
}

#[test]
fn a_post_meta_would_refuse_is_refused_before_any_request() {
    let now = 1_000_000;
    let code = |p: &FacebookPost| check_post(p, now).unwrap_err().code;
    assert_eq!(code(&FacebookPost::text("  ")), "post_empty");
    assert_eq!(
        code(&FacebookPost::link("http://a.b", "x")),
        "link_not_https"
    );
    assert_eq!(
        code(&FacebookPost::photo("http://a/b.jpg", "")),
        "photo_not_https"
    );
    assert_eq!(
        code(&FacebookPost::photos(&["https://a/1.jpg"], "")),
        "photos_count"
    );
    assert_eq!(
        code(&FacebookPost::video("ftp://a/v", "", "")),
        "video_not_https"
    );
    assert_eq!(
        code(&FacebookPost::text("x").scheduled_at(now + 599)),
        "schedule_too_soon"
    );
    assert!(check_post(&FacebookPost::text("x").scheduled_at(now + 600), now).is_ok());
}

#[tokio::test]
async fn a_server_error_while_publishing_is_an_unknown_outcome_and_sent_once() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &feed(),
        json(
            500,
            json!({"error":{"message":"x","type":"OAuthException","code":2}}),
        ),
    )
    .await;
    let error = client(&server)
        .publish(&token(), PAGE, &FacebookPost::text("x"))
        .await
        .expect_err("error");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(requests(&server).await.len(), 1);
    assert!(!error.message.contains(TOKEN));
}

#[tokio::test]
async fn the_error_table_classes() {
    let cases = [
        (401, 190, ErrorClass::AuthExpired),
        (400, 80001, ErrorClass::RateLimited),
        (400, 32, ErrorClass::RateLimited),
        (403, 200, ErrorClass::RuleRefused),
        (400, 368, ErrorClass::RuleRefused),
        (400, 506, ErrorClass::RuleRefused),
        (400, 1_609_005, ErrorClass::RuleRefused),
        (400, 389, ErrorClass::RuleRefused),
    ];
    for (status, code, class) in cases {
        let server = MockServer::start().await;
        mount(
            &server,
            "POST",
            &feed(),
            json(
                status,
                json!({"error":{"message":"x","type":"OAuthException","code":code}}),
            ),
        )
        .await;
        let error = client(&server)
            .publish(&token(), PAGE, &FacebookPost::text("x"))
            .await
            .expect_err("error");
        assert_eq!(error.class, class, "{code}");
        assert_eq!(error.code, format!("meta_{code}"));
    }
}

#[tokio::test]
async fn a_post_is_deleted_and_an_unconfirmed_delete_is_malformed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "DELETE",
        &format!("/v27.0/{POST}"),
        json(200, json!({"success": true})),
    )
    .await;
    client(&server)
        .delete_post(&token(), POST)
        .await
        .expect("deleted");
    let server = MockServer::start().await;
    mount(
        &server,
        "DELETE",
        &format!("/v27.0/{POST}"),
        json(200, json!({"success": false})),
    )
    .await;
    assert_eq!(
        client(&server)
            .delete_post(&token(), POST)
            .await
            .expect_err("malformed")
            .code,
        "delete_not_confirmed"
    );
}

async fn mount_reel(server: &MockServer, status: serde_json::Value) {
    use wiremock::Mock;
    use wiremock::matchers::{body_string_contains, method, path};
    let origin = server.uri();
    Mock::given(method("POST"))
        .and(path(format!("/v27.0/{PAGE}/video_reels")))
        .and(body_string_contains("upload_phase=start"))
        .respond_with(json(
            200,
            json!({"video_id":"reel1","upload_url": format!("{origin}/video-upload/reel1")}),
        ))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v27.0/{PAGE}/video_reels")))
        .and(body_string_contains("upload_phase=finish"))
        .respond_with(json(200, json!({"success": true})))
        .mount(server)
        .await;
    mount(
        server,
        "POST",
        "/video-upload/reel1",
        json(200, json!({"success": true})),
    )
    .await;
    mount(server, "GET", "/v27.0/reel1", json(200, status)).await;
}

#[tokio::test]
async fn a_reel_is_started_pulled_by_url_finished_and_awaited() {
    let server = MockServer::start().await;
    mount_reel(
        &server,
        json!({"status":{"video_status":"ready","publishing_phase":{"publish_status":"published"}}}),
    )
    .await;
    let made = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "desc",
            &quick_wait(),
        )
        .await
        .expect("reel");
    assert_eq!(made.video_id, "reel1");
    assert_eq!(
        seen(&server).await,
        [
            format!("POST /v27.0/{PAGE}/video_reels"),
            "POST /video-upload/reel1".to_string(),
            format!("POST /v27.0/{PAGE}/video_reels"),
            "GET /v27.0/reel1".to_string(),
        ]
    );
    let sent = requests(&server).await;
    let upload = &sent[1];
    assert_eq!(
        upload.headers.get("file_url").unwrap().to_str().unwrap(),
        "https://example.com/r.mp4"
    );
    assert_eq!(
        upload
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("OAuth {TOKEN}")
    );
    let finish = form(&sent[2]);
    assert_eq!(finish["video_state"], "PUBLISHED");
    assert_eq!(finish["video_id"], "reel1");
    assert_eq!(finish["description"], "desc");
}

#[tokio::test]
async fn a_reel_that_exists_but_is_not_ready_is_an_unknown_outcome_with_its_id_and_a_failed_one_is_refused()
 {
    let server = MockServer::start().await;
    mount_reel(
        &server,
        json!({"status":{"video_status":"processing","publishing_phase":{"publish_status":"draft"}}}),
    )
    .await;
    let error = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "",
            &quick_wait(),
        )
        .await
        .expect_err("not ready");
    assert_eq!(error.error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.error.code, "reel_not_ready");
    assert_eq!(error.video_id.as_deref(), Some("reel1"));

    let server = MockServer::start().await;
    mount_reel(&server, json!({"status":{"video_status":"error"}})).await;
    let error = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "",
            &quick_wait(),
        )
        .await
        .expect_err("failed");
    assert_eq!(error.error.class, ErrorClass::RuleRefused);
    assert_eq!(error.error.code, "reel_failed");
}

#[tokio::test]
async fn an_upload_url_on_a_foreign_host_is_refused() {
    use wiremock::Mock;
    use wiremock::matchers::{body_string_contains, method, path};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(format!("/v27.0/{PAGE}/video_reels")))
        .and(body_string_contains("upload_phase=start"))
        .respond_with(json(
            200,
            json!({"video_id":"reel1","upload_url":"https://evil.example.com/steal"}),
        ))
        .mount(&server)
        .await;
    let error = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "",
            &quick_wait(),
        )
        .await
        .expect_err("untrusted");
    assert_eq!(error.error.class, ErrorClass::RuleRefused);
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_poll_that_fails_after_the_finish_is_an_unknown_outcome_not_a_retry() {
    use wiremock::Mock;
    use wiremock::matchers::{body_string_contains, method, path};
    let server = MockServer::start().await;
    let origin = server.uri();
    Mock::given(method("POST"))
        .and(path(format!("/v27.0/{PAGE}/video_reels")))
        .and(body_string_contains("upload_phase=start"))
        .respond_with(json(
            200,
            json!({"video_id":"reel9","upload_url": format!("{origin}/video-upload/reel9")}),
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("/v27.0/{PAGE}/video_reels")))
        .and(body_string_contains("upload_phase=finish"))
        .respond_with(json(200, json!({"success": true})))
        .mount(&server)
        .await;
    mount(
        &server,
        "POST",
        "/video-upload/reel9",
        json(200, json!({"success": true})),
    )
    .await;
    mount(
        &server,
        "GET",
        "/v27.0/reel9",
        json(
            503,
            json!({"error":{"message":"x","type":"OAuthException","code":2}}),
        ),
    )
    .await;
    let error = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "",
            &quick_wait(),
        )
        .await
        .expect_err("poll failed");
    assert_eq!(error.error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.video_id.as_deref(), Some("reel9"));
}

#[tokio::test]
async fn an_upload_step_that_does_not_confirm_stops_before_the_finish() {
    use wiremock::Mock;
    use wiremock::matchers::{body_string_contains, method, path};
    let server = MockServer::start().await;
    let origin = server.uri();
    Mock::given(method("POST"))
        .and(path(format!("/v27.0/{PAGE}/video_reels")))
        .and(body_string_contains("upload_phase=start"))
        .respond_with(json(
            200,
            json!({"video_id":"reel8","upload_url": format!("{origin}/video-upload/reel8")}),
        ))
        .mount(&server)
        .await;
    mount(
        &server,
        "POST",
        "/video-upload/reel8",
        json(200, json!({"success": false})),
    )
    .await;
    let error = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "",
            &quick_wait(),
        )
        .await
        .expect_err("not accepted");
    assert_eq!(error.error.code, "reel_upload_not_confirmed");
    assert_eq!(error.video_id.as_deref(), Some("reel8"));
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn a_failed_phase_ends_the_wait_at_once() {
    let server = MockServer::start().await;
    mount_reel(
        &server,
        json!({"status":{"video_status":"processing",
                         "processing_phase":{"status":"error"},
                         "publishing_phase":{"publish_status":"draft"}}}),
    )
    .await;
    let error = client(&server)
        .publish_reel(
            &token(),
            PAGE,
            "https://example.com/r.mp4",
            "",
            &quick_wait(),
        )
        .await
        .expect_err("failed");
    assert_eq!(error.error.code, "reel_failed");
    // The start, the upload, the finish and one poll: it did not poll to the end.
    assert_eq!(requests(&server).await.len(), 4);
}

#[tokio::test]
async fn an_id_that_could_retarget_the_call_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let facebook = client(&server);
    for bad in ["../v1.0/1", "123?fields=x", "me/accounts", "123#", ""] {
        assert_eq!(
            facebook
                .delete_post(&token(), bad)
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
        assert_eq!(
            facebook
                .publish(&token(), bad, &FacebookPost::text("x"))
                .await
                .expect_err("refused")
                .code,
            "id_invalid",
            "{bad}"
        );
    }
    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn code_one_or_two_while_publishing_is_an_unknown_outcome() {
    for code in [1, 2] {
        let server = MockServer::start().await;
        mount(
            &server,
            "POST",
            &feed(),
            json(
                400,
                json!({"error":{"message":"x","type":"OAuthException","code":code,"is_transient":true}}),
            ),
        )
        .await;
        let error = client(&server)
            .publish(&token(), PAGE, &FacebookPost::text("x"))
            .await
            .expect_err("error");
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{code}");
    }
}
