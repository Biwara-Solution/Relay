//! Credentials, the store trait the caller implements, and the token manager that refreshes a
//! credential exactly once however many callers ask at the same time.
//!
//! The crate never learns what a database is. A [`TokenStore`] holds credentials with a revision
//! number (the compare-and-swap) and a refresh claim (one holder per revision, with a lease).
//! [`TokenManager::fresh`] returns a credential that is valid for at least the skew, refreshing it
//! through a platform's [`Refresher`] when it must.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::error::{ErrorClass, Phase, SdkError, redact};
use crate::secret::Secret;

/// Names an account to the store. The SDK never looks inside.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AccountKey(pub String);

/// An OAuth token pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokens {
    pub access_token: Secret<String>,
    pub refresh_token: Option<Secret<String>>,
    /// TikTok's `open_id`; `None` elsewhere.
    pub open_id: Option<String>,
}

/// A Bluesky session and what is needed to sign in again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlueskyCredential {
    /// The service the session lives on (an app password is never sent anywhere else).
    pub service: String,
    /// The handle or e-mail the member signs in with.
    pub identifier: String,
    pub app_password: Secret<String>,
    pub did: String,
    pub handle: String,
    pub access_jwt: Secret<String>,
    pub refresh_jwt: Secret<String>,
    pub pds_endpoint: Option<String>,
}

/// What a platform account is signed in with. `Debug` shows no secret: every secret field is a
/// [`Secret`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Credential {
    OAuth(OAuthTokens),
    Bluesky(BlueskyCredential),
}

/// What is known about a credential without opening it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMeta {
    /// When the access token stops working; `None` when the platform never said.
    pub access_expires_at: Option<DateTime<Utc>>,
    pub refresh_expires_at: Option<DateTime<Utc>>,
    pub scopes: Vec<String>,
    /// False for a credential that can only be renewed by the member (LinkedIn without a refresh
    /// token) and for one the platform asked to reconnect.
    pub refreshable: bool,
}

/// A credential as stored, with its revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCredential {
    pub credential: Credential,
    pub meta: TokenMeta,
    pub revision: i64,
}

/// Proof of a won refresh claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimToken(pub String);

/// The result of asking to refresh a revision.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Claim {
    Won(ClaimToken),
    Lost,
}

/// Why a store call failed. The two key errors are not a reason to ask the member to reconnect.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    #[error("the credential store is unavailable")]
    Unavailable,
    #[error("the token encryption key is not configured")]
    KeyMissing,
    #[error("the stored credential cannot be opened with the configured keys")]
    KeyUnreadable,
    #[error("the credential store failed: {0}")]
    Other(String),
}

/// Where credentials live. Implemented by the caller (the service keeps them sealed in Postgres).
#[async_trait]
pub trait TokenStore: Send + Sync {
    /// The stored credential, or `None` when the account has none. A credential the platform asked
    /// the member to renew must come back with `meta.refreshable == false`.
    async fn load(&self, account: &AccountKey) -> Result<Option<StoredCredential>, StoreError>;

    /// Atomically takes the right to refresh THIS revision. Exactly one concurrent caller gets
    /// `Won`; the claim lapses after `lease`.
    async fn claim_refresh(
        &self,
        account: &AccountKey,
        expected_revision: i64,
        lease: Duration,
    ) -> Result<Claim, StoreError>;

    /// Writes the new credential only if the revision and the claim are still ours; `Ok(false)`
    /// means they are not. The stored revision becomes `expected_revision + 1`.
    async fn replace(
        &self,
        account: &AccountKey,
        claim: &ClaimToken,
        expected_revision: i64,
        next: &Credential,
        meta: &TokenMeta,
    ) -> Result<bool, StoreError>;

    /// Frees the claim after a failed refresh.
    async fn release(&self, account: &AccountKey, claim: &ClaimToken) -> Result<(), StoreError>;

    /// Counts one more consecutive transient failure and returns the count.
    async fn note_failure(&self, account: &AccountKey, code: &str) -> Result<u32, StoreError>;

    /// The platform refused the grant for good: the member must reconnect.
    async fn require_reauth(&self, account: &AccountKey, code: &str) -> Result<(), StoreError>;
}

/// Renews a credential at its platform. One implementation per platform.
#[async_trait]
pub trait Refresher: Send + Sync {
    /// Asks the platform for a new credential. The result carries what the platform returned; the
    /// manager fills scopes and the refresh expiry from the stored values when it returns none.
    async fn refresh(&self, current: &Credential) -> Result<(Credential, TokenMeta), SdkError>;
}

/// Why [`TokenManager::fresh`] could not return a usable credential.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TokenError {
    /// The account has no credential.
    #[error("the account has no stored credential")]
    NotFound,
    /// The member has to connect the account again.
    #[error("the account must be reconnected")]
    ReauthRequired,
    /// The refresh did not work and the stored token cannot be used; the account is not flagged.
    #[error("the token could not be refreshed ({code})")]
    RefreshFailed { code: String },
    /// The platform issued a new token but it could not be saved: another holder had taken over.
    #[error("the refreshed token could not be saved")]
    ClaimLost,
    #[error("the token encryption key is not configured")]
    KeyMissing,
    #[error("the stored credential cannot be opened with the configured keys")]
    KeyUnreadable,
    #[error("the credential store is unavailable")]
    StoreUnavailable,
    #[error("the credential store failed: {0}")]
    Store(String),
}

impl From<StoreError> for TokenError {
    fn from(error: StoreError) -> TokenError {
        match error {
            StoreError::Unavailable => TokenError::StoreUnavailable,
            StoreError::KeyMissing => TokenError::KeyMissing,
            StoreError::KeyUnreadable => TokenError::KeyUnreadable,
            StoreError::Other(message) => TokenError::Store(redact(&message, &[])),
        }
    }
}

/// Timings of the manager; tests shrink them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagerConfig {
    /// A token with less than this left is refreshed.
    pub skew: Duration,
    /// How long a claim lasts, and how long a waiting caller waits for the holder before it tries
    /// to claim again.
    pub lease: Duration,
    /// How often a waiting caller looks at the store.
    pub poll: Duration,
    /// The longest a refresh request may take.
    pub refresh_timeout: Duration,
}

impl Default for ManagerConfig {
    fn default() -> ManagerConfig {
        ManagerConfig {
            skew: Duration::from_secs(300),
            lease: Duration::from_secs(60),
            poll: Duration::from_millis(250),
            refresh_timeout: Duration::from_secs(15),
        }
    }
}

/// How many times a waiting caller waits out a lease before it gives up.
const MAX_LOST_ROUNDS: u32 = 3;

/// Hands out credentials that are valid, refreshing them once however many callers ask.
#[derive(Clone)]
pub struct TokenManager {
    store: Arc<dyn TokenStore>,
    clock: Arc<dyn Clock>,
    config: ManagerConfig,
}

impl fmt::Debug for TokenManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenManager")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl TokenManager {
    pub fn new(
        store: Arc<dyn TokenStore>,
        clock: Arc<dyn Clock>,
        config: ManagerConfig,
    ) -> TokenManager {
        TokenManager {
            store,
            clock,
            config,
        }
    }

    /// A credential that is valid for more than the skew, refreshed if it had to be.
    ///
    /// - valid for more than `skew`: returned as stored;
    /// - not refreshable: returned while unexpired, `ReauthRequired` once expired;
    /// - otherwise one caller wins the claim and refreshes, the others wait for the new revision
    ///   (or for the lease, then try to claim themselves; three rounds at most).
    pub async fn fresh(
        &self,
        account: &AccountKey,
        refresher: &dyn Refresher,
    ) -> Result<StoredCredential, TokenError> {
        let mut lost_rounds = 0;
        loop {
            let stored = self
                .store
                .load(account)
                .await?
                .ok_or(TokenError::NotFound)?;
            let now = self.clock.now();
            if self.valid_beyond_skew(&stored.meta, now) {
                return Ok(stored);
            }
            if !stored.meta.refreshable {
                return if self.unexpired(&stored.meta, now) {
                    Ok(stored)
                } else {
                    Err(TokenError::ReauthRequired)
                };
            }
            match self
                .store
                .claim_refresh(account, stored.revision, self.config.lease)
                .await?
            {
                Claim::Won(claim) => {
                    return self
                        .refresh_as_holder(account, refresher, stored, claim)
                        .await;
                }
                Claim::Lost => {
                    if self.wait_for_the_holder(account, stored.revision).await? {
                        continue;
                    }
                    lost_rounds += 1;
                    if lost_rounds >= MAX_LOST_ROUNDS {
                        return Err(TokenError::RefreshFailed {
                            code: "claim_timeout".to_string(),
                        });
                    }
                }
            }
        }
    }

    fn valid_beyond_skew(&self, meta: &TokenMeta, now: DateTime<Utc>) -> bool {
        match meta.access_expires_at {
            None => true,
            Some(expires) => {
                let skew = chrono::Duration::from_std(self.config.skew).unwrap_or_default();
                expires - now > skew
            }
        }
    }

    fn unexpired(&self, meta: &TokenMeta, now: DateTime<Utc>) -> bool {
        meta.access_expires_at.is_none_or(|expires| expires > now)
    }

    /// Looks at the store until the revision changes (`true`) or the lease has been waited out
    /// (`false`). The wait is counted in poll intervals, not read from the clock.
    async fn wait_for_the_holder(
        &self,
        account: &AccountKey,
        revision: i64,
    ) -> Result<bool, TokenError> {
        let mut waited = Duration::ZERO;
        while waited < self.config.lease {
            let jitter_ms = (self.config.poll.as_millis() as u64) / 4;
            let jitter = Duration::from_millis(rand::random_range(0..=jitter_ms));
            let pause = self.config.poll + jitter;
            tokio::time::sleep(pause).await;
            waited += pause;
            match self.store.load(account).await? {
                None => return Err(TokenError::NotFound),
                Some(current) if current.revision != revision => return Ok(true),
                Some(_) => {}
            }
        }
        Ok(false)
    }

    async fn refresh_as_holder(
        &self,
        account: &AccountKey,
        refresher: &dyn Refresher,
        stored: StoredCredential,
        claim: ClaimToken,
    ) -> Result<StoredCredential, TokenError> {
        let outcome = tokio::time::timeout(
            self.config.refresh_timeout,
            refresher.refresh(&stored.credential),
        )
        .await
        .unwrap_or_else(|_| {
            Err(SdkError::new(
                "sdk",
                Phase::Read,
                ErrorClass::Retryable,
                "refresh_timeout",
                "the refresh request timed out",
                &[],
            ))
        });
        match outcome {
            Ok((next, mut meta)) => {
                if meta.scopes.is_empty() {
                    meta.scopes = stored.meta.scopes.clone();
                }
                if meta.refresh_expires_at.is_none() {
                    meta.refresh_expires_at = stored.meta.refresh_expires_at;
                }
                match self
                    .store
                    .replace(account, &claim, stored.revision, &next, &meta)
                    .await
                {
                    Ok(true) => Ok(StoredCredential {
                        credential: next,
                        meta,
                        revision: stored.revision + 1,
                    }),
                    Ok(false) => {
                        tracing::error!(
                            "a refreshed token could not be saved because the claim or the revision changed"
                        );
                        Err(TokenError::ClaimLost)
                    }
                    Err(error) => {
                        tracing::error!("a refreshed token could not be saved: the store failed");
                        let _ = self.store.release(account, &claim).await;
                        Err(error.into())
                    }
                }
            }
            Err(error) => self.refresh_failed(account, stored, claim, error).await,
        }
    }

    async fn refresh_failed(
        &self,
        account: &AccountKey,
        stored: StoredCredential,
        claim: ClaimToken,
        error: SdkError,
    ) -> Result<StoredCredential, TokenError> {
        if error.class == ErrorClass::AuthExpired {
            if let Err(store_error) = self.store.require_reauth(account, &error.code).await {
                let _ = self.store.release(account, &claim).await;
                return Err(store_error.into());
            }
            let _ = self.store.release(account, &claim).await;
            return Err(TokenError::ReauthRequired);
        }
        let _ = self.store.release(account, &claim).await;
        if error.code == APP_CREDENTIALS_REJECTED {
            return Err(TokenError::RefreshFailed { code: error.code });
        }
        if let Err(store_error) = self.store.note_failure(account, &error.code).await {
            tracing::warn!(error = %store_error, "a refresh failure could not be counted");
        }
        if self.unexpired(&stored.meta, self.clock.now()) {
            return Ok(stored);
        }
        Err(TokenError::RefreshFailed { code: error.code })
    }
}

/// The code of a refresh refused because the developer app's own credentials were rejected: our
/// problem, not the member's, so the account is never flagged for it.
pub const APP_CREDENTIALS_REJECTED: &str = "app_credentials_rejected";
