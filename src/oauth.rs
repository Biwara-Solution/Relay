//! OAuth core shared by the platforms: the authorize URL, PKCE, code exchange and refresh.
//!
//! A platform describes itself as data ([`OAuthSpec`]); the functions here do the rest. Token
//! requests are made in the `Read` phase: a refresh that fails with no answer is retried by the
//! HTTP layer, and the claim of the token manager keeps two workers from refreshing one revision.

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::error::{Hint, Phase, SdkError};
use crate::http::{ApiError, Http};
use crate::secret::Secret;
use crate::token::{APP_CREDENTIALS_REJECTED, Credential, OAuthTokens, Refresher, TokenMeta};

/// The developer app's credentials.
#[derive(Debug, Clone)]
pub struct OAuthApp {
    pub client_id: String,
    pub client_secret: Secret<String>,
}

/// Whether the platform documents PKCE for this flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PkceMode {
    Off,
    S256,
}

/// How one platform does OAuth. Data only; endpoints are plain strings so that tests point them at
/// a local fake.
#[derive(Debug, Clone)]
pub struct OAuthSpec {
    /// `youtube`, `tiktok`, `linkedin`.
    pub platform: &'static str,
    pub authorize_url: String,
    pub token_url: String,
    /// Between scopes in the authorize URL: `" "` or `","`.
    pub scope_separator: &'static str,
    /// The name of the client id in requests: `client_id` or `client_key`.
    pub client_id_param: &'static str,
    pub pkce: PkceMode,
    /// The name of the authorization code in the token request (`code`).
    pub code_param: &'static str,
    /// True when a refresh answer carries no new refresh token because the stored one stays valid
    /// (Google). When false the platform may rotate it; an answer without one still keeps the
    /// stored one, but that is logged.
    pub refresh_keeps_old_token: bool,
    /// Extra authorize parameters the platform needs (`access_type=offline`, `prompt=consent`).
    pub extra_authorize_params: Vec<(&'static str, &'static str)>,
    /// The platform's reading of an error answer, consulted after the standard OAuth codes.
    pub error_hint: fn(status: u16, body: &[u8]) -> Hint,
}

/// A PKCE verifier and its challenge.
#[derive(Debug, Clone)]
pub struct Pkce {
    pub verifier: Secret<String>,
    pub challenge: String,
}

const VERIFIER_ALPHABET: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
const VERIFIER_LENGTH: usize = 64;

impl Pkce {
    /// A fresh random verifier of 64 characters from `[A-Za-z0-9-._~]`.
    pub fn generate() -> Pkce {
        let verifier: String = (0..VERIFIER_LENGTH)
            .map(|_| VERIFIER_ALPHABET[rand::random_range(0..VERIFIER_ALPHABET.len())] as char)
            .collect();
        Pkce::from_verifier(&verifier)
    }

    /// The pair for a given verifier (RFC 7636: `BASE64URL(SHA256(verifier))` without padding).
    pub fn from_verifier(verifier: &str) -> Pkce {
        let digest = Sha256::digest(verifier.as_bytes());
        Pkce {
            verifier: Secret::new(verifier.to_string()),
            challenge: URL_SAFE_NO_PAD.encode(digest.as_slice()),
        }
    }
}

const STATE_LENGTH: usize = 32;

/// A fresh random `state` for the authorize URL: 32 characters from `[A-Za-z0-9-._~]`.
pub fn generate_state() -> String {
    (0..STATE_LENGTH)
        .map(|_| VERIFIER_ALPHABET[rand::random_range(0..VERIFIER_ALPHABET.len())] as char)
        .collect()
}

/// True when the `state` the platform returned is the one that was sent. The comparison does not
/// stop at the first difference, so its time says nothing about how much matched. An empty
/// `expected` never matches.
pub fn verify_state(expected: &str, returned: &str) -> bool {
    if expected.is_empty() || expected.len() != returned.len() {
        return false;
    }
    expected
        .bytes()
        .zip(returned.bytes())
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

/// The URL the member is sent to. `state` is returned unchanged by the platform. PKCE parameters
/// are added only when the spec says `S256`.
pub fn authorize_url(
    spec: &OAuthSpec,
    app: &OAuthApp,
    redirect_uri: &str,
    scopes: &[&str],
    state: &str,
    pkce: Option<&Pkce>,
) -> Result<String, SdkError> {
    let mut url = Url::parse(&spec.authorize_url).map_err(|_| {
        SdkError::refused(
            spec.platform,
            Phase::Read,
            "bad_url",
            "the authorize URL is not valid",
        )
    })?;
    let scope = scopes.join(spec.scope_separator);
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair(spec.client_id_param, &app.client_id);
        query.append_pair("redirect_uri", redirect_uri);
        query.append_pair("scope", &scope);
        query.append_pair("state", state);
        for (key, value) in &spec.extra_authorize_params {
            query.append_pair(key, value);
        }
        if spec.pkce == PkceMode::S256 {
            let Some(pkce) = pkce else {
                return Err(SdkError::refused(
                    spec.platform,
                    Phase::Read,
                    "pkce_required",
                    "this platform needs a PKCE challenge",
                ));
            };
            query.append_pair("code_challenge", &pkce.challenge);
            query.append_pair("code_challenge_method", "S256");
        }
    }
    Ok(url.to_string())
}

/// What a token endpoint returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenGrant {
    pub access_token: Secret<String>,
    pub refresh_token: Option<Secret<String>>,
    /// Seconds until the access token expires, as the platform said.
    pub expires_in: Option<u64>,
    /// Seconds until the refresh token expires (`refresh_expires_in` at TikTok,
    /// `refresh_token_expires_in` at LinkedIn).
    pub refresh_expires_in: Option<u64>,
    pub scope: Vec<String>,
    pub open_id: Option<String>,
}

/// The longest lifetime that is believed: ten years.
const MAX_LIFETIME_SECONDS: u64 = 10 * 365 * 24 * 60 * 60;

/// The lifetime assumed for an access token whose answer did not state one, when a refresh token
/// is held: short enough that the token is refreshed rather than trusted for ever.
pub const ASSUMED_ACCESS_LIFETIME_SECONDS: u64 = 3600;

fn expiry(now: DateTime<Utc>, seconds: Option<u64>) -> Option<DateTime<Utc>> {
    let seconds = seconds?.min(MAX_LIFETIME_SECONDS);
    now.checked_add_signed(ChronoDuration::seconds(seconds as i64))
}

impl TokenGrant {
    /// The tokens and their metadata. `previous` is what the account held before a refresh: an
    /// answer without a refresh token keeps the stored one, and an `open_id` the answer does not
    /// repeat is carried over. Scopes and the refresh expiry that the answer does not state stay
    /// empty here; the token manager fills them from the stored values. `refreshable` is true when
    /// a refresh token is held afterwards.
    pub fn into_tokens(
        self,
        now: DateTime<Utc>,
        previous: Option<&OAuthTokens>,
    ) -> (OAuthTokens, TokenMeta) {
        let refresh_token = self
            .refresh_token
            .or_else(|| previous.and_then(|tokens| tokens.refresh_token.clone()));
        let open_id = self
            .open_id
            .or_else(|| previous.and_then(|tokens| tokens.open_id.clone()));
        // No stated lifetime and a way to renew: assume a short one. With no refresh token the
        // expiry stays unknown (`None`), as the platform never said.
        let lifetime = self.expires_in.or(refresh_token
            .is_some()
            .then_some(ASSUMED_ACCESS_LIFETIME_SECONDS));
        let meta = TokenMeta {
            access_expires_at: expiry(now, lifetime),
            refresh_expires_at: expiry(now, self.refresh_expires_in),
            scopes: self.scope,
            refreshable: refresh_token.is_some(),
        };
        let tokens = OAuthTokens {
            access_token: self.access_token,
            refresh_token,
            open_id,
        };
        (tokens, meta)
    }
}

impl TokenGrant {
    /// The tokens and metadata for a platform whose access token **refreshes itself** (Threads,
    /// Instagram Login): there is no refresh token, so [`TokenGrant::into_tokens`] would store the
    /// credential as not refreshable and the token manager would let it die at its expiry. Here
    /// `refreshable` is `true`.
    pub fn into_self_refreshing(self, now: DateTime<Utc>) -> (OAuthTokens, TokenMeta) {
        let meta = TokenMeta {
            access_expires_at: expiry(now, self.expires_in),
            refresh_expires_at: None,
            scopes: self.scope,
            refreshable: true,
        };
        let tokens = OAuthTokens {
            access_token: self.access_token,
            refresh_token: None,
            open_id: self.open_id,
        };
        (tokens, meta)
    }
}

/// The standard OAuth error codes, then the platform's hint.
fn token_api_error(extra: fn(u16, &[u8]) -> Hint, status: u16, body: &[u8]) -> ApiError {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let (code, message) = error_fields(&value, status);
    let (code, hint) = match code.as_str() {
        "invalid_grant" => (code, Hint::AuthExpired),
        "invalid_client" | "unauthorized_client" => {
            (APP_CREDENTIALS_REJECTED.to_string(), Hint::Refused)
        }
        _ => {
            let hint = extra(status, body);
            // A 401 with no OAuth error code is a failed client authentication, not a dead grant.
            let hint = if status == 401 && hint == Hint::None {
                Hint::Refused
            } else {
                hint
            };
            (code, hint)
        }
    };
    ApiError {
        code,
        message,
        hint,
    }
}

/// The error code and text of a token answer: `{"error":"x","error_description":"y"}`,
/// `{"error":{"code":"x","message":"y"}}` or `{"message":"y","code":"x"}`.
fn error_fields(value: &Value, status: u16) -> (String, String) {
    let error = value.get("error");
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
    let code = text(error)
        .or_else(|| text(error.and_then(|e| e.get("code"))))
        .or_else(|| text(value.get("code")))
        .unwrap_or_else(|| format!("http_{status}"));
    let message = text(value.get("error_description"))
        .or_else(|| text(error.and_then(|e| e.get("message"))))
        .or_else(|| text(value.get("message")))
        .unwrap_or_default();
    (code, message)
}

/// True when a 200 answer is really an error: an `error` that is text (not `ok`) or an object whose
/// `code` is not `ok`.
fn error_inside(value: &Value) -> bool {
    match value.get("error") {
        Some(Value::String(code)) => !code.is_empty() && code != "ok",
        Some(Value::Object(object)) => object
            .get("code")
            .and_then(Value::as_str)
            .is_some_and(|code| !code.is_empty() && code != "ok"),
        _ => false,
    }
}

/// A whole number of seconds. Some platforms answer a float (`3600.0`) or a string.
fn number(value: &Value, key: &str) -> Option<u64> {
    let seconds = |float: f64| (float.is_finite() && float >= 0.0).then(|| float.floor() as u64);
    match value.get(key)? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().and_then(seconds)),
        Value::String(s) => {
            let s = s.trim();
            s.parse()
                .ok()
                .or_else(|| s.parse::<f64>().ok().and_then(seconds))
        }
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

fn parse_grant(value: &Value) -> Option<TokenGrant> {
    let access_token = text(value, "access_token")?;
    let scope: Vec<String> = text(value, "scope")
        .map(|s| {
            s.split([' ', ','])
                .filter(|part| !part.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let refresh_expires_in =
        number(value, "refresh_expires_in").or_else(|| number(value, "refresh_token_expires_in"));
    Some(TokenGrant {
        access_token: Secret::new(access_token),
        refresh_token: text(value, "refresh_token").map(Secret::new),
        expires_in: number(value, "expires_in"),
        refresh_expires_in,
        scope,
        open_id: text(value, "open_id"),
    })
}

/// Sends one token request (`form` already holds `grant_type` and the grant's own fields).
async fn token_request(
    http: &Http,
    spec: &OAuthSpec,
    app: &OAuthApp,
    mut form: Vec<(&str, String)>,
    secrets: &[&str],
) -> Result<TokenGrant, SdkError> {
    form.push((spec.client_id_param, app.client_id.clone()));
    form.push(("client_secret", app.client_secret.expose().clone()));
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let mut call = http
        .request(
            spec.platform,
            Phase::Read,
            reqwest::Method::POST,
            &spec.token_url,
        )
        .header("accept", "application/json")
        .secret(app.client_secret.expose())
        // Never repeated: a code or a rotating refresh token is spent by the first request, so a
        // repeat after a lost answer would be refused as `invalid_grant` and look like a revoked
        // grant.
        .no_retry()
        .form(&pairs);
    for secret in secrets {
        call = call.secret(secret);
    }
    let extra = spec.error_hint;
    let answer = call
        .send(move |status, body: &[u8]| token_api_error(extra, status, body))
        .await?;
    let value: Value = answer.json()?;
    if error_inside(&value) {
        let api = token_api_error(extra, answer.status, &answer.body);
        return Err(SdkError::from_answer(
            spec.platform,
            Phase::Read,
            answer.status,
            api.hint,
            &api.code,
            &api.message,
            &[app.client_secret.expose().as_str()],
        ));
    }
    parse_grant(&value).ok_or_else(|| {
        answer.malformed(
            "token_answer_malformed",
            "the token answer has no access token",
        )
    })
}

/// Trades an authorization code for tokens.
pub async fn exchange_code(
    http: &Http,
    spec: &OAuthSpec,
    app: &OAuthApp,
    redirect_uri: &str,
    code: &str,
    pkce: Option<&Pkce>,
) -> Result<TokenGrant, SdkError> {
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        (spec.code_param, code.to_string()),
        ("redirect_uri", redirect_uri.to_string()),
    ];
    let mut secrets = vec![code];
    if spec.pkce == PkceMode::S256 {
        let Some(pkce) = pkce else {
            return Err(SdkError::refused(
                spec.platform,
                Phase::Read,
                "pkce_required",
                "this platform needs the PKCE verifier to trade the code",
            ));
        };
        form.push(("code_verifier", pkce.verifier.expose().clone()));
        secrets.push(pkce.verifier.expose().as_str());
    }
    token_request(http, spec, app, form, &secrets).await
}

/// Trades a refresh token for new tokens.
pub async fn refresh(
    http: &Http,
    spec: &OAuthSpec,
    app: &OAuthApp,
    refresh_token: &Secret<String>,
) -> Result<TokenGrant, SdkError> {
    let form = vec![
        ("grant_type", "refresh_token".to_string()),
        ("refresh_token", refresh_token.expose().clone()),
    ];
    token_request(http, spec, app, form, &[refresh_token.expose().as_str()]).await
}

/// The [`Refresher`] of every OAuth platform: refreshes `Credential::OAuth` through the platform's
/// token endpoint.
#[derive(Debug, Clone)]
pub struct OAuthRefresher {
    http: Http,
    spec: OAuthSpec,
    app: OAuthApp,
}

impl OAuthRefresher {
    pub fn new(http: Http, spec: OAuthSpec, app: OAuthApp) -> OAuthRefresher {
        OAuthRefresher { http, spec, app }
    }
}

#[async_trait]
impl Refresher for OAuthRefresher {
    async fn refresh(&self, current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        let Credential::OAuth(tokens) = current else {
            return Err(SdkError::refused(
                self.spec.platform,
                Phase::Read,
                "not_oauth",
                "the credential is not an OAuth credential",
            ));
        };
        let Some(refresh_token) = &tokens.refresh_token else {
            return Err(SdkError::refused(
                self.spec.platform,
                Phase::Read,
                "not_refreshable",
                "the credential has no refresh token",
            ));
        };
        let grant = refresh(&self.http, &self.spec, &self.app, refresh_token).await?;
        if grant.refresh_token.is_none() && !self.spec.refresh_keeps_old_token {
            tracing::warn!(
                platform = self.spec.platform,
                "a refresh answer carried no new refresh token; the stored one is kept"
            );
        }
        let now = self.http.clock().now();
        let (next, meta) = grant.into_tokens(now, Some(tokens));
        Ok((Credential::OAuth(next), meta))
    }
}
