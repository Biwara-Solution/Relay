//! The options added after the first live round: polls, text attachments, GIFs, flags, reposts, the
//! save hook and thread chains.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use relay::error::{ErrorClass, Phase};
use relay::threads::{
    ContainerId, ContainerRecord, ContainerSink, SinkError, ThreadsMedia, ThreadsPost,
};
use serde_json::json;
use wiremock::matchers::{body_string_contains, method, path, path_regex};
use wiremock::{Mock, MockServer};

use crate::{TOKEN, USER, client, form, json, mount, quick_wait, seen, token};

const CONTAINERS: &str = "/v1.0/8675309/threads";
const PUBLISH: &str = "/v1.0/8675309/threads_publish";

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

async fn first_container_form(server: &MockServer) -> std::collections::BTreeMap<String, String> {
    form(&server.received_requests().await.expect("recorded")[0])
}

#[tokio::test]
async fn a_poll_is_sent_as_json_on_a_text_container() {
    let server = ready_server().await;
    let post = ThreadsPost {
        text: "Which one?".into(),
        poll: Some(vec!["Red".into(), "Blue".into(), "Green".into()]),
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    let create = first_container_form(&server).await;
    assert_eq!(create["media_type"], "TEXT");
    let poll: serde_json::Value = serde_json::from_str(&create["poll_attachment"]).expect("json");
    assert_eq!(
        poll,
        json!({"option_a":"Red","option_b":"Blue","option_c":"Green"})
    );
}

#[tokio::test]
async fn a_text_attachment_and_a_gif_are_sent_as_json() {
    let server = ready_server().await;
    let attachment = ThreadsPost {
        text: "Read more".into(),
        text_attachment: Some("A long text".into()),
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &attachment, &quick_wait())
        .await
        .expect("published");
    let create = first_container_form(&server).await;
    let value: serde_json::Value = serde_json::from_str(&create["text_attachment"]).expect("json");
    assert_eq!(value, json!({"plaintext":"A long text"}));

    let server = ready_server().await;
    let gif = ThreadsPost {
        text: "gif".into(),
        gif_id: Some("abc123".into()),
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &gif, &quick_wait())
        .await
        .expect("published");
    let create = first_container_form(&server).await;
    let value: serde_json::Value = serde_json::from_str(&create["gif_attachment"]).expect("json");
    assert_eq!(value, json!({"gif_id":"abc123","provider":"GIPHY"}));
}

#[tokio::test]
async fn the_flags_are_sent_only_when_set() {
    let server = ready_server().await;
    let post = ThreadsPost {
        text: "flags".into(),
        enable_reply_approvals: true,
        location_id: Some("1234".into()),
        spoiler_media: true,
        made_with_ai: true,
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &post, &quick_wait())
        .await
        .expect("published");
    let create = first_container_form(&server).await;
    assert_eq!(create["enable_reply_approvals"], "true");
    assert_eq!(create["location_id"], "1234");
    assert_eq!(create["is_spoiler_media"], "true");
    assert_eq!(create["is_made_with_ai"], "true");
    assert!(!create.contains_key("is_ghost_post"));

    let server = ready_server().await;
    client(&server)
        .publish(&token(), USER, &ThreadsPost::text("plain"), &quick_wait())
        .await
        .expect("published");
    let create = first_container_form(&server).await;
    for key in [
        "enable_reply_approvals",
        "is_ghost_post",
        "is_spoiler_media",
        "is_made_with_ai",
        "poll_attachment",
        "text_attachment",
        "gif_attachment",
        "location_id",
    ] {
        assert!(!create.contains_key(key), "{key} was sent");
    }
    let server = ready_server().await;
    let ghost = ThreadsPost {
        text: "ghost".into(),
        ghost: true,
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &ghost, &quick_wait())
        .await
        .expect("published");
    assert_eq!(first_container_form(&server).await["is_ghost_post"], "true");
}

#[tokio::test]
async fn the_new_options_are_checked_before_any_request() {
    let image = |url: &str| ThreadsMedia::Image {
        url: url.to_string(),
        alt_text: None,
    };
    let cases: Vec<(ThreadsPost, &str)> = vec![
        (
            ThreadsPost {
                text: "x".into(),
                poll: Some(vec!["only".into()]),
                ..ThreadsPost::default()
            },
            "poll_options",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                poll: Some((0..5).map(|n| format!("o{n}")).collect()),
                ..ThreadsPost::default()
            },
            "poll_options",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                poll: Some(vec!["a".into(), "b".repeat(26)]),
                ..ThreadsPost::default()
            },
            "poll_option_length",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                poll: Some(vec!["a".into(), String::new()]),
                ..ThreadsPost::default()
            },
            "poll_option_length",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                poll: Some(vec!["a".into(), "b".into()]),
                media: vec![image("https://cdn.example/a.jpg")],
                ..ThreadsPost::default()
            },
            "text_only_feature_with_media",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                poll: Some(vec!["a".into(), "b".into()]),
                text_attachment: Some("long".into()),
                ..ThreadsPost::default()
            },
            "text_only_features_combined",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                text_attachment: Some(String::new()),
                ..ThreadsPost::default()
            },
            "text_attachment_length",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                text_attachment: Some("a".repeat(10_001)),
                ..ThreadsPost::default()
            },
            "text_attachment_length",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                gif_id: Some("  ".into()),
                ..ThreadsPost::default()
            },
            "gif_invalid",
        ),
        (
            ThreadsPost {
                text: "x".into(),
                ghost: true,
                enable_reply_approvals: true,
                ..ThreadsPost::default()
            },
            "ghost_with_reply_approvals",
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
        assert!(
            server
                .received_requests()
                .await
                .expect("recorded")
                .is_empty()
        );
    }
}

#[tokio::test]
async fn the_largest_poll_and_text_attachment_are_accepted() {
    let server = ready_server().await;
    let poll = ThreadsPost {
        text: "x".into(),
        poll: Some((0..4).map(|_| "p".repeat(25)).collect()),
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &poll, &quick_wait())
        .await
        .expect("accepted");
    let attachment = ThreadsPost {
        text: "x".into(),
        text_attachment: Some("é".repeat(10_000)),
        ..ThreadsPost::default()
    };
    client(&server)
        .publish(&token(), USER, &attachment, &quick_wait())
        .await
        .expect("accepted");
}

#[tokio::test]
async fn a_repost_is_one_commit_call_with_the_token_in_the_form() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/p9/repost"))
        .respond_with(json(200, json!({"id":"r1"})))
        .expect(1)
        .mount(&server)
        .await;
    let made = client(&server)
        .repost(&token(), "p9")
        .await
        .expect("reposted");
    assert_eq!(made.0, "r1");
    let sent = form(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(sent["access_token"], TOKEN);
}

#[tokio::test]
async fn a_repost_that_ends_in_a_server_error_is_unknown_and_not_repeated() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1.0/p9/repost"))
        .respond_with(json(
            500,
            json!({"error":{"message":"x","type":"OAuthException","code":1}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let error = client(&server)
        .repost(&token(), "p9")
        .await
        .expect_err("unknown");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.phase, Phase::Commit);
}

/// Records every container it is given, and what the fake had received by then.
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
        .publish_saved(
            &token(),
            USER,
            &ThreadsPost::text("hi"),
            &quick_wait(),
            &sink,
        )
        .await
        .expect("published");
    assert_eq!(made.post_id.0, "p1");
    let records = sink.records.lock().expect("lock").clone();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0.container_id, ContainerId("c1".to_string()));
    assert_eq!(records[0].0.user_id, USER);
    assert_eq!(records[0].0.chain_index, 0);
    // Only the container creation had been made when the sink was asked.
    assert_eq!(records[0].1, 1);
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
        .publish_saved(
            &token(),
            USER,
            &ThreadsPost::text("hi"),
            &quick_wait(),
            &sink,
        )
        .await
        .expect_err("not saved");
    assert_eq!(failure.error.code, "container_not_saved");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert!(failure.error.nothing_created());
    assert_eq!(failure.container_id.as_deref(), Some("c1"));
    assert_eq!(seen(&server).await, vec![format!("POST {CONTAINERS}")]);
}

async fn chain_server() -> MockServer {
    let server = MockServer::start().await;
    for (text, container) in [("first", "c1"), ("second", "c2"), ("third", "c3")] {
        Mock::given(method("POST"))
            .and(path(CONTAINERS))
            .and(body_string_contains(format!("text={text}")))
            .respond_with(json(200, json!({ "id": container })))
            .mount(&server)
            .await;
    }
    Mock::given(method("GET"))
        .and(path_regex(r"^/v1\.0/c[0-9]$"))
        .respond_with(json(200, json!({"status":"FINISHED"})))
        .mount(&server)
        .await;
    for (container, post) in [("c1", "p1"), ("c2", "p2"), ("c3", "p3")] {
        Mock::given(method("POST"))
            .and(path(PUBLISH))
            .and(body_string_contains(format!("creation_id={container}")))
            .respond_with(json(200, json!({ "id": post })))
            .mount(&server)
            .await;
    }
    server
}

#[tokio::test]
async fn a_thread_replies_each_post_to_the_one_before() {
    let server = Arc::new(chain_server().await);
    let sink = RecordingSink {
        server: server.clone(),
        records: Mutex::new(Vec::new()),
        fail: false,
    };
    let posts = vec![
        ThreadsPost {
            text: "first".into(),
            reply_to_id: Some("999".into()),
            ..ThreadsPost::default()
        },
        ThreadsPost::text("second"),
        // a reply_to_id of a later item is replaced by the post just made
        ThreadsPost {
            text: "third".into(),
            reply_to_id: Some("ignored".into()),
            ..ThreadsPost::default()
        },
    ];
    let made = client(&server)
        .publish_chain(&token(), USER, &posts, &quick_wait(), &sink)
        .await
        .expect("thread");
    assert_eq!(
        made.iter()
            .map(|p| p.post_id.0.as_str())
            .collect::<Vec<_>>(),
        vec!["p1", "p2", "p3"]
    );
    let creations: Vec<_> = server
        .received_requests()
        .await
        .expect("recorded")
        .iter()
        .filter(|r| r.url.path() == CONTAINERS)
        .map(form)
        .collect();
    assert_eq!(creations[0]["reply_to_id"], "999");
    assert_eq!(creations[1]["reply_to_id"], "p1");
    assert_eq!(creations[2]["reply_to_id"], "p2");
    let indexes: Vec<usize> = sink
        .records
        .lock()
        .expect("lock")
        .iter()
        .map(|(record, _)| record.chain_index)
        .collect();
    assert_eq!(indexes, vec![0, 1, 2]);
}

#[tokio::test]
async fn a_thread_that_fails_part_way_returns_what_was_made() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .and(body_string_contains("text=first"))
        .respond_with(json(200, json!({"id":"c1"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(CONTAINERS))
        .and(body_string_contains("text=second"))
        .respond_with(json(
            400,
            json!({"error":{"message":"bad","type":"OAuthException","code":100}}),
        ))
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/v1.0/c1",
        json(200, json!({"status":"FINISHED"})),
    )
    .await;
    mount(&server, "POST", PUBLISH, json(200, json!({"id":"p1"}))).await;
    let posts = vec![ThreadsPost::text("first"), ThreadsPost::text("second")];
    let failure = client(&server)
        .publish_chain(
            &token(),
            USER,
            &posts,
            &quick_wait(),
            &relay::threads::NoSink,
        )
        .await
        .expect_err("part way");
    assert_eq!(failure.failed_index, 1);
    assert_eq!(failure.published.len(), 1);
    assert_eq!(failure.published[0].post_id.0, "p1");
    assert_eq!(failure.failure.error.class, ErrorClass::RuleRefused);
    assert_eq!(failure.failure.container_id, None);
}

#[tokio::test]
async fn an_empty_thread_is_refused_and_a_one_post_thread_is_a_post() {
    let server = MockServer::start().await;
    let failure = client(&server)
        .publish_chain(&token(), USER, &[], &quick_wait(), &relay::threads::NoSink)
        .await
        .expect_err("empty");
    assert_eq!(failure.failure.error.code, "empty_chain");
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );

    let server = ready_server().await;
    let made = client(&server)
        .publish_chain(
            &token(),
            USER,
            &[ThreadsPost::text("only")],
            &quick_wait(),
            &relay::threads::NoSink,
        )
        .await
        .expect("one post");
    assert_eq!(made.len(), 1);
}
