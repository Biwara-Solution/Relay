//! Y4: finding the member's channel.

use std::sync::Arc;

use relay::clock::SystemClock;
use relay::error::ErrorClass;
use relay::youtube::{DiscoveredAccount, YouTube, YouTubeEndpoints};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::data::{assert_no_secrets, bearer, fixture, query_of, token};
use crate::support::fast_http;

async fn serve(status: u16, fixture_name: &str) -> (MockServer, YouTube) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/youtube/v3/channels"))
        .respond_with(
            ResponseTemplate::new(status).set_body_raw(fixture(fixture_name), "application/json"),
        )
        .mount(&server)
        .await;
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    );
    (server, yt)
}

#[tokio::test]
async fn q_y4_the_channel_is_the_account() {
    let (server, yt) = serve(200, "y4_channels.json").await;
    let found = yt.discover(&token()).await.expect("channels");
    assert_eq!(
        found,
        vec![DiscoveredAccount {
            id: "UC-test-channel".to_string(),
            display_name: "Test Channel".to_string(),
            handle: "@testchannel".to_string(),
        }]
    );
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    let query = query_of(&format!("?{}", seen[0].url.query().unwrap_or("")));
    assert_eq!(query.get("part").map(String::as_str), Some("snippet"));
    assert_eq!(query.get("mine").map(String::as_str), Some("true"));
    assert_eq!(
        seen[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        bearer()
    );
}

#[tokio::test]
async fn q_y4_a_channel_without_a_title_or_url_still_has_a_name() {
    let (_server, yt) = serve(200, "y4_channels_two.json").await;
    let found = yt.discover(&token()).await.expect("channels");
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].handle, "@one");
    assert_eq!(found[1].id, "UC-two");
    assert_eq!(found[1].display_name, "UC-two");
    assert_eq!(found[1].handle, "");
}

#[tokio::test]
async fn q_y4_no_channel() {
    // Google leaves `items` out when the member has no channel; an empty list is the same.
    let (_server, yt) = serve(200, "y4_channels_none.json").await;
    let error = yt.discover(&token()).await.unwrap_err();
    assert_eq!(error.code, "no_channel");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.nothing_created());
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"items": []})))
        .mount(&server)
        .await;
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    );
    assert_eq!(yt.discover(&token()).await.unwrap_err().code, "no_channel");
}

#[tokio::test]
async fn q_y4_a_rejected_token_is_auth_expired_and_leaks_nothing() {
    let (_server, yt) = serve(401, "error_auth_with_secrets.json").await;
    let error = yt.discover(&token()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "auth_error");
    assert_no_secrets(&error.to_string());
    assert_no_secrets(&format!("{error:?}"));
}
