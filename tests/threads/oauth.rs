//! T1 to T4: the authorize URL, the two-step code exchange, the self-refreshing token and what a
//! revoked token does to the account.

use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use relay::clock::{Clock, SystemClock};
use relay::error::ErrorClass;
use relay::threads::{Threads, ThreadsEndpoints};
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
            scopes: vec!["threads_basic".to_string()],
            refreshable: true,
        },
    );
    store
}

#[test]
fn t1_the_authorize_url_is_on_threads_com_with_comma_separated_scopes() {
    let threads = Threads::new(
        fast_http(),
        ThreadsEndpoints::production(),
        Arc::new(SystemClock),
    );
    let url = threads
        .authorize_url(&app(), REDIRECT, "st4te")
        .expect("url");
    assert_eq!(
        url,
        "https://threads.com/oauth/authorize?response_type=code&client_id=app-1\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fcb\
         &scope=threads_basic%2Cthreads_content_publish%2Cthreads_read_replies\
         %2Cthreads_manage_replies%2Cthreads_manage_insights%2Cthreads_delete\
         &state=st4te"
    );
}

#[tokio::test]
async fn t2_t3_the_code_is_traded_for_a_short_token_and_that_for_a_sixty_day_one() {
    let server = MockServer::start().await;
    // `user_id` is a number in this answer, a string in another: both are read.
    mount(
        &server,
        "POST",
        "/oauth/access_token",
        json(
            200,
            json!({"access_token":"th-SHORT-token","token_type":"bearer","user_id":8675309}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/access_token",
        json(
            200,
            json!({"access_token":"th-LONG-token","token_type":"bearer","expires_in":5183944}),
        ),
    )
    .await;
    let grant = client(&server)
        .exchange_code(&app(), REDIRECT, "the-code")
        .await
        .expect("grant");
    assert_eq!(grant.access_token.expose(), "th-LONG-token");
    assert_eq!(grant.expires_in, Some(5_183_944));
    assert_eq!(grant.open_id.as_deref(), Some(USER));
    assert!(grant.refresh_token.is_none());
    assert!(grant.scope.is_empty());

    let requests = server.received_requests().await.expect("recorded");
    assert_eq!(requests.len(), 2);
    let first = form(&requests[0]);
    assert_eq!(first["client_id"], "app-1");
    assert_eq!(first["client_secret"], CLIENT_SECRET);
    assert_eq!(first["grant_type"], "authorization_code");
    assert_eq!(first["redirect_uri"], REDIRECT);
    assert_eq!(first["code"], "the-code");
    let second = query(&requests[1]);
    assert_eq!(second["grant_type"], "th_exchange_token");
    assert_eq!(second["client_secret"], CLIENT_SECRET);
    assert_eq!(second["access_token"], "th-SHORT-token");
}

#[tokio::test]
async fn t2_a_user_id_written_as_text_is_read() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/oauth/access_token",
        json(
            200,
            json!({"access_token":"th-SHORT-token","token_type":"bearer","user_id":"8675309"}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/access_token",
        json(
            200,
            json!({"access_token":"th-LONG-token","expires_in":"5183944"}),
        ),
    )
    .await;
    let grant = client(&server)
        .exchange_code(&app(), REDIRECT, "c")
        .await
        .expect("grant");
    assert_eq!(grant.open_id.as_deref(), Some(USER));
    assert_eq!(grant.expires_in, Some(5_183_944));
}

#[tokio::test]
async fn t2_a_spent_code_is_refused_and_the_second_call_is_never_made() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/oauth/access_token",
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
    assert!(error.message.starts_with("Matching code"), "{error}");
    assert_eq!(seen(&server).await, vec!["POST /oauth/access_token"]);
    assert_no_secrets(&error.to_string());
}

#[tokio::test]
async fn t3_a_failed_long_token_call_is_an_error_without_secrets() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/oauth/access_token",
        json(
            200,
            json!({"access_token":"th-SHORT-token","token_type":"bearer","user_id":1}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/access_token",
        json(
            400,
            json!({"error":{"message":"bad th-SHORT-token and APP-SECRET-xyz","type":"OAuthException","code":100}}),
        ),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "c")
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_no_secrets(&error.to_string());
}

#[tokio::test]
async fn t2_an_answer_without_a_user_id_is_malformed_not_a_grant() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/oauth/access_token",
        json(200, json!({"access_token":"th-SHORT-token"})),
    )
    .await;
    let error = client(&server)
        .exchange_code(&app(), REDIRECT, "c")
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "token_answer_malformed");
}

#[tokio::test]
async fn t4_the_access_token_refreshes_itself_and_the_user_id_is_kept() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/refresh_access_token"))
        .respond_with(json(
            200,
            json!({"access_token":"th-new-token","token_type":"bearer","expires_in":5184000}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let clock = Arc::new(ManualClock::new(start()));
    let store = expired_store(&clock);
    let threads = Threads::new(
        fast_http_with(clock.clone()),
        ThreadsEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let fresh = manager
        .fresh(&account(), &threads.refresher())
        .await
        .expect("fresh");
    assert_eq!(fresh.revision, 2);
    let Credential::OAuth(tokens) = &fresh.credential else {
        panic!("an OAuth credential");
    };
    assert_eq!(tokens.access_token.expose(), "th-new-token");
    assert!(tokens.refresh_token.is_none());
    assert_eq!(tokens.open_id.as_deref(), Some(USER));
    let kept = store.get(&account()).expect("stored");
    assert!(kept.meta.refreshable);
    assert_eq!(
        kept.meta.access_expires_at,
        Some(clock.now() + chrono::Duration::seconds(5_184_000))
    );
    // The scopes the answer does not state are the stored ones.
    assert_eq!(kept.meta.scopes, vec!["threads_basic".to_string()]);
    let request = &server.received_requests().await.expect("recorded")[0];
    let q = query(request);
    assert_eq!(q["grant_type"], "th_refresh_token");
    assert_eq!(q["access_token"], TOKEN);
}

#[tokio::test]
async fn t4_a_revoked_token_is_auth_expired_and_flags_the_account() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/refresh_access_token",
        json(
            400,
            json!({"error":{"message":"Error validating access token: Session has expired",
                            "type":"OAuthException","code":190,"error_subcode":463}}),
        ),
    )
    .await;
    let clock = Arc::new(ManualClock::new(start()));
    let threads = Threads::new(
        fast_http_with(clock.clone()),
        ThreadsEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let refresher = threads.refresher();
    let error = refresher.refresh(&stored()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "meta_190_463");
    assert_no_secrets(&error.to_string());
    let store = expired_store(&clock);
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let result = manager.fresh(&account(), &refresher).await;
    assert_eq!(result.unwrap_err(), TokenError::ReauthRequired);
    assert_eq!(store.reauth(&account()).as_deref(), Some("meta_190_463"));
}

#[tokio::test]
async fn t4_a_refresh_is_never_repeated_by_the_http_layer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/refresh_access_token"))
        .respond_with(json(
            500,
            json!({"error":{"message":"temporary","type":"OAuthException","code":2}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let error = client(&server)
        .refresher()
        .refresh(&stored())
        .await
        .unwrap_err();
    // a server error on a token call is retryable by the manager's own policy, not by the layer
    assert_eq!(error.class, ErrorClass::Retryable);
}

#[tokio::test]
async fn the_profile_is_read_with_its_numeric_id() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/me",
        json(
            200,
            json!({"id":8675309,"username":"relay_test","name":"Relay Test"}),
        ),
    )
    .await;
    let found = client(&server)
        .discover(&crate::token())
        .await
        .expect("profile");
    assert_eq!(found.id, USER);
    assert_eq!(found.username, "relay_test");
    assert_eq!(found.name, "Relay Test");
    let request = &server.received_requests().await.expect("recorded")[0];
    let q = query(request);
    assert_eq!(q["fields"], "id,username,name");
    assert_eq!(q["access_token"], TOKEN);
}
