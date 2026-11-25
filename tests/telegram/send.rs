//! Sending, albums, editing, deleting, the keyboard and the error table.

use std::time::Duration;

use relay::error::ErrorClass;
use relay::telegram::{
    ChatId, InlineButton, InlineKeyboard, MediaInput, MediaKind, ParseMode, SendOptions,
    album_item, escape_html, is_valid_token,
};
use serde_json::json;
use wiremock::MockServer;

use crate::{
    CHAT, TOKEN_TEXT, at, bodies, client, failure, json, message, mount, ok, requests, token,
};

fn chat() -> ChatId {
    ChatId::Id(CHAT)
}

#[test]
fn only_a_token_of_the_documented_shape_may_go_into_the_path() {
    assert!(is_valid_token("123456:ABC-def_GHI"));
    for bad in [
        "",
        "abc:def",
        "123456",
        "123456:",
        ":abc",
        "123/../x:abc",
        "123:ab?c",
        "123:a b",
        "12 3:abc",
    ] {
        assert!(!is_valid_token(bad), "{bad}");
    }
}

#[tokio::test]
async fn a_text_is_sent_as_json_to_the_token_path_and_answers_its_ids() {
    let server = MockServer::start().await;
    mount(&server, "sendMessage", ok(message(7))).await;
    let sent = client(&server)
        .send_message(&token(), &chat(), "hello", &SendOptions::default())
        .await
        .expect("sent");
    assert_eq!(sent.message_id, 7);
    assert_eq!(sent.chat_id, CHAT);
    assert_eq!(
        bodies(&server).await[0],
        json!({"chat_id": CHAT, "text": "hello"})
    );
    let request = &requests(&server).await[0];
    assert_eq!(
        request
            .headers
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap(),
        "application/json"
    );
}

#[tokio::test]
async fn the_options_have_their_documented_names() {
    let server = MockServer::start().await;
    mount(&server, "sendMessage", ok(message(8))).await;
    let options = SendOptions {
        parse_mode: Some(ParseMode::MarkdownV2),
        silent: true,
        protect_content: true,
        reply_to: Some(5),
        thread_id: Some(9),
        no_link_preview: true,
        keyboard: Some(InlineKeyboard::row(vec![
            InlineButton::Url {
                text: "Site".to_string(),
                url: "https://example.com".to_string(),
            },
            InlineButton::Callback {
                text: "Yes".to_string(),
                data: "yes:1".to_string(),
            },
        ])),
    };
    client(&server)
        .send_message(
            &token(),
            &ChatId::Username("@biwara_news".to_string()),
            "*hi*",
            &options,
        )
        .await
        .expect("sent");
    assert_eq!(
        bodies(&server).await[0],
        json!({
            "chat_id": "@biwara_news",
            "text": "*hi*",
            "parse_mode": "MarkdownV2",
            "disable_notification": true,
            "protect_content": true,
            "reply_parameters": {"message_id": 5},
            "message_thread_id": 9,
            "link_preview_options": {"is_disabled": true},
            "reply_markup": {"inline_keyboard": [[
                {"text": "Site", "url": "https://example.com"},
                {"text": "Yes", "callback_data": "yes:1"}
            ]]}
        })
    );
}

#[tokio::test]
async fn a_message_telegram_would_refuse_for_its_shape_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let telegram = client(&server);
    let code = |e: relay::SdkError| e.code;
    let send = |text: String, chat: ChatId, options: SendOptions| {
        let telegram = telegram.clone();
        async move {
            telegram
                .send_message(&token(), &chat, &text, &options)
                .await
        }
    };
    assert_eq!(
        code(
            send(" ".into(), chat(), SendOptions::default())
                .await
                .unwrap_err()
        ),
        "text_empty"
    );
    assert_eq!(
        code(
            send("x".repeat(4097), chat(), SendOptions::default())
                .await
                .unwrap_err()
        ),
        "text_too_long"
    );
    assert!(
        send("x".repeat(4096), chat(), SendOptions::default())
            .await
            .is_err()
    ); // no mock: it is sent, then fails
    assert_eq!(
        code(
            send("x".into(), ChatId::Id(0), SendOptions::default())
                .await
                .unwrap_err()
        ),
        "chat_invalid"
    );
    assert_eq!(
        code(
            send(
                "x".into(),
                ChatId::Username("biwara".into()),
                SendOptions::default()
            )
            .await
            .unwrap_err()
        ),
        "chat_invalid"
    );
    let bad_data = SendOptions {
        keyboard: Some(InlineKeyboard::row(vec![InlineButton::Callback {
            text: "x".into(),
            data: "d".repeat(65),
        }])),
        ..SendOptions::default()
    };
    assert_eq!(
        code(send("x".into(), chat(), bad_data).await.unwrap_err()),
        "callback_data_length"
    );
    // With a parse mode the limit counts after markup is removed, which only Telegram can tell.
    let formatted = SendOptions {
        parse_mode: Some(ParseMode::Html),
        ..SendOptions::default()
    };
    assert_ne!(
        send("x".repeat(5000), chat(), formatted)
            .await
            .unwrap_err()
            .code,
        "text_too_long"
    );
    // A bad token never reaches a path.
    let error = telegram
        .send_message(
            &relay::secret::Secret::new("../../x:y".to_string()),
            &chat(),
            "x",
            &SendOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, "token_invalid");
    assert!(
        !requests(&server)
            .await
            .iter()
            .any(|r| r.url.path().contains(".."))
    );
}

#[test]
fn text_is_escaped_for_the_formatted_modes() {
    assert_eq!(escape_html("<b>&"), "&lt;b&gt;&amp;");
}

#[tokio::test]
async fn a_photo_by_url_by_file_id_and_by_upload() {
    let server = MockServer::start().await;
    mount(&server, "sendPhoto", ok(message(11))).await;
    let telegram = client(&server);
    telegram
        .send_media(
            &token(),
            &chat(),
            MediaKind::Photo,
            &MediaInput::Url("https://example.com/a.jpg".to_string()),
            Some("cap"),
            &SendOptions::default(),
        )
        .await
        .expect("by url");
    telegram
        .send_media(
            &token(),
            &chat(),
            MediaKind::Photo,
            &MediaInput::FileId("AgACAgQ".to_string()),
            None,
            &SendOptions::default(),
        )
        .await
        .expect("by id");
    telegram
        .send_media(
            &token(),
            &chat(),
            MediaKind::Photo,
            &MediaInput::Upload {
                filename: "a.jpg".to_string(),
                mime: "image/jpeg".to_string(),
                bytes: b"JPEGDATA".to_vec(),
            },
            Some("up"),
            &SendOptions::default(),
        )
        .await
        .expect("by upload");
    let sent = requests(&server).await;
    let first: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
    assert_eq!(
        first,
        json!({"chat_id": CHAT, "photo": "https://example.com/a.jpg", "caption": "cap"})
    );
    let second: serde_json::Value = serde_json::from_slice(&sent[1].body).unwrap();
    assert_eq!(second["photo"], "AgACAgQ");
    assert!(second.get("caption").is_none());
    let third = &sent[2];
    assert!(
        third
            .headers
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=")
    );
    let body = String::from_utf8_lossy(&third.body).into_owned();
    assert!(body.contains("name=\"chat_id\"\r\n\r\n-1001234567890"));
    assert!(body.contains("name=\"caption\"\r\n\r\nup"));
    assert!(body.contains(
        "name=\"photo\"; filename=\"a.jpg\"\r\nContent-Type: image/jpeg\r\n\r\nJPEGDATA"
    ));
}

#[tokio::test]
async fn each_kind_has_its_method_and_a_caption_and_upload_limit() {
    let server = MockServer::start().await;
    for (name, _) in [
        ("sendVideo", 0),
        ("sendAnimation", 0),
        ("sendAudio", 0),
        ("sendVoice", 0),
        ("sendDocument", 0),
    ] {
        mount(&server, name, ok(message(12))).await;
    }
    let telegram = client(&server);
    for kind in [
        MediaKind::Video,
        MediaKind::Animation,
        MediaKind::Audio,
        MediaKind::Voice,
        MediaKind::Document,
    ] {
        telegram
            .send_media(
                &token(),
                &chat(),
                kind,
                &MediaInput::FileId("f".into()),
                None,
                &SendOptions::default(),
            )
            .await
            .expect("sent");
    }
    let paths: Vec<String> = requests(&server)
        .await
        .iter()
        .map(|r| r.url.path().rsplit('/').next().unwrap().to_string())
        .collect();
    assert_eq!(
        paths,
        [
            "sendVideo",
            "sendAnimation",
            "sendAudio",
            "sendVoice",
            "sendDocument"
        ]
    );

    let code = |media: MediaInput, kind: MediaKind, caption: Option<&str>| {
        let telegram = telegram.clone();
        let caption = caption.map(str::to_string);
        async move {
            telegram
                .send_media(
                    &token(),
                    &chat(),
                    kind,
                    &media,
                    caption.as_deref(),
                    &SendOptions::default(),
                )
                .await
                .unwrap_err()
                .code
        }
    };
    let upload = |n: usize| MediaInput::Upload {
        filename: "f".into(),
        mime: "x/y".into(),
        bytes: vec![0; n],
    };
    assert_eq!(
        code(upload(10 * 1024 * 1024 + 1), MediaKind::Photo, None).await,
        "upload_too_big"
    );
    assert_eq!(
        code(upload(0), MediaKind::Document, None).await,
        "upload_empty"
    );
    assert_eq!(
        code(
            MediaInput::FileId("f".into()),
            MediaKind::Photo,
            Some(&"c".repeat(1025))
        )
        .await,
        "caption_too_long"
    );
    assert_eq!(
        code(MediaInput::Url("ftp://x/y".into()), MediaKind::Photo, None).await,
        "url_invalid"
    );
    assert_eq!(
        code(MediaInput::FileId("a b".into()), MediaKind::Photo, None).await,
        "file_id_invalid"
    );
}

#[tokio::test]
async fn an_album_names_its_uploads_with_attach() {
    let server = MockServer::start().await;
    mount(
        &server,
        "sendMediaGroup",
        ok(json!([message(21), message(22)])),
    )
    .await;
    let sent = client(&server)
        .send_album(
            &token(),
            &chat(),
            &[
                album_item(
                    MediaKind::Photo,
                    MediaInput::Url("https://example.com/1.jpg".into()),
                    Some("first"),
                ),
                album_item(
                    MediaKind::Video,
                    MediaInput::Upload {
                        filename: "v.mp4".into(),
                        mime: "video/mp4".into(),
                        bytes: b"MP4".to_vec(),
                    },
                    None,
                ),
            ],
            &SendOptions {
                silent: true,
                ..SendOptions::default()
            },
        )
        .await
        .expect("album");
    assert_eq!(sent.len(), 2);
    let request = &requests(&server).await[0];
    let body = String::from_utf8_lossy(&request.body).into_owned();
    assert!(body.contains("name=\"media\"\r\n\r\n[{"));
    assert!(body.contains("\"media\":\"attach://file1\""));
    assert!(body.contains("\"media\":\"https://example.com/1.jpg\""));
    assert!(body.contains("\"caption\":\"first\""));
    assert!(body.contains("name=\"file1\"; filename=\"v.mp4\""));
    assert!(body.contains("name=\"disable_notification\"\r\n\r\ntrue"));
}

#[tokio::test]
async fn an_album_telegram_would_refuse_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let telegram = client(&server);
    let photo = |u: &str| album_item(MediaKind::Photo, MediaInput::Url(u.into()), None);
    let code = |items: Vec<relay::telegram::AlbumItem>| {
        let telegram = telegram.clone();
        async move {
            telegram
                .send_album(&token(), &chat(), &items, &SendOptions::default())
                .await
                .unwrap_err()
                .code
        }
    };
    assert_eq!(code(vec![photo("https://a/1")]).await, "album_count");
    assert_eq!(
        code((0..11).map(|i| photo(&format!("https://a/{i}"))).collect()).await,
        "album_count"
    );
    assert_eq!(
        code(vec![
            photo("https://a/1"),
            album_item(MediaKind::Voice, MediaInput::FileId("f".into()), None)
        ])
        .await,
        "album_kind"
    );
    assert_eq!(
        code(vec![
            photo("https://a/1"),
            album_item(MediaKind::Document, MediaInput::FileId("f".into()), None)
        ])
        .await,
        "album_mixed"
    );
    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn a_message_is_edited_deleted_and_copied() {
    let server = MockServer::start().await;
    mount(&server, "editMessageText", ok(message(7))).await;
    mount(&server, "editMessageCaption", ok(message(7))).await;
    mount(&server, "deleteMessage", ok(json!(true))).await;
    mount(&server, "copyMessage", ok(json!({"message_id": 99}))).await;
    let telegram = client(&server);
    telegram
        .edit_message_text(&token(), &chat(), 7, "new", &SendOptions::default())
        .await
        .expect("edited");
    telegram
        .edit_message_caption(&token(), &chat(), 7, "cap", &SendOptions::default())
        .await
        .expect("edited");
    telegram
        .delete_message(&token(), &chat(), 7)
        .await
        .expect("deleted");
    let copied = telegram
        .copy_message(
            &token(),
            &chat(),
            &ChatId::Id(55),
            7,
            &SendOptions::default(),
        )
        .await
        .expect("copied");
    assert_eq!(copied, 99);
    let sent = bodies(&server).await;
    assert_eq!(
        sent[0],
        json!({"chat_id": CHAT, "message_id": 7, "text": "new"})
    );
    assert_eq!(
        sent[3],
        json!({"chat_id": CHAT, "from_chat_id": 55, "message_id": 7})
    );
    assert_eq!(
        telegram
            .delete_message(&token(), &chat(), 0)
            .await
            .unwrap_err()
            .code,
        "message_id_invalid"
    );
}

#[tokio::test]
async fn the_bot_is_read_with_get_me() {
    let server = MockServer::start().await;
    mount(
        &server,
        "getMe",
        ok(json!({"id": 123456789, "is_bot": true, "first_name": "Biwara", "username": "biwara_bot",
                  "can_join_groups": true, "can_read_all_group_messages": false})),
    )
    .await;
    let bot = client(&server).get_me(&token()).await.expect("me");
    assert_eq!(bot.username, "biwara_bot");
    assert!(bot.can_join_groups);
    assert!(!bot.can_read_all_group_messages);
}

#[tokio::test]
async fn the_error_table_classes_and_codes() {
    let cases = [
        (401, "Unauthorized", ErrorClass::AuthExpired, "unauthorized"),
        (
            400,
            "Bad Request: message is too long",
            ErrorClass::RuleRefused,
            "message_is_too_long",
        ),
        (
            400,
            "Bad Request: chat not found",
            ErrorClass::RuleRefused,
            "chat_not_found",
        ),
        (
            403,
            "Forbidden: bot was blocked by the user",
            ErrorClass::RuleRefused,
            "bot_was_blocked_by_the_user",
        ),
        (
            409,
            "Conflict: can't use getUpdates method while webhook is active",
            ErrorClass::RuleRefused,
            "can_t_use_get_updates_method_while_webhook_is_active",
        ),
        (
            429,
            "Too Many Requests: retry after 35",
            ErrorClass::RateLimited,
            "retry_after_35",
        ),
    ];
    for (status, description, class, code) in cases {
        let server = MockServer::start().await;
        mount(&server, "sendMessage", failure(status, description)).await;
        let error = client(&server)
            .send_message(&token(), &chat(), "x", &SendOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.class, class, "{status}");
        assert_eq!(error.code, code, "{status}");
        assert!(!error.message.contains(TOKEN_TEXT));
    }
}

#[tokio::test]
async fn a_flood_wait_is_the_errors_retry_after_and_a_migrated_group_names_its_new_id() {
    let server = MockServer::start().await;
    mount(
        &server,
        "sendMessage",
        json(
            429,
            json!({"ok": false, "error_code": 429, "description": "Too Many Requests: retry after 35",
                   "parameters": {"retry_after": 35}}),
        ),
    )
    .await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.retry_after, Some(Duration::from_secs(35)));
    assert_eq!(requests(&server).await.len(), 1);

    let server = MockServer::start().await;
    mount(
        &server,
        "sendMessage",
        json(
            400,
            json!({"ok": false, "error_code": 400,
                   "description": "Bad Request: group chat was upgraded to a supergroup chat",
                   "parameters": {"migrate_to_chat_id": -1001999999999i64}}),
        ),
    )
    .await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.code, "chat_migrated");
    assert!(error.message.contains("-1001999999999"));
}

#[tokio::test]
async fn a_server_error_while_sending_is_an_unknown_outcome_and_is_sent_once() {
    let server = MockServer::start().await;
    mount(&server, "sendMessage", failure(502, "Bad Gateway")).await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn an_answer_that_is_not_ok_or_has_no_message_is_not_a_success() {
    let server = MockServer::start().await;
    mount(&server, "sendMessage", json(200, json!({"ok": false}))).await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    let server = MockServer::start().await;
    mount(&server, "sendMessage", ok(json!({"unexpected": true}))).await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.code, "message_malformed");
}

#[tokio::test]
async fn the_token_is_in_no_error_text() {
    let server = MockServer::start().await;
    mount(
        &server,
        "sendMessage",
        failure(400, &format!("Bad Request: bad token {TOKEN_TEXT} here")),
    )
    .await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert!(!error.message.contains(TOKEN_TEXT));
    assert!(!format!("{error:?}").contains(TOKEN_TEXT));
    assert!(!at("x").is_empty());
}

#[tokio::test]
async fn a_channel_username_is_five_to_thirty_two_characters_starting_with_a_letter() {
    let server = MockServer::start().await;
    let telegram = client(&server);
    for bad in [
        "@ab",
        "@abcd",
        "@123456",
        "@_abcde",
        "@abc def",
        "abcdef",
        &format!("@{}", "a".repeat(33)),
    ] {
        assert_eq!(
            telegram
                .send_message(
                    &token(),
                    &ChatId::Username(bad.to_string()),
                    "x",
                    &SendOptions::default()
                )
                .await
                .unwrap_err()
                .code,
            "chat_invalid",
            "{bad}"
        );
    }
    assert!(requests(&server).await.is_empty());
    mount(&server, "sendMessage", ok(message(1))).await;
    for good in ["@abcde", "@biwara_news", &format!("@{}", "a".repeat(32))] {
        telegram
            .send_message(
                &token(),
                &ChatId::Username(good.to_string()),
                "x",
                &SendOptions::default(),
            )
            .await
            .unwrap_or_else(|e| panic!("{good}: {e}"));
    }
}

#[tokio::test]
async fn an_unknown_token_path_is_an_auth_error_and_the_new_group_id_is_readable() {
    let server = MockServer::start().await;
    mount(&server, "sendMessage", failure(404, "Not Found")).await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);

    let server = MockServer::start().await;
    mount(
        &server,
        "sendMessage",
        json(
            400,
            json!({"ok": false, "error_code": 400,
                   "description": "Bad Request: group chat was upgraded to a supergroup chat",
                   "parameters": {"migrate_to_chat_id": -1001999999999i64}}),
        ),
    )
    .await;
    let error = client(&server)
        .send_message(&token(), &chat(), "x", &SendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(
        relay::telegram::migrated_chat_id(&error),
        Some(-1001999999999)
    );
    assert_eq!(
        relay::telegram::migrated_chat_id(&relay::SdkError::refused(
            "telegram",
            relay::error::Phase::Read,
            "x",
            "y"
        )),
        None
    );
}

#[tokio::test]
async fn a_big_upload_is_not_held_to_the_default_timeout() {
    // Not observable against a fake, but the request must at least go out and be answered.
    let server = MockServer::start().await;
    mount(&server, "sendDocument", ok(message(30))).await;
    let sent = client(&server)
        .send_media(
            &token(),
            &chat(),
            MediaKind::Document,
            &MediaInput::Upload {
                filename: "big.bin".into(),
                mime: "application/octet-stream".into(),
                bytes: vec![7u8; 3 * 1024 * 1024],
            },
            None,
            &SendOptions::default(),
        )
        .await
        .expect("sent");
    assert_eq!(sent.message_id, 30);
}
