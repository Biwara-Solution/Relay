//! YouTube: authorize URL, code exchange, refresh and channel discovery.
//!
//! Y1 (<https://developers.google.com/identity/protocols/oauth2/web-server>, read 15 Nov 2026):
//! authorize at `accounts.google.com/o/oauth2/v2/auth` with `response_type=code`, `client_id`,
//! `redirect_uri`, `scope`, `state`, `access_type=offline` (a refresh token is returned only with
//! it) and `prompt=consent` (so every connect returns one). The page documents no
//! `code_challenge` for the web-server flow (the installed-app page,
//! <https://developers.google.com/identity/protocols/oauth2/native-app>, does), so PKCE is off.
//!
//! Y2 (same page, "Refreshing an access token"): the refresh answer carries `access_token`,
//! `expires_in`, `scope` and `token_type`, and no `refresh_token`: the stored one is kept.
//!
//! Y3 (<https://developers.google.com/identity/protocols/oauth2>, "Refresh token expiration"): a
//! refresh token stops working when the member revokes access, after six months without use, at
//! the 100-token limit per account and client (the oldest is dropped without notice), for
//! consent screens in "Testing" (7 days) and by admin policy. The answer is `invalid_grant`,
//! which the OAuth core turns into `AuthExpired`; `invalid_client` and `unauthorized_client`
//! are our own app being refused (`app_credentials_rejected`) and flag no account.
//!
//! Y4 (<https://developers.google.com/youtube/v3/docs/channels/list>): `channels.list` with
//! `part=snippet&mine=true` costs 1 unit; `items[].id` is the channel id. The page does not say
//! what a member without a channel gets back; Google omits `items` then, and an empty or missing
//! list is reported as `no_channel`.

use serde::{Deserialize, Serialize};

use super::{PLATFORM, YouTube, YouTubeEndpoints, errors, join};
use crate::error::{Hint, Phase, SdkError};
use crate::oauth::{self, OAuthApp, OAuthRefresher, OAuthSpec, PkceMode, TokenGrant};
use crate::secret::Secret;

/// Lets the app upload videos (<https://developers.google.com/youtube/v3/docs/videos/insert>).
pub const SCOPE_UPLOAD: &str = "https://www.googleapis.com/auth/youtube.upload";
/// Lets the app read videos and channels back.
pub const SCOPE_READONLY: &str = "https://www.googleapis.com/auth/youtube.readonly";
/// Lets the app create a comment (`commentThreads.insert`, the first comment of a post; read
/// 15 Nov 2026 at <https://developers.google.com/youtube/v3/docs/commentThreads/insert>: the
/// only scope that page lists). Setting a thumbnail needs none beyond `youtube.upload`.
pub const SCOPE_FORCE_SSL: &str = "https://www.googleapis.com/auth/youtube.force-ssl";
/// The scopes asked for at connect: always all three together (owner decision of 15 Nov 2026,
/// "ask at every connect"). No option, parameter or setting selects a subset, so no feature
/// needs a second connect.
pub const SCOPES: [&str; 3] = [SCOPE_UPLOAD, SCOPE_READONLY, SCOPE_FORCE_SSL];

/// A channel found by [`YouTube::discover`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredAccount {
    /// The channel id (`UC...`): the account's external id.
    pub id: String,
    pub display_name: String,
    /// `snippet.customUrl` (for example `@name`); empty when the channel has none.
    pub handle: String,
}

/// How YouTube does OAuth (Y1, Y2).
pub fn spec(endpoints: &YouTubeEndpoints) -> OAuthSpec {
    OAuthSpec {
        platform: PLATFORM,
        authorize_url: endpoints.authorize_url.clone(),
        token_url: endpoints.token_url.clone(),
        scope_separator: " ",
        client_id_param: "client_id",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: true,
        extra_authorize_params: vec![("access_type", "offline"), ("prompt", "consent")],
        error_hint: |_, _| Hint::None,
    }
}

#[derive(Deserialize)]
struct ChannelList {
    #[serde(default)]
    items: Vec<Channel>,
}

#[derive(Deserialize)]
struct Channel {
    id: String,
    #[serde(default)]
    snippet: Option<ChannelSnippet>,
}

#[derive(Deserialize)]
struct ChannelSnippet {
    #[serde(default)]
    title: String,
    #[serde(default, rename = "customUrl")]
    custom_url: Option<String>,
}

impl YouTube {
    /// The OAuth description of YouTube for the endpoints of this client.
    pub fn spec(&self) -> OAuthSpec {
        spec(&self.endpoints)
    }

    /// The refresher of YouTube credentials.
    pub fn refresher(&self, app: OAuthApp) -> OAuthRefresher {
        OAuthRefresher::new(self.http.clone(), self.spec(), app)
    }

    /// The URL the member is sent to (Y1).
    pub fn authorize_url(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        state: &str,
    ) -> Result<String, SdkError> {
        oauth::authorize_url(&self.spec(), app, redirect_uri, &SCOPES, state, None)
    }

    /// Trades the authorization code for tokens.
    pub async fn exchange_code(
        &self,
        app: &OAuthApp,
        redirect_uri: &str,
        code: &str,
    ) -> Result<TokenGrant, SdkError> {
        let grant =
            oauth::exchange_code(&self.http, &self.spec(), app, redirect_uri, code, None).await?;
        require_upload_scope(&grant.scope)?;
        Ok(grant)
    }

    /// The channel(s) of the member who holds `access` (Y4). A member without a channel is
    /// `no_channel`.
    pub async fn discover(
        &self,
        access: &Secret<String>,
    ) -> Result<Vec<DiscoveredAccount>, SdkError> {
        let url = join(&self.endpoints.api_base, "/youtube/v3/channels");
        let answer = self
            .http
            .request(PLATFORM, Phase::Read, reqwest::Method::GET, &url)
            .query(&[("part", "snippet"), ("mine", "true")])
            .bearer(access)
            .send(errors::read_error)
            .await?;
        let list: ChannelList = answer.json()?;
        if list.items.is_empty() {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "no_channel",
                "the Google account has no YouTube channel",
            ));
        }
        Ok(list
            .items
            .into_iter()
            .map(|channel| {
                let snippet = channel.snippet;
                let title = snippet
                    .as_ref()
                    .map(|s| s.title.clone())
                    .unwrap_or_default();
                DiscoveredAccount {
                    display_name: if title.trim().is_empty() {
                        channel.id.clone()
                    } else {
                        title
                    },
                    handle: snippet.and_then(|s| s.custom_url).unwrap_or_default(),
                    id: channel.id,
                }
            })
            .collect())
    }
}

/// Google's consent screen lets the member untick a scope. A grant without the permission to
/// upload (the upload scope, or the broader force-ssl scope that includes it) cannot post, so it
/// is refused now, with a code the caller can show, instead of failing at the first upload. A
/// grant that lists no scope at all is accepted: the platform did not say.
fn require_upload_scope(granted: &[String]) -> Result<(), SdkError> {
    if granted.is_empty()
        || granted
            .iter()
            .any(|scope| scope == SCOPE_UPLOAD || scope == SCOPE_FORCE_SSL)
    {
        return Ok(());
    }
    Err(SdkError::refused(
        PLATFORM,
        Phase::Read,
        "scope_missing",
        "the member did not grant the permission to upload videos",
    ))
}
