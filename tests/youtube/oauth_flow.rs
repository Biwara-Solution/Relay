//! Y1 to Y3: the authorize URL, the code exchange, the refresh that keeps the stored refresh
//! token, and what a refusal of the grant or of our own app does to the account.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use relay::clock::{Clock, SystemClock};
use relay::error::ErrorClass;
use relay::oauth::{OAuthApp, Pkce, PkceMode, authorize_url};
use relay::secret::Secret;
use relay::token::{
    AccountKey, Credential, ManagerConfig, OAuthTokens, Refresher, TokenError, TokenManager,
    TokenMeta,
};
use relay::youtube::{SCOPES, YouTube, YouTubeEndpoints};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::data::fixture;
use crate::support::store::{ManualClock, MemoryTokenStore};
use crate::support::{fast_http, fast_http_with};

const REDIRECT: &str = "https://app.example/cb";

fn app() -> OAuthApp {
    OAuthApp {
        client_id: "cid-1".to_string(),
        client_secret: Secret::new("APP-SECRET-xyz".to_string()),
    }
}

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap()
}

fn form_of(body: &[u8]) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn account() -> AccountKey {
    AccountKey("acct-1".to_string())
}

fn stored_tokens() -> Credential {
    Credential::OAuth(OAuthTokens {
        access_token: Secret::new("ya29.old".to_string()),
        refresh_token: Some(Secret::new("r-stored".to_string())),
        open_id: None,
    })
}

fn refresh_of(credential: &Credential) -> Option<String> {
    match credential {
        Credential::OAuth(tokens) => tokens.refresh_token.as_ref().map(|t| t.expose().clone()),
        Credential::Bluesky(_) => None,
    }
}

fn access_of(credential: &Credential) -> String {
    match credential {
        Credential::OAuth(tokens) => tokens.access_token.expose().clone(),
        Credential::Bluesky(_) => String::new(),
    }
}

#[test]
fn q_y1_authorize_url_exact() {
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::production(),
        Arc::new(SystemClock),
    );
    let url = yt.authorize_url(&app(), REDIRECT, "st4te").expect("url");
    assert_eq!(
        url,
        "https://accounts.google.com/o/oauth2/v2/auth?response_type=code&client_id=cid-1\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fcb\
         &scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fyoutube.upload\
         +https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fyoutube.readonly\
         +https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fyoutube.force-ssl\
         &state=st4te&access_type=offline&prompt=consent"
    );
    assert_eq!(SCOPES.len(), 3);
}

#[test]
fn q_y1_prompt_consent_no_pkce_parameters() {
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::production(),
        Arc::new(SystemClock),
    );
    let spec = yt.spec();
    assert_eq!(spec.pkce, PkceMode::Off);
    assert!(spec.refresh_keeps_old_token);
    assert_eq!(spec.token_url, "https://oauth2.googleapis.com/token");
    // Even when a challenge is offered, the web-server flow does not carry one.
    let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    let url = authorize_url(&spec, &app(), REDIRECT, &SCOPES, "s", Some(&pkce)).expect("url");
    assert!(url.contains("prompt=consent"), "{url}");
    assert!(url.contains("access_type=offline"), "{url}");
    assert!(!url.contains("code_challenge"), "{url}");
    assert!(!url.contains("dBjftJeZ4CVP"), "{url}");
}

#[test]
fn q_y1_pkce_path_when_the_flag_is_forced() {
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::production(),
        Arc::new(SystemClock),
    );
    let mut spec = yt.spec();
    spec.pkce = PkceMode::S256;
    let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    let url = authorize_url(&spec, &app(), REDIRECT, &SCOPES, "s", Some(&pkce)).expect("url");
    assert!(
        url.contains("&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"),
        "{url}"
    );
    assert!(url.contains("&code_challenge_method=S256"), "{url}");
    let missing = authorize_url(&spec, &app(), REDIRECT, &SCOPES, "s", None).unwrap_err();
    assert_eq!(missing.code, "pkce_required");
}

#[tokio::test]
async fn q_y1_the_code_exchange_sends_no_verifier() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "ya29.a", "refresh_token": "1//r", "expires_in": 3599,
            "scope": "https://www.googleapis.com/auth/youtube.upload", "token_type": "Bearer"
        })))
        .mount(&server)
        .await;
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    );
    let grant = yt
        .exchange_code(&app(), REDIRECT, "auth-code-1")
        .await
        .expect("grant");
    assert_eq!(
        grant.refresh_token.map(|t| t.expose().clone()).as_deref(),
        Some("1//r")
    );
    let seen = server.received_requests().await.expect("recorded");
    let form = form_of(&seen[0].body);
    let expected: BTreeMap<String, String> = [
        ("grant_type", "authorization_code"),
        ("code", "auth-code-1"),
        ("redirect_uri", REDIRECT),
        ("client_id", "cid-1"),
        ("client_secret", "APP-SECRET-xyz"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(form, expected);
}

#[tokio::test]
async fn q_y2_refresh_keeps_stored_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("y2_refresh_answer.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let clock = Arc::new(ManualClock::new(start()));
    let yt = YouTube::new(
        fast_http_with(clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let refresher = yt.refresher(app());
    let (next, meta) = refresher
        .refresh(&stored_tokens())
        .await
        .expect("refreshed");
    assert_eq!(access_of(&next), "ya29.new-access-token");
    assert_eq!(refresh_of(&next).as_deref(), Some("r-stored"));
    assert_eq!(
        meta.access_expires_at,
        Some(start() + chrono::Duration::seconds(3599))
    );
    assert!(meta.refreshable);
    assert_eq!(
        meta.scopes,
        vec![
            "https://www.googleapis.com/auth/youtube.upload",
            "https://www.googleapis.com/auth/youtube.readonly"
        ]
    );
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    let expected: BTreeMap<String, String> = [
        ("grant_type", "refresh_token"),
        ("refresh_token", "r-stored"),
        ("client_id", "cid-1"),
        ("client_secret", "APP-SECRET-xyz"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(form_of(&seen[0].body), expected);
}

#[tokio::test]
async fn q_y2_the_manager_stores_the_new_access_token_and_the_old_refresh_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("y2_refresh_answer.json"), "application/json"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let clock = Arc::new(ManualClock::new(start()));
    let store = Arc::new(MemoryTokenStore::new(clock.clone()));
    store.insert(
        &account(),
        stored_tokens(),
        TokenMeta {
            access_expires_at: Some(start() - chrono::Duration::seconds(10)),
            refresh_expires_at: None,
            scopes: vec!["kept-scope".to_string()],
            refreshable: true,
        },
    );
    let yt = YouTube::new(
        fast_http_with(clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let refresher = yt.refresher(app());
    let fresh = manager.fresh(&account(), &refresher).await.expect("fresh");
    assert_eq!(fresh.revision, 2);
    assert_eq!(access_of(&fresh.credential), "ya29.new-access-token");
    assert_eq!(refresh_of(&fresh.credential).as_deref(), Some("r-stored"));
    let kept = store.get(&account()).expect("stored");
    assert_eq!(refresh_of(&kept.credential).as_deref(), Some("r-stored"));
    // The clock the Http client reads is the manager's.
    assert_eq!(
        kept.meta.access_expires_at,
        Some(clock.now() + chrono::Duration::seconds(3599))
    );
}

async fn failing_token_endpoint(status: u16, fixture_name: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(
            ResponseTemplate::new(status).set_body_raw(fixture(fixture_name), "application/json"),
        )
        .mount(&server)
        .await;
    server
}

fn expired_store(clock: &Arc<ManualClock>) -> Arc<MemoryTokenStore> {
    let store = Arc::new(MemoryTokenStore::new(clock.clone()));
    store.insert(
        &account(),
        stored_tokens(),
        TokenMeta {
            access_expires_at: Some(start() - chrono::Duration::seconds(10)),
            refresh_expires_at: None,
            scopes: Vec::new(),
            refreshable: true,
        },
    );
    store
}

#[tokio::test]
async fn q_y3_invalid_grant_is_auth_expired_invalid_client_flags_nothing() {
    // invalid_grant: the member's grant is gone.
    let server = failing_token_endpoint(400, "y3_invalid_grant.json").await;
    let clock = Arc::new(ManualClock::new(start()));
    let yt = YouTube::new(
        fast_http_with(clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let refresher = yt.refresher(app());
    let error = refresher.refresh(&stored_tokens()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "invalid_grant");
    let store = expired_store(&clock);
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let result = manager.fresh(&account(), &refresher).await;
    assert_eq!(result.unwrap_err(), TokenError::ReauthRequired);
    assert_eq!(store.reauth(&account()).as_deref(), Some("invalid_grant"));

    // invalid_client: our own app was refused; no account is flagged.
    let server = failing_token_endpoint(401, "y3_invalid_client.json").await;
    let clock = Arc::new(ManualClock::new(start()));
    let yt = YouTube::new(
        fast_http_with(clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        clock.clone(),
    );
    let refresher = yt.refresher(app());
    let error = refresher.refresh(&stored_tokens()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "app_credentials_rejected");
    let store = expired_store(&clock);
    let manager = TokenManager::new(store.clone(), clock.clone(), ManagerConfig::default());
    let result = manager.fresh(&account(), &refresher).await;
    assert_eq!(
        result.unwrap_err(),
        TokenError::RefreshFailed {
            code: "app_credentials_rejected".to_string()
        }
    );
    assert_eq!(store.reauth(&account()), None);
    assert_eq!(store.failures(&account()), 0);
}
