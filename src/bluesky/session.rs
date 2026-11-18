//! Bluesky: sign-in and session reuse.
//!
//! A member signs in once with an app password (`com.atproto.server.createSession`). The access
//! JWT lives "a few minutes" and the refresh JWT longer
//! (<https://atproto.com/blog/create-post>, <https://atproto.com/specs/xrpc>, read 15 Nov 2026).
//! `createSession` is limited to 30 requests per 5 minutes per account and 300 per day
//! (<https://bsky.network/docs/rate-limits/>, read 15 Nov 2026), so a session is reused: the
//! expiry is read from the unverified `exp` claim of the access JWT, [`BlueskyRefresher`] keeps
//! a session that still has more than 60 seconds, then calls `refreshSession` (the refresh JWT
//! as the bearer "instead of an access JWT", XRPC spec) and signs in again with the stored app
//! password only when the refresh is refused with 400 or 401, once.

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use reqwest::Method;
use serde::Deserialize;
use serde_json::Value;
use url::{Host, Url};

use super::errors::{PLATFORM, error_reader, sign_in_error_reader};
use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::secret::Secret;
use crate::token::{BlueskyCredential, Credential, Refresher, TokenMeta};

/// The one host an app password is sent to by the service (the SDK itself takes any service).
pub const DEFAULT_SERVICE: &str = "https://bsky.social";

/// A session is reused until this long before its access JWT expires.
pub const REUSE_MARGIN: Duration = Duration::from_secs(60);

/// Checks a service address: `https`, or `http` for a loopback host (a local fake in tests), no
/// credentials in the address, no query, no fragment.
pub fn validate_service(service: &str) -> Result<Url, SdkError> {
    let bad = || {
        SdkError::refused(
            PLATFORM,
            Phase::Read,
            "bad_service",
            "the service address is not valid",
        )
    };
    let url = Url::parse(service).map_err(|_| bad())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    let loopback = match url.host() {
        Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(bad()),
    };
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        _ => Err(bad()),
    }
}

/// `<service>/xrpc/<nsid>` without a doubled slash.
pub fn xrpc(service: &str, nsid: &str) -> String {
    format!("{}/xrpc/{nsid}", service.trim_end_matches('/'))
}

/// True for the shape of an app password: four groups of four letters or digits.
pub fn looks_like_app_password(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 4
        && groups
            .iter()
            .all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// The expiry in the `exp` claim of a JWT. The signature is not checked: this is for deciding
/// when to renew, never for trusting a token.
pub fn session_expiry(jwt: &str) -> Option<DateTime<Utc>> {
    let payload = jwt.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    let exp = claims.get("exp")?.as_i64()?;
    DateTime::from_timestamp(exp, 0)
}

/// The `#atproto_pds` endpoint of a DID document.
pub fn pds_endpoint_of(did_doc: &Value) -> Option<String> {
    did_doc
        .get("service")?
        .as_array()?
        .iter()
        .find(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == "#atproto_pds" || id.ends_with("#atproto_pds"))
        })?
        .get("serviceEndpoint")?
        .as_str()
        .map(str::to_string)
}

#[derive(Deserialize)]
struct SessionWire {
    did: String,
    handle: String,
    #[serde(rename = "accessJwt")]
    access_jwt: String,
    #[serde(rename = "refreshJwt")]
    refresh_jwt: String,
    #[serde(default, rename = "emailConfirmed")]
    email_confirmed: Option<bool>,
    #[serde(default, rename = "didDoc")]
    did_doc: Option<Value>,
}

/// A session as the service answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlueskySession {
    pub did: String,
    pub handle: String,
    pub access_jwt: Secret<String>,
    pub refresh_jwt: Secret<String>,
    /// From the DID document the answer carries, when it carries one.
    pub pds_endpoint: Option<String>,
    pub email_confirmed: Option<bool>,
}

fn valid_did(did: &str) -> bool {
    did.starts_with("did:") && did.len() <= 2048 && did.bytes().all(|b| b.is_ascii_graphic())
}

fn parse_session(answer: &crate::http::Answer) -> Result<BlueskySession, SdkError> {
    let wire: SessionWire = answer.json()?;
    if !valid_did(&wire.did) || wire.access_jwt.is_empty() || wire.refresh_jwt.is_empty() {
        return Err(answer.malformed("session_malformed", "the session answer is not usable"));
    }
    Ok(BlueskySession {
        pds_endpoint: wire.did_doc.as_ref().and_then(pds_endpoint_of),
        did: wire.did,
        handle: wire.handle,
        access_jwt: Secret::new(wire.access_jwt),
        refresh_jwt: Secret::new(wire.refresh_jwt),
        email_confirmed: wire.email_confirmed,
    })
}

/// `POST <service>/xrpc/com.atproto.server.createSession {identifier, password}`. Sent once,
/// never repeated by the SDK: the budget is 30 per 5 minutes.
pub async fn create_session(
    http: &Http,
    service: &str,
    identifier: &str,
    app_password: &Secret<String>,
) -> Result<BlueskySession, SdkError> {
    let base = validate_service(service)?;
    let body = serde_json::json!({
        "identifier": identifier,
        "password": app_password.expose(),
    });
    let answer = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::POST,
            &xrpc(base.as_str(), "com.atproto.server.createSession"),
        )
        .secret(app_password.expose())
        .no_retry()
        .json(&body)
        .send(sign_in_error_reader)
        .await?;
    parse_session(&answer)
}

/// `POST <service>/xrpc/com.atproto.server.refreshSession` with the refresh JWT as the bearer.
/// The refresh token is rotated by the answer, so the request is sent once.
pub async fn refresh_session(
    http: &Http,
    service: &str,
    refresh_jwt: &Secret<String>,
) -> Result<BlueskySession, SdkError> {
    let base = validate_service(service)?;
    let answer = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::POST,
            &xrpc(base.as_str(), "com.atproto.server.refreshSession"),
        )
        .bearer(refresh_jwt)
        .no_retry()
        .send(error_reader)
        .await?;
    parse_session(&answer)
}

/// What `com.atproto.server.getSession` says about the signed-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionInfo {
    pub did: String,
    pub handle: String,
    /// `None` when the server does not say (a self-hosted PDS).
    pub email_confirmed: Option<bool>,
    pub pds_endpoint: Option<String>,
}

#[derive(Deserialize)]
struct InfoWire {
    did: String,
    #[serde(default)]
    handle: String,
    #[serde(default, rename = "emailConfirmed")]
    email_confirmed: Option<bool>,
    #[serde(default, rename = "didDoc")]
    did_doc: Option<Value>,
}

/// `GET <service>/xrpc/com.atproto.server.getSession`: does not cost a sign-in. The video guide
/// names it as the way to check the verified e-mail
/// (<https://bsky.network/docs/about-bluesky-content/video/>, read 15 Nov 2026).
pub async fn get_session(
    http: &Http,
    service: &str,
    phase: Phase,
    access_jwt: &Secret<String>,
) -> Result<SessionInfo, SdkError> {
    let base = validate_service(service)?;
    let answer = http
        .request(
            PLATFORM,
            phase,
            Method::GET,
            &xrpc(base.as_str(), "com.atproto.server.getSession"),
        )
        .bearer(access_jwt)
        .send(error_reader)
        .await?;
    let wire: InfoWire = answer.json()?;
    if !valid_did(&wire.did) {
        return Err(answer.malformed("session_malformed", "the session answer is not usable"));
    }
    Ok(SessionInfo {
        pds_endpoint: wire.did_doc.as_ref().and_then(pds_endpoint_of),
        did: wire.did,
        handle: wire.handle,
        email_confirmed: wire.email_confirmed,
    })
}

impl BlueskySession {
    /// The credential to store: the session plus what is needed to sign in again.
    pub fn into_credential(
        self,
        service: &str,
        identifier: &str,
        app_password: Secret<String>,
    ) -> BlueskyCredential {
        BlueskyCredential {
            service: service.trim_end_matches('/').to_string(),
            identifier: identifier.to_string(),
            app_password,
            did: self.did,
            handle: self.handle,
            access_jwt: self.access_jwt,
            refresh_jwt: self.refresh_jwt,
            pds_endpoint: self.pds_endpoint,
        }
    }
}

/// What the store learns about a credential: the expiry of the access JWT and of the refresh
/// JWT. A Bluesky session is always renewable (the app password stays), so `refreshable` is
/// true.
pub fn meta_of(credential: &BlueskyCredential) -> TokenMeta {
    TokenMeta {
        access_expires_at: session_expiry(credential.access_jwt.expose()),
        refresh_expires_at: session_expiry(credential.refresh_jwt.expose()),
        scopes: Vec::new(),
        refreshable: true,
    }
}

/// Renews a Bluesky session: keeps it while it has more than the margin left, refreshes it,
/// and signs in again once when the refresh token is refused.
pub struct BlueskyRefresher {
    http: Http,
    margin: Duration,
}

impl BlueskyRefresher {
    pub fn new(http: Http) -> BlueskyRefresher {
        BlueskyRefresher {
            http,
            margin: REUSE_MARGIN,
        }
    }

    /// A different reuse margin (tests).
    pub fn with_margin(mut self, margin: Duration) -> BlueskyRefresher {
        self.margin = margin;
        self
    }

    async fn sign_in_again(&self, current: &BlueskyCredential) -> Result<BlueskySession, SdkError> {
        create_session(
            &self.http,
            &current.service,
            &current.identifier,
            &current.app_password,
        )
        .await
    }
}

#[async_trait]
impl Refresher for BlueskyRefresher {
    async fn refresh(&self, current: &Credential) -> Result<(Credential, TokenMeta), SdkError> {
        let Credential::Bluesky(held) = current else {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "wrong_credential",
                "the stored credential is not a Bluesky session",
            ));
        };
        let margin = chrono::Duration::from_std(self.margin)
            .unwrap_or_else(|_| chrono::Duration::seconds(60));
        let now = self.http.clock().now();
        if let Some(expires) = session_expiry(held.access_jwt.expose())
            && expires - now > margin
        {
            return Ok((current.clone(), meta_of(held)));
        }
        let renewed = match refresh_session(&self.http, &held.service, &held.refresh_jwt).await {
            Ok(session) => session,
            Err(error) if matches!(error.status, Some(400 | 401)) => {
                self.sign_in_again(held).await?
            }
            Err(error) => return Err(error),
        };
        if renewed.did != held.did {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "account_mismatch",
                "the session belongs to a different account",
            ));
        }
        let next = BlueskyCredential {
            handle: renewed.handle,
            access_jwt: renewed.access_jwt,
            refresh_jwt: renewed.refresh_jwt,
            pds_endpoint: renewed.pds_endpoint.or_else(|| held.pds_endpoint.clone()),
            ..held.clone()
        };
        let meta = meta_of(&next);
        Ok((Credential::Bluesky(next), meta))
    }
}
