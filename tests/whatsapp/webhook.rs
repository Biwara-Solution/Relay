//! The webhook: the handshake, the signature, and the notification payload.

use relay::meta::webhook::hmac_sha256;
use relay::whatsapp::webhook::{
    DeliveryStatus, InboundKind, WebhookEvent, parse, verify_challenge, verify_signature,
};
use serde_json::json;

fn wrap(value: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "object": "whatsapp_business_account",
        "entry": [{"id": "102290129340398", "changes": [{"field": "messages", "value": value}]}]
    }))
    .unwrap()
}

fn metadata() -> serde_json::Value {
    json!({"display_phone_number": "15550783881", "phone_number_id": "106540352242922"})
}

#[test]
fn the_handshake_answers_the_challenge_only_for_the_right_token() {
    assert_eq!(
        verify_challenge("subscribe", "mine", "1158201444", "mine"),
        Some("1158201444".to_string())
    );
    assert_eq!(verify_challenge("subscribe", "other", "1", "mine"), None);
    assert_eq!(verify_challenge("unsubscribe", "mine", "1", "mine"), None);
}

#[test]
fn the_signature_is_checked_on_the_raw_body() {
    let body = wrap(json!({"messaging_product": "whatsapp", "metadata": metadata()}));
    let secret = "app-secret";
    let header = format!(
        "sha256={}",
        hex::encode(hmac_sha256(secret.as_bytes(), &body))
    );
    assert!(verify_signature(secret, &body, &header));
    let mut tampered = body.clone();
    tampered.push(b' ');
    assert!(!verify_signature(secret, &tampered, &header));
    assert!(!verify_signature("wrong", &body, &header));
}

#[test]
fn a_text_message_with_its_contact_and_a_reply_context() {
    let body = wrap(json!({
        "messaging_product": "whatsapp",
        "metadata": metadata(),
        "contacts": [{"profile": {"name": "Ana"}, "wa_id": "16505551234"}],
        "messages": [{
            "from": "16505551234",
            "id": "wamid.A",
            "timestamp": "1749416383",
            "type": "text",
            "text": {"body": "Does it come in another color?"},
            "context": {"from": "15550783881", "id": "wamid.PREV"}
        }]
    }));
    let events = parse(&body).expect("parsed");
    assert_eq!(events.len(), 1);
    let WebhookEvent::Message(m) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(m.id, "wamid.A");
    assert_eq!(m.from.as_deref(), Some("16505551234"));
    assert_eq!(m.timestamp, 1_749_416_383);
    assert_eq!(m.contact_name.as_deref(), Some("Ana"));
    assert_eq!(m.phone_number_id, "106540352242922");
    assert_eq!(m.account_id, "102290129340398");
    assert_eq!(m.context_message_id.as_deref(), Some("wamid.PREV"));
    assert_eq!(
        m.kind,
        InboundKind::Text {
            body: "Does it come in another color?".to_string()
        }
    );
    assert_eq!(events[0].dedupe_key(), "wamid.A");
}

#[test]
fn a_user_without_a_phone_number_is_known_by_the_scoped_id() {
    let body = wrap(json!({
        "metadata": metadata(),
        "contacts": [{"profile": {"name": "Bo"}, "user_id": "US.123"}],
        "messages": [{"from_user_id": "US.123", "id": "wamid.B", "timestamp": "5", "type": "text",
                      "text": {"body": "hi"}}]
    }));
    let events = parse(&body).expect("parsed");
    let WebhookEvent::Message(m) = &events[0] else {
        panic!()
    };
    assert_eq!(m.from, None);
    assert_eq!(m.from_user_id.as_deref(), Some("US.123"));
    assert_eq!(m.contact_name.as_deref(), Some("Bo"));
}

#[test]
fn interactive_replies_are_read() {
    let body = wrap(json!({
        "metadata": metadata(),
        "messages": [
            {"from":"1","id":"w1","timestamp":"1","type":"interactive",
             "context":{"from":"2","id":"wamid.BTN"},
             "interactive":{"type":"button_reply","button_reply":{"id":"cancel-button","title":"Cancel"}}},
            {"from":"1","id":"w2","timestamp":"2","type":"interactive",
             "interactive":{"type":"list_reply","list_reply":{"id":"priority_express","title":"Priority Mail Express","description":"Next Day to 2 Days"}}}
        ]
    }));
    let events = parse(&body).expect("parsed");
    let kinds: Vec<_> = events
        .iter()
        .map(|e| match e {
            WebhookEvent::Message(m) => m.kind.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds[0],
        InboundKind::ButtonReply {
            id: "cancel-button".to_string(),
            title: "Cancel".to_string()
        }
    );
    assert_eq!(
        kinds[1],
        InboundKind::ListReply {
            id: "priority_express".to_string(),
            title: "Priority Mail Express".to_string(),
            description: Some("Next Day to 2 Days".to_string())
        }
    );
}

#[test]
fn an_unsupported_message_keeps_its_errors_and_an_untyped_kind_keeps_its_raw_json() {
    let body = wrap(json!({
        "metadata": metadata(),
        "messages": [
            {"from":"1","id":"w1","timestamp":"1","type":"unsupported",
             "unsupported":{"type":"edit"},
             "errors":[{"code":131051,"title":"Message type unknown","message":"Message type unknown",
                        "error_data":{"details":"Message type is not currently supported"}}]},
            {"from":"1","id":"w2","timestamp":"2","type":"contacts","contacts":[{"name":{"formatted_name":"Barbara"}}]}
        ]
    }));
    let events = parse(&body).expect("parsed");
    let WebhookEvent::Message(first) = &events[0] else {
        panic!()
    };
    match &first.kind {
        InboundKind::Unsupported { what, errors } => {
            assert_eq!(what, "edit");
            assert_eq!(errors[0].code, 131_051);
            assert_eq!(
                errors[0].details.as_deref(),
                Some("Message type is not currently supported")
            );
        }
        other => panic!("{other:?}"),
    }
    let WebhookEvent::Message(second) = &events[1] else {
        panic!()
    };
    match &second.kind {
        InboundKind::Other { kind, raw } => {
            assert_eq!(kind, "contacts");
            assert_eq!(raw["contacts"][0]["name"]["formatted_name"], "Barbara");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn statuses_are_read_with_pricing_and_a_failure_with_its_error() {
    let body = wrap(json!({
        "metadata": metadata(),
        "statuses": [
            {"id":"wamid.S","status":"sent","timestamp":"1750030073","recipient_id":"16505551234",
             "conversation":{"id":"c","origin":{"type":"marketing"}},
             "pricing":{"billable":true,"pricing_model":"PMP","type":"regular","category":"marketing"}},
            {"id":"wamid.S","status":"delivered","timestamp":"1750030080","recipient_id":"16505551234"},
            {"id":"wamid.F","status":"failed","timestamp":"1750030090","recipient_id":"16505551234",
             "errors":[{"code":131049,"title":"This message was not delivered to maintain healthy ecosystem engagement.",
                        "error_data":{"details":"In order to maintain a healthy ecosystem engagement, the message failed to be delivered."}}]}
        ]
    }));
    let events = parse(&body).expect("parsed");
    let statuses: Vec<_> = events
        .iter()
        .map(|e| match e {
            WebhookEvent::Status(s) => s.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(statuses[0].status, DeliveryStatus::Sent);
    assert_eq!(statuses[0].pricing_category.as_deref(), Some("marketing"));
    assert_eq!(statuses[0].billable, Some(true));
    assert_eq!(statuses[1].status, DeliveryStatus::Delivered);
    assert_eq!(statuses[2].status, DeliveryStatus::Failed);
    assert_eq!(statuses[2].errors[0].code, 131_049);
    // The same message goes through several statuses: the key tells them apart.
    assert_ne!(events[0].dedupe_key(), events[1].dedupe_key());
    assert_eq!(events[0].dedupe_key(), "wamid.S:sent");
}

#[test]
fn other_objects_and_fields_give_no_events_and_a_body_that_is_not_json_is_an_error() {
    assert!(
        parse(br#"{"object":"instagram","entry":[]}"#)
            .expect("ok")
            .is_empty()
    );
    let other_field = serde_json::to_vec(&json!({
        "object": "whatsapp_business_account",
        "entry": [{"id":"1","changes":[{"field":"account_alerts","value":{}}]}]
    }))
    .unwrap();
    assert!(parse(&other_field).expect("ok").is_empty());
    assert_eq!(parse(b"not json").unwrap_err().code, "webhook_not_json");
}

#[test]
fn a_batch_of_updates_is_returned_in_order() {
    let body = wrap(json!({
        "metadata": metadata(),
        "messages": [
            {"from":"1","id":"a","timestamp":"1","type":"text","text":{"body":"1"}},
            {"from":"1","id":"b","timestamp":"2","type":"text","text":{"body":"2"}}
        ],
        "statuses": [{"id":"c","status":"read","timestamp":"3"}]
    }));
    let keys: Vec<String> = parse(&body)
        .expect("parsed")
        .iter()
        .map(WebhookEvent::dedupe_key)
        .collect();
    assert_eq!(keys, ["a", "b", "c:read"]);
}

#[test]
fn media_messages_a_template_reply_a_reaction_and_a_location_are_typed() {
    let body = wrap(json!({
        "metadata": metadata(),
        "messages": [
            {"from":"1","id":"i","timestamp":"1","type":"image",
             "image":{"caption":"Look","mime_type":"image/jpeg","sha256":"h1","id":"9","url":"u"}},
            {"from":"1","id":"a","timestamp":"2","type":"audio",
             "audio":{"mime_type":"audio/ogg; codecs=opus","sha256":"h2","id":"8","voice":true}},
            {"from":"1","id":"v","timestamp":"3","type":"video",
             "video":{"mime_type":"video/mp4","sha256":"h3","id":"7"}},
            {"from":"1","id":"d","timestamp":"4","type":"document",
             "document":{"filename":"o.pdf","mime_type":"application/pdf","sha256":"h4","id":"6","caption":"c"}},
            {"from":"1","id":"s","timestamp":"5","type":"sticker",
             "sticker":{"mime_type":"image/webp","sha256":"h5","id":"5","animated":true}},
            {"from":"1","id":"b","timestamp":"6","type":"button",
             "context":{"from":"2","id":"wamid.TPL"},"button":{"payload":"STOP","text":"Stop"}},
            {"from":"1","id":"r","timestamp":"7","type":"reaction",
             "reaction":{"message_id":"wamid.X","emoji":"😀"}},
            {"from":"1","id":"r2","timestamp":"8","type":"reaction","reaction":{"message_id":"wamid.X"}},
            {"from":"1","id":"l","timestamp":"9","type":"location",
             "location":{"latitude":37.5,"longitude":-122.25,"name":"Cafe","address":"1 Way"}}
        ]
    }));
    let kinds: Vec<InboundKind> = parse(&body)
        .expect("parsed")
        .into_iter()
        .map(|e| match e {
            WebhookEvent::Message(m) => m.kind,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        kinds[0],
        InboundKind::Image {
            id: "9".to_string(),
            mime_type: "image/jpeg".to_string(),
            sha256: "h1".to_string(),
            caption: Some("Look".to_string())
        }
    );
    assert!(matches!(&kinds[1], InboundKind::Audio { voice: true, .. }));
    assert!(matches!(
        &kinds[2],
        InboundKind::Video { caption: None, .. }
    ));
    assert!(matches!(
        &kinds[3],
        InboundKind::Document { filename: Some(f), .. } if f == "o.pdf"
    ));
    assert!(matches!(
        &kinds[4],
        InboundKind::Sticker { animated: true, .. }
    ));
    assert_eq!(
        kinds[5],
        InboundKind::TemplateReply {
            payload: "STOP".to_string(),
            text: "Stop".to_string()
        }
    );
    assert_eq!(
        kinds[6],
        InboundKind::Reaction {
            message_id: "wamid.X".to_string(),
            emoji: Some("😀".to_string())
        }
    );
    assert_eq!(
        kinds[7],
        InboundKind::Reaction {
            message_id: "wamid.X".to_string(),
            emoji: None
        }
    );
    assert_eq!(
        kinds[8],
        InboundKind::Location {
            latitude: 37.5,
            longitude: -122.25,
            name: Some("Cafe".to_string()),
            address: Some("1 Way".to_string())
        }
    );
}

#[test]
fn template_status_and_quality_notifications_are_read() {
    let status = serde_json::to_vec(&json!({
        "object": "whatsapp_business_account",
        "entry": [{"id": "102290129340398", "time": 1, "changes": [
            {"field": "message_template_status_update", "value": {
                "event": "REJECTED", "message_template_id": 1234567890,
                "message_template_name": "order_confirmation",
                "message_template_language": "en-US", "reason": "INVALID_FORMAT",
                "message_template_category": "UTILITY"}},
            {"field": "message_template_status_update", "value": {
                "event": "APPROVED", "message_template_id": 55,
                "message_template_name": "ok", "message_template_language": "id", "reason": "NONE"}},
            {"field": "message_template_quality_update", "value": {
                "previous_quality_score": "GREEN", "new_quality_score": "YELLOW",
                "message_template_id": 55, "message_template_name": "ok",
                "message_template_language": "id"}},
            {"field": "phone_number_quality_update", "value": {"event": "THROUGHPUT_UPGRADE"}}
        ]}]
    }))
    .unwrap();
    let events = parse(&status).expect("parsed");
    assert_eq!(events.len(), 3);
    let WebhookEvent::TemplateStatus(first) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(first.event, "REJECTED");
    assert_eq!(first.template_id, "1234567890");
    assert_eq!(first.reason.as_deref(), Some("INVALID_FORMAT"));
    assert_eq!(first.category.as_deref(), Some("UTILITY"));
    let WebhookEvent::TemplateStatus(second) = &events[1] else {
        panic!()
    };
    assert_eq!(second.reason, None);
    let WebhookEvent::TemplateQuality(quality) = &events[2] else {
        panic!()
    };
    assert_eq!(quality.previous_quality, "GREEN");
    assert_eq!(quality.new_quality, "YELLOW");
    assert_eq!(events[0].dedupe_key(), "template:1234567890:REJECTED:1");
    assert_eq!(events[2].dedupe_key(), "template:55:quality:YELLOW:1");
}

#[test]
fn a_template_that_returns_to_a_status_gets_a_new_dedupe_key() {
    let at = |time: i64| {
        serde_json::to_vec(&json!({
            "object": "whatsapp_business_account",
            "entry": [{"id": "1", "time": time, "changes": [
                {"field": "message_template_status_update", "value": {
                    "event": "APPROVED", "message_template_id": 7,
                    "message_template_name": "t", "message_template_language": "en"}}
            ]}]
        }))
        .unwrap()
    };
    let key = |time: i64| parse(&at(time)).expect("parsed")[0].dedupe_key();
    assert_ne!(key(100), key(200));
    // The same notification delivered again is still the same event.
    assert_eq!(key(100), key(100));
}
