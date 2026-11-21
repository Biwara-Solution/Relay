//! I6 and I7: a post is a container, a wait for it, and a publish that is never repeated.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use relay::error::{ErrorClass, Phase};
use relay::instagram::errors::needs_new_container;
use relay::instagram::{
    CarouselItem, ContainerId, ContainerRecord, ContainerSink, ContainerStatus, InstagramKind,
    InstagramPost, PublishWait, SinkError, StoryMedia,
};
use serde_json::json;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::{
    TOKEN, USER, assert_no_secrets, client, form, json, mount, query, quick_wait, seen, token,
};

const CONTAINERS: &str = "/v27.0/17841400000000000/media";
const PUBLISH: &str = "/v27.0/17841400000000000/media_publish";
const JPG: &str = "https://cdn.example/a.jpg";

fn image(caption: &str) -> InstagramPost {
    InstagramPost::image(JPG, caption)
}

async fn ready_server() -> MockServer {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v27.0/c1",
        json(200, json!({"status_code":"FINISHED","id":"c1"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"m1"}))).await;
    server
}

async fn first_form(server: &MockServer) -> std::collections::BTreeMap<String, String> {
    form(&server.received_requests().await.expect("recorded")[0])
}

#[tokio::test]
async fn i6_an_image_post_is_a_container_a_status_read_and_a_publish_in_that_order() {
    let server = ready_server().await;
    let mut post = image("Hello #relay");
    post.kind = InstagramKind::Image {
        url: JPG.into(),
        alt_text: Some("a red door".into()),
    };
    post.location_id = Some("1234".into());
    post.collaborators = vec!["friend".into()];
    let made = client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    assert_eq!(made.media_id.0, "m1");
    assert_eq!(made.container_id.0, "c1");
    assert_eq!(
        seen(&server).await,
        vec![
            format!("POST {CONTAINERS}"),
            "GET /v27.0/c1".to_string(),
            format!("POST {PUBLISH}")
        ]
    );
    let requests = server.received_requests().await.expect("recorded");
    let create = form(&requests[0]);
    assert_eq!(create["image_url"], JPG);
    assert_eq!(create["caption"], "Hello #relay");
    assert_eq!(create["alt_text"], "a red door");
    assert_eq!(create["location_id"], "1234");
    assert_eq!(create["collaborators"], r#"["friend"]"#);
    assert_eq!(create["access_token"], TOKEN);
    assert!(!create.contains_key("media_type"));
    assert_eq!(query(&requests[1])["fields"], "status_code,status");
    assert_eq!(form(&requests[2])["creation_id"], "c1");
    for request in &requests {
        assert!(!request.url.path().contains(TOKEN));
    }
}

#[tokio::test]
async fn i6_a_reel_carries_its_options() {
    let server = ready_server().await;
    let post = InstagramPost {
        kind: InstagramKind::Reel {
            video_url: "https://cdn.example/r.mp4".into(),
            cover_url: Some("https://cdn.example/cover.jpg".into()),
            thumb_offset_ms: Some(1500),
            share_to_feed: false,
            audio_name: Some("My sound".into()),
        },
        caption: "reel".into(),
        collaborators: Vec::new(),
        location_id: None,
    };
    client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    let create = first_form(&server).await;
    assert_eq!(create["media_type"], "REELS");
    assert_eq!(create["video_url"], "https://cdn.example/r.mp4");
    assert_eq!(create["share_to_feed"], "false");
    assert_eq!(create["cover_url"], "https://cdn.example/cover.jpg");
    assert_eq!(create["thumb_offset"], "1500");
    assert_eq!(create["audio_name"], "My sound");
}

#[tokio::test]
async fn i6_a_story_has_no_caption_and_names_its_media_type() {
    let server = ready_server().await;
    let story = InstagramPost::story(StoryMedia::Image {
        url: "https://cdn.example/s.jpg".into(),
    });
    client(&server)
        .publish(&token(), USER, &story, &quick_wait())
        .await
        .expect("published");
    let create = first_form(&server).await;
    assert_eq!(create["media_type"], "STORIES");
    assert_eq!(create["image_url"], "https://cdn.example/s.jpg");
    assert!(!create.contains_key("caption"));

    let server = ready_server().await;
    let video = InstagramPost::story(StoryMedia::Video {
        url: "https://cdn.example/s.mp4".into(),
    });
    client(&server)
        .publish(&token(), USER, &video, &quick_wait())
        .await
        .expect("published");
    assert_eq!(
        first_form(&server).await["video_url"],
        "https://cdn.example/s.mp4"
    );
}

#[tokio::test]
async fn i6_a_carousel_is_a_container_per_item_and_a_parent_with_the_caption() {
    let server = MockServer::start().await;
    for (needle, id) in [("img-one", "child1"), ("vid-two", "child2")] {
        Mock::given(method("POST"))
            .and(path(CONTAINERS))
            .and(body_string_contains(needle))
            .respond_with(json(200, json!({ "id": id })))
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .and(body_string_contains("CAROUSEL"))
        .respond_with(json(200, json!({"id":"parent"})))
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/v27.0/child2",
        json(200, json!({"status_code":"FINISHED"})),
    )
    .await;
    mount(
        &server,
        "GET",
        "/v27.0/parent",
        json(200, json!({"status_code":"FINISHED"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"m1"}))).await;
    let post = InstagramPost::carousel(
        vec![
            CarouselItem::Image {
                url: "https://cdn.example/img-one.jpg".into(),
                alt_text: None,
            },
            CarouselItem::Video {
                url: "https://cdn.example/vid-two.mp4".into(),
            },
        ],
        "two things",
    );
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
    assert_eq!(creations[0]["is_carousel_item"], "true");
    assert!(
        !creations[0].contains_key("media_type"),
        "an image item has no media_type"
    );
    assert_eq!(creations[1]["is_carousel_item"], "true");
    assert_eq!(creations[1]["media_type"], "VIDEO");
    assert!(!creations[0].contains_key("caption") && !creations[1].contains_key("caption"));
    assert_eq!(creations[2]["media_type"], "CAROUSEL");
    assert_eq!(creations[2]["children"], "child1,child2");
    assert_eq!(creations[2]["caption"], "two things");
    // The video item is awaited before the parent is made over it.
    let order: Vec<String> = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    let child_status = order
        .iter()
        .position(|r| r == "GET /v27.0/child2")
        .expect("child polled");
    let parent_made = order
        .iter()
        .rposition(|r| r == &format!("POST {CONTAINERS}"))
        .expect("parent made");
    assert!(child_status < parent_made, "{order:?}");
}

#[tokio::test]
async fn i7_the_status_of_a_container_is_read_in_every_state() {
    for (body, expected) in [
        (
            json!({"status_code":"IN_PROGRESS"}),
            ContainerStatus::InProgress,
        ),
        (json!({"status_code":"FINISHED"}), ContainerStatus::Finished),
        (
            json!({"status_code":"PUBLISHED"}),
            ContainerStatus::Published,
        ),
        (json!({"status_code":"EXPIRED"}), ContainerStatus::Expired),
        (
            json!({"status_code":"ERROR","status":"Error: Media upload has failed (2207026)"}),
            ContainerStatus::Error {
                code: "meta_2207026".to_string(),
            },
        ),
        (
            json!({"status_code":"ERROR"}),
            ContainerStatus::Error {
                code: "container_error".to_string(),
            },
        ),
        (
            json!({"status_code":"NEW_WORD"}),
            ContainerStatus::Unknown {
                word: "NEW_WORD".to_string(),
            },
        ),
    ] {
        let server = MockServer::start().await;
        mount(&server, "GET", "/v27.0/c9", json(200, body)).await;
        let status = client(&server)
            .container_status(&token(), &ContainerId("c9".to_string()))
            .await
            .expect("status");
        assert_eq!(status, expected);
    }
}

#[tokio::test]
async fn i7_an_answer_without_a_status_code_is_malformed() {
    let server = MockServer::start().await;
    mount(&server, "GET", "/v27.0/c9", json(200, json!({"id":"c9"}))).await;
    let error = client(&server)
        .container_status(&token(), &ContainerId("c9".to_string()))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "status_missing");
}

#[tokio::test]
async fn i7_a_container_still_in_progress_is_asked_again() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    Mock::given(method("GET"))
        .and(path("/v27.0/c1"))
        .respond_with(json(200, json!({"status_code":"IN_PROGRESS"})))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/v27.0/c1",
        json(200, json!({"status_code":"FINISHED"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"m1"}))).await;
    client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect("published");
    let reads = seen(&server)
        .await
        .iter()
        .filter(|l| l.starts_with("GET"))
        .count();
    assert_eq!(reads, 3);
}

#[tokio::test]
async fn i7_a_container_that_never_finishes_is_retryable_and_nothing_is_published() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v27.0/c1",
        json(200, json!({"status_code":"IN_PROGRESS"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"m1"}))).await;
    let wait = PublishWait {
        max_polls: 3,
        ..quick_wait()
    };
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &wait)
        .await
        .expect_err("not ready");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert_eq!(failure.error.code, "container_not_ready");
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
    let lines = seen(&server).await;
    assert_eq!(lines.iter().filter(|l| l.starts_with("GET")).count(), 3);
    assert!(!lines.iter().any(|l| l.contains("media_publish")));
}

#[tokio::test]
async fn i7_an_errored_expired_or_already_published_container_is_a_refusal() {
    for (body, code) in [
        (
            json!({"status_code":"ERROR","status":"2207026"}),
            "meta_2207026",
        ),
        (json!({"status_code":"EXPIRED"}), "container_expired"),
        (
            json!({"status_code":"PUBLISHED"}),
            "container_already_published",
        ),
    ] {
        let server = MockServer::start().await;
        mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
        mount(&server, "GET", "/v27.0/c1", json(200, body)).await;
        let failure = client(&server)
            .publish(&token(), USER, &image(""), &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, ErrorClass::RuleRefused);
        assert_eq!(failure.error.code, code);
        assert!(
            !seen(&server)
                .await
                .iter()
                .any(|l| l.contains("media_publish"))
        );
    }
}

fn carousel(n: usize) -> InstagramPost {
    InstagramPost::carousel(
        (0..n)
            .map(|i| CarouselItem::Image {
                url: format!("https://cdn.example/{i}.jpg"),
                alt_text: None,
            })
            .collect(),
        "",
    )
}

#[tokio::test]
async fn a_post_instagram_would_refuse_is_refused_before_any_request() {
    let hashtags = (0..31)
        .map(|i| format!("#t{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mentions = (0..21)
        .map(|i| format!("@u{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut with_collaborators = image("x");
    with_collaborators.collaborators = (0..4).map(|i| format!("c{i}")).collect();
    let story = || {
        InstagramPost::story(StoryMedia::Image {
            url: "https://cdn.example/s.jpg".into(),
        })
    };
    let mut story_caption = story();
    story_caption.caption = "no".into();
    let mut story_collab = story();
    story_collab.collaborators = vec!["a".into()];
    let mut long_alt = image("x");
    long_alt.kind = InstagramKind::Image {
        url: JPG.into(),
        alt_text: Some("a".repeat(1001)),
    };
    let cases: Vec<(InstagramPost, &str)> = vec![
        (image(&"x".repeat(2201)), "caption_too_long"),
        (image(&hashtags), "too_many_hashtags"),
        (image(&mentions), "too_many_mentions"),
        (with_collaborators, "collaborators_invalid"),
        (story_caption, "story_has_no_caption"),
        (story_collab, "story_has_no_collaborators"),
        (carousel(1), "carousel_size"),
        (carousel(11), "carousel_size"),
        (
            InstagramPost::image("ftp://cdn.example/a.jpg", ""),
            "media_url_invalid",
        ),
        (long_alt, "alt_text_too_long"),
    ];
    for (post, code) in cases {
        let server = MockServer::start().await;
        let failure = client(&server)
            .publish(&token(), USER, &post, &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, ErrorClass::RuleRefused, "{code}");
        assert_eq!(failure.error.code, code);
        assert_eq!(failure.container_id, None);
        assert!(
            server
                .received_requests()
                .await
                .expect("recorded")
                .is_empty(),
            "{code}"
        );
    }
}

#[tokio::test]
async fn a_caption_at_the_limits_is_accepted() {
    let server = ready_server().await;
    let hashtags = (0..30)
        .map(|i| format!("#t{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    client(&server)
        .publish(&token(), USER, &image(&hashtags), &quick_wait())
        .await
        .expect("30 hashtags");
    client(&server)
        .publish(&token(), USER, &image(&"é".repeat(2200)), &quick_wait())
        .await
        .expect("2200 characters");
}

async fn failing_container(status: u16, code: i64, sub: i64) -> MockServer {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CONTAINERS,
        ResponseTemplate::new(status).set_body_json(json!({"error":{
            "message":"m","type":"OAuthException","code":code,"error_subcode":sub}})),
    )
    .await;
    server
}

#[tokio::test]
async fn a_retry_subcode_makes_the_container_error_retryable() {
    for sub in [2_207_003, 2_207_001, 2_207_032, 2_207_008, 2_207_027] {
        let server = failing_container(400, -2, sub).await;
        let failure = client(&server)
            .publish(&token(), USER, &image(""), &quick_wait())
            .await
            .expect_err("retryable");
        assert_eq!(failure.error.class, ErrorClass::Retryable, "{sub}");
        assert!(failure.error.nothing_created());
        assert!(!needs_new_container(&failure.error));
    }
}

#[tokio::test]
async fn an_expired_media_subcode_says_to_make_a_new_container() {
    let server = failing_container(400, -2, 2_207_020).await;
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect_err("retryable");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert!(needs_new_container(&failure.error));
}

#[tokio::test]
async fn the_daily_limit_and_the_refusal_subcodes_are_not_retryable() {
    let server = failing_container(400, 9, 2_207_042).await;
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect_err("limited");
    assert_eq!(failure.error.class, ErrorClass::RateLimited);
    for sub in [
        2_207_050, 2_207_051, 2_207_004, 2_207_009, 2_207_010, 2_207_026, 2_207_052,
    ] {
        let server = failing_container(400, 100, sub).await;
        let failure = client(&server)
            .publish(&token(), USER, &image(""), &quick_wait())
            .await
            .expect_err("refused");
        assert_eq!(failure.error.class, ErrorClass::RuleRefused, "{sub}");
    }
}

#[tokio::test]
async fn a_server_error_on_the_publish_leaves_the_outcome_unknown_and_is_sent_once() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v27.0/c1",
        json(200, json!({"status_code":"FINISHED"})),
    )
    .await;
    Mock::given(method("POST"))
        .and(path(PUBLISH))
        .respond_with(json(
            500,
            json!({"error":{"message":"x","type":"OAuthException","code":-1,"error_subcode":2207001}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect_err("unknown");
    assert_eq!(failure.error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(failure.error.phase, Phase::Commit);
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
}

#[tokio::test]
async fn a_publish_error_with_a_retry_subcode_is_not_made_retryable_in_the_commit_phase() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v27.0/c1",
        json(200, json!({"status_code":"FINISHED"})),
    )
    .await;
    mount(
        &server,
        "POST",
        PUBLISH,
        json(
            400,
            json!({"error":{"message":"x","type":"OAuthException","code":-2,"error_subcode":2207003}}),
        ),
    )
    .await;
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect_err("refused");
    assert_ne!(failure.error.class, ErrorClass::Retryable);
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
            json!({"error":{"message":format!("bad token {TOKEN} access_token={TOKEN}"),
                            "type":"OAuthException","code":190}}),
        ),
    )
    .await;
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect_err("expired");
    assert_eq!(failure.error.class, ErrorClass::AuthExpired);
    assert_no_secrets(&failure.error.to_string());
    assert_no_secrets(&format!("{failure:?}"));
}

struct RecordingSink {
    server: Arc<MockServer>,
    records: Mutex<Vec<(ContainerRecord, usize)>>,
    fail: bool,
}

#[async_trait]
impl ContainerSink for RecordingSink {
    async fn container_made(&self, record: &ContainerRecord) -> Result<(), SinkError> {
        let received = self
            .server
            .received_requests()
            .await
            .expect("recorded")
            .len();
        self.records
            .lock()
            .expect("lock")
            .push((record.clone(), received));
        if self.fail {
            Err(SinkError::new("db_down"))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn the_sink_has_the_container_before_the_wait_and_the_publish() {
    let server = Arc::new(ready_server().await);
    let sink = RecordingSink {
        server: server.clone(),
        records: Mutex::new(Vec::new()),
        fail: false,
    };
    let made = client(&server)
        .publish_saved(&token(), USER, &image(""), &quick_wait(), &sink)
        .await
        .expect("published");
    assert_eq!(made.media_id.0, "m1");
    let records = sink.records.lock().expect("lock").clone();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0.container_id.0, "c1");
    assert_eq!(records[0].1, 1, "only the container creation had been made");
}

#[tokio::test]
async fn a_sink_that_fails_stops_the_publish_with_the_container_in_hand() {
    let server = Arc::new(ready_server().await);
    let sink = RecordingSink {
        server: server.clone(),
        records: Mutex::new(Vec::new()),
        fail: true,
    };
    let failure = client(&server)
        .publish_saved(&token(), USER, &image(""), &quick_wait(), &sink)
        .await
        .expect_err("not saved");
    assert_eq!(failure.error.code, "container_not_saved");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
    assert_eq!(seen(&server).await, vec![format!("POST {CONTAINERS}")]);
}

#[tokio::test]
async fn a_post_answer_without_an_id_is_malformed_and_unknown_after_the_publish() {
    let server = MockServer::start().await;
    mount(&server, "POST", CONTAINERS, json(200, json!({"id":"c1"}))).await;
    mount(
        &server,
        "GET",
        "/v27.0/c1",
        json(200, json!({"status_code":"FINISHED"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({}))).await;
    let failure = client(&server)
        .publish(&token(), USER, &image(""), &quick_wait())
        .await
        .expect_err("malformed");
    assert_eq!(failure.error.code, "media_id_missing");
    assert_eq!(failure.error.class, ErrorClass::OutcomeUnknown);
}
