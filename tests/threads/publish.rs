//! T6 and T7: a post is a container, a wait for it, and a publish that is never repeated.

use relay::error::{ErrorClass, Phase};
use relay::threads::{
    ContainerId, ContainerStatus, PublishWait, ReplyControl, ThreadsMedia, ThreadsPost,
};
use serde_json::json;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::{Turn, scripted_server};
use crate::{
    TOKEN, USER, assert_no_secrets, client, form, json, mount, query, quick_wait, seen, token,
};

const CONTAINERS: &str = "/v1.0/8675309/threads";
const PUBLISH: &str = "/v1.0/8675309/threads_publish";

/// A fake with a text container `c1` that is ready and publishes as `p1`.
async fn ready_server() -> MockServer {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"FINISHED","id":"c1"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"p1"}))).await;
    server
}

#[tokio::test]
async fn t6_a_text_post_is_a_container_a_status_read_and_a_publish_in_that_order() {
    let server = ready_server().await;
    let post = ThreadsPost::text("Hello from Relay");
    let made = client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    assert_eq!(made.post_id.0, "p1");
    assert_eq!(made.container_id.0, "c1");
    assert_eq!(
        seen(&server).await,
        vec![
            format!("POST {CONTAINERS}"),
            "GET /v1.0/c1".to_string(),
            format!("POST {PUBLISH}")
        ]
    );
    let requests = server.received_requests().await.expect("recorded");
    let create = form(&requests[0]);
    assert_eq!(create["media_type"], "TEXT");
    assert_eq!(create["text"], "Hello from Relay");
    assert_eq!(create["access_token"], TOKEN);
    assert!(!create.contains_key("image_url"));
    let status = query(&requests[1]);
    assert_eq!(status["fields"], "status,error_message");
    let publish = form(&requests[2]);
    assert_eq!(publish["creation_id"], "c1");
    assert_eq!(publish["access_token"], TOKEN);
    // The token travels in the form or the query, never in a path.
    for request in &requests {
        assert!(!request.url.path().contains(TOKEN));
    }
}

#[tokio::test]
async fn t7_a_container_still_in_progress_is_asked_again() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    Mock::given(method("GET"))
        .and(path("/v1.0/c1"))
        .respond_with(json(200, json!({"status":"IN_PROGRESS","id":"c1"})))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"FINISHED","id":"c1"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"p1"}))).await;
    let made = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect("published");
    assert_eq!(made.post_id.0, "p1");
    let reads = seen(&server)
        .await
        .iter()
        .filter(|line| line.starts_with("GET"))
        .count();
    assert_eq!(reads, 3);
}

#[tokio::test]
async fn t7_a_container_that_never_finishes_is_retryable_and_nothing_is_published() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"IN_PROGRESS","id":"c1"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"p1"}))).await;
    let wait = PublishWait {
        max_polls: 3,
        ..quick_wait()
    };
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &wait)
        .await
        .expect_err("not ready");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert_eq!(failure.error.code, "container_not_ready");
    assert!(failure.error.nothing_created());
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
    let lines = seen(&server).await;
    assert_eq!(lines.iter().filter(|l| l.starts_with("GET")).count(), 3);
    assert!(!lines.iter().any(|l| l.contains("threads_publish")));
}

#[tokio::test]
async fn t7_every_documented_container_error_is_a_refusal_named_by_its_message() {
    for word in [
        "FAILED_DOWNLOADING_VIDEO",
        "FAILED_PROCESSING_AUDIO",
        "FAILED_PROCESSING_VIDEO",
        "INVALID_ASPEC_RATIO",
        "INVALID_BIT_RATE",
        "INVALID_DURATION",
        "INVALID_FRAME_RATE",
        "INVALID_AUDIO_CHANNELS",
        "INVALID_AUDIO_CHANNEL_LAYOUT",
        "UNKNOWN",
    ] {
        let server = MockServer::start().await;
        mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
        mount(
            &server,
            "GET",
            "/v1.0/c1",
            json(
                200,
                json!({"status":"ERROR","id":"c1","error_message":word}),
            ),
        )
        .await;
        let failure = client(&server)
            .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, ErrorClass::RuleRefused, "{word}");
        assert_eq!(failure.error.code, word.to_ascii_lowercase(), "{word}");
        assert!(failure.error.nothing_created());
        assert!(
            !seen(&server)
                .await
                .iter()
                .any(|l| l.contains("threads_publish"))
        );
    }
}

#[tokio::test]
async fn t7_an_error_without_a_message_has_a_code_of_its_own() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"ERROR","id":"c1"})),
    )
    .await;
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("refused");
    assert_eq!(failure.error.code, "container_error");
}

#[tokio::test]
async fn t7_an_expired_or_already_published_container_is_a_refusal() {
    for (word, code) in [
        ("EXPIRED", "container_expired"),
        ("PUBLISHED", "container_already_published"),
    ] {
        let server = MockServer::start().await;
        mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
        mount(
            &server,
            "GET",
            "/v1.0/c1",
            json(200, json!({"status":word,"id":"c1"})),
        )
        .await;
        let failure = client(&server)
            .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, ErrorClass::RuleRefused);
        assert_eq!(failure.error.code, code);
    }
}

#[tokio::test]
async fn t7_the_status_of_a_container_is_read_in_every_state() {
    for (word, expected) in [
        ("IN_PROGRESS", ContainerStatus::InProgress),
        ("FINISHED", ContainerStatus::Finished),
        ("PUBLISHED", ContainerStatus::Published),
        ("EXPIRED", ContainerStatus::Expired),
        (
            "SOMETHING_NEW",
            ContainerStatus::Unknown {
                word: "SOMETHING_NEW".to_string(),
            },
        ),
    ] {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            "/v1.0/c9",
            json(200, json!({"status":word,"id":"c9"})),
        )
        .await;
        let status = client(&server)
            .container_status(&token(), &ContainerId("c9".to_string()))
            .await
            .expect("status");
        assert_eq!(status, expected);
    }
}

#[tokio::test]
async fn t7_an_answer_without_a_status_is_malformed() {
    let server = MockServer::start().await;
    mount(&server, "GET", "/v1.0/c9", json(200, json!({"id":"c9"}))).await;
    let error = client(&server)
        .container_status(&token(), &ContainerId("c9".to_string()))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "status_missing");
}

#[tokio::test]
async fn t6_an_image_post_carries_its_address_and_alt_text() {
    let server = ready_server().await;
    let post = ThreadsPost {
        text: "look".to_string(),
        media: vec![ThreadsMedia::Image {
            url: "https://cdn.example/a.jpg".to_string(),
            alt_text: Some("a red door".to_string()),
        }],
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    let create = form(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(create["media_type"], "IMAGE");
    assert_eq!(create["image_url"], "https://cdn.example/a.jpg");
    assert_eq!(create["alt_text"], "a red door");
    assert!(!create.contains_key("is_carousel_item"));
}

#[tokio::test]
async fn t6_a_video_post_carries_its_address() {
    let server = ready_server().await;
    let post = ThreadsPost {
        media: vec![ThreadsMedia::Video {
            url: "https://cdn.example/v.mp4".to_string(),
        }],
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    let create = form(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(create["media_type"], "VIDEO");
    assert_eq!(create["video_url"], "https://cdn.example/v.mp4");
    assert!(!create.contains_key("text"));
}

#[tokio::test]
async fn t6_a_carousel_is_an_item_container_each_and_a_parent_with_the_text() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .and(body_string_contains("img-one"))
        .respond_with(json(200, json!({"id":"child-1"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .and(body_string_contains("img-two"))
        .respond_with(json(200, json!({"id":"child-2"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .and(body_string_contains("CAROUSEL"))
        .respond_with(json(200, json!({"id":"parent"})))
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/v1.0/parent",
        json(200, json!({"status":"FINISHED","id":"parent"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"p1"}))).await;
    let post = ThreadsPost {
        text: "two pictures".to_string(),
        media: vec![
            ThreadsMedia::Image {
                url: "https://cdn.example/img-one.jpg".to_string(),
                alt_text: None,
            },
            ThreadsMedia::Image {
                url: "https://cdn.example/img-two.jpg".to_string(),
                alt_text: None,
            },
        ],
        ..ThreadsPost::default()
    };
    let made = client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    assert_eq!(made.container_id.0, "parent");
    let requests = server.received_requests().await.expect("recorded");
    let creations: Vec<_> = requests
        .iter()
        .filter(|r| r.url.path() == CONTAINERS)
        .map(form)
        .collect();
    assert_eq!(creations.len(), 3);
    for child in &creations[..2] {
        assert_eq!(child["is_carousel_item"], "true");
        assert_eq!(child["media_type"], "IMAGE");
        assert!(
            !child.contains_key("text"),
            "the text belongs to the parent"
        );
    }
    assert_eq!(creations[2]["media_type"], "CAROUSEL");
    assert_eq!(creations[2]["children"], "child-1,child-2");
    assert_eq!(creations[2]["text"], "two pictures");
    assert_eq!(
        form(requests.last().expect("the publish"))["creation_id"],
        "parent"
    );
}

#[tokio::test]
async fn t6_the_optional_fields_are_sent_as_documented() {
    let server = ready_server().await;
    let post = ThreadsPost {
        text: "reply".to_string(),
        reply_to_id: Some("999".to_string()),
        reply_control: Some(ReplyControl::MentionedOnly),
        topic_tag: Some("relay".to_string()),
        link_attachment: Some("https://example.com/page".to_string()),
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    let create = form(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(create["reply_to_id"], "999");
    assert_eq!(create["reply_control"], "mentioned_only");
    assert_eq!(create["topic_tag"], "relay");
    assert_eq!(create["link_attachment"], "https://example.com/page");
    for (control, word) in [
        (ReplyControl::Everyone, "everyone"),
        (ReplyControl::AccountsYouFollow, "accounts_you_follow"),
        (ReplyControl::MentionedOnly, "mentioned_only"),
        (
            ReplyControl::ParentPostAuthorOnly,
            "parent_post_author_only",
        ),
        (ReplyControl::FollowersOnly, "followers_only"),
    ] {
        assert_eq!(control.as_str(), word);
    }
}

#[tokio::test]
async fn a_post_threads_would_refuse_is_refused_before_any_request() {
    let long = "x".repeat(501);
    let links = (1..=6)
        .map(|n| format!("https://example.com/{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let twenty_one = (0..21)
        .map(|n| ThreadsMedia::Image {
            url: format!("https://cdn.example/{n}.jpg"),
            alt_text: None,
        })
        .collect::<Vec<_>>();
    let cases: Vec<(ThreadsPost, &str)> = vec![
        (ThreadsPost::text("   "), "empty"),
        (ThreadsPost::text(&long), "text_too_long"),
        (ThreadsPost::text(&links), "link_limit_exceeded"),
        (
            ThreadsPost {
                text: "x".into(),
                media: twenty_one,
                ..ThreadsPost::default()
            },
            "too_many_media",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                topic_tag: Some("a.b".into()),
                ..ThreadsPost::default()
            },
            "topic_tag_invalid",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                topic_tag: Some(String::new()),
                ..ThreadsPost::default()
            },
            "topic_tag_invalid",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                media: vec![ThreadsMedia::Video {
                    url: "https://cdn.example/v.mp4".into(),
                }],
                link_attachment: Some("https://example.com".into()),
                ..ThreadsPost::default()
            },
            "link_attachment_needs_text_post",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                media: vec![ThreadsMedia::Video {
                    url: "ftp://cdn.example/v.mp4".into(),
                }],
                ..ThreadsPost::default()
            },
            "media_url_invalid",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                media: vec![ThreadsMedia::Image {
                    url: "https://cdn.example/a.jpg".into(),
                    alt_text: Some("a".repeat(1001)),
                }],
                ..ThreadsPost::default()
            },
            "alt_text_too_long",
        ),
    ];
    for (post, code) in cases {
        let server = MockServer::start().await;
        let failure = client(&server)
            .publish(&token(), USER, &post, &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, ErrorClass::RuleRefused, "{code}");
        assert_eq!(failure.error.code, code);
        assert!(failure.error.nothing_created());
        assert_eq!(failure.container_id, None);
        assert!(
            server
                .received_requests()
                .await
                .expect("recorded")
                .is_empty(),
            "{code}: a request was made"
        );
    }
}

#[tokio::test]
async fn five_links_and_a_text_of_five_hundred_characters_are_accepted() {
    let server = ready_server().await;
    let links = (1..=5)
        .map(|n| format!("https://example.com/{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    for text in [links, "é".repeat(500)] {
        client(&server)
            .publish(&token(), USER, &ThreadsPost::text(&text), &quick_wait())
            .await
            .expect("accepted");
    }
}

#[tokio::test]
async fn the_same_link_twice_counts_once() {
    let server = ready_server().await;
    let text = std::iter::repeat_n("https://example.com/a", 8)
        .collect::<Vec<_>>()
        .join(" ");
    client(&server)
        .publish(&token(), USER, &ThreadsPost::text(&text), &quick_wait())
        .await
        .expect("one distinct link");
}

#[tokio::test]
async fn the_link_limit_answer_of_the_platform_is_a_refusal_before_any_publish() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CONTAINERS,
        json(
            400,
            json!({"error":{"message":"too many links","code":"THREADS_API__LINK_LIMIT_EXCEEDED"}}),
        ),
    )
    .await;
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("refused");
    assert_eq!(failure.error.class, ErrorClass::RuleRefused);
    assert_eq!(failure.error.code, "threads_api_link_limit_exceeded");
    assert_eq!(failure.container_id, None);
}

#[tokio::test]
async fn a_server_error_on_the_publish_leaves_the_outcome_unknown_and_is_sent_once() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"FINISHED","id":"c1"})),
    )
    .await;
    Mock::given(method("POST"))
        .and(path(PUBLISH))
        .respond_with(json(
            500,
            json!({"error":{"message":"unknown","type":"OAuthException","code":1}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("unknown");
    assert_eq!(failure.error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(failure.error.phase, Phase::Commit);
    assert!(!failure.error.nothing_created());
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
}

#[tokio::test]
async fn a_lost_answer_to_the_publish_leaves_the_outcome_unknown_with_the_container() {
    let (addr, log) = scripted_server(vec![
        Turn::Reply {
            status: 200,
            body: r#"{"id":"c1"}"#.to_string(),
        },
        Turn::Reply {
            status: 200,
            body: r#"{"status":"FINISHED","id":"c1"}"#.to_string(),
        },
        Turn::DropAfterRequest,
    ]);
    let threads = relay::threads::Threads::new(
        crate::support::fast_http(),
        relay::threads::ThreadsEndpoints::at(&format!("http://{addr}")),
        std::sync::Arc::new(relay::clock::SystemClock),
    );
    let failure = threads
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("lost");
    assert_eq!(failure.error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
    let lines = log.lock().expect("log").clone();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("threads_publish"))
            .count(),
        1,
        "{lines:?}"
    );
}

#[tokio::test]
async fn the_classes_of_a_refused_publish_follow_meta_s_codes() {
    for (status, body, class) in [
        (
            400,
            json!({"error":{"message":"expired","type":"OAuthException","code":190}}),
            ErrorClass::AuthExpired,
        ),
        (
            400,
            json!({"error":{"message":"limit","type":"OAuthException","code":4}}),
            ErrorClass::RateLimited,
        ),
        (
            403,
            json!({"error":{"message":"permission","type":"OAuthException","code":200}}),
            ErrorClass::RuleRefused,
        ),
        (
            400,
            json!({"error":{"message":"bad param","type":"OAuthException","code":100}}),
            ErrorClass::RuleRefused,
        ),
    ] {
        let server = MockServer::start().await;
        mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
        mount(
            &server,
            "GET",
            "/v1.0/c1",
            json(200, json!({"status":"FINISHED","id":"c1"})),
        )
        .await;
        mount(
            &server,
            "POST",
            PUBLISH,
            ResponseTemplate::new(status).set_body_json(body),
        )
        .await;
        let failure = client(&server)
            .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, class);
        assert!(failure.error.nothing_created());
    }
}

#[tokio::test]
async fn an_error_that_echoes_the_token_does_not_carry_it() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CONTAINERS,
        json(
            400,
            json!({"error":{"message":format!("Invalid OAuth access token {TOKEN} access_token={TOKEN}"),
                            "type":"OAuthException","code":190}}),
        ),
    )
    .await;
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("expired");
    assert_no_secrets(&failure.error.to_string());
    assert_no_secrets(&format!("{failure:?}"));
}

#[tokio::test]
async fn a_post_answer_without_an_id_is_malformed_and_unknown_after_the_publish() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"FINISHED","id":"c1"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({}))).await;
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("malformed");
    assert_eq!(failure.error.code, "post_id_missing");
    assert_eq!(failure.error.class, ErrorClass::OutcomeUnknown);
}

#[tokio::test]
async fn a_container_call_that_fails_with_a_server_error_is_repeated_and_creates_no_post() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .respond_with(json(
            503,
            json!({"error":{"message":"down","type":"OAuthException","code":2}}),
        ))
        .mount(&server)
        .await;
    let failure = client(&server)
        .publish(&token(), USER, &ThreadsPost::text("hi"), &quick_wait())
        .await
        .expect_err("unavailable");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert!(failure.error.nothing_created());
    let tries = seen(&server).await.len();
    assert_eq!(
        tries, 3,
        "the container step is repeated like any upload step"
    );
}

#[tokio::test]
async fn delete_confirms_with_success_true_and_is_sent_once() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/v1.0/p1"))
        .respond_with(json(200, json!({"success":true,"deleted_id":"p1"})))
        .expect(1)
        .mount(&server)
        .await;
    client(&server)
        .delete_post(&token(), "p1")
        .await
        .expect("deleted");
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["access_token"], TOKEN);
}

#[tokio::test]
async fn delete_without_success_is_not_confirmed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "DELETE",
        "/v1.0/p1",
        json(200, json!({"success":false})),
    )
    .await;
    let error = client(&server)
        .delete_post(&token(), "p1")
        .await
        .expect_err("not confirmed");
    assert_eq!(error.code, "delete_not_confirmed");
}

#[tokio::test]
async fn delete_that_fails_with_a_server_error_is_unknown_and_not_repeated() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/v1.0/p1"))
        .respond_with(json(
            500,
            json!({"error":{"message":"x","type":"OAuthException","code":1}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let error = client(&server)
        .delete_post(&token(), "p1")
        .await
        .expect_err("unknown");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
}

/// Seen live on 2026-11-20: `threads_publish` called a second time with the same container
/// answered `Ok` with the same post id. After an unknown outcome the caller publishes the
/// container again and gets the id.
#[tokio::test]
async fn publishing_the_same_container_again_answers_the_same_post_id() {
    let server = MockServer::start().await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"p1"}))).await;
    let threads = client(&server);
    let container = ContainerId("c1".to_string());
    let first = threads
        .publish_container(&token(), USER, &container)
        .await
        .expect("first");
    let second = threads
        .publish_container(&token(), USER, &container)
        .await
        .expect("second");
    assert_eq!(first, second);
}
