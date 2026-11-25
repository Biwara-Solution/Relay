//! X: authorize URL, code exchange, refresh and the profile (OAuth 2.0 Authorization Code with PKCE).
//!
//! (`resources/fundamentals/authentication/oauth-2-0/authorization-code`, read 21 Nov 2026.)
//!
//! - Authorize at `https://x.com/i/oauth2/authorize` with `response_type=code`, `client_id`,
//!   `redirect_uri` (an exact match with the app's callback list), `scope` (space-separated),
//!   `state` (up to 500 characters), `code_challenge` and `code_challenge_method=S256`.
//! - The **code lives 30 seconds**: trade it at once.
//! - `POST https://api.x.com/2/oauth2/token` with `grant_type=authorization_code`, `code`,
//!   `code_verifier` and `redirect_uri` (standard PKCE; the body was not on the pages read) answers
//!   `access_token`, `expires_in`, `scope` and, with `offline.access`, a `refresh_token`.
//!   A **confidential** client (a web app or a bot) authenticates with
//!   `Authorization: Basic base64(client_id:client_secret)`; that is what this client sends (the
//!   header format is the usual one and was not spelled out on the pages read). A public client
//!   would send `client_id` in the body instead and is not supported here.
//! - Refresh: the same endpoint with `grant_type=refresh_token`, `refresh_token` and `client_id`.
//!   Whether the refresh token rotates is not stated: the one in the answer is stored when there is
//!   one, otherwise the old one is kept.
//! - The access token lives about two hours; without the `offline.access` scope there is no refresh
//!   token and the member must sign in again.

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::Method;
use serde_json::Value;

use super::{PLATFORM, X, XEndpoints, errors};
use crate::error::{Hint, Phase, SdkError};
use crate::oauth::{self, OAuthApp, OAuthSpec, Pkce, PkceMode, TokenGrant};
use crate::secret::Secret;
use crate::token::{Credential, OAuthTokens, Refresher, TokenMeta};

/// The scopes asked for at connect, all together: read and write posts, read the profile, a refresh
/// token, and media upload.
pub const SCOPES: [&str; 5] = [
    "tweet.read",
    "tweet.write",
    "users.read",
    "offline.access",
    "media.write",
];

/// The profile found by [`X::discover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredAccount {
    /// The user id: the account's external id.
    pub id: String,
    /// The handle, without the `@`.
    pub username: String,
    pub name: String,
}

/// How X does OAuth, for the authorize URL (the token calls are made here, with Basic auth).
pub fn spec(endpoints: &XEndpoints) -> OAuthSpec {
    OAuthSpec {
        platform: PLATFORM,
        authorize_url: endpoints.authorize_url.clone(),
        token_url: endpoints.token_url.clone(),
        scope_separator: " ",
        client_id_param: "client_id",
        pkce: PkceMode::S256,
        code_param: "code",
        refresh_keeps_old_token: false,
        extra_authorize_params: Vec::new(),
        error_hint: |_, _| Hint::None,
    }
}

fn number(value: &Value, key: &str) -> Option<u64> {
    match value.get(key)? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f.max(0.0) as u64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn basic(app: &OAuthApp) -> Secret<String> {
    Secret::new(format!(
        "Basic {}",
        STANDARD.encode(format!("{}:{}", app.client_id, app.client_secret.expose()))
    ))
}

/// What a token endpoint answers when it fails: the OAuth code, `invalid_grant` meaning the member's
/// grant is gone.
fn token_error(status: u16, body: &[u8]) -> crate::http::ApiError {
    let mut api = errors::read_error(status, body);
    match api.code.as_str() {
        "invalid_grant" => api.hint = Hint::AuthExpired,
        "invalid_client" | "unauthorized_client" => {
            api.code = crate::token::APP_CREDENTIALS_REJECTED.to_string();
            api.hint = Hint::Refused;
        }
        _ if status == 401 && api.hint == Hint::None => api.hint = Hint::Refused,
        _ => {}
    }
    api
}

impl X {
    /// The OAuth description of X for the endpoints of this client.
    pub fn spec(&self) -> OAuthSpec {
        spec(&self.endpoints)
    }

    /// The refresher of X credentials.
    pub fn refresher(&self, app: OAuthApp) -> XRefresher {
        XRefresher {
            x: self.clone(),
            app,
        }
    }

    /// The URL the member is sent to. Keep `pkce` (its verifier) until the code comes back.
    pub fn authorize_url(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        state: &str,
        pkce: &Pkce,
    ) -> Result<String, SdkError> {
        oauth::authorize_url(&self.spec(), app, redirect_uri, &SCOPES, state, Some(pkce))
    }

    async fn token_call(
        &self,
        app: &OAuthApp,
        form: Vec<(&str, String)>,
        secrets: &[&str],
    ) -> Result<TokenGrant, SdkError> {
        let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let mut call = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::POST,
                &self.endpoints.token_url,
            )
            .header("accept", "application/json")
            .secret_header("authorization", &basic(app))
            .secret(app.client_secret.expose())
            // Never repeated: a code is spent by the first request and a refresh token may rotate.
            .no_retry()
            .form(&pairs);
        for secret in secrets {
            call = call.secret(secret);
        }
        let answer = call.send(token_error).await?;
        let value: Value = answer.json()?;
        let Some(access) = text(&value, "access_token") else {
            return Err(answer.malformed(
                "token_answer_malformed",
                "the token answer has no access token",
            ));
        };
        Ok(TokenGrant {
            access_token: Secret::new(access),
            refresh_token: text(&value, "refresh_token").map(Secret::new),
            expires_in: number(&value, "expires_in"),
            refresh_expires_in: None,
            scope: text(&value, "scope")
                .map(|s| {
                    s.split([' ', ','])
                        .filter(|p| !p.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            open_id: None,
        })
    }

    /// Trades the authorization code for tokens (within 30 seconds of the redirect). The caller
    /// checks `state` first ([`oauth::verify_state`]).
    pub async fn exchange_code(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        code: &str,
        pkce: &Pkce,
    ) -> Result<TokenGrant, SdkError> {
        let form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", redirect_uri.to_string()),
            ("code_verifier", pkce.verifier.expose().clone()),
        ];
        self.token_call(app, form, &[code, pkce.verifier.expose().as_str()])
            .await
    }

    /// Trades a refresh token for new tokens.
    pub async fn refresh_token(
        &self,
        app: &OAuthApp,
        refresh_token: &Secret<String>,
    ) -> Result<TokenGrant, SdkError> {
        let form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token.expose().clone()),
            ("client_id", app.client_id.clone()),
        ];
        self.token_call(app, form, &[refresh_token.expose().as_str()])
            .await
            .map_err(|mut error| {
                // A used, rotated or revoked refresh token may be answered `invalid_request`: the
                // member's grant is gone and they must connect again.
                if error.status == Some(400) && error.code == "invalid_request" {
                    error.class = crate::ErrorClass::AuthExpired;
                }
                error
            })
    }

    /// The profile of the member who holds `access`: `GET /2/users/me`.
    pub async fn discover(&self, access: &Secret<String>) -> Result<DiscoveredAccount, SdkError> {
        let answer = self
            .http
            .request(PLATFORM, Phase::Read, Method::GET, &self.url("/2/users/me"))
            .bearer(access)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let data = value.get("data");
        let Some(id) = data.and_then(|d| text(d, "id")) else {
            return Err(answer.malformed("profile_malformed", "the profile has no id"));
        };
        Ok(DiscoveredAccount {
            id,
            username: data.and_then(|d| text(d, "username")).unwrap_or_default(),
            name: data.and_then(|d| text(d, "name")).unwrap_or_default(),
        })
    }
}

/// Renews an X credential through the refresh token. Made by [`X::refresher`].
#[derive(Debug, Clone)]
pub struct XRefresher {
    x: X,
    app: OAuthApp,
}

#[async_trait]
impl Refresher for XRefresher {
    async fn refresh(&self, current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        let Credential::OAuth(tokens) = current else {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "not_oauth",
                "the credential is not an OAuth credential",
            ));
        };
        let Some(refresh) = &tokens.refresh_token else {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "not_refreshable",
                "the credential has no refresh token: the member asked for no offline access",
            ));
        };
        let grant = self.x.refresh_token(&self.app, refresh).await?;
        let now = self.x.clock.now();
        let (next, meta): (OAuthTokens, TokenMeta) = grant.into_tokens(now, Some(tokens));
        Ok((Credential::OAuth(next), meta))
    }
}
