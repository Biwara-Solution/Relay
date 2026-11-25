//! Templates: checking a draft, creating, listing, reading and deleting.

use relay::error::ErrorClass;
use relay::whatsapp::{TemplateButton, TemplateCategory, TemplateDraft, check_template};
use serde_json::json;
use wiremock::MockServer;

use crate::{TOKEN, bodies, client, json, mount, requests, token};

const WABA: &str = "102290129340398";

fn draft() -> TemplateDraft {
    TemplateDraft {
        name: "order_confirmation".to_string(),
        language: "en_US".to_string(),
        category: TemplateCategory::Utility,
        header_text: Some("Order".to_string()),
        body: "Hi {{1}}, your order {{2}} is confirmed.".to_string(),
        body_examples: vec!["Jessica".to_string(), "SKBUP2-4CPIG9".to_string()],
        footer: Some("Thanks".to_string()),
        buttons: vec![
            TemplateButton::QuickReply {
                text: "Cancel".to_string(),
            },
            TemplateButton::Url {
                text: "Track".to_string(),
                url: "https://example.com/t/{{1}}".to_string(),
                example: Some("abc".to_string()),
            },
        ],
        allow_category_change: true,
    }
}

#[test]
fn the_draft_becomes_the_documented_request() {
    let body = draft().to_json();
    assert_eq!(body["name"], "order_confirmation");
    assert_eq!(body["category"], "UTILITY");
    assert_eq!(body["parameter_format"], "POSITIONAL");
    assert_eq!(body["allow_category_change"], true);
    let components = body["components"].as_array().unwrap();
    assert_eq!(
        components[0],
        json!({"type":"HEADER","format":"TEXT","text":"Order"})
    );
    assert_eq!(components[1]["type"], "BODY");
    assert_eq!(
        components[1]["example"],
        json!({"body_text": [["Jessica", "SKBUP2-4CPIG9"]]})
    );
    assert_eq!(components[2], json!({"type":"FOOTER","text":"Thanks"}));
    assert_eq!(components[3]["buttons"][0]["type"], "QUICK_REPLY");
    assert_eq!(components[3]["buttons"][1]["example"], json!(["abc"]));
}

#[test]
fn a_draft_meta_would_reject_for_its_shape_is_refused_before_any_request() {
    let code = |d: &TemplateDraft| check_template(d).unwrap_err().code;
    assert!(check_template(&draft()).is_ok());
    let mut d = draft();
    d.name = "Order Confirmation".to_string();
    assert_eq!(code(&d), "template_name_invalid");
    let mut d = draft();
    d.body = "x".repeat(1025);
    d.body_examples.clear();
    assert_eq!(code(&d), "template_body_invalid");
    let mut d = draft();
    d.body_examples.pop();
    assert_eq!(code(&d), "template_examples_mismatch");
    let mut d = draft();
    d.body = "Hi {{2}}".to_string();
    d.body_examples = vec!["a".to_string()];
    assert_eq!(code(&d), "variable_gap");
    let mut d = draft();
    d.body = "Hi {{name}}".to_string();
    d.body_examples.clear();
    assert_eq!(code(&d), "variable_not_positional");
    let mut d = draft();
    d.header_text = Some("h".repeat(61));
    assert_eq!(code(&d), "template_header_invalid");
    let mut d = draft();
    d.header_text = Some("Hi {{1}}".to_string());
    assert_eq!(code(&d), "template_header_invalid");
    let mut d = draft();
    d.buttons = (0..11)
        .map(|i| TemplateButton::QuickReply {
            text: format!("b{i}"),
        })
        .collect();
    assert_eq!(code(&d), "template_buttons_count");
    let mut d = draft();
    d.buttons = (0..3)
        .map(|i| TemplateButton::Url {
            text: format!("u{i}"),
            url: "https://example.com".to_string(),
            example: None,
        })
        .collect();
    assert_eq!(code(&d), "template_buttons_kind");
    let mut d = draft();
    d.buttons = vec![TemplateButton::Url {
        text: "Track".to_string(),
        url: "https://example.com/t/{{1}}".to_string(),
        example: None,
    }];
    assert_eq!(code(&d), "template_button_invalid");
    let mut d = draft();
    d.buttons = vec![TemplateButton::QuickReply {
        text: "x".repeat(26),
    }];
    assert_eq!(code(&d), "template_button_invalid");
}

#[tokio::test]
async fn a_template_is_created_and_sent_once() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{WABA}/message_templates"),
        json(
            200,
            json!({"id":"990","status":"PENDING","category":"UTILITY"}),
        ),
    )
    .await;
    let made = client(&server)
        .create_template(&token(), WABA, &draft())
        .await
        .expect("created");
    assert_eq!(made.id, "990");
    assert_eq!(made.status, "PENDING");
    assert_eq!(bodies(&server).await[0]["name"], "order_confirmation");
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
async fn a_duplicate_name_is_a_refusal_and_is_not_repeated() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{WABA}/message_templates"),
        json(
            400,
            json!({"error":{"message":"dup","type":"OAuthException","code":100,"error_subcode":2388024}}),
        ),
    )
    .await;
    let error = client(&server)
        .create_template(&token(), WABA, &draft())
        .await
        .expect_err("duplicate");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "meta_100_2388024");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn templates_are_listed_with_status_quality_and_a_next_cursor() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{WABA}/message_templates"),
        json(
            200,
            json!({"data":[
                {"id":"1","name":"a","language":"en_US","category":"UTILITY","status":"APPROVED",
                 "quality_score":{"score":"GREEN"},"components":[{"type":"BODY","text":"x"}]},
                {"id":"2","name":"b","language":"id","category":"MARKETING","status":"REJECTED",
                 "rejected_reason":"PROMOTIONAL"},
                {"id":"3","name":"c","status":"PAUSED","rejected_reason":"NONE"},
                {"name":"no id"}
            ],"paging":{"cursors":{"before":"B","after":"A1"},"next":"https://x"}}),
        ),
    )
    .await;
    let page = client(&server)
        .list_templates(&token(), WABA, Some("approved"), 0, None)
        .await
        .expect("page");
    assert_eq!(page.templates.len(), 3);
    assert_eq!(page.templates[0].quality.as_deref(), Some("GREEN"));
    assert_eq!(
        page.templates[1].rejected_reason.as_deref(),
        Some("PROMOTIONAL")
    );
    assert_eq!(page.templates[2].rejected_reason, None);
    assert_eq!(page.next_cursor.as_deref(), Some("A1"));
    let q = requests(&server).await[0]
        .url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(q["status"], "approved");
    assert_eq!(q["limit"], "1");
}

#[tokio::test]
async fn one_template_is_read_and_deleted_by_name_and_id() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/990",
        json(200, json!({"id":"990","name":"a","status":"APPROVED"})),
    )
    .await;
    mount(
        &server,
        "DELETE",
        &format!("/v27.0/{WABA}/message_templates"),
        json(200, json!({"success": true})),
    )
    .await;
    let whatsapp = client(&server);
    assert_eq!(
        whatsapp
            .get_template(&token(), "990")
            .await
            .expect("template")
            .status,
        "APPROVED"
    );
    whatsapp
        .delete_template(&token(), WABA, "a", Some("990"))
        .await
        .expect("deleted");
    let q = requests(&server)
        .await
        .last()
        .unwrap()
        .url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(q["name"], "a");
    assert_eq!(q["hsm_id"], "990");
    assert_eq!(
        whatsapp
            .delete_template(&token(), WABA, "", None)
            .await
            .expect_err("refused")
            .code,
        "template_name_invalid"
    );
}

#[test]
fn variables_are_strict_and_quick_replies_must_be_grouped() {
    let code = |d: &TemplateDraft| check_template(d).unwrap_err().code;
    for body in ["Hi {{ 1 }}", "Hi {{01}}", "Hi {{+1}}", "Hi {{}}"] {
        let mut d = draft();
        d.body = body.to_string();
        d.body_examples = vec!["a".to_string()];
        assert_eq!(code(&d), "variable_not_positional", "{body}");
    }
    let quick = |t: &str| TemplateButton::QuickReply {
        text: t.to_string(),
    };
    let url = TemplateButton::Url {
        text: "Open".to_string(),
        url: "https://example.com".to_string(),
        example: None,
    };
    let mut d = draft();
    d.buttons = vec![quick("a"), url.clone(), quick("b")];
    assert_eq!(code(&d), "template_buttons_order");
    for ok in [
        vec![quick("a"), quick("b"), url.clone()],
        vec![url.clone(), quick("a"), quick("b")],
    ] {
        d.buttons = ok;
        assert!(check_template(&d).is_ok());
    }
}
