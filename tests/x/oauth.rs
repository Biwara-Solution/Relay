//! Connecting: the authorize URL, the code exchange, the refresh and the profile.

use base64::Engine;
use relay::error::ErrorClass;
use relay::oauth::Pkce;
use relay::token::{Credential, OAuthTokens, Refresher};
use serde_json::json;
use wiremock::MockServer;

use crate::{
    CLIENT_ID, CLIENT_SECRET, REDIRECT, TOKEN, app, client, form, json, mount, requests, token,
};

fn basic() -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{CLIENT_ID}:{CLIENT_SECRET}"))
    )
}

#[test]
fn the_authorize_url_has_pkce_and_the_five_scopes() {
    let server_less = relay::x::X::new(
        crate::support::fast_http(),
        relay::x::XEndpoints::production(),
        std::sync::Arc::new(relay::clock::SystemClock),
    );
    let pkce = Pkce::generate();
    let url = server_less
        .authorize_url(&app(), REDIRECT, "state-1", &pkce)
        .expect("url");
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.host_str(), Some("x.com"));
    let q: std::collections::BTreeMap<_, _> = parsed.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["redirect_uri"], REDIRECT);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["code_challenge"], pkce.challenge);
    assert_eq!(
        q["scope"],
        "tweet.read tweet.write users.read offline.access media.write"
    );
    assert!(!url.contains(CLIENT_SECRET));
}

#[tokio::test]
async fn the_code_is_traded_with_the_verifier_and_a_basic_header() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/oauth2/token",
        json(
            200,
            json!({"token_type":"bearer","expires_in":7200,"access_token":"AT","scope":"tweet.read tweet.write",
                   "refresh_token":"RT"}),
        ),
    )
    .await;
    let pkce = Pkce::from_verifier("verifier-123");
    let grant = client(&server)
        .exchange_code(&app(), REDIRECT, "the-code", &pkce)
        .await
        .expect("grant");
    assert_eq!(grant.access_token.expose(), "AT");
    assert_eq!(grant.refresh_token.as_ref().unwrap().expose(), "RT");
    assert_eq!(grant.expires_in, Some(7200));
    assert_eq!(grant.scope, ["tweet.read", "tweet.write"]);
    let request = &requests(&server).await[0];
    assert_eq!(
        request
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        basic()
    );
    let body = form(request);
    assert_eq!(body["grant_type"], "authorization_code");
    assert_eq!(body["code"], "the-code");
    assert_eq!(body["code_verifier"], "verifier-123");
    assert_eq!(body["redirect_uri"], REDIRECT);
    assert!(!body.contains_key("client_secret"));
}

#[tokio::test]
async fn a_spent_code_is_an_expired_grant_and_is_not_repeated() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/oauth2/token",
        json(400, json!({"error":"invalid_grant","error_description":"Value passed for the authorization code was invalid."})),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "c", &Pkce::from_verifier("v"))
        .await
        .expect_err("error");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "invalid_grant");
    assert_eq!(requests(&server).await.len(), 1);
    assert!(!error.message.contains(CLIENT_SECRET));
}

#[tokio::test]
async fn wrong_app_credentials_are_a_refusal_not_a_dead_grant() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/oauth2/token",
        json(401, json!({"title":"Unauthorized","type":"about:blank","status":401,"detail":"Unauthorized"})),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "c", &Pkce::from_verifier("v"))
        .await
        .expect_err("error");
    assert_eq!(error.class, ErrorClass::RuleRefused);
}

#[tokio::test]
async fn a_refresh_stores_the_new_tokens_and_keeps_the_old_refresh_token_when_none_comes() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/oauth2/token",
        json(
            200,
            json!({"access_token":"AT2","expires_in":7200,"scope":"tweet.read"}),
        ),
    )
    .await;
    let refresher = client(&server).refresher(app());
    let current = Credential::OAuth(OAuthTokens {
        access_token: token(),
        refresh_token: Some(relay::secret::Secret::new("RT-OLD".to_string())),
        open_id: Some("42".to_string()),
    });
    let (next, meta) = refresher.refresh(&current).await.expect("refreshed");
    let Credential::OAuth(tokens) = next else {
        panic!()
    };
    assert_eq!(tokens.access_token.expose(), "AT2");
    assert_eq!(tokens.refresh_token.unwrap().expose(), "RT-OLD");
    assert_eq!(tokens.open_id.as_deref(), Some("42"));
    assert!(meta.refreshable);
    assert!(meta.access_expires_at.is_some());
    let body = form(&requests(&server).await[0]);
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], "RT-OLD");
    assert_eq!(body["client_id"], CLIENT_ID);
}

#[tokio::test]
async fn a_rotated_refresh_token_is_stored_and_a_credential_without_one_is_not_refreshable() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/oauth2/token",
        json(
            200,
            json!({"access_token":"AT3","refresh_token":"RT-NEW","expires_in":7200}),
        ),
    )
    .await;
    let refresher = client(&server).refresher(app());
    let with = Credential::OAuth(OAuthTokens {
        access_token: token(),
        refresh_token: Some(relay::secret::Secret::new("RT-OLD".to_string())),
        open_id: None,
    });
    let (next, _) = refresher.refresh(&with).await.expect("refreshed");
    let Credential::OAuth(tokens) = next else {
        panic!()
    };
    assert_eq!(tokens.refresh_token.unwrap().expose(), "RT-NEW");
    let without = Credential::OAuth(OAuthTokens {
        access_token: token(),
        refresh_token: None,
        open_id: None,
    });
    assert_eq!(
        refresher
            .refresh(&without)
            .await
            .expect_err("no refresh")
            .code,
        "not_refreshable"
    );
}

#[tokio::test]
async fn the_profile_is_read_with_a_bearer_token() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/2/users/me",
        json(
            200,
            json!({"data":{"id":"2244994945","name":"Biwara","username":"biwarasolution"}}),
        ),
    )
    .await;
    let me = client(&server).discover(&token()).await.expect("me");
    assert_eq!(me.id, "2244994945");
    assert_eq!(me.username, "biwarasolution");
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
async fn a_dead_refresh_token_asks_the_member_to_connect_again() {
    use relay::token::Refresher;
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/oauth2/token",
        json(400, json!({"error":"invalid_request","error_description":"Value passed for the token was invalid."})),
    )
    .await;
    let current = Credential::OAuth(OAuthTokens {
        access_token: token(),
        refresh_token: Some(relay::secret::Secret::new("RT-DEAD".to_string())),
        open_id: None,
    });
    let error = client(&server)
        .refresher(app())
        .refresh(&current)
        .await
        .expect_err("dead");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    // The same answer to a code exchange is the app's or the request's fault, not a dead grant.
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "c", &Pkce::from_verifier("v"))
        .await
        .expect_err("bad request");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(
        requests(&server).await[0]
            .headers
            .get("accept")
            .unwrap()
            .to_str()
            .unwrap(),
        "application/json"
    );
}
