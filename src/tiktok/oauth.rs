//! TikTok: authorize URL, code exchange and refresh.
//!
//! Pages (read 15 Nov 2026):
//! - authorize and redirect: `https://developers.tiktok.com/doc/login-kit-web`. Scopes are comma
//!   separated, the client id is called `client_key`, `redirect_uri` must match a registered https
//!   URI exactly, and the page does not mention PKCE (it is for desktop and mobile apps), so PKCE
//!   is off. The redirect carries `code`, `scopes` (what was actually granted), `state`, or
//!   `error` and `error_description`.
//! - get a token: `https://developers.tiktok.com/doc/oauth-get-a-user-access-token`. A form POST to
//!   `https://open.tiktokapis.com/v2/oauth/token/` with `client_key`, `client_secret`, `code`,
//!   `grant_type=authorization_code`, `redirect_uri`. The answer holds `access_token`,
//!   `expires_in`, `refresh_token`, `refresh_expires_in` (both in seconds from now), `open_id`,
//!   `scope` (comma separated) and `token_type`; an error is `{error, error_description, log_id}`.
//! - refresh: `https://developers.tiktok.com/doc/oauth-refresh-a-user-access-token`, the same URL
//!   with `grant_type=refresh_token` and `refresh_token`.
//! - lifetimes and rotation: `https://developers.tiktok.com/doc/oauth-user-access-token-management`.
//!   "A refresh request will return a different `refresh_token`": the stored one must be replaced
//!   every time, and using a replaced one fails. The token manager stores the new pair by a
//!   revision compare-and-swap under a claim (see `token.rs`), so the old token is never reused.
//!   The pages state 2 hours / 180 days in one place and 24 hours / 365 days in another, so
//!   expiry comes only from `expires_in` and `refresh_expires_in`.

use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::oauth::{self, OAuthApp, OAuthRefresher, OAuthSpec, PkceMode, TokenGrant};
use crate::secret::Secret;

use super::errors::{PLATFORM, token_hint};

/// Where TikTok's endpoints are. Tests point all of them at a local fake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TikTokEndpoints {
    pub authorize_url: String,
    pub token_url: String,
    /// The host of the API calls, without a trailing slash (`https://open.tiktokapis.com`).
    pub api_base: String,
}

impl Default for TikTokEndpoints {
    fn default() -> TikTokEndpoints {
        TikTokEndpoints {
            authorize_url: "https://www.tiktok.com/v2/auth/authorize/".to_string(),
            token_url: "https://open.tiktokapis.com/v2/oauth/token/".to_string(),
            api_base: "https://open.tiktokapis.com".to_string(),
        }
    }
}

impl TikTokEndpoints {
    /// Every endpoint on one local base URL (`http://127.0.0.1:1234`), for tests.
    pub fn at(base: &str) -> TikTokEndpoints {
        let base = base.trim_end_matches('/');
        TikTokEndpoints {
            authorize_url: format!("{base}/v2/auth/authorize/"),
            token_url: format!("{base}/v2/oauth/token/"),
            api_base: base.to_string(),
        }
    }

    pub(super) fn api(&self, path: &str) -> String {
        format!("{}{}", self.api_base.trim_end_matches('/'), path)
    }
}

/// The scope that lets the account post. Without it nothing is stored.
pub const PUBLISH_SCOPE: &str = "video.publish";
/// The scope that lets the account's posts be measured. Without it the account still connects.
pub const LIST_SCOPE: &str = "video.list";
/// The scope of the inbox (draft) flow: a video or photos the creator finishes in the TikTok
/// app. Owner decision 3 (15 Nov 2026, "ask at every connect"): it is asked at every connect, so
/// inbox mode never needs a later reconnect. Without it an account still connects and posts
/// directly; only inbox mode is unavailable.
pub const UPLOAD_SCOPE: &str = "video.upload";
/// What is asked for at connect: always all four (K21), there is no per-account switch.
pub const SCOPES: [&str; 4] = ["user.info.basic", PUBLISH_SCOPE, LIST_SCOPE, UPLOAD_SCOPE];

/// The OAuth description of TikTok.
pub fn spec(endpoints: &TikTokEndpoints) -> OAuthSpec {
    OAuthSpec {
        platform: PLATFORM,
        authorize_url: endpoints.authorize_url.clone(),
        token_url: endpoints.token_url.clone(),
        scope_separator: ",",
        client_id_param: "client_key",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: false,
        extra_authorize_params: Vec::new(),
        error_hint: token_hint,
    }
}

/// The URL the member is sent to.
pub fn authorize_url(
    endpoints: &TikTokEndpoints,
    app: &OAuthApp,
    redirect_uri: &str,
    state: &str,
) -> Result<String, SdkError> {
    oauth::authorize_url(&spec(endpoints), app, redirect_uri, &SCOPES, state, None)
}

/// What a grant allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrantedScopes {
    /// `video.list` was granted: the account's posts can be measured.
    pub metrics: bool,
}

/// Splits the `scopes` parameter of the redirect or the `scope` of a token answer.
pub fn split_scopes(raw: &str) -> Vec<String> {
    raw.split([',', ' '])
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
        .map(str::to_string)
        .collect()
}

/// A member may grant only some of the scopes asked for. A grant without `video.publish` cannot
/// post and is refused (`scope_missing`, nothing is stored); one without `video.list` connects and
/// its metrics are unavailable.
pub fn verify_scopes(granted: &[String]) -> Result<GrantedScopes, SdkError> {
    if !granted.iter().any(|scope| scope == PUBLISH_SCOPE) {
        return Err(SdkError::refused(
            PLATFORM,
            Phase::Read,
            "scope_missing",
            "the grant does not include permission to post",
        ));
    }
    Ok(GrantedScopes {
        metrics: granted.iter().any(|scope| scope == LIST_SCOPE),
    })
}

/// Trades an authorization code for tokens, and refuses a grant that cannot post.
pub async fn exchange_code(
    http: &Http,
    endpoints: &TikTokEndpoints,
    app: &OAuthApp,
    redirect_uri: &str,
    code: &str,
) -> Result<(TokenGrant, GrantedScopes), SdkError> {
    let grant = oauth::exchange_code(http, &spec(endpoints), app, redirect_uri, code, None).await?;
    let scopes = verify_scopes(&grant.scope)?;
    Ok((grant, scopes))
}

/// Trades a refresh token for new tokens. The answer carries a different refresh token.
pub async fn refresh(
    http: &Http,
    endpoints: &TikTokEndpoints,
    app: &OAuthApp,
    refresh_token: &Secret<String>,
) -> Result<TokenGrant, SdkError> {
    oauth::refresh(http, &spec(endpoints), app, refresh_token).await
}

/// The refresher of TikTok accounts for the token manager.
pub fn refresher(http: Http, endpoints: &TikTokEndpoints, app: OAuthApp) -> OAuthRefresher {
    OAuthRefresher::new(http, spec(endpoints), app)
}
