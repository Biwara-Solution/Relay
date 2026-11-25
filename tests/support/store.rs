//! An in-memory `TokenStore` with the same compare-and-swap and claim rules as the Postgres one,
//! and a clock the test moves by hand.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use relay::clock::Clock;
use relay::token::{
    AccountKey, Claim, ClaimToken, Credential, StoreError, StoredCredential, TokenMeta, TokenStore,
};

/// A clock that moves only when told to.
pub struct ManualClock(Mutex<DateTime<Utc>>);

impl ManualClock {
    pub fn new(start: DateTime<Utc>) -> ManualClock {
        ManualClock(Mutex::new(start))
    }

    pub fn advance(&self, by: Duration) {
        let mut now = self.0.lock().expect("clock lock");
        *now += chrono::Duration::from_std(by).expect("duration");
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().expect("clock lock")
    }
}

struct Row {
    stored: StoredCredential,
    claim: Option<(String, DateTime<Utc>)>,
    failures: u32,
    reauth: Option<String>,
}

/// Credentials in a map, with a lease measured by the injected clock.
pub struct MemoryTokenStore {
    rows: Mutex<HashMap<String, Row>>,
    clock: Arc<dyn Clock>,
    counter: AtomicU64,
    load_error: Mutex<Option<StoreError>>,
    events: Mutex<Vec<String>>,
}

impl MemoryTokenStore {
    pub fn new(clock: Arc<dyn Clock>) -> MemoryTokenStore {
        MemoryTokenStore {
            rows: Mutex::new(HashMap::new()),
            clock,
            counter: AtomicU64::new(0),
            load_error: Mutex::new(None),
            events: Mutex::new(Vec::new()),
        }
    }

    /// Adds an account at revision 1.
    pub fn insert(&self, account: &AccountKey, credential: Credential, meta: TokenMeta) {
        self.rows.lock().expect("rows lock").insert(
            account.0.clone(),
            Row {
                stored: StoredCredential {
                    credential,
                    meta,
                    revision: 1,
                },
                claim: None,
                failures: 0,
                reauth: None,
            },
        );
    }

    /// Another worker's refresh lands: the stored credential is replaced, the revision moves on
    /// and any claim is gone.
    pub fn force_revision(&self, account: &AccountKey, credential: Credential, meta: TokenMeta) {
        let mut rows = self.rows.lock().expect("rows lock");
        if let Some(row) = rows.get_mut(&account.0) {
            let revision = row.stored.revision + 1;
            row.stored = StoredCredential {
                credential,
                meta,
                revision,
            };
            row.claim = None;
        }
    }

    /// The stored credential exactly as saved.
    pub fn get(&self, account: &AccountKey) -> Option<StoredCredential> {
        self.rows
            .lock()
            .expect("rows lock")
            .get(&account.0)
            .map(|row| row.stored.clone())
    }

    pub fn failures(&self, account: &AccountKey) -> u32 {
        self.rows.lock().expect("rows lock")[&account.0].failures
    }

    pub fn reauth(&self, account: &AccountKey) -> Option<String> {
        self.rows.lock().expect("rows lock")[&account.0]
            .reauth
            .clone()
    }

    pub fn claim_active(&self, account: &AccountKey) -> bool {
        let now = self.clock.now();
        self.rows.lock().expect("rows lock")[&account.0]
            .claim
            .as_ref()
            .is_some_and(|(_, until)| *until >= now)
    }

    /// Makes every `load` fail with `error` (or work again with `None`).
    pub fn set_load_error(&self, error: Option<StoreError>) {
        *self.load_error.lock().expect("error lock") = error;
    }

    /// What the manager asked of the store, in order (codes only, never a credential).
    pub fn events(&self) -> Vec<String> {
        self.events.lock().expect("events lock").clone()
    }

    fn log(&self, event: String) {
        self.events.lock().expect("events lock").push(event);
    }
}

#[async_trait]
impl TokenStore for MemoryTokenStore {
    async fn load(&self, account: &AccountKey) -> Result<Option<StoredCredential>, StoreError> {
        if let Some(error) = self.load_error.lock().expect("error lock").clone() {
            return Err(error);
        }
        let rows = self.rows.lock().expect("rows lock");
        Ok(rows.get(&account.0).map(|row| {
            let mut stored = row.stored.clone();
            if row.reauth.is_some() {
                stored.meta.refreshable = false;
            }
            stored
        }))
    }

    async fn claim_refresh(
        &self,
        account: &AccountKey,
        expected_revision: i64,
        lease: Duration,
    ) -> Result<Claim, StoreError> {
        let now = self.clock.now();
        let mut rows = self.rows.lock().expect("rows lock");
        let row = rows
            .get_mut(&account.0)
            .ok_or_else(|| StoreError::Other("no such account".to_string()))?;
        let free = row.claim.as_ref().is_none_or(|(_, until)| *until < now);
        if row.stored.revision != expected_revision || !free {
            return Ok(Claim::Lost);
        }
        let token = format!("claim-{}", self.counter.fetch_add(1, Ordering::SeqCst));
        row.claim = Some((
            token.clone(),
            now + chrono::Duration::from_std(lease).expect("lease"),
        ));
        drop(rows);
        self.log("claim_won".to_string());
        Ok(Claim::Won(ClaimToken(token)))
    }

    async fn replace(
        &self,
        account: &AccountKey,
        claim: &ClaimToken,
        expected_revision: i64,
        next: &Credential,
        meta: &TokenMeta,
    ) -> Result<bool, StoreError> {
        let mut rows = self.rows.lock().expect("rows lock");
        let row = rows
            .get_mut(&account.0)
            .ok_or_else(|| StoreError::Other("no such account".to_string()))?;
        let holder = row
            .claim
            .as_ref()
            .is_some_and(|(token, _)| *token == claim.0);
        if row.stored.revision != expected_revision || !holder {
            drop(rows);
            self.log("replace_refused".to_string());
            return Ok(false);
        }
        row.stored = StoredCredential {
            credential: next.clone(),
            meta: meta.clone(),
            revision: expected_revision + 1,
        };
        row.failures = 0;
        row.claim = None;
        drop(rows);
        self.log("replaced".to_string());
        Ok(true)
    }

    async fn release(&self, account: &AccountKey, claim: &ClaimToken) -> Result<(), StoreError> {
        let mut rows = self.rows.lock().expect("rows lock");
        if let Some(row) = rows.get_mut(&account.0)
            && row
                .claim
                .as_ref()
                .is_some_and(|(token, _)| *token == claim.0)
        {
            row.claim = None;
        }
        drop(rows);
        self.log("released".to_string());
        Ok(())
    }

    async fn note_failure(&self, account: &AccountKey, code: &str) -> Result<u32, StoreError> {
        let mut rows = self.rows.lock().expect("rows lock");
        let row = rows
            .get_mut(&account.0)
            .ok_or_else(|| StoreError::Other("no such account".to_string()))?;
        row.failures += 1;
        let count = row.failures;
        drop(rows);
        self.log(format!("failure:{code}"));
        Ok(count)
    }

    async fn require_reauth(
        &self,
        account: &AccountKey,
        code: &str,
        expected_revision: i64,
    ) -> Result<(), StoreError> {
        let mut rows = self.rows.lock().expect("rows lock");
        if let Some(row) = rows.get_mut(&account.0)
            && row.stored.revision == expected_revision
        {
            row.reauth = Some(code.to_string());
        }
        drop(rows);
        self.log(format!("reauth:{code}"));
        Ok(())
    }
}
