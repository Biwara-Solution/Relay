//! LinkedIn: authorize URL, code exchange and refresh, as data for the OAuth core.
//!
//! Docs read 15 Nov 2026:
//! - authorize and exchange:
//!   <https://learn.microsoft.com/en-us/linkedin/shared/authentication/authorization-code-flow>.
//!   The authorize URL takes `response_type=code`, `client_id`, `redirect_uri`, `state` and a
//!   space-delimited `scope`; the code lives 30 minutes; a refusal redirects back with `error`
//!   `user_cancelled_login` or `user_cancelled_authorize`, `error_description` and `state`. PKCE is
//!   not documented, so it is off. The token endpoint takes a form of `grant_type`, `code`,
//!   `client_id`, `client_secret` and `redirect_uri` and answers `access_token`, `expires_in`
//!   (60 days), `scope`; `refresh_token` and `refresh_token_expires_in` only for apps approved
//!   for programmatic refresh tokens. Asking for another scope than before invalidates the
//!   member's earlier tokens.
//! - refresh:
//!   <https://learn.microsoft.com/en-us/linkedin/shared/authentication/programmatic-refresh-tokens>.
//!   Same endpoint with `grant_type=refresh_token`; the new access token gets a fresh lifetime
//!   while the refresh token keeps the lifetime of the first flow (365 days minus the elapsed
//!   time) and is returned again. A refresh token that is invalid, expired or revoked answers
//!   `400 invalid_request`, so on the token endpoint any 400 is the member's grant being gone.
//!   (The page's samples show `expires_in: 86400` where the other page says 60 days: the figure
//!   is read from the answer, never assumed.)

use super::errors::LinkedInEndpoints;
use crate::error::{Hint, SdkError};
use crate::http::Http;
use crate::oauth::{self, OAuthApp, OAuthRefresher, OAuthSpec, PkceMode, TokenGrant};
use crate::secret::Secret;

/// The comment scope of a member (the Comments API permission table, read 15 Nov 2026 at
/// <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/comments-api>:
/// `w_member_social_feed`, "post, comment, and react on posts on behalf of an authenticated
/// member"). Asked at every connect (owner decision 3), with no per-account switch.
pub const MEMBER_COMMENT_SCOPE: &str = "w_member_social_feed";
/// The comment scope of a page (same table: `w_organization_social_feed`, restricted to
/// ADMINISTRATOR, DIRECT_SPONSORED_CONTENT_POSTER and RECRUITING_POSTER of the page).
pub const ORGANIZATION_COMMENT_SCOPE: &str = "w_organization_social_feed";

/// The scopes of a connection. A member always gets `openid profile w_member_social` and the
/// member comment scope; the page scopes and the page comment scope are added together, and only
/// when the admin asked for their pages in that connect.
pub fn scopes(with_organizations: bool) -> Vec<&'static str> {
    let mut scopes = vec!["openid", "profile", "w_member_social", MEMBER_COMMENT_SCOPE];
    if with_organizations {
        scopes.push("r_organization_admin");
        scopes.push("w_organization_social");
        scopes.push(ORGANIZATION_COMMENT_SCOPE);
    }
    scopes
}

/// On the token endpoint every 400 says the grant is no good (the member must sign in again).
/// `invalid_client` is read before this hint by the OAuth core and is the app's fault instead.
fn token_hint(status: u16, _body: &[u8]) -> Hint {
    if status == 400 {
        Hint::AuthExpired
    } else {
        Hint::None
    }
}

/// How LinkedIn does OAuth.
pub fn spec(endpoints: &LinkedInEndpoints) -> OAuthSpec {
    OAuthSpec {
        platform: "linkedin",
        authorize_url: endpoints.authorize_url.clone(),
        token_url: endpoints.token_url.clone(),
        scope_separator: " ",
        client_id_param: "client_id",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: false,
        extra_authorize_params: Vec::new(),
        error_hint: token_hint,
    }
}

/// The URL the member is sent to.
pub fn authorize_url(
    endpoints: &LinkedInEndpoints,
    app: &OAuthApp,
    redirect_uri: &str,
    with_organizations: bool,
    state: &str,
) -> Result<String, SdkError> {
    let scopes = scopes(with_organizations);
    oauth::authorize_url(&spec(endpoints), app, redirect_uri, &scopes, state, None)
}

/// Trades the code for tokens. `refreshable` of the stored credential follows the answer: a token
/// without a refresh token is not refreshable.
pub async fn exchange_code(
    http: &Http,
    endpoints: &LinkedInEndpoints,
    app: &OAuthApp,
    redirect_uri: &str,
    code: &str,
) -> Result<TokenGrant, SdkError> {
    oauth::exchange_code(http, &spec(endpoints), app, redirect_uri, code, None).await
}

/// Trades a refresh token for a new access token.
pub async fn refresh(
    http: &Http,
    endpoints: &LinkedInEndpoints,
    app: &OAuthApp,
    refresh_token: &Secret<String>,
) -> Result<TokenGrant, SdkError> {
    oauth::refresh(http, &spec(endpoints), app, refresh_token).await
}

/// The refresher the token manager uses for LinkedIn credentials.
pub fn refresher(http: Http, endpoints: &LinkedInEndpoints, app: OAuthApp) -> OAuthRefresher {
    OAuthRefresher::new(http, spec(endpoints), app)
}
