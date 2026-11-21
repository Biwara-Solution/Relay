//! Sending a message and marking one read.

use relay::error::ErrorClass;
use relay::whatsapp::{
    InteractiveButton, ListRow, ListSection, MediaRef, MessageContent, OutgoingMessage,
    TemplateComponent, TemplateParam, check_message,
};
use serde_json::json;
use wiremock::MockServer;

use crate::{SENDER, TOKEN, WAMID, accepted, bodies, client, json, mount, token};

fn path() -> String {
    format!("/v27.0/{SENDER}/messages")
}

#[tokio::test]
async fn a_text_message_is_sent_with_the_documented_body_and_a_bearer_token() {
    let server = MockServer::start().await;
    mount(&server, "POST", &path(), accepted()).await;
    let sent = client(&server)
        .send(
            &token(),
            SENDER,
            &OutgoingMessage::text("+16505551234", "Hello"),
        )
        .await
        .expect("sent");
    assert_eq!(sent.message_id, WAMID);
    assert_eq!(sent.wa_id.as_deref(), Some("16505551234"));
    assert_eq!(sent.status, None);
    let request = &server.received_requests().await.expect("recorded")[0];
    assert_eq!(
        request
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("Bearer {TOKEN}")
    );
    assert_eq!(
        bodies(&server).await[0],
        json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "to": "+16505551234",
            "type": "text",
            "text": {"body": "Hello"}
        })
    );
}

#[tokio::test]
async fn a_template_with_body_parameters_and_a_reply_context() {
    let server = MockServer::start().await;
    mount(&server, "POST", &path(), accepted()).await;
    let message = OutgoingMessage::template(
        "16505551234",
        "order_confirmation",
        "en_US",
        &["Jessica", "SKBUP2-4CPIG9"],
    )
    .replying_to(WAMID);
    client(&server)
        .send(&token(), SENDER, &message)
        .await
        .expect("sent");
    let body = &bodies(&server).await[0];
    assert_eq!(body["type"], "template");
    assert_eq!(body["context"]["message_id"], WAMID);
    assert_eq!(body["template"]["name"], "order_confirmation");
    assert_eq!(body["template"]["language"]["code"], "en_US");
    assert_eq!(
        body["template"]["components"],
        json!([{"type":"body","parameters":[
            {"type":"text","text":"Jessica"},{"type":"text","text":"SKBUP2-4CPIG9"}]}])
    );
}

#[test]
fn named_parameters_a_url_button_and_a_raw_parameter() {
    let message = OutgoingMessage::new(
        "1",
        MessageContent::Template {
            name: "t".to_string(),
            language: "id".to_string(),
            components: vec![
                TemplateComponent {
                    kind: "body".to_string(),
                    sub_type: None,
                    index: None,
                    parameters: vec![
                        TemplateParam::Text {
                            text: "Ana".to_string(),
                            name: Some("first_name".to_string()),
                        },
                        TemplateParam::Raw(json!({"type":"currency","currency":{"code":"USD"}})),
                    ],
                },
                TemplateComponent {
                    kind: "button".to_string(),
                    sub_type: Some("url".to_string()),
                    index: Some(0),
                    parameters: vec![TemplateParam::text("abc")],
                },
            ],
        },
    );
    let body = message.to_json();
    let components = &body["template"]["components"];
    assert_eq!(
        components[0]["parameters"][0]["parameter_name"],
        "first_name"
    );
    assert_eq!(components[0]["parameters"][1]["type"], "currency");
    assert_eq!(components[1]["sub_type"], "url");
    assert_eq!(components[1]["index"], "0");
}

#[test]
fn every_message_type_has_its_documented_shape() {
    let link = MediaRef::Link("https://example.com/a.jpg".to_string());
    let image = OutgoingMessage::new(
        "1",
        MessageContent::Image {
            media: link.clone(),
            caption: Some("c".to_string()),
        },
    )
    .to_json();
    assert_eq!(
        image["image"],
        json!({"link":"https://example.com/a.jpg","caption":"c"})
    );

    let doc = OutgoingMessage::new(
        "1",
        MessageContent::Document {
            media: MediaRef::Id("77".to_string()),
            caption: None,
            filename: Some("o.pdf".to_string()),
        },
    )
    .to_json();
    assert_eq!(doc["document"], json!({"id":"77","filename":"o.pdf"}));

    let audio = OutgoingMessage::new(
        "1",
        MessageContent::Audio {
            media: MediaRef::Id("5".to_string()),
            voice: true,
        },
    )
    .to_json();
    assert_eq!(audio["audio"], json!({"id":"5","voice":true}));

    let sticker = OutgoingMessage::new("1", MessageContent::Sticker { media: link }).to_json();
    assert_eq!(sticker["type"], "sticker");

    let location = OutgoingMessage::new(
        "1",
        MessageContent::Location {
            latitude: 37.5,
            longitude: -122.25,
            name: Some("Cafe".to_string()),
            address: None,
        },
    )
    .to_json();
    assert_eq!(location["location"]["latitude"], "37.5");
    assert_eq!(location["location"]["longitude"], "-122.25");

    let reaction = OutgoingMessage::new(
        "1",
        MessageContent::Reaction {
            message_id: WAMID.to_string(),
            emoji: "😀".to_string(),
        },
    )
    .to_json();
    assert_eq!(reaction["reaction"]["emoji"], "😀");

    let buttons = OutgoingMessage::new(
        "1",
        MessageContent::Buttons {
            body: "Pick".to_string(),
            footer: Some("f".to_string()),
            buttons: vec![InteractiveButton {
                id: "a".to_string(),
                title: "Yes".to_string(),
            }],
        },
    )
    .to_json();
    assert_eq!(buttons["interactive"]["type"], "button");
    assert_eq!(
        buttons["interactive"]["action"]["buttons"][0],
        json!({"type":"reply","reply":{"id":"a","title":"Yes"}})
    );

    let list = OutgoingMessage::new(
        "1",
        MessageContent::List {
            body: "Pick".to_string(),
            footer: None,
            button: "Options".to_string(),
            sections: vec![ListSection {
                title: Some("S".to_string()),
                rows: vec![ListRow {
                    id: "r".to_string(),
                    title: "Row".to_string(),
                    description: Some("d".to_string()),
                }],
            }],
        },
    )
    .to_json();
    assert_eq!(list["interactive"]["type"], "list");
    assert_eq!(list["interactive"]["action"]["button"], "Options");
    assert_eq!(
        list["interactive"]["action"]["sections"][0]["rows"][0]["description"],
        "d"
    );
}

#[test]
fn a_message_meta_would_refuse_for_its_shape_is_refused_before_any_request() {
    let code = |m: &OutgoingMessage| check_message(m).unwrap_err().code;
    assert_eq!(code(&OutgoingMessage::text("", "x")), "recipient_missing");
    assert_eq!(code(&OutgoingMessage::text("1", " ")), "body_missing");
    assert_eq!(
        code(&OutgoingMessage::text("1", &"x".repeat(4097))),
        "body_too_long"
    );
    assert!(check_message(&OutgoingMessage::text("1", &"x".repeat(4096))).is_ok());

    let media = |m: MediaRef, caption: Option<String>| {
        OutgoingMessage::new("1", MessageContent::Image { media: m, caption })
    };
    assert_eq!(
        code(&media(MediaRef::Link("http://a/b.jpg".to_string()), None)),
        "media_link_not_https"
    );
    assert_eq!(
        code(&media(MediaRef::Id(String::new()), None)),
        "media_missing"
    );
    assert_eq!(
        code(&media(
            MediaRef::Id("1".to_string()),
            Some("x".repeat(1025))
        )),
        "caption_too_long"
    );

    let reaction = OutgoingMessage::new(
        "1",
        MessageContent::Reaction {
            message_id: "w".to_string(),
            emoji: "👍".to_string(),
        },
    )
    .replying_to("w2");
    assert_eq!(code(&reaction), "reaction_with_context");

    let button = |title: &str, n: usize| {
        OutgoingMessage::new(
            "1",
            MessageContent::Buttons {
                body: "b".to_string(),
                footer: None,
                buttons: (0..n)
                    .map(|i| InteractiveButton {
                        id: format!("id{i}"),
                        title: title.to_string(),
                    })
                    .collect(),
            },
        )
    };
    assert_eq!(code(&button("Yes", 4)), "buttons_count");
    assert_eq!(code(&button(&"t".repeat(21), 1)), "button_title");
    assert_eq!(code(&button("Same", 2)), "button_title_duplicate");

    let list = |sections: Vec<ListSection>| {
        OutgoingMessage::new(
            "1",
            MessageContent::List {
                body: "b".to_string(),
                footer: None,
                button: "o".to_string(),
                sections,
            },
        )
    };
    let row = |i: usize| ListRow {
        id: format!("r{i}"),
        title: "t".to_string(),
        description: None,
    };
    assert_eq!(
        code(&list(vec![ListSection {
            title: None,
            rows: (0..11).map(row).collect()
        }])),
        "list_rows"
    );
    assert_eq!(
        code(&list(vec![
            ListSection {
                title: Some("a".to_string()),
                rows: vec![row(1)]
            },
            ListSection {
                title: None,
                rows: vec![row(2)]
            }
        ])),
        "section_title_missing"
    );
}

#[tokio::test]
async fn a_refused_message_sends_no_request_and_a_bad_sender_id_is_refused() {
    let server = MockServer::start().await;
    let whatsapp = client(&server);
    let error = whatsapp
        .send(&token(), SENDER, &OutgoingMessage::text("1", ""))
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    let error = whatsapp
        .send(&token(), "../evil", &OutgoingMessage::text("1", "x"))
        .await
        .expect_err("refused");
    assert_eq!(error.code, "phone_number_id_invalid");
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

#[tokio::test]
async fn a_template_answer_keeps_its_message_status() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &path(),
        json(
            200,
            json!({"messaging_product":"whatsapp","messages":[{"id":WAMID,"message_status":"held_for_quality_assessment"}]}),
        ),
    )
    .await;
    let sent = client(&server)
        .send(
            &token(),
            SENDER,
            &OutgoingMessage::template("1", "t", "en", &[]),
        )
        .await
        .expect("sent");
    assert_eq!(sent.status.as_deref(), Some("held_for_quality_assessment"));
    assert_eq!(sent.wa_id, None);
}

#[tokio::test]
async fn an_answer_without_a_message_id_is_malformed_and_the_send_is_not_repeated() {
    let server = MockServer::start().await;
    mount(&server, "POST", &path(), json(200, json!({"messages": []}))).await;
    let error = client(&server)
        .send(&token(), SENDER, &OutgoingMessage::text("1", "x"))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "message_id_missing");
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1);
}

#[tokio::test]
async fn a_server_error_while_sending_is_an_unknown_outcome_and_is_sent_once() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &path(),
        json(
            500,
            json!({"error":{"message":"x","type":"OAuthException","code":2}}),
        ),
    )
    .await;
    let error = client(&server)
        .send(&token(), SENDER, &OutgoingMessage::text("1", "x"))
        .await
        .expect_err("error");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1);
}

#[tokio::test]
async fn a_message_is_marked_read_with_an_optional_typing_indicator() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &path(),
        json(200, json!({"success": true})),
    )
    .await;
    let whatsapp = client(&server);
    whatsapp
        .mark_read(&token(), SENDER, WAMID, false)
        .await
        .expect("read");
    whatsapp
        .mark_read(&token(), SENDER, WAMID, true)
        .await
        .expect("read");
    let sent = bodies(&server).await;
    assert_eq!(
        sent[0],
        json!({"messaging_product":"whatsapp","status":"read","message_id":WAMID})
    );
    assert_eq!(sent[1]["typing_indicator"], json!({"type":"text"}));
}

#[tokio::test]
async fn a_mark_read_answer_without_success_is_malformed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &path(),
        json(200, json!({"success": false})),
    )
    .await;
    let error = client(&server)
        .mark_read(&token(), SENDER, WAMID, false)
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "read_not_confirmed");
}

#[test]
fn reply_button_ids_must_be_unique_too() {
    let message = OutgoingMessage::new(
        "1",
        MessageContent::Buttons {
            body: "b".to_string(),
            footer: None,
            buttons: vec![
                InteractiveButton {
                    id: "same".to_string(),
                    title: "One".to_string(),
                },
                InteractiveButton {
                    id: "same".to_string(),
                    title: "Two".to_string(),
                },
            ],
        },
    );
    assert_eq!(
        check_message(&message).unwrap_err().code,
        "button_id_duplicate"
    );
}
