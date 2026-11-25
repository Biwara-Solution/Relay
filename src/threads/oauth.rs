//! Threads: authorize URL, code exchange, refresh and profile discovery.
//!
//! T1 (<https://developers.facebook.com/documentation/threads/get-started/get-access-tokens-and-permissions>,
//! read 20 Nov 2026): authorize at `https://threads.com/oauth/authorize` with `client_id` (the
//! **Threads** app id, not the Meta app id), `redirect_uri`, `response_type=code`, `scope`
//! (comma-separated; `threads_basic` is required) and `state`. The code is valid for one hour and
//! can be used once; a cancelled approval comes back with `error=access_denied`.
//!
//! T2 (same page): `POST https://graph.threads.com/oauth/access_token` with `client_id`,
//! `client_secret`, `grant_type=authorization_code`, `redirect_uri` and `code` answers
//! `{"access_token","token_type","user_id"}`: a token that lives one hour.
//!
//! T3 (<https://developers.facebook.com/documentation/threads/get-started/long-lived-tokens>):
//! `GET https://graph.threads.com/access_token?grant_type=th_exchange_token&client_secret=..&access_token=<short>`
//! answers a 60-day token (`expires_in` about 5 184 000). It must be done on a server.
//!
//! T4 (same page): `GET https://graph.threads.com/refresh_access_token?grant_type=th_refresh_token&access_token=<long>`
//! answers a new 60-day token. It works once the token is at least 24 hours old, is not expired and
//! the member granted `threads_basic`. A token that was not refreshed within 60 days cannot be
//! refreshed any more. **There is no refresh token: the access token refreshes itself.** The stored
//! credential therefore has `refresh_token: None`, `refreshable: true`, and the account's Threads
//! user id in `open_id`.
//!
//! The permission grant itself lasts 90 days and is extended by a refresh only for a public profile;
//! a private profile must be asked again (get-started page). That cannot be seen from here: it
//! shows as an expired credential (code `meta_190`) when it happens.

use async_trait::async_trait;
use serde_json::Value;

use super::{PLATFORM, Threads, ThreadsEndpoints, errors};
use crate::error::{Hint, Phase, SdkError};
use crate::oauth::{self, OAuthApp, OAuthSpec, PkceMode, TokenGrant};
use crate::secret::Secret;
use crate::token::{Credential, OAuthTokens, Refresher, TokenMeta};

/// Read the member's profile (always needed).
pub const SCOPE_BASIC: &str = "threads_basic";
/// Create and publish posts.
pub const SCOPE_CONTENT_PUBLISH: &str = "threads_content_publish";
/// Read the replies to the member's posts.
pub const SCOPE_READ_REPLIES: &str = "threads_read_replies";
/// Create replies and hide or show them.
pub const SCOPE_MANAGE_REPLIES: &str = "threads_manage_replies";
/// Read the numbers of a post and of the profile.
pub const SCOPE_MANAGE_INSIGHTS: &str = "threads_manage_insights";
/// Delete a post. The app's permission list names it (checked in the dashboard on 20 Nov 2026), and\n/// without it a delete is refused with meta_10.
pub const SCOPE_DELETE: &str = "threads_delete";

/// The scopes asked for at connect, all together (the same rule as YouTube: no option selects a
/// subset, so no feature needs a second connect). The authorize page of the documentation lists
/// five values; `threads_delete` is the sixth, which the dashboard offers as an app permission and
/// which a delete needs.
pub const SCOPES: [&str; 6] = [
    SCOPE_BASIC,
    SCOPE_CONTENT_PUBLISH,
    SCOPE_READ_REPLIES,
    SCOPE_MANAGE_REPLIES,
    SCOPE_MANAGE_INSIGHTS,
    SCOPE_DELETE,
];
/// A profile found by [`Threads::discover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredAccount {
    /// The Threads user id: the account's external id, and the id every publish call uses.
    pub id: String,
    pub username: String,
    /// The display name; empty when the profile has none.
    pub name: String,
}

/// How Threads does OAuth (T1). The code exchange and the refresh are not the standard shape (a
/// second call trades the short token, and the refresh sends the access token), so they are made
/// by [`Threads::exchange_code`] and [`ThreadsRefresher`]; this describes the authorize step.
pub fn spec(endpoints: &ThreadsEndpoints) -> OAuthSpec {
    OAuthSpec {
        platform: PLATFORM,
        authorize_url: endpoints.authorize_url.clone(),
        token_url: format!(
            "{}/oauth/access_token",
            endpoints.api_base.trim_end_matches('/')
        ),
        scope_separator: ",",
        client_id_param: "client_id",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: true,
        extra_authorize_params: Vec::new(),
        error_hint: |_, _| Hint::None,
    }
}

/// A whole number of seconds, written as a number or as text.
fn seconds(value: &Value, key: &str) -> Option<u64> {
    match value.get(key)? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// An id written as a number or as text.
fn id_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl Threads {
    /// The OAuth description of Threads for the endpoints of this client.
    pub fn spec(&self) -> OAuthSpec {
        spec(&self.endpoints)
    }

    /// The refresher of Threads credentials.
    pub fn refresher(&self) -> ThreadsRefresher {
        ThreadsRefresher {
            threads: self.clone(),
        }
    }

    /// The URL the member is sent to (T1).
    pub fn authorize_url(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        state: &str,
    ) -> Result<String, SdkError> {
        oauth::authorize_url(&self.spec(), app, redirect_uri, &SCOPES, state, None)
    }

    /// Trades the authorization code for a **60-day** token: the one-hour token of the code
    /// exchange (T2) is traded at once for the long-lived one (T3). The grant carries the token,
    /// its lifetime and the Threads user id (`open_id`). The granted scopes are not in either
    /// answer, so the list is empty.
    ///
    /// Neither call is repeated: the code is spent by the first request.
    pub async fn exchange_code(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        code: &str,
    ) -> Result<TokenGrant, SdkError> {
        self.exchange_code_inner(app, redirect_uri, code)
            .await
            .map_err(crate::meta::code_maybe_spent)
    }

    async fn exchange_code_inner(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        code: &str,
    ) -> Result<TokenGrant, SdkError> {
        let secret = app.client_secret.expose();
        let short = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::POST,
                &self.unversioned("/oauth/access_token"),
            )
            .secret(secret)
            .secret(code)
            .no_retry()
            .form(&[
                ("client_id", app.client_id.as_str()),
                ("client_secret", secret.as_str()),
                ("grant_type", "authorization_code"),
                ("redirect_uri", redirect_uri),
                ("code", code),
            ])
            .send(errors::read_error)
            .await?;
        let short_value: Value = short.json()?;
        let (Some(short_token), Some(user_id)) = (
            short_value
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
            id_text(&short_value, "user_id"),
        ) else {
            return Err(short.malformed(
                "token_answer_malformed",
                "the token answer has no access token or no user id",
            ));
        };
        let long = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::GET,
                &self.unversioned("/access_token"),
            )
            .secret(secret)
            .secret(&short_token)
            .no_retry()
            .query(&[
                ("grant_type", "th_exchange_token"),
                ("client_secret", secret.as_str()),
                ("access_token", short_token.as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let long_value: Value = long.json()?;
        let Some(access_token) = long_value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
        else {
            return Err(long.malformed(
                "token_answer_malformed",
                "the long-lived token answer has no access token",
            ));
        };
        Ok(TokenGrant {
            access_token: Secret::new(access_token),
            refresh_token: None,
            expires_in: seconds(&long_value, "expires_in"),
            refresh_expires_in: None,
            scope: Vec::new(),
            open_id: Some(user_id),
        })
    }

    /// The credential to store for the grant of [`Threads::exchange_code`]: the token and a meta that
    /// says `refreshable: true`, because the token refreshes itself (there is no refresh token) and
    /// the token manager must keep it alive. Give that manager [`REFRESH_SKEW`](super::REFRESH_SKEW) so that a refresh
    /// happens in time: Meta refuses a token younger than 24 hours and cannot refresh an expired one.
    pub fn credential_from_grant(&self, grant: TokenGrant) -> (Credential, TokenMeta) {
        let (tokens, meta) = grant.into_self_refreshing(self.clock.now());
        (Credential::OAuth(tokens), meta)
    }

    /// The profile of the member who holds `access`: `GET /me?fields=id,username,name`.
    pub async fn discover(&self, access: &Secret<String>) -> Result<DiscoveredAccount, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::GET,
                &self.versioned("/me"),
            )
            .secret(access.expose())
            .query(&[
                ("fields", "id,username,name"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(id) = id_text(&value, "id") else {
            return Err(answer.malformed("profile_malformed", "the profile has no id"));
        };
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Ok(DiscoveredAccount {
            id,
            username: text("username"),
            name: text("name"),
        })
    }
}

/// Renews a Threads credential: the access token is sent to `refresh_access_token` and a new
/// 60-day token comes back (T4). Made by [`Threads::refresher`].
#[derive(Debug, Clone)]
pub struct ThreadsRefresher {
    threads: Threads,
}

#[async_trait]
impl Refresher for ThreadsRefresher {
    async fn refresh(&self, current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        let Credential::OAuth(tokens) = current else {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "not_oauth",
                "the credential is not an OAuth credential",
            ));
        };
        let access = tokens.access_token.expose();
        let answer = self
            .threads
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::GET,
                &self.threads.unversioned("/refresh_access_token"),
            )
            .secret(access)
            // Not repeated: the token manager's claim keeps two workers from refreshing one
            // revision, and the new token must be stored by the one that got it.
            .no_retry()
            .query(&[
                ("grant_type", "th_refresh_token"),
                ("access_token", access.as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(next) = value
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
        else {
            return Err(answer.malformed(
                "token_answer_malformed",
                "the refresh answer has no access token",
            ));
        };
        let now = self.threads.clock.now();
        let lifetime = seconds(&value, "expires_in");
        let meta = TokenMeta {
            access_expires_at: lifetime.and_then(|s| {
                now.checked_add_signed(chrono::Duration::seconds(
                    s.min(crate::meta::MAX_TOKEN_LIFETIME_SECONDS) as i64,
                ))
            }),
            refresh_expires_at: None,
            scopes: Vec::new(),
            refreshable: true,
        };
        Ok((
            Credential::OAuth(OAuthTokens {
                access_token: Secret::new(next),
                refresh_token: None,
                open_id: tokens.open_id.clone(),
            }),
            meta,
        ))
    }
}
