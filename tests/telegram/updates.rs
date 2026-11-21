//! Updates: long polling, the webhook, its secret token, parsing, and files.

use std::time::Duration;

use relay::error::ErrorClass;
use relay::telegram::webhook::{UpdateKind, parse_update, verify_secret_token};
use relay::telegram::{FileInfo, is_valid_secret_token};
use serde_json::json;
use wiremock::MockServer;

use crate::{CHAT, TOKEN_TEXT, bodies, client, failure, message, mount, ok, requests, token};

fn wrap(update_id: i64, key: &str, value: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({"update_id": update_id, key: value})).unwrap()
}

#[test]
fn the_secret_token_is_compared_and_must_be_of_the_documented_shape() {
    assert!(verify_secret_token("my-secret_1", "my-secret_1"));
    assert!(verify_secret_token("my-secret_1", " my-secret_1 "));
    assert!(!verify_secret_token("my-secret_1", "my-secret_2"));
    assert!(!verify_secret_token("my-secret_1", ""));
    assert!(!verify_secret_token("", ""));
    assert!(is_valid_secret_token("Ab0_-"));
    for bad in ["", "a b", "a.b", "é", &"a".repeat(257)] {
        assert!(!is_valid_secret_token(bad), "{bad}");
    }
    assert!(is_valid_secret_token(&"a".repeat(256)));
}

#[test]
fn a_text_message_and_a_channel_post_are_read() {
    let update = parse_update(&wrap(
        500,
        "message",
        json!({"message_id": 7, "date": 1763700000,
               "chat": {"id": 42, "type": "private", "username": "ana"},
               "from": {"id": 42, "is_bot": false, "first_name": "Ana", "username": "ana"},
               "text": "hi", "message_thread_id": 3,
               "reply_to_message": {"message_id": 5, "date": 1, "chat": {"id": 42, "type": "private"}}}),
    ))
    .expect("update");
    assert_eq!(update.update_id, 500);
    let UpdateKind::Message(m) = update.kind else {
        panic!()
    };
    assert_eq!(m.message_id, 7);
    assert_eq!(m.chat.id, 42);
    assert_eq!(m.from.unwrap().username.as_deref(), Some("ana"));
    assert_eq!(m.text.as_deref(), Some("hi"));
    assert_eq!(m.reply_to_message_id, Some(5));
    assert_eq!(m.thread_id, Some(3));

    let post = parse_update(&wrap(
        501,
        "channel_post",
        json!({"message_id": 9, "date": 2, "chat": {"id": CHAT, "type": "channel", "title": "Biwara"},
               "caption": "look"}),
    ))
    .expect("post");
    let UpdateKind::ChannelPost(m) = post.kind else {
        panic!()
    };
    assert_eq!(m.chat.id, CHAT);
    assert!(m.from.is_none());
    assert_eq!(m.caption.as_deref(), Some("look"));
}

#[test]
fn media_takes_the_largest_photo_size_and_an_album_shares_its_group_id() {
    let update = parse_update(&wrap(
        502,
        "message",
        json!({"message_id": 8, "date": 3, "chat": {"id": 1, "type": "group"},
               "media_group_id": "alb1",
               "photo": [{"file_id": "small", "file_unique_id": "u1", "width": 90, "height": 90},
                         {"file_id": "big", "file_unique_id": "u2", "width": 1280, "height": 720}]}),
    ))
    .expect("update");
    let UpdateKind::Message(m) = update.kind else {
        panic!()
    };
    let media = m.media.unwrap();
    assert_eq!(
        (media.kind.as_str(), media.file_id.as_str()),
        ("photo", "big")
    );
    assert_eq!(m.media_group_id.as_deref(), Some("alb1"));
    let doc = parse_update(&wrap(
        503,
        "edited_message",
        json!({"message_id": 8, "date": 3, "edit_date": 9, "chat": {"id": 1, "type": "group"},
               "document": {"file_id": "d1", "file_unique_id": "ud", "file_name": "a.pdf"}}),
    ))
    .unwrap();
    let UpdateKind::EditedMessage(m) = doc.kind else {
        panic!()
    };
    assert_eq!(m.media.unwrap().kind, "document");
    assert_eq!(m.edit_date, Some(9));
}

#[test]
fn a_button_press_a_migration_and_an_unknown_kind() {
    let press = parse_update(&wrap(
        504,
        "callback_query",
        json!({"id": "cb1", "from": {"id": 42, "is_bot": false, "first_name": "Ana"},
               "chat_instance": "ci", "data": "yes:1",
               "message": {"message_id": 7, "date": 1, "chat": {"id": CHAT, "type": "channel"}}}),
    ))
    .unwrap();
    let UpdateKind::CallbackQuery(c) = press.kind else {
        panic!()
    };
    assert_eq!(c.id, "cb1");
    assert_eq!(c.data.as_deref(), Some("yes:1"));
    assert_eq!((c.chat_id, c.message_id), (Some(CHAT), Some(7)));

    let migrated = parse_update(&wrap(
        505,
        "message",
        json!({"message_id": 1, "date": 1, "chat": {"id": -5, "type": "group"},
               "migrate_to_chat_id": -1001999999999i64}),
    ))
    .unwrap();
    let UpdateKind::Message(m) = migrated.kind else {
        panic!()
    };
    assert_eq!(m.migrate_to_chat_id, Some(-1001999999999));

    let other = parse_update(&wrap(506, "my_chat_member", json!({"chat": {"id": 1}}))).unwrap();
    match other.kind {
        UpdateKind::Other { name, raw } => {
            assert_eq!(name, "my_chat_member");
            assert_eq!(raw["chat"]["id"], 1);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_body_that_is_not_an_update_is_an_error() {
    assert_eq!(parse_update(b"nope").unwrap_err().code, "webhook_not_json");
    assert_eq!(
        parse_update(br#"{"message":{}}"#).unwrap_err().code,
        "update_malformed"
    );
    assert_eq!(
        parse_update(br#"{"update_id":1}"#).unwrap_err().code,
        "update_malformed"
    );
}

#[tokio::test]
async fn updates_are_polled_with_an_offset_a_clamped_limit_and_a_longer_request_timeout() {
    let server = MockServer::start().await;
    mount(
        &server,
        "getUpdates",
        ok(json!([
            {"update_id": 10, "message": message(1)},
            {"update_id": 11, "poll": {"id": "p"}},
            {"nope": true}
        ])),
    )
    .await;
    let updates = client(&server)
        .get_updates(
            &token(),
            Some(10),
            5000,
            Duration::from_secs(0),
            Some(&["message", "callback_query"]),
        )
        .await
        .expect("updates");
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].update_id, 10);
    assert_eq!(
        bodies(&server).await[0],
        json!({"offset": 10, "limit": 100, "timeout": 0, "allowed_updates": ["message", "callback_query"]})
    );
}

#[tokio::test]
async fn a_poll_while_a_webhook_is_set_is_a_conflict_refusal() {
    let server = MockServer::start().await;
    mount(
        &server,
        "getUpdates",
        failure(409, "Conflict: terminated by other getUpdates request"),
    )
    .await;
    let error = client(&server)
        .get_updates(&token(), None, 10, Duration::from_secs(0), None)
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::RuleRefused);
}

#[tokio::test]
async fn a_webhook_is_set_checked_and_removed() {
    let server = MockServer::start().await;
    mount(&server, "setWebhook", ok(json!(true))).await;
    mount(&server, "deleteWebhook", ok(json!(true))).await;
    mount(
        &server,
        "getWebhookInfo",
        ok(
            json!({"url": "https://example.com/hook", "has_custom_certificate": false,
                  "pending_update_count": 3, "max_connections": 40,
                  "last_error_date": 1763700000, "last_error_message": "Wrong response",
                  "allowed_updates": ["message"]}),
        ),
    )
    .await;
    let telegram = client(&server);
    telegram
        .set_webhook(
            &token(),
            "https://example.com/hook",
            Some("s3cret-token"),
            Some(&["message"]),
            true,
        )
        .await
        .expect("set");
    let info = telegram.webhook_info(&token()).await.expect("info");
    assert_eq!(info.pending_update_count, 3);
    assert_eq!(info.last_error_message.as_deref(), Some("Wrong response"));
    assert_eq!(info.allowed_updates, ["message"]);
    telegram
        .delete_webhook(&token(), false)
        .await
        .expect("deleted");
    assert_eq!(
        bodies(&server).await[0],
        json!({"url": "https://example.com/hook", "secret_token": "s3cret-token",
               "allowed_updates": ["message"], "drop_pending_updates": true})
    );
    let code = |url: &str, secret: Option<&str>| {
        let telegram = telegram.clone();
        let (url, secret) = (url.to_string(), secret.map(str::to_string));
        async move {
            telegram
                .set_webhook(&token(), &url, secret.as_deref(), None, false)
                .await
                .unwrap_err()
                .code
        }
    };
    assert_eq!(
        code("http://example.com/hook", None).await,
        "webhook_url_invalid"
    );
    assert_eq!(
        code("https://example.com/hook", Some("bad secret")).await,
        "secret_token_invalid"
    );
}

#[tokio::test]
async fn a_button_press_is_answered_with_a_short_text() {
    let server = MockServer::start().await;
    mount(&server, "answerCallbackQuery", ok(json!(true))).await;
    let telegram = client(&server);
    telegram
        .answer_callback_query(&token(), "cb1", Some("Done"), true)
        .await
        .expect("answered");
    assert_eq!(
        bodies(&server).await[0],
        json!({"callback_query_id": "cb1", "text": "Done", "show_alert": true})
    );
    assert_eq!(
        telegram
            .answer_callback_query(&token(), "cb1", Some(&"x".repeat(201)), false)
            .await
            .unwrap_err()
            .code,
        "answer_too_long"
    );
}

#[tokio::test]
async fn a_file_is_located_and_downloaded_without_showing_the_token_in_a_url() {
    let server = MockServer::start().await;
    mount(
        &server,
        "getFile",
        ok(json!({"file_id": "f1", "file_unique_id": "u1", "file_size": 5, "file_path": "photos/file_3.jpg"})),
    )
    .await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(format!(
            "/file/bot{TOKEN_TEXT}/photos/file_3.jpg"
        )))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"BYTES".to_vec()))
        .mount(&server)
        .await;
    let telegram = client(&server);
    let info = telegram.get_file(&token(), "f1").await.expect("file");
    assert_eq!(info.file_size, Some(5));
    assert_eq!(
        telegram
            .download_file(&token(), &info)
            .await
            .expect("bytes"),
        b"BYTES"
    );
    let paths = |path: &str| FileInfo {
        file_id: "f".into(),
        file_unique_id: String::new(),
        file_size: None,
        file_path: Some(path.to_string()),
    };
    for bad in ["../x", "/etc/passwd", "a?b=c", "a#b", "a\\b", "a b"] {
        assert_eq!(
            telegram
                .download_file(&token(), &paths(bad))
                .await
                .unwrap_err()
                .code,
            "file_path_invalid",
            "{bad}"
        );
    }
    let mut big = paths("photos/x.jpg");
    big.file_size = Some(5 * 1024 * 1024);
    assert_eq!(
        telegram
            .download_file(&token(), &big)
            .await
            .unwrap_err()
            .code,
        "file_too_large_for_inline_download"
    );
    let mut none = paths("x");
    none.file_path = None;
    assert_eq!(
        telegram
            .download_file(&token(), &none)
            .await
            .unwrap_err()
            .code,
        "file_not_downloadable"
    );
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn the_debug_of_the_webhook_info_hides_a_secret_path() {
    let server = MockServer::start().await;
    mount(
        &server,
        "getWebhookInfo",
        ok(
            json!({"url": "https://example.com/hooks/SECRET-PATH-123", "pending_update_count": 0,
                  "last_error_message": "failed for https://example.com/hooks/SECRET-PATH-123"}),
        ),
    )
    .await;
    let info = client(&server).webhook_info(&token()).await.expect("info");
    assert_eq!(info.url, "https://example.com/hooks/SECRET-PATH-123");
    let shown = format!("{info:?}");
    assert!(!shown.contains("SECRET-PATH-123"), "{shown}");
    assert!(shown.contains("example.com"));
}
