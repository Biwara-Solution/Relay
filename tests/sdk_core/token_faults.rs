//! Faults around a refresh: a lost answer from a platform that rotates refresh tokens, a store that
//! fails or loses the claim while the new credential is written, a refusal seen on a revision that
//! is no longer current, and a forced refresh after the platform refused an access token.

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
    AccountKey, Claim, ClaimToken, Credential, ManagerConfig, OAuthTokens, Refresher, StoreError,
    StoredCredential, TokenError, TokenManager, TokenMeta, TokenStore,
};

use crate::support::store::{ManualClock, MemoryTokenStore};
use crate::support::{Turn, fast_http, scripted_server};

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 18, 2, 0, 0).unwrap()
}

fn account() -> AccountKey {
    AccountKey("acct-1".to_string())
}

fn tokens(access: &str, refresh: &str) -> Credential {
    Credential::OAuth(OAuthTokens {
        access_token: Secret::new(access.to_string()),
        refresh_token: Some(Secret::new(refresh.to_string())),
        open_id: None,
    })
}

fn meta(expires_in_secs: i64) -> TokenMeta {
    TokenMeta {
        access_expires_at: Some(start() + chrono::Duration::seconds(expires_in_secs)),
        refresh_expires_at: None,
        scopes: vec!["s1".to_string()],
        refreshable: true,
    }
}

fn access_of(credential: &Credential) -> String {
    match credential {
        Credential::OAuth(t) => t.access_token.expose().clone(),
        _ => panic!("not an OAuth credential"),
    }
}

fn config() -> ManagerConfig {
    ManagerConfig {
        skew: Duration::from_secs(300),
        lease: Duration::from_millis(500),
        poll: Duration::from_millis(5),
        refresh_timeout: Duration::from_secs(5),
    }
}

struct Rig {
    clock: Arc<ManualClock>,
    memory: Arc<MemoryTokenStore>,
}

fn rig(expires_in_secs: i64) -> Rig {
    let clock = Arc::new(ManualClock::new(start()));
    let memory = Arc::new(MemoryTokenStore::new(clock.clone()));
    memory.insert(&account(), tokens("a-old", "r-old"), meta(expires_in_secs));
    Rig { clock, memory }
}

fn manager(rig: &Rig, store: Arc<dyn TokenStore>) -> TokenManager {
    let clock: Arc<dyn Clock> = rig.clock.clone();
    TokenManager::new(store, clock, config())
}

/// A platform that rotates the refresh token: every refresh answers a new pair.
struct Rotating {
    calls: AtomicUsize,
}

impl Rotating {
    fn new() -> Rotating {
        Rotating {
            calls: AtomicUsize::new(0),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Refresher for Rotating {
    async fn refresh(&self, _current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok((tokens("a-new", "r-new"), meta(3600)))
    }
}

fn rotating_spec(token_url: &str) -> OAuthSpec {
    OAuthSpec {
        platform: "tiktok",
        authorize_url: "https://example.invalid/authorize".to_string(),
        token_url: token_url.to_string(),
        scope_separator: ",",
        client_id_param: "client_key",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: false,
        extra_authorize_params: Vec::new(),
        error_hint: |_, _| Hint::None,
    }
}

fn app() -> OAuthApp {
    OAuthApp {
        client_id: "ck-test".to_string(),
        client_secret: Secret::new("APP-SECRET".to_string()),
    }
}

#[tokio::test]
async fn a_lost_reply_to_a_rotating_refresh_is_not_repeated_with_the_spent_token() {
    // The platform rotated the refresh token and the answer never arrived. Repeating the request
    // with the old token would be refused as invalid_grant and flag a healthy account for
    // reconnecting: the request is sent once, and the account is not flagged.
    for expires_in in [60i64, -10] {
        let valid = r#"{"access_token":"a-new","refresh_token":"r-new","expires_in":3600}"#;
        let (addr, log) = scripted_server(vec![
            Turn::DropAfterRequest,
            Turn::Reply {
                status: 200,
                body: valid.to_string(),
            },
        ]);
        let rig = rig(expires_in);
        let store: Arc<dyn TokenStore> = rig.memory.clone();
        let refresher = OAuthRefresher::new(
            fast_http(),
            rotating_spec(&format!("http://{addr}/token")),
            app(),
        );
        let result = manager(&rig, store).fresh(&account(), &refresher).await;
        match (expires_in, &result) {
            // still valid for 60 s: the stored token is kept and used
            (60, Ok(stored)) => assert_eq!(access_of(&stored.credential), "a-old"),
            // already expired: an honest failure, not a reconnect request
            (-10, Err(TokenError::RefreshFailed { .. })) => {}
            other => panic!("unexpected result for {expires_in}: {other:?}"),
        }
        assert_eq!(
            log.lock().expect("log lock").len(),
            1,
            "{expires_in}: one request"
        );
        assert_eq!(
            rig.memory.reauth(&account()),
            None,
            "{expires_in}: the account is not flagged"
        );
        assert_eq!(
            rig.memory.failures(&account()),
            1,
            "{expires_in}: the failure is counted"
        );
    }
}

/// A store whose write can fail, be refused, or lose its claim, then behave.
struct Flaky {
    inner: Arc<MemoryTokenStore>,
    errors_left: AtomicUsize,
    mode: Mutex<Option<Refusal>>,
}

#[derive(Clone, Copy)]
enum Refusal {
    /// The claim lapsed: it is freed and the write is refused once.
    ClaimLapsed,
    /// Another worker wrote first: its credential is stored and the write is refused once.
    OtherWriter,
}

impl Flaky {
    fn new(inner: Arc<MemoryTokenStore>, errors: usize, mode: Option<Refusal>) -> Flaky {
        Flaky {
            inner,
            errors_left: AtomicUsize::new(errors),
            mode: Mutex::new(mode),
        }
    }
}

#[async_trait]
impl TokenStore for Flaky {
    async fn load(&self, account: &AccountKey) -> Result<Option<StoredCredential>, StoreError> {
        self.inner.load(account).await
    }
    async fn claim_refresh(
        &self,
        account: &AccountKey,
        expected_revision: i64,
        lease: Duration,
    ) -> Result<Claim, StoreError> {
        self.inner
            .claim_refresh(account, expected_revision, lease)
            .await
    }
    async fn replace(
        &self,
        account: &AccountKey,
        claim: &ClaimToken,
        expected_revision: i64,
        next: &Credential,
        meta: &TokenMeta,
    ) -> Result<bool, StoreError> {
        if self
            .errors_left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            return Err(StoreError::Unavailable);
        }
        let refusal = self.mode.lock().expect("mode lock").take();
        match refusal {
            Some(Refusal::ClaimLapsed) => {
                self.inner.release(account, claim).await?;
                Ok(false)
            }
            Some(Refusal::OtherWriter) => {
                self.inner
                    .replace(
                        account,
                        claim,
                        expected_revision,
                        &tokens("a-other", "r-other"),
                        &meta_of(3600),
                    )
                    .await?;
                Ok(false)
            }
            None => {
                self.inner
                    .replace(account, claim, expected_revision, next, meta)
                    .await
            }
        }
    }
    async fn release(&self, account: &AccountKey, claim: &ClaimToken) -> Result<(), StoreError> {
        self.inner.release(account, claim).await
    }
    async fn note_failure(&self, account: &AccountKey, code: &str) -> Result<u32, StoreError> {
        self.inner.note_failure(account, code).await
    }
    async fn require_reauth(
        &self,
        account: &AccountKey,
        code: &str,
        expected_revision: i64,
    ) -> Result<(), StoreError> {
        self.inner
            .require_reauth(account, code, expected_revision)
            .await
    }
}

fn meta_of(expires_in_secs: i64) -> TokenMeta {
    meta(expires_in_secs)
}

#[tokio::test]
async fn a_store_write_that_fails_is_retried_and_the_rotated_token_is_kept() {
    for errors in [1usize, 2] {
        let rig = rig(60);
        let flaky = Arc::new(Flaky::new(rig.memory.clone(), errors, None));
        let refresher = Rotating::new();
        let got = manager(&rig, flaky)
            .fresh(&account(), &refresher)
            .await
            .unwrap_or_else(|error| panic!("{errors} failures: {error}"));
        assert_eq!(access_of(&got.credential), "a-new", "{errors}");
        assert_eq!(refresher.calls(), 1, "{errors}: the platform is asked once");
        let stored = rig.memory.get(&account()).expect("stored");
        assert_eq!(access_of(&stored.credential), "a-new", "{errors}");
        assert_eq!(stored.revision, 2, "{errors}");
        assert!(
            !rig.memory.claim_active(&account()),
            "{errors}: the claim is freed"
        );
    }
}

#[tokio::test]
async fn a_store_that_keeps_failing_gives_up_after_three_writes_and_frees_the_claim() {
    let rig = rig(60);
    let flaky = Arc::new(Flaky::new(rig.memory.clone(), 3, None));
    let refresher = Rotating::new();
    let error = manager(&rig, flaky)
        .fresh(&account(), &refresher)
        .await
        .unwrap_err();
    assert_eq!(error, TokenError::StoreUnavailable);
    assert_eq!(refresher.calls(), 1);
    assert!(!rig.memory.claim_active(&account()), "the claim is freed");
}

#[tokio::test]
async fn a_claim_that_lapsed_during_the_refresh_is_taken_again_and_the_write_goes_through() {
    let rig = rig(60);
    let flaky = Arc::new(Flaky::new(
        rig.memory.clone(),
        0,
        Some(Refusal::ClaimLapsed),
    ));
    let refresher = Rotating::new();
    let got = manager(&rig, flaky)
        .fresh(&account(), &refresher)
        .await
        .expect("saved on the second write");
    assert_eq!(access_of(&got.credential), "a-new");
    assert_eq!(refresher.calls(), 1, "the platform is not asked twice");
    assert_eq!(
        access_of(&rig.memory.get(&account()).unwrap().credential),
        "a-new"
    );
}

#[tokio::test]
async fn a_write_refused_because_another_worker_wrote_first_is_not_forced() {
    let rig = rig(60);
    let flaky = Arc::new(Flaky::new(
        rig.memory.clone(),
        0,
        Some(Refusal::OtherWriter),
    ));
    let refresher = Rotating::new();
    let error = manager(&rig, flaky)
        .fresh(&account(), &refresher)
        .await
        .unwrap_err();
    assert_eq!(error, TokenError::ClaimLost);
    // the newer revision is the one that stays
    let stored = rig.memory.get(&account()).unwrap();
    assert_eq!(access_of(&stored.credential), "a-other");
    assert_eq!(stored.revision, 2);
}

/// Refuses the grant, but only after another worker has refreshed the account.
struct RefusedAfterAnotherRefresh {
    memory: Arc<MemoryTokenStore>,
}

#[async_trait]
impl Refresher for RefusedAfterAnotherRefresh {
    async fn refresh(&self, _current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        // another worker's refresh lands while this one is in flight: the revision moves on
        self.memory
            .force_revision(&account(), tokens("a-other", "r-other"), meta(3600));
        Err(SdkError::from_answer(
            "tiktok",
            Phase::Read,
            400,
            Hint::AuthExpired,
            "invalid_grant",
            "the old refresh token was spent",
            &[],
        ))
    }
}

#[tokio::test]
async fn a_refusal_seen_on_an_old_revision_does_not_flag_a_newer_credential() {
    let rig = rig(60);
    let store: Arc<dyn TokenStore> = rig.memory.clone();
    let refresher = RefusedAfterAnotherRefresh {
        memory: rig.memory.clone(),
    };
    let error = manager(&rig, store)
        .fresh(&account(), &refresher)
        .await
        .unwrap_err();
    assert_eq!(error, TokenError::ReauthRequired);
    assert_eq!(
        rig.memory.reauth(&account()),
        None,
        "the account holds a newer, healthy credential and must not be flagged"
    );
    assert_eq!(
        access_of(&rig.memory.get(&account()).unwrap().credential),
        "a-other"
    );
}

#[tokio::test]
async fn a_forced_refresh_replaces_a_token_that_looks_valid_once() {
    let rig = rig(3600);
    let store: Arc<dyn TokenStore> = rig.memory.clone();
    let manager = manager(&rig, store);
    let refresher = Rotating::new();

    // fresh trusts the expiry and does nothing
    let seen = manager.fresh(&account(), &refresher).await.expect("fresh");
    assert_eq!(access_of(&seen.credential), "a-old");
    assert_eq!(refresher.calls(), 0);

    // the platform refused that token (401): refresh it although it looks valid
    let forced = manager
        .force_refresh(&account(), &refresher, seen.revision)
        .await
        .expect("forced");
    assert_eq!(access_of(&forced.credential), "a-new");
    assert_eq!(forced.revision, 2);
    assert_eq!(refresher.calls(), 1);

    // a second caller that also saw revision 1 is handed the new credential, with no second refresh
    let again = manager
        .force_refresh(&account(), &refresher, seen.revision)
        .await
        .expect("already refreshed");
    assert_eq!(again.revision, 2);
    assert_eq!(refresher.calls(), 1, "one refresh for two callers");
}

#[tokio::test]
async fn a_forced_refresh_never_hands_back_the_token_the_platform_refused() {
    // The refresh fails with a transient error; the stored token is unexpired but was just
    // refused, so the caller gets an error, not that token.
    let first = rig(3600);
    let store: Arc<dyn TokenStore> = first.memory.clone();
    struct Down;
    #[async_trait]
    impl Refresher for Down {
        async fn refresh(&self, _c: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
            Err(SdkError::new(
                "tiktok",
                Phase::Read,
                ErrorClass::Retryable,
                "http_503",
                "down",
                &[],
            ))
        }
    }
    let error = manager(&first, store)
        .force_refresh(&account(), &Down, 1)
        .await
        .unwrap_err();
    assert_eq!(
        error,
        TokenError::RefreshFailed {
            code: "http_503".to_string()
        }
    );

    // a credential that cannot be refreshed at all needs the member
    let other = rig(3600);
    let mut not_refreshable = meta(3600);
    not_refreshable.refreshable = false;
    other
        .memory
        .insert(&account(), tokens("a-old", "r-old"), not_refreshable);
    let store: Arc<dyn TokenStore> = other.memory.clone();
    let error = manager(&other, store)
        .force_refresh(&account(), &Rotating::new(), 1)
        .await
        .unwrap_err();
    assert_eq!(error, TokenError::ReauthRequired);
}
