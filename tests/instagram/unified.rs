//! Unified login (Facebook Login for Business): the endpoints, the account lookups and that the same
//! publish flow runs on the Facebook Graph host. Modelled on the documentation, not checked live.

use relay::instagram::{InstagramEndpoints, UNIFIED_SCOPES};
use serde_json::json;

use crate::{USER, client, json, mount, query, token};

#[test]
fn the_unified_endpoints_are_the_facebook_graph_host() {
    let e = InstagramEndpoints::unified();
    assert_eq!(e.api_base, "https://graph.facebook.com");
    assert_eq!(e.version, "v27.0");
    assert!(e.authorize_url.starts_with("https://www.facebook.com/"));
    assert!(e.token_url.starts_with("https://graph.facebook.com/"));
}

#[test]
fn the_unified_scopes_are_the_facebook_names() {
    assert!(UNIFIED_SCOPES.contains(&"instagram_content_publish"));
    assert!(UNIFIED_SCOPES.contains(&"pages_show_list"));
    assert!(
        UNIFIED_SCOPES
            .iter()
            .all(|s| !s.starts_with("instagram_business_"))
    );
}

#[tokio::test]
async fn an_account_is_read_by_its_id() {
    let server = wiremock::MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{USER}"),
        json(
            200,
            json!({"id": USER, "username": "biwara", "name": "Biwara"}),
        ),
    )
    .await;
    let account = client(&server)
        .discover_account(&token(), USER)
        .await
        .expect("account");
    assert_eq!(account.id, USER);
    assert_eq!(account.username, "biwara");
    assert_eq!(account.account_type, "");
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["fields"], "id,username,name");
}

#[tokio::test]
async fn an_account_answer_without_an_id_is_malformed() {
    let server = wiremock::MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{USER}"),
        json(200, json!({"username": "x"})),
    )
    .await;
    let error = client(&server)
        .discover_account(&token(), USER)
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "profile_malformed");
}

#[tokio::test]
async fn the_connected_accounts_skip_pages_without_instagram() {
    let server = wiremock::MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/me/accounts",
        json(
            200,
            json!({"data":[
                {"id":"p1"},
                {"id":"p2","instagram_business_account":{"id":USER,"username":"biwara"}},
                {"id":"p3","instagram_business_account":{"username":"no id"}}
            ]}),
        ),
    )
    .await;
    let accounts = client(&server)
        .connected_accounts(&token())
        .await
        .expect("accounts");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id, USER);
    assert_eq!(accounts[0].username, "biwara");
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert!(q["fields"].starts_with("instagram_business_account"));
}

#[tokio::test]
async fn an_answer_without_a_data_list_is_malformed() {
    let server = wiremock::MockServer::start().await;
    mount(&server, "GET", "/v27.0/me/accounts", json(200, json!({}))).await;
    let error = client(&server)
        .connected_accounts(&token())
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "accounts_malformed");
}
