//! LinkedIn live: a short text post on a throwaway member, its state and metrics, then the post is
//! deleted. Two probes answer the open questions about LinkedIn's permissions; they only record
//! what LinkedIn answered, as UNCONFIRMED findings for a person to read.
//!
//! Needs `RELAY_LIVE_LINKEDIN_ACCESS_TOKEN` (scopes `openid profile w_member_social`),
//! `RELAY_LIVE_LINKEDIN_AUTHOR` (the member's `urn:li:person:...`) and
//! `RELAY_LIVE_LINKEDIN_VERSION` (the REST API version, `YYYYMM`).
//!
//! LinkedIn offers no private visibility for a member's post, so the test post is PUBLIC for the
//! few seconds before it is deleted: use a throwaway account.

use relay::error::Phase;
use relay::linkedin::errors::{Api, LinkedInEndpoints};
use relay::linkedin::identity::encode_component;
use relay::linkedin::publish::{PostContent, PostRequest};
use reqwest::Method;

use crate::common;
use crate::{findings, recorder};

const BASE: &str = "https://api.linkedin.com";

fn rest(call: relay::http::Call, version: &str) -> relay::http::Call {
    call.header("linkedin-version", version)
        .header("x-restli-protocol-version", "2.0.0")
}

#[tokio::test]
#[ignore = "live: needs RELAY_LIVE=1 and a throwaway LinkedIn member"]
async fn linkedin_text_post_state_metrics_then_delete() {
    let (Some(token), Some(author), Some(version)) = (
        common::require("RELAY_LIVE_LINKEDIN_ACCESS_TOKEN"),
        common::require("RELAY_LIVE_LINKEDIN_AUTHOR"),
        common::require("RELAY_LIVE_LINKEDIN_VERSION"),
    ) else {
        return;
    };
    let access = common::secret(token);
    let http = common::http();
    let api = Api::new(
        http.clone(),
        LinkedInEndpoints::production(),
        &version,
        access.clone(),
    )
    .expect("the client builds");

    let person = api.identity().await;
    println!("identity: {person:?}");
    let urn = api
        .create_post(&PostRequest {
            author: author.clone(),
            commentary: "Relay live test. This post is deleted right after.".to_string(),
            content: PostContent::TextOnly,
        })
        .await
        .expect("the post is created");
    println!("created {}", urn.public_url());

    let state = api.read_post(&urn.0).await;
    let metrics = api.fetch_post_metrics(&author, &urn.0).await;
    let (read, text) = common::probe(
        rest(
            http.request(
                "linkedin",
                Phase::Read,
                Method::GET,
                &format!("{BASE}/rest/posts/{}", encode_component(&urn.0)),
            )
            .bearer(&access),
            &version,
        ),
        relay::linkedin::errors::api_error,
    )
    .await;
    let _ = recorder::record("linkedin", "posts_get", read, &text);

    // Question 1: are the comment scopes (`w_member_social_feed`, `w_organization_social_feed`)
    // open to this app, or do they need LinkedIn's approval? A comment on a post that does not exist
    // answers 403 when the permission is missing and 404 or 422 when it is there.
    let ghost = encode_component("urn:li:share:7000000000000000000");
    let (comment, text) = common::probe(
        rest(
            http.request(
                "linkedin",
                Phase::Read,
                Method::POST,
                &format!("{BASE}/rest/socialActions/{ghost}/comments"),
            )
            .bearer(&access)
            .json(&serde_json::json!({ "actor": author, "message": { "text": "probe" } })),
            &version,
        ),
        relay::linkedin::errors::api_error,
    )
    .await;
    let _ = recorder::record("linkedin", "comment_probe", comment, &text);
    findings::from_status(
        "linkedin",
        "comment scopes (w_member_social_feed / organization scopes need approval?)",
        comment,
        "403 would mean the permission is missing for this token; 404 or 422 would mean it is accepted",
    );

    // Question 2: does reading a document answer 403 for this app? A document that does not exist
    // answers 404 when the call is allowed.
    let (document, text) = common::probe(
        rest(
            http.request(
                "linkedin",
                Phase::Read,
                Method::GET,
                &format!(
                    "{BASE}/rest/documents/{}",
                    encode_component("urn:li:document:D0000000000")
                ),
            )
            .bearer(&access),
            &version,
        ),
        relay::linkedin::errors::api_error,
    )
    .await;
    let _ = recorder::record("linkedin", "document_get_probe", document, &text);
    findings::from_status(
        "linkedin",
        "documents GET (403 for this app?)",
        document,
        "403 would mean the document read is not allowed; 404 would mean it is allowed and the id is unknown",
    );

    let (deleted, body) = common::probe(
        rest(
            http.request(
                "linkedin",
                Phase::Commit,
                Method::DELETE,
                &format!("{BASE}/rest/posts/{}", encode_component(&urn.0)),
            )
            .bearer(&access),
            &version,
        ),
        relay::linkedin::errors::api_error,
    )
    .await;
    findings::from_status("linkedin", "delete the test post", deleted, &body);

    println!("state: {state:?}");
    println!("metrics: {metrics:?}");
    assert!(state.is_ok(), "{state:?}");
    assert_eq!(
        deleted, 204,
        "the test post was not deleted: delete {} by hand",
        urn.0
    );
}
