//! I1 to I4: the authorize URL, the two-step code exchange, the self-refreshing token and what a
//! revoked token does to the account.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use relay::clock::{Clock, SystemClock};
use relay::error::ErrorClass;
use relay::instagram::{Instagram, InstagramEndpoints};
use relay::token::{
    AccountKey, Credential, ManagerConfig, OAuthTokens, Refresher, TokenError, TokenManager,
    TokenMeta,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::support::store::{ManualClock, MemoryTokenStore};
use crate::support::{fast_http, fast_http_with};
use crate::{
    CLIENT_SECRET, REDIRECT, TOKEN, USER, app, assert_no_secrets, client, form, json, mount, query,
    seen,
};

const SHORT: &str = "/api/oauth/access_token";

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 2, 0, 0).unwrap()
}

fn account() -> AccountKey {
    AccountKey("acct-1".to_string())
}

fn stored() -> Credential {
    Credential::OAuth(OAuthTokens {
        access_token: relay::secret::Secret::new(TOKEN.to_string()),
        refresh_token: None,
        open_id: Some(USER.to_string()),
    })
}

fn expired_store(clock: &Arc<ManualClock>) -> Arc<MemoryTokenStore> {
    let store = Arc::new(MemoryTokenStore::new(clock.clone()));
    store.insert(
        &account(),
        stored(),
        TokenMeta {
            access_expires_at: Some(start() - chrono::Duration::seconds(10)),
            refresh_expires_at: None,
            scopes: vec!["instagram_business_basic".to_string()],
            refreshable: true,
        },
    );
    store
}

#[test]
fn i1_the_authorize_url_is_on_instagram_com_with_comma_separated_scopes() {
    let instagram = Instagram::new(
        fast_http(),
        InstagramEndpoints::production(),
        Arc::new(SystemClock),
    );
    let url = instagram
        .authorize_url(&app(), REDIRECT, "st4te")
        .expect("url");
    assert_eq!(
        url,
        "https://www.instagram.com/oauth/authorize?response_type=code&client_id=app-1\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fcb\
         &scope=instagram_business_basic%2Cinstagram_business_content_publish\
         %2Cinstagram_business_manage_comments%2Cinstagram_business_manage_insights\
         &state=st4te"
    );
}

#[tokio::test]
async fn i2_i3_the_code_is_traded_for_a_short_token_and_that_for_a_sixty_day_one() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        SHORT,
        json(
            200,
            json!({"data":[{"access_token":"ig-SHORT-token","user_id":17841400000000000u64,
                            "permissions":"instagram_business_basic,instagram_business_content_publish"}]}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/access_token",
        json(
            200,
            json!({"access_token":"ig-LONG-token","token_type":"bearer","expires_in":5183944}),
        ),
    )
    .await;
    let grant = client(&server)
        .exchange_code(&app(), REDIRECT, "the-code")
        .await
        .expect("grant");
    assert_eq!(grant.access_token.expose(), "ig-LONG-token");
    assert_eq!(grant.expires_in, Some(5_183_944));
    assert_eq!(grant.open_id.as_deref(), Some(USER));
    assert!(grant.refresh_token.is_none());
    assert_eq!(
        grant.scope,
        vec![
            "instagram_business_basic".to_string(),
            "instagram_business_content_publish".to_string()
        ]
    );
    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 2);
    let first = form(&requests[0]);
    assert_eq!(first["client_id"], "app-1");
    assert_eq!(first["client_secret"], CLIENT_SECRET);
    assert_eq!(first["grant_type"], "authorization_code");
    assert_eq!(first["redirect_uri"], REDIRECT);
    assert_eq!(first["code"], "the-code");
    let second = query(&requests[1]);
    assert_eq!(second["grant_type"], "ig_exchange_token");
    assert_eq!(second["client_secret"], CLIENT_SECRET);
    assert_eq!(second["access_token"], "ig-SHORT-token");
}

#[tokio::test]
async fn i2_the_older_flat_answer_and_a_text_user_id_are_read() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        SHORT,
        json(
            200,
            json!({"access_token":"ig-SHORT-token","user_id":"17841400000000000"}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/access_token",
        json(
            200,
            json!({"access_token":"ig-LONG-token","expires_in":"5183944"}),
        ),
    )
    .await;
    let grant = client(&server)
        .exchange_code(&app(), REDIRECT, "c")
        .await
        .expect("grant");
    assert_eq!(grant.open_id.as_deref(), Some(USER));
    assert_eq!(grant.expires_in, Some(5_183_944));
    assert!(grant.scope.is_empty());
}

#[tokio::test]
async fn i2_a_spent_code_is_refused_and_the_second_call_is_never_made() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        SHORT,
        json(
            400,
            json!({"error_type":"OAuthException","code":400,
                   "error_message":"Matching code was not found or was already used"}),
        ),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "spent")
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "meta_400");
    assert_eq!(seen(&server).await, vec![format!("POST {SHORT}")]);
    assert_no_secrets(&error.to_string());
}

#[tokio::test]
async fn i3_a_failed_long_token_call_is_an_error_without_secrets() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        SHORT,
        json(
            200,
            json!({"data":[{"access_token":"ig-SHORT-token","user_id":1}]}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/access_token",
        json(
            400,
            json!({"error":{"message":"bad ig-SHORT-token and IG-APP-SECRET-xyz","type":"OAuthException","code":100}}),
        ),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "c")
        .await
        .expect_err("refused");
    assert_no_secrets(&error.to_string());
}

#[tokio::test]
async fn i4_the_access_token_refreshes_itself_and_the_user_id_is_kept() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/refresh_access_token"))
        .respond_with(json(
            200,
            json!({"access_token":"ig-new-token","token_type":"bearer","expires_in":5184000}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let clock = Arc::new(ManualClock::new(start()));
    let store = expired_store(&clock);
    let instagram = Instagram::new(
        fast_http_with(clock.clone()),
        InstagramEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let fresh = manager
        .fresh(&account(), &instagram.refresher())
        .await
        .expect("fresh");
    let Credential::OAuth(tokens) = &fresh.credential else {
        panic!("an OAuth credential");
    };
    assert_eq!(tokens.access_token.expose(), "ig-new-token");
    assert!(tokens.refresh_token.is_none());
    assert_eq!(tokens.open_id.as_deref(), Some(USER));
    let kept = store.get(&account()).expect("stored");
    assert!(kept.meta.refreshable);
    assert_eq!(
        kept.meta.access_expires_at,
        Some(clock.now() + chrono::Duration::seconds(5_184_000))
    );
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["grant_type"], "ig_refresh_token");
    assert_eq!(q["access_token"], TOKEN);
}

#[tokio::test]
async fn i4_a_revoked_token_is_auth_expired_and_flags_the_account() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/refresh_access_token",
        json(
            400,
            json!({"error":{"message":"Error validating access token","type":"OAuthException",
                            "code":190,"error_subcode":463}}),
        ),
    )
    .await;
    let clock = Arc::new(ManualClock::new(start()));
    let instagram = Instagram::new(
        fast_http_with(clock.clone()),
        InstagramEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let refresher = instagram.refresher();
    let error = refresher.refresh(&stored()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "meta_190_463");
    let store = expired_store(&clock);
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let result = manager.fresh(&account(), &refresher).await;
    assert_eq!(result.unwrap_err(), TokenError::ReauthRequired);
    assert_eq!(store.reauth(&account()).as_deref(), Some("meta_190_463"));
}

#[tokio::test]
async fn the_profile_prefers_user_id_and_falls_back_to_id() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/me",
        json(
            200,
            json!({"id":"999","user_id":17841400000000000u64,"username":"relay_test",
                   "name":"Relay Test","account_type":"BUSINESS"}),
        ),
    )
    .await;
    let found = client(&server)
        .discover(&crate::token())
        .await
        .expect("profile");
    assert_eq!(found.id, USER);
    assert_eq!(found.username, "relay_test");
    assert_eq!(found.account_type, "BUSINESS");
    let q = query(&server.received_requests().await.expect("recorded")[0]);
    assert_eq!(q["fields"], "user_id,username,name,account_type");
    assert_eq!(q["access_token"], TOKEN);

    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/me",
        json(200, json!({"id":"999","username":"x"})),
    )
    .await;
    assert_eq!(
        client(&server)
            .discover(&crate::token())
            .await
            .expect("profile")
            .id,
        "999"
    );
}
