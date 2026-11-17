//! TikTok sign-in: the authorize URL, the code exchange, subset grants, rotation of the refresh
//! token and the lifetimes.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{TimeZone, Utc};
use relay::clock::Clock;
use relay::error::{ErrorClass, Phase};
use relay::secret::Secret;
use relay::tiktok::oauth::{
    SCOPES, TikTokEndpoints, authorize_url, exchange_code, refresh, refresher, split_scopes,
    verify_scopes,
};
use relay::token::{
    AccountKey, Credential, ManagerConfig, OAuthTokens, TokenError, TokenManager, TokenMeta,
    TokenStore,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::support::fast_http_with;
use crate::support::store::{ManualClock, MemoryTokenStore};
use crate::{CLIENT_SECRET, REDIRECT, app, endpoints, fixture, json_response};

fn form_of(body: &[u8]) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

#[test]
fn q_k1_the_authorize_url_is_exact_comma_separated_client_key_and_no_pkce() {
    let url = authorize_url(&TikTokEndpoints::default(), &app(), REDIRECT, "st4te").expect("url");
    assert_eq!(
        url,
        "https://www.tiktok.com/v2/auth/authorize/?response_type=code&client_key=ck-test\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fapi%2Fconnect%2Fcallback\
         &scope=user.info.basic%2Cvideo.publish%2Cvideo.list%2Cvideo.upload&state=st4te"
    );
    assert!(!url.contains("code_challenge"), "TikTok web has no PKCE");
    assert!(!url.contains("client_id"));
    assert!(!url.contains(CLIENT_SECRET));
    assert_eq!(
        SCOPES,
        [
            "user.info.basic",
            "video.publish",
            "video.list",
            "video.upload"
        ]
    );
}

#[tokio::test]
async fn q_k2_the_code_exchange_sends_the_documented_form_and_reads_the_documented_answer() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v2/oauth/token/"))
        .respond_with(json_response(
            200,
            fixture("k2_token_authorization_code.json"),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let (grant, scopes) = exchange_code(
        &fast_http_with(Arc::new(relay::clock::SystemClock)),
        &endpoints(&server),
        &app(),
        REDIRECT,
        "the-code%3D",
    )
    .await
    .expect("grant");
    assert_eq!(grant.access_token.expose(), "act.ACCESS-one-secret");
    assert_eq!(
        grant.refresh_token.as_ref().map(|t| t.expose().as_str()),
        Some("rft.REFRESH-one-secret")
    );
    assert_eq!(grant.expires_in, Some(7200));
    assert_eq!(grant.refresh_expires_in, Some(15_552_000));
    assert_eq!(grant.open_id.as_deref(), Some("open-1"));
    assert_eq!(
        grant.scope,
        vec!["user.info.basic", "video.publish", "video.list"]
    );
    assert!(scopes.metrics);

    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].headers.get("content-type").expect("type"),
        "application/x-www-form-urlencoded"
    );
    let form = form_of(&seen[0].body);
    let expected: BTreeMap<String, String> = [
        ("grant_type", "authorization_code"),
        ("code", "the-code%3D"),
        ("redirect_uri", REDIRECT),
        ("client_key", "ck-test"),
        ("client_secret", CLIENT_SECRET),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(form, expected, "no code_verifier, no client_id");
}

#[tokio::test]
async fn q_k2_the_error_body_is_the_oauth_shape_and_names_no_secret() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            400,
            fixture("k2_token_error_invalid_request.json"),
        ))
        .mount(&server)
        .await;
    let error = exchange_code(
        &fast_http_with(Arc::new(relay::clock::SystemClock)),
        &endpoints(&server),
        &app(),
        REDIRECT,
        "code-SECRET-1",
    )
    .await
    .expect_err("refused");
    assert_eq!(error.code, "invalid_request");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(400));
    let text = format!("{error} {error:?}");
    assert!(!text.contains("code-SECRET-1"), "{text}");
    assert!(!text.contains(CLIENT_SECRET), "{text}");
}

#[tokio::test]
async fn q_k2_invalid_grant_means_the_member_must_connect_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            400,
            fixture("k2_token_error_invalid_grant.json"),
        ))
        .mount(&server)
        .await;
    let error = refresh(
        &fast_http_with(Arc::new(relay::clock::SystemClock)),
        &endpoints(&server),
        &app(),
        &Secret::new("rft.old".to_string()),
    )
    .await
    .expect_err("refused");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "invalid_grant");
    assert_eq!(error.phase, Phase::Read);
}

#[tokio::test]
async fn q_k4_the_refresh_form_is_documented() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(200, fixture("k2_token_refresh_rotated.json")))
        .mount(&server)
        .await;
    let grant = refresh(
        &fast_http_with(Arc::new(relay::clock::SystemClock)),
        &endpoints(&server),
        &app(),
        &Secret::new("rft.old".to_string()),
    )
    .await
    .expect("grant");
    assert_eq!(grant.expires_in, Some(86_400));
    assert_eq!(grant.refresh_expires_in, Some(31_536_000));
    let seen = server.received_requests().await.expect("recorded");
    let form = form_of(&seen[0].body);
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "rft.old");
    assert_eq!(form["client_key"], "ck-test");
    assert_eq!(form["client_secret"], CLIENT_SECRET);
    assert_eq!(form.len(), 4);
}

#[tokio::test]
async fn q_k1_subset_grant_without_video_publish_is_scope_missing() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            200,
            fixture("k2_token_authorization_code_subset_no_publish.json"),
        ))
        .mount(&server)
        .await;
    let error = exchange_code(
        &fast_http_with(Arc::new(relay::clock::SystemClock)),
        &endpoints(&server),
        &app(),
        REDIRECT,
        "c",
    )
    .await
    .expect_err("refused");
    assert_eq!(error.code, "scope_missing");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, None, "a local refusal: nothing is stored");
}

#[tokio::test]
async fn q_k1_subset_grant_without_video_list_connects() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            200,
            fixture("k2_token_authorization_code_subset_no_list.json"),
        ))
        .mount(&server)
        .await;
    let (grant, scopes) = exchange_code(
        &fast_http_with(Arc::new(relay::clock::SystemClock)),
        &endpoints(&server),
        &app(),
        REDIRECT,
        "c",
    )
    .await
    .expect("connects");
    assert!(
        !scopes.metrics,
        "metrics are unavailable without video.list"
    );
    assert_eq!(grant.scope, vec!["user.info.basic", "video.publish"]);
}

#[test]
fn q_k1_scopes_of_the_redirect_are_read_and_checked() {
    assert_eq!(
        split_scopes("user.info.basic,video.publish"),
        vec!["user.info.basic", "video.publish"]
    );
    assert_eq!(split_scopes(" a, b ,,c"), vec!["a", "b", "c"]);
    assert!(split_scopes("").is_empty());
    assert!(verify_scopes(&split_scopes("video.publish")).is_ok());
    assert_eq!(
        verify_scopes(&split_scopes("user.info.basic"))
            .unwrap_err()
            .code,
        "scope_missing"
    );
    assert_eq!(
        verify_scopes(&[]).unwrap_err().code,
        "scope_missing",
        "a grant that names no scope is not trusted"
    );
}

#[test]
fn q_k3_expiry_comes_only_from_the_answer() {
    let now = Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap();
    for (expires_in, refresh_expires_in) in [(7200u64, 15_552_000u64), (86_400, 31_536_000)] {
        let grant = relay::oauth::TokenGrant {
            access_token: Secret::new("a".to_string()),
            refresh_token: Some(Secret::new("r".to_string())),
            expires_in: Some(expires_in),
            refresh_expires_in: Some(refresh_expires_in),
            scope: vec!["video.publish".to_string()],
            open_id: Some("open-1".to_string()),
        };
        let (tokens, meta) = grant.into_tokens(now, None);
        assert_eq!(
            meta.access_expires_at,
            Some(now + chrono::Duration::seconds(expires_in as i64))
        );
        assert_eq!(
            meta.refresh_expires_at,
            Some(now + chrono::Duration::seconds(refresh_expires_in as i64))
        );
        assert!(meta.refreshable);
        assert_eq!(tokens.open_id.as_deref(), Some("open-1"));
    }
}

fn start() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap()
}

fn account() -> AccountKey {
    AccountKey("tt-1".to_string())
}

fn stored(access: &str, refresh: &str) -> Credential {
    Credential::OAuth(OAuthTokens {
        access_token: Secret::new(access.to_string()),
        refresh_token: Some(Secret::new(refresh.to_string())),
        open_id: Some("open-1".to_string()),
    })
}

fn refresh_of(credential: &Credential) -> String {
    match credential {
        Credential::OAuth(tokens) => tokens
            .refresh_token
            .as_ref()
            .expect("a refresh token")
            .expose()
            .clone(),
        Credential::Bluesky(_) => panic!("not OAuth"),
    }
}

/// Answers every refresh with a new pair and records the refresh tokens it was sent.
struct Rotating {
    sent: Arc<Mutex<Vec<String>>>,
    count: AtomicUsize,
}

impl Respond for Rotating {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let form = form_of(&request.body);
        self.sent
            .lock()
            .expect("lock")
            .push(form["refresh_token"].clone());
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        ResponseTemplate::new(200).set_body_json(json!({
            "access_token": format!("act.A{n}"),
            "expires_in": 7200,
            "refresh_token": format!("rft.R{n}"),
            "refresh_expires_in": 15_552_000,
            "open_id": "open-1",
            "scope": "user.info.basic,video.publish,video.list",
            "token_type": "Bearer"
        }))
    }
}

struct Kit {
    clock: Arc<ManualClock>,
    store: Arc<MemoryTokenStore>,
    manager: TokenManager,
}

fn kit() -> Kit {
    let clock = Arc::new(ManualClock::new(start()));
    let store = Arc::new(MemoryTokenStore::new(clock.clone()));
    store.insert(
        &account(),
        stored("act.A0", "rft.R0"),
        TokenMeta {
            access_expires_at: Some(start() + chrono::Duration::seconds(60)),
            refresh_expires_at: None,
            scopes: vec!["video.publish".to_string()],
            refreshable: true,
        },
    );
    let dyn_store: Arc<dyn TokenStore> = store.clone();
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    Kit {
        manager: TokenManager::new(dyn_store, dyn_clock, ManagerConfig::default()),
        clock,
        store,
    }
}

#[tokio::test]
async fn q_k4_rotation_stored_and_old_never_reused() {
    let server = MockServer::start().await;
    let sent = Arc::new(Mutex::new(Vec::new()));
    Mock::given(method("POST"))
        .respond_with(Rotating {
            sent: sent.clone(),
            count: AtomicUsize::new(0),
        })
        .mount(&server)
        .await;
    let kit = kit();
    let refresher = refresher(
        fast_http_with(kit.clock.clone()),
        &endpoints(&server),
        app(),
    );

    // The stored token is nearly expired: the first call refreshes with R0 and stores R1.
    let first = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("first");
    assert_eq!(first.revision, 2);
    assert_eq!(refresh_of(&first.credential), "rft.R1");
    assert_eq!(
        first.meta.refresh_expires_at,
        Some(start() + chrono::Duration::seconds(15_552_000))
    );
    assert_eq!(
        first.meta.scopes,
        vec!["user.info.basic", "video.publish", "video.list"]
    );

    // A call while the new token is valid sends nothing.
    kit.manager
        .fresh(&account(), &refresher)
        .await
        .expect("again");
    assert_eq!(sent.lock().expect("lock").len(), 1);

    // After it expires the next refresh uses R1, not R0, and stores R2.
    kit.clock.advance(Duration::from_secs(7300));
    let second = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("second");
    assert_eq!(second.revision, 3);
    assert_eq!(refresh_of(&second.credential), "rft.R2");
    assert_eq!(
        *sent.lock().expect("lock"),
        vec!["rft.R0".to_string(), "rft.R1".to_string()],
        "the replaced refresh token is never sent again"
    );
    let on_disk = kit.store.get(&account()).expect("row");
    assert_eq!(refresh_of(&on_disk.credential), "rft.R2");
}

#[tokio::test]
async fn q_k4_an_answer_without_a_refresh_token_keeps_the_stored_one() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            200,
            fixture("k2_token_refresh_without_refresh_token.json"),
        ))
        .mount(&server)
        .await;
    let kit = kit();
    let refresher = refresher(
        fast_http_with(kit.clock.clone()),
        &endpoints(&server),
        app(),
    );
    let fresh = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("fresh");
    assert_eq!(refresh_of(&fresh.credential), "rft.R0");
    assert!(fresh.meta.refreshable);
}

#[tokio::test]
async fn q_k4_a_replaced_refresh_token_asks_for_a_new_sign_in() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(json_response(
            400,
            fixture("k2_token_error_invalid_grant.json"),
        ))
        .mount(&server)
        .await;
    let kit = kit();
    let refresher = refresher(
        fast_http_with(kit.clock.clone()),
        &endpoints(&server),
        app(),
    );
    let error = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect_err("refused");
    assert_eq!(error, TokenError::ReauthRequired);
    assert_eq!(
        kit.store.reauth(&account()).as_deref(),
        Some("invalid_grant")
    );
}
