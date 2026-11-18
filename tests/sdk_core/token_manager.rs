//! The token manager against the in-memory store: one refresh however many callers, rotation,
//! leases, and what each kind of failure does to the account.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use relay::clock::Clock;
use relay::error::{ErrorClass, Hint, Phase, SdkError};
use relay::oauth::{OAuthApp, OAuthRefresher, OAuthSpec, PkceMode};
use relay::secret::Secret;
use relay::token::{
    AccountKey, Credential, ManagerConfig, OAuthTokens, Refresher, StoreError, TokenError,
    TokenManager, TokenMeta, TokenStore,
};
use tokio::sync::Notify;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::fast_http_with;
use crate::support::store::{ManualClock, MemoryTokenStore};

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap()
}

fn account() -> AccountKey {
    AccountKey("acct-1".to_string())
}

fn tokens(access: &str, refresh: Option<&str>) -> Credential {
    Credential::OAuth(OAuthTokens {
        access_token: Secret::new(access.to_string()),
        refresh_token: refresh.map(|r| Secret::new(r.to_string())),
        open_id: None,
    })
}

fn meta(expires_in_secs: i64, refreshable: bool) -> TokenMeta {
    TokenMeta {
        access_expires_at: Some(start() + chrono::Duration::seconds(expires_in_secs)),
        refresh_expires_at: None,
        scopes: vec!["s1".to_string(), "s2".to_string()],
        refreshable,
    }
}

fn access_of(credential: &Credential) -> String {
    match credential {
        Credential::OAuth(t) => t.access_token.expose().clone(),
        Credential::Bluesky(_) => panic!("not an OAuth credential"),
    }
}

fn refresh_of(credential: &Credential) -> Option<String> {
    match credential {
        Credential::OAuth(t) => t.refresh_token.as_ref().map(|r| r.expose().clone()),
        Credential::Bluesky(_) => panic!("not an OAuth credential"),
    }
}

struct Kit {
    clock: Arc<ManualClock>,
    store: Arc<MemoryTokenStore>,
    manager: Arc<TokenManager>,
}

fn kit_with(access: &str, expires_in_secs: i64, refreshable: bool) -> Kit {
    kit_with_lease(
        access,
        expires_in_secs,
        refreshable,
        Duration::from_millis(500),
    )
}

/// A kit whose callers wait up to `lease` (counted in poll intervals) for the holder of a
/// refresh before they claim again. Tests with a real wait pick a lease far above what a
/// loaded machine needs for the work the holder does.
fn kit_with_lease(access: &str, expires_in_secs: i64, refreshable: bool, lease: Duration) -> Kit {
    let clock = Arc::new(ManualClock::new(start()));
    let store = Arc::new(MemoryTokenStore::new(clock.clone()));
    store.insert(
        &account(),
        tokens(access, Some("r-old")),
        meta(expires_in_secs, refreshable),
    );
    let config = ManagerConfig {
        skew: Duration::from_secs(300),
        lease,
        poll: Duration::from_millis(5),
        refresh_timeout: Duration::from_secs(5),
    };
    let dyn_store: Arc<dyn TokenStore> = store.clone();
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    Kit {
        manager: Arc::new(TokenManager::new(dyn_store, dyn_clock, config)),
        clock,
        store,
    }
}

/// Answers from a script and counts its calls.
struct ScriptRefresher {
    calls: AtomicUsize,
    delay: Duration,
    answers: Mutex<VecDeque<Result<(Credential, TokenMeta), SdkError>>>,
}

impl ScriptRefresher {
    fn new(answers: Vec<Result<(Credential, TokenMeta), SdkError>>) -> ScriptRefresher {
        ScriptRefresher {
            calls: AtomicUsize::new(0),
            delay: Duration::ZERO,
            answers: Mutex::new(answers.into()),
        }
    }

    fn slow(mut self, delay: Duration) -> ScriptRefresher {
        self.delay = delay;
        self
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Refresher for ScriptRefresher {
    async fn refresh(&self, _current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        self.answers
            .lock()
            .expect("answers lock")
            .pop_front()
            .expect("an answer was scripted")
    }
}

fn error(class: ErrorClass, code: &str, message: &str) -> SdkError {
    SdkError::new("youtube", Phase::Read, class, code, message, &[])
}

#[tokio::test]
async fn a_valid_token_is_returned_without_a_refresh() {
    let kit = kit_with("a-old", 3600, true);
    let refresher = ScriptRefresher::new(vec![]);
    let got = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("valid");
    assert_eq!(access_of(&got.credential), "a-old");
    assert_eq!(got.revision, 1);
    assert_eq!(refresher.calls(), 0);
    assert!(kit.store.events().is_empty());
}

#[tokio::test]
async fn an_account_without_a_credential_is_not_found() {
    let kit = kit_with("a-old", 3600, true);
    let missing = AccountKey("nobody".to_string());
    let refresher = ScriptRefresher::new(vec![]);
    assert_eq!(
        kit.manager.fresh(&missing, &refresher).await.unwrap_err(),
        TokenError::NotFound
    );
}

fn token_spec(server: &MockServer, keeps_old: bool) -> OAuthSpec {
    OAuthSpec {
        platform: "youtube",
        authorize_url: "https://accounts.example/auth".to_string(),
        token_url: format!("{}/token", server.uri()),
        scope_separator: " ",
        client_id_param: "client_id",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: keeps_old,
        extra_authorize_params: Vec::new(),
        error_hint: |_, _| Hint::None,
    }
}

fn app() -> OAuthApp {
    OAuthApp {
        client_id: "cid".to_string(),
        client_secret: Secret::new("csecret".to_string()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ten_concurrent_callers_one_refresh_request() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(100))
                .set_body_json(serde_json::json!({
                    "access_token": "a-new", "expires_in": 3600, "token_type": "Bearer"
                })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let kit = kit_with_lease("a-old", 60, true, Duration::from_secs(30));
    let refresher: Arc<dyn Refresher> = Arc::new(OAuthRefresher::new(
        fast_http_with(kit.clock.clone()),
        token_spec(&server, true),
        app(),
    ));
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let manager = kit.manager.clone();
        let refresher = refresher.clone();
        tasks.push(tokio::spawn(async move {
            manager.fresh(&account(), refresher.as_ref()).await
        }));
    }
    for task in tasks {
        let got = task.await.expect("task").expect("a credential");
        assert_eq!(access_of(&got.credential), "a-new");
        assert_eq!(got.revision, 2);
    }
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1);
    assert_eq!(kit.store.get(&account()).expect("row").revision, 2);
}

#[tokio::test]
async fn a_response_without_a_refresh_token_keeps_the_stored_one() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "a-new", "expires_in": 3599, "scope": "s1 s2 s3", "token_type": "Bearer"
        })))
        .mount(&server)
        .await;
    let kit = kit_with("a-old", 60, true);
    let refresher = OAuthRefresher::new(
        fast_http_with(kit.clock.clone()),
        token_spec(&server, true),
        app(),
    );
    let got = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("refreshed");
    assert_eq!(access_of(&got.credential), "a-new");
    assert_eq!(refresh_of(&got.credential).as_deref(), Some("r-old"));
    assert!(got.meta.refreshable);
    assert_eq!(got.meta.scopes, vec!["s1", "s2", "s3"]);
    let stored = kit.store.get(&account()).expect("row");
    assert_eq!(refresh_of(&stored.credential).as_deref(), Some("r-old"));
    assert_eq!(stored.revision, 2);
}

#[tokio::test]
async fn a_rotated_refresh_token_replaces_the_old_one() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "a-new", "refresh_token": "r-new", "expires_in": 7200,
            "refresh_expires_in": 31536000, "open_id": "open-1", "scope": "user.info.basic,video.publish"
        })))
        .mount(&server)
        .await;
    let kit = kit_with("a-old", 60, true);
    let refresher = OAuthRefresher::new(
        fast_http_with(kit.clock.clone()),
        token_spec(&server, false),
        app(),
    );
    kit.manager
        .fresh(&account(), &refresher)
        .await
        .expect("refreshed");
    let stored = kit.store.get(&account()).expect("row");
    assert_eq!(refresh_of(&stored.credential).as_deref(), Some("r-new"));
    assert_eq!(stored.meta.scopes, vec!["user.info.basic", "video.publish"]);
    assert_eq!(
        stored.meta.access_expires_at,
        Some(start() + chrono::Duration::seconds(7200))
    );
    assert_eq!(
        stored.meta.refresh_expires_at,
        Some(start() + chrono::Duration::seconds(31_536_000))
    );
    let body = String::from_utf8(
        server.received_requests().await.expect("recorded")[0]
            .body
            .clone(),
    )
    .expect("utf8");
    assert!(body.contains("refresh_token=r-old"), "{body}");
}

#[tokio::test]
async fn a_stale_revision_never_overwrites_a_newer_one() {
    let kit = kit_with("a-old", 60, true);
    let store: Arc<dyn TokenStore> = kit.store.clone();
    let first = match store
        .claim_refresh(&account(), 1, Duration::from_secs(60))
        .await
        .expect("claim")
    {
        relay::token::Claim::Won(token) => token,
        relay::token::Claim::Lost => panic!("the first claim wins"),
        other => panic!("an unexpected claim: {other:?}"),
    };
    assert!(
        store
            .replace(
                &account(),
                &first,
                1,
                &tokens("a-2", Some("r-2")),
                &meta(3600, true)
            )
            .await
            .expect("replace")
    );
    // A writer that still believes in revision 1 is refused, whatever claim it holds.
    assert!(
        !store
            .replace(
                &account(),
                &first,
                1,
                &tokens("a-stale", Some("r-stale")),
                &meta(3600, true)
            )
            .await
            .expect("replace")
    );
    let stored = kit.store.get(&account()).expect("row");
    assert_eq!(access_of(&stored.credential), "a-2");
    assert_eq!(stored.revision, 2);
}

/// Waits at the gate inside `refresh` until the test opens it.
struct GateRefresher {
    entered: Arc<Notify>,
    open: Arc<Notify>,
    access: &'static str,
}

#[async_trait]
impl Refresher for GateRefresher {
    async fn refresh(&self, _current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        self.entered.notify_one();
        self.open.notified().await;
        Ok((tokens(self.access, Some("r-gate")), meta(3600, true)))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_holder_whose_lease_expired_cannot_write() {
    let kit = kit_with("a-old", 60, true);
    let entered = Arc::new(Notify::new());
    let open = Arc::new(Notify::new());
    let slow = Arc::new(GateRefresher {
        entered: entered.clone(),
        open: open.clone(),
        access: "a-slow",
    });
    let first = {
        let manager = kit.manager.clone();
        let slow = slow.clone();
        tokio::spawn(async move { manager.fresh(&account(), slow.as_ref()).await })
    };
    entered.notified().await;
    // The lease passes; a second caller takes over and finishes.
    kit.clock.advance(Duration::from_secs(5));
    let quick = ScriptRefresher::new(vec![Ok((
        tokens("a-quick", Some("r-quick")),
        meta(3600, true),
    ))]);
    let second = kit
        .manager
        .fresh(&account(), &quick)
        .await
        .expect("second wins");
    assert_eq!(access_of(&second.credential), "a-quick");
    open.notify_one();
    let outcome = first.await.expect("task");
    assert_eq!(outcome.unwrap_err(), TokenError::ClaimLost);
    let stored = kit.store.get(&account()).expect("row");
    assert_eq!(access_of(&stored.credential), "a-quick");
    assert_eq!(stored.revision, 2);
}

#[tokio::test]
async fn a_claim_that_is_lost_three_rounds_in_a_row_gives_up_with_claim_timeout() {
    // Another worker holds a live claim and never writes: the manual clock does not move, so the
    // claim does not lapse and every round of waiting ends with the revision unchanged.
    let kit = kit_with_lease("a-old", 60, true, Duration::from_millis(20));
    let store: Arc<dyn TokenStore> = kit.store.clone();
    store
        .claim_refresh(&account(), 1, Duration::from_secs(60))
        .await
        .expect("claim");
    let refresher = ScriptRefresher::new(vec![]);
    let error = kit.manager.fresh(&account(), &refresher).await.unwrap_err();
    assert_eq!(
        error,
        TokenError::RefreshFailed {
            code: "claim_timeout".to_string()
        }
    );
    assert_eq!(
        refresher.calls(),
        0,
        "a caller that never won does not refresh"
    );
    assert_eq!(
        kit.store.failures(&account()),
        0,
        "the account is not flagged"
    );
    assert_eq!(kit.store.reauth(&account()), None);
    assert_eq!(kit.store.get(&account()).expect("kept").revision, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_after_claim_is_taken_over_after_the_lease() {
    // The waiting caller looks again after its 2 s are up; the clock is moved long before.
    let kit = kit_with_lease("a-old", 60, true, Duration::from_secs(2));
    // A worker claimed the refresh and died.
    let store: Arc<dyn TokenStore> = kit.store.clone();
    store
        .claim_refresh(&account(), 1, Duration::from_millis(500))
        .await
        .expect("claim");
    let refresher = Arc::new(ScriptRefresher::new(vec![Ok((
        tokens("a-taken", Some("r-t")),
        meta(3600, true),
    ))]));
    let waiting = {
        let manager = kit.manager.clone();
        let refresher = refresher.clone();
        tokio::spawn(async move { manager.fresh(&account(), refresher.as_ref()).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(refresher.calls(), 0, "the live claim is respected");
    kit.clock.advance(Duration::from_secs(1));
    let got = waiting.await.expect("task").expect("taken over");
    assert_eq!(access_of(&got.credential), "a-taken");
    assert_eq!(refresher.calls(), 1);
}

#[tokio::test]
async fn reauth_from_the_platform_calls_require_reauth_once_and_stops_refreshing() {
    let kit = kit_with("a-old", 60, true);
    let refresher = ScriptRefresher::new(vec![Err(SdkError::from_answer(
        "youtube",
        Phase::Read,
        400,
        Hint::AuthExpired,
        "invalid_grant",
        "revoked",
        &[],
    ))]);
    let first = kit.manager.fresh(&account(), &refresher).await.unwrap_err();
    assert_eq!(first, TokenError::ReauthRequired);
    assert_eq!(
        kit.store.reauth(&account()).as_deref(),
        Some("invalid_grant")
    );
    assert!(!kit.store.claim_active(&account()));
    // The token is still valid but inside the skew: it is returned as it is while unexpired...
    let still = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("not expired yet");
    assert_eq!(access_of(&still.credential), "a-old");
    // ...and once it has expired the manager stops without calling the platform again.
    kit.clock.advance(Duration::from_secs(120));
    assert_eq!(
        kit.manager.fresh(&account(), &refresher).await.unwrap_err(),
        TokenError::ReauthRequired
    );
    assert_eq!(refresher.calls(), 1);
    let reauths = kit
        .store
        .events()
        .iter()
        .filter(|e| e.starts_with("reauth:"))
        .count();
    assert_eq!(reauths, 1);
}

#[tokio::test]
async fn app_credentials_rejected_flags_nothing() {
    let kit = kit_with("a-old", 60, true);
    let refresher = ScriptRefresher::new(vec![Err(SdkError::from_answer(
        "youtube",
        Phase::Read,
        401,
        Hint::Refused,
        "app_credentials_rejected",
        "invalid_client",
        &[],
    ))]);
    let outcome = kit.manager.fresh(&account(), &refresher).await.unwrap_err();
    assert_eq!(
        outcome,
        TokenError::RefreshFailed {
            code: "app_credentials_rejected".to_string()
        }
    );
    assert_eq!(kit.store.reauth(&account()), None);
    assert_eq!(kit.store.failures(&account()), 0);
    assert!(!kit.store.claim_active(&account()));
}

#[tokio::test]
async fn a_transient_failure_counts_keeps_the_valid_token_and_frees_the_claim() {
    let kit = kit_with("a-old", 60, true);
    let refresher =
        ScriptRefresher::new(vec![Err(error(ErrorClass::Retryable, "http_503", "busy"))]);
    let got = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("the old token still works");
    assert_eq!(access_of(&got.credential), "a-old");
    assert_eq!(kit.store.failures(&account()), 1);
    assert!(!kit.store.claim_active(&account()));
    assert_eq!(kit.store.reauth(&account()), None);
    assert_eq!(kit.store.get(&account()).expect("row").revision, 1);
}

#[tokio::test]
async fn an_expired_token_whose_refresh_fails_is_refresh_failed() {
    let kit = kit_with("a-old", -10, true);
    let refresher = ScriptRefresher::new(vec![Err(error(
        ErrorClass::RateLimited,
        "rate_limited",
        "slow",
    ))]);
    let outcome = kit.manager.fresh(&account(), &refresher).await.unwrap_err();
    assert_eq!(
        outcome,
        TokenError::RefreshFailed {
            code: "rate_limited".to_string()
        }
    );
    assert_eq!(kit.store.failures(&account()), 1);
    assert_eq!(kit.store.reauth(&account()), None);
    assert!(!kit.store.claim_active(&account()));
}

#[tokio::test]
async fn a_refresh_that_takes_too_long_is_a_transient_failure() {
    let kit = kit_with("a-old", 60, true);
    let config = ManagerConfig {
        refresh_timeout: Duration::from_millis(50),
        ..ManagerConfig::default()
    };
    let store: Arc<dyn TokenStore> = kit.store.clone();
    let clock: Arc<dyn Clock> = kit.clock.clone();
    let manager = TokenManager::new(store, clock, config);
    let refresher = ScriptRefresher::new(vec![Ok((tokens("late", None), meta(3600, true)))])
        .slow(Duration::from_secs(2));
    let got = manager
        .fresh(&account(), &refresher)
        .await
        .expect("the old token is still valid");
    assert_eq!(access_of(&got.credential), "a-old");
    assert!(
        kit.store
            .events()
            .contains(&"failure:refresh_timeout".to_string())
    );
}

#[tokio::test]
async fn a_non_refreshable_token_is_returned_until_it_expires_then_reauth_required() {
    let kit = kit_with("a-old", 60, false);
    let refresher = ScriptRefresher::new(vec![]);
    let got = kit
        .manager
        .fresh(&account(), &refresher)
        .await
        .expect("unexpired");
    assert_eq!(access_of(&got.credential), "a-old");
    kit.clock.advance(Duration::from_secs(61));
    assert_eq!(
        kit.manager.fresh(&account(), &refresher).await.unwrap_err(),
        TokenError::ReauthRequired
    );
    assert_eq!(refresher.calls(), 0);
    assert!(kit.store.events().is_empty());
}

#[tokio::test]
async fn key_errors_from_the_store_are_not_reauth() {
    let kit = kit_with("a-old", 60, true);
    let refresher = ScriptRefresher::new(vec![]);
    for (error, expected) in [
        (StoreError::KeyMissing, TokenError::KeyMissing),
        (StoreError::KeyUnreadable, TokenError::KeyUnreadable),
        (StoreError::Unavailable, TokenError::StoreUnavailable),
    ] {
        kit.store.set_load_error(Some(error));
        assert_eq!(
            kit.manager.fresh(&account(), &refresher).await.unwrap_err(),
            expected
        );
    }
    assert_eq!(kit.store.reauth(&account()), None);
    assert_eq!(kit.store.failures(&account()), 0);
    assert_eq!(refresher.calls(), 0);
}

#[tokio::test]
async fn no_error_text_contains_a_token() {
    let secret_error = SdkError::new(
        "tiktok",
        Phase::Read,
        ErrorClass::Retryable,
        "http_502",
        "bad gateway for refresh_token=1//SECRET-REFRESH and Bearer ya29.SECRET-ACCESS",
        &[],
    );
    let kit = kit_with("ya29.SECRET-ACCESS", -10, true);
    let refresher = ScriptRefresher::new(vec![Err(secret_error)]);
    let failure = kit.manager.fresh(&account(), &refresher).await.unwrap_err();
    let mut texts = vec![failure.to_string(), format!("{failure:?}")];
    texts.extend(kit.store.events());
    texts.push(format!("{:?}", kit.manager));
    texts.push(format!("{:?}", kit.store.get(&account()).expect("row")));
    for text in texts {
        assert!(!text.contains("SECRET"), "{text}");
    }
}
