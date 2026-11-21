//! Instagram: authorize URL, code exchange, refresh and profile discovery (Instagram Login).
//!
//! I1 (<https://developers.facebook.com/documentation/instagram-platform/instagram-api-with-instagram-login/business-login>,
//! read 20 Nov 2026): authorize at `https://www.instagram.com/oauth/authorize` with `client_id` (the
//! **Instagram** app id), `redirect_uri`, `response_type=code`, `scope` (comma-separated) and `state`.
//! The code is valid for one hour and can be used once; a cancelled approval comes back with
//! `error=access_denied`.
//!
//! I2 (same page): `POST https://api.instagram.com/oauth/access_token` with `client_id`,
//! `client_secret`, `grant_type=authorization_code`, `redirect_uri` and `code` answers a token that
//! lives one hour: `{"data":[{"access_token","user_id","permissions"}]}` (an older flat
//! `{"access_token","user_id"}` is read as well).
//!
//! I3: `GET https://graph.instagram.com/access_token?grant_type=ig_exchange_token&client_secret=..&access_token=<short>`
//! answers a 60-day token (`expires_in` about 5 184 000). It must be done on a server.
//!
//! I4: `GET https://graph.instagram.com/refresh_access_token?grant_type=ig_refresh_token&access_token=<long>`
//! answers a new 60-day token. It works once the token is at least 24 hours old, is not expired and
//! the member granted `instagram_business_basic`. A token not refreshed within 60 days cannot be
//! refreshed any more. **There is no refresh token: the access token refreshes itself.** The stored
//! credential has `refresh_token: None`, `refreshable: true` and the Instagram user id in `open_id`.
//!
//! The older `business_*` scope names were deprecated on 27 Jan 2025 (same page); only the
//! `instagram_business_*` names are used here.

use async_trait::async_trait;
use serde_json::Value;

use super::{Instagram, InstagramEndpoints, PLATFORM, errors};
use crate::error::{Hint, Phase, SdkError};
use crate::oauth::{self, OAuthApp, OAuthSpec, PkceMode, TokenGrant};
use crate::secret::Secret;
use crate::token::{Credential, OAuthTokens, Refresher, TokenMeta};

/// Read the member's profile and media (always needed).
pub const SCOPE_BASIC: &str = "instagram_business_basic";
/// Publish media.
pub const SCOPE_CONTENT_PUBLISH: &str = "instagram_business_content_publish";
/// Read and moderate comments.
pub const SCOPE_MANAGE_COMMENTS: &str = "instagram_business_manage_comments";
/// Read the numbers of media and of the account.
pub const SCOPE_MANAGE_INSIGHTS: &str = "instagram_business_manage_insights";

/// The scopes asked for at connect, all together (the same rule as YouTube and Threads: no option
/// selects a subset). `instagram_business_manage_messages` is not asked for: this client sends no
/// message.
pub const SCOPES: [&str; 4] = [
    SCOPE_BASIC,
    SCOPE_CONTENT_PUBLISH,
    SCOPE_MANAGE_COMMENTS,
    SCOPE_MANAGE_INSIGHTS,
];

/// The permissions of **Unified login** (the Facebook-style names), for the configuration of the
/// Facebook Login for Business setup. `pages_show_list` lets [`Instagram::connected_accounts`] list
/// the Pages and their Instagram accounts. The Instagram Login scopes above do not apply there.
pub const UNIFIED_SCOPES: [&str; 5] = [
    "instagram_basic",
    "instagram_content_publish",
    "instagram_manage_comments",
    "instagram_manage_insights",
    "pages_show_list",
];

/// A profile found by [`Instagram::discover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredAccount {
    /// The Instagram user id: the account's external id, and the id every publish call uses.
    pub id: String,
    pub username: String,
    /// `BUSINESS` or `MEDIA_CREATOR`; empty when the answer did not say.
    pub account_type: String,
    /// The display name; empty when the profile has none.
    pub name: String,
}

/// How Instagram does OAuth (I1). The code exchange and the refresh are not the standard shape, so
/// they are made by [`Instagram::exchange_code`] and [`InstagramRefresher`].
pub fn spec(endpoints: &InstagramEndpoints) -> OAuthSpec {
    OAuthSpec {
        platform: PLATFORM,
        authorize_url: endpoints.authorize_url.clone(),
        token_url: endpoints.token_url.clone(),
        scope_separator: ",",
        client_id_param: "client_id",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: true,
        extra_authorize_params: Vec::new(),
        error_hint: |_, _| Hint::None,
    }
}

fn seconds(value: &Value, key: &str) -> Option<u64> {
    match value.get(key)? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn id_text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn token_of(value: &Value) -> Option<String> {
    value
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

impl Instagram {
    /// The OAuth description of Instagram for the endpoints of this client.
    pub fn spec(&self) -> OAuthSpec {
        spec(&self.endpoints)
    }

    /// The refresher of Instagram credentials.
    pub fn refresher(&self) -> InstagramRefresher {
        InstagramRefresher {
            instagram: self.clone(),
        }
    }

    /// The URL the member is sent to (I1).
    pub fn authorize_url(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        state: &str,
    ) -> Result<String, SdkError> {
        oauth::authorize_url(&self.spec(), app, redirect_uri, &SCOPES, state, None)
    }

    /// Trades the authorization code for a **60-day** token: the one-hour token of the code exchange
    /// (I2) is traded at once for the long-lived one (I3). The grant carries the token, its lifetime
    /// and the Instagram user id (`open_id`). The granted permissions are in the first answer; they
    /// are returned as the grant's scopes when it lists them.
    ///
    /// Neither call is repeated: the code is spent by the first request.
    pub async fn exchange_code(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        code: &str,
    ) -> Result<TokenGrant, SdkError> {
        if self.endpoints.unified {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "not_for_unified_login",
                "Unified login has no code exchange here: the system-user token comes from the Meta dashboard",
            ));
        }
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
                &self.endpoints.token_url,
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
        let body: Value = short.json()?;
        // `{"data":[{...}]}` or the older flat object.
        let item = body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|list| list.first())
            .unwrap_or(&body);
        let (Some(short_token), Some(user_id)) = (token_of(item), id_text(item, "user_id")) else {
            return Err(short.malformed(
                "token_answer_malformed",
                "the token answer has no access token or no user id",
            ));
        };
        let scope: Vec<String> = match item.get("permissions") {
            Some(Value::String(text)) => text
                .split([',', ' '])
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect(),
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect(),
            _ => Vec::new(),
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
                ("grant_type", "ig_exchange_token"),
                ("client_secret", secret.as_str()),
                ("access_token", short_token.as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let long_body: Value = long.json()?;
        let Some(access_token) = token_of(&long_body) else {
            return Err(long.malformed(
                "token_answer_malformed",
                "the long-lived token answer has no access token",
            ));
        };
        Ok(TokenGrant {
            access_token: Secret::new(access_token),
            refresh_token: None,
            expires_in: seconds(&long_body, "expires_in"),
            refresh_expires_in: None,
            scope,
            open_id: Some(user_id),
        })
    }

    /// The credential to store for the grant of [`Instagram::exchange_code`]: the token and a meta that
    /// says `refreshable: true`, because the token refreshes itself (there is no refresh token) and
    /// the token manager must keep it alive. Give that manager [`REFRESH_SKEW`](super::REFRESH_SKEW)
    /// so that a refresh happens in time: Meta refuses a token younger than 24 hours and cannot
    /// refresh an expired one.
    pub fn credential_from_grant(&self, grant: TokenGrant) -> (Credential, TokenMeta) {
        let (tokens, meta) = grant.into_self_refreshing(self.clock.now());
        (Credential::OAuth(tokens), meta)
    }

    /// The profile of the member who holds `access`: `GET /me?fields=user_id,username,name,account_type`.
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
                ("fields", "user_id,username,name,account_type"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(id) = id_text(&value, "user_id").or_else(|| id_text(&value, "id")) else {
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
            account_type: text("account_type"),
            name: text("name"),
        })
    }

    /// The profile of the Instagram account `ig_user_id` through a Unified-login token:
    /// `GET /{ig_user_id}?fields=id,username,name` (the `account_type` field belongs to Instagram
    /// Login and is left empty). Works with a system-user token, which names no account itself.
    pub async fn discover_account(
        &self,
        access: &Secret<String>,
        ig_user_id: &str,
    ) -> Result<DiscoveredAccount, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::GET,
                &self.checked_path(ig_user_id.as_ref(), "")?,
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
            account_type: String::new(),
            name: text("name"),
        })
    }

    /// The Instagram accounts reachable through the Pages of a Unified-login token:
    /// `GET /me/accounts?fields=instagram_business_account{id,username,name}`. A Page with no linked
    /// Instagram account is skipped. Only the first page of the answer is read (100 Pages).
    pub async fn connected_accounts(
        &self,
        access: &Secret<String>,
    ) -> Result<Vec<DiscoveredAccount>, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::GET,
                &self.versioned("/me/accounts"),
            )
            .secret(access.expose())
            .query(&[
                ("fields", "instagram_business_account{id,username,name}"),
                ("limit", "100"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(pages) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("accounts_malformed", "the Pages answer has no data list"));
        };
        let mut found = Vec::new();
        for page in pages {
            let Some(account) = page.get("instagram_business_account") else {
                continue;
            };
            let Some(id) = id_text(account, "id") else {
                continue;
            };
            let text = |key: &str| {
                account
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            found.push(DiscoveredAccount {
                id,
                username: text("username"),
                account_type: String::new(),
                name: text("name"),
            });
        }
        Ok(found)
    }
}

/// Renews an Instagram credential: the access token is sent to `refresh_access_token` and a new
/// 60-day token comes back (I4). Made by [`Instagram::refresher`].
#[derive(Debug, Clone)]
pub struct InstagramRefresher {
    instagram: Instagram,
}

#[async_trait]
impl Refresher for InstagramRefresher {
    async fn refresh(&self, current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        if self.instagram.endpoints.unified {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "not_for_unified_login",
                "a Unified-login system-user token does not refresh",
            ));
        }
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
            .instagram
            .http
            .request(
                PLATFORM,
                Phase::Read,
                reqwest::Method::GET,
                &self.instagram.unversioned("/refresh_access_token"),
            )
            .secret(access)
            // Not repeated: the token manager's claim keeps two workers from refreshing one
            // revision, and the new token must be stored by the one that got it.
            .no_retry()
            .query(&[
                ("grant_type", "ig_refresh_token"),
                ("access_token", access.as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(next) = token_of(&value) else {
            return Err(answer.malformed(
                "token_answer_malformed",
                "the refresh answer has no access token",
            ));
        };
        let now = self.instagram.clock.now();
        let meta = TokenMeta {
            access_expires_at: seconds(&value, "expires_in").and_then(|s| {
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
