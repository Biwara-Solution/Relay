//! Helpers shared by the Bluesky tests: JWTs with a chosen expiry, a stored session, mounting
//! fake endpoints and reading what they received.

use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use relay::secret::Secret;
use relay::token::BlueskyCredential;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const DID: &str = "did:plc:alice123";
pub const HANDLE: &str = "alice.bsky.social";
pub const PASSWORD: &str = "abcd-efgh-ijkl-mnop";
pub const PDS: &str = "https://pds.example.com";
pub const POST_URI: &str = "at://did:plc:alice123/app.bsky.feed.post/3kpost1";

static NONCE: AtomicU64 = AtomicU64::new(1);

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A JWT that expires `expires_in` seconds from now (negative: already expired). Every call
/// makes a different token. The signature is not a signature.
pub fn jwt(expires_in: i64) -> String {
    let nonce = NONCE.fetch_add(1, Ordering::SeqCst);
    let header = b64(br#"{"alg":"ES256K","typ":"at+jwt"}"#);
    let claims = json!({ "exp": Utc::now().timestamp() + expires_in, "sub": DID, "n": nonce });
    let payload = b64(claims.to_string().as_bytes());
    format!("{header}.{payload}.sig{nonce}")
}

/// A stored session at `service` whose access JWT expires in `access_in` seconds and whose
/// refresh JWT in `refresh_in` seconds.
pub fn credential(service: &str, access_in: i64, refresh_in: i64) -> BlueskyCredential {
    BlueskyCredential {
        service: service.to_string(),
        identifier: HANDLE.to_string(),
        app_password: Secret::new(PASSWORD.to_string()),
        did: DID.to_string(),
        handle: HANDLE.to_string(),
        access_jwt: Secret::new(jwt(access_in)),
        refresh_jwt: Secret::new(jwt(refresh_in)),
        pds_endpoint: Some(PDS.to_string()),
    }
}

/// The answer of `createSession` / `refreshSession` with the given tokens.
pub fn session_body(did: &str, access: &str, refresh: &str) -> String {
    json!({
        "did": did,
        "handle": HANDLE,
        "accessJwt": access,
        "refreshJwt": refresh,
        "emailConfirmed": true,
        "didDoc": {
            "id": did,
            "service": [{ "id": "#atproto_pds", "serviceEndpoint": PDS }]
        }
    })
    .to_string()
}

/// A JSON answer with a status.
pub fn answer(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.as_bytes().to_vec(), "application/json")
}

/// Mounts an answer for `verb` on `/xrpc/<nsid>`.
pub async fn mount(server: &MockServer, verb: &str, nsid: &str, response: ResponseTemplate) {
    Mock::given(method(verb))
        .and(path(format!("/xrpc/{nsid}")))
        .respond_with(response)
        .mount(server)
        .await;
}

/// The requests received at an exact path.
pub async fn requests_at(server: &MockServer, request_path: &str) -> Vec<Request> {
    server
        .received_requests()
        .await
        .expect("requests are recorded")
        .into_iter()
        .filter(|request| request.url.path() == request_path)
        .collect()
}

/// The requests received on `/xrpc/<nsid>`.
pub async fn requests_to(server: &MockServer, nsid: &str) -> Vec<Request> {
    requests_at(server, &format!("/xrpc/{nsid}")).await
}

/// How many requests reached `/xrpc/<nsid>`.
pub async fn count(server: &MockServer, nsid: &str) -> usize {
    requests_to(server, nsid).await.len()
}

/// A header of a received request as text.
pub fn header(request: &Request, name: &str) -> Option<String> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

/// The JSON body of a received request.
pub fn body_json(request: &Request) -> Value {
    serde_json::from_slice(&request.body).expect("the request body is JSON")
}

/// The value of a query parameter of a received request.
pub fn query_value(request: &Request, key: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned())
}
