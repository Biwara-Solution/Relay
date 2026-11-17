//! A fake LinkedIn: one local server that answers the whole happy path and lets a test replace
//! the answer to any request.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use relay::linkedin::errors::{Api, LinkedInEndpoints};
use relay::secret::Secret;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

use crate::support::fast_http;

pub const TOKEN: &str = "li-access-SECRET-777";
pub const VERSION: &str = "202609";
pub const PERSON: &str = "urn:li:person:abc123";
pub const ORG: &str = "urn:li:organization:2414183";
pub const POST: &str = "urn:li:share:7000000000000000001";
pub const FOUR_MIB: u64 = 4 * 1024 * 1024;

pub fn fixture(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/linkedin/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("fixture {path}: {error}"))
}

pub fn fixture_at(name: &str, base: &str) -> String {
    fixture(name).replace("__BASE__", base)
}

pub fn json_answer(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body, "application/json")
}

pub fn error_answer(status: u16, body: String) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body, "application/json")
}

pub fn api_at(base: &str) -> Api {
    Api::new(
        fast_http(),
        LinkedInEndpoints::at(base),
        VERSION,
        Secret::new(TOKEN.to_string()),
    )
    .expect("the client builds")
}

pub fn base_of(request: &Request) -> String {
    let host = request
        .headers
        .get("host")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("127.0.0.1");
    format!("http://{host}")
}

#[derive(Default)]
struct Counters {
    images: AtomicUsize,
}

fn video_init(request: &Request, base: &str) -> ResponseTemplate {
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap_or_default();
    let size = body["initializeUploadRequest"]["fileSizeBytes"]
        .as_u64()
        .unwrap_or(0);
    let mut instructions = Vec::new();
    let mut first = 0u64;
    let mut index = 0;
    while first < size {
        let last = (first + FOUR_MIB).min(size) - 1;
        instructions.push(serde_json::json!({
            "uploadUrl": format!("{base}/dms-parts/{index}"),
            "firstByte": first,
            "lastByte": last,
        }));
        first += FOUR_MIB;
        index += 1;
    }
    json_answer(
        serde_json::json!({
            "value": {
                "video": "urn:li:video:VID1",
                "uploadToken": "tok-UP",
                "uploadUrlsExpireAt": 1633234498985u64,
                "uploadInstructions": instructions,
            }
        })
        .to_string(),
    )
}

fn happy_route(request: &Request, counters: &Counters) -> ResponseTemplate {
    let base = base_of(request);
    let path = request.url.path();
    let query = request.url.query().unwrap_or("");
    let init = query.contains("action=initializeUpload");
    let finalize = query.contains("action=finalizeUpload");
    match (request.method.as_str(), path) {
        ("POST", "/oauth/v2/accessToken") => json_answer(fixture("n2_token_no_refresh.json")),
        ("GET", "/v2/userinfo") => json_answer(fixture("n5_userinfo.json")),
        ("GET", "/rest/organizationAcls") => json_answer(fixture("n5_acl_organization.json")),
        ("GET", "/rest/organizationsLookup") => {
            json_answer(fixture("n5_organizations_lookup.json"))
        }
        ("POST", "/rest/images") if init => {
            let n = counters.images.fetch_add(1, Ordering::SeqCst) + 1;
            json_answer(fixture_at("n6_image_init.json", &base).replace("__N__", &n.to_string()))
        }
        ("PUT", p) if p.starts_with("/dms-uploads/") => ResponseTemplate::new(201),
        ("POST", "/rest/videos") if init => video_init(request, &base),
        ("PUT", p) if p.starts_with("/dms-parts/") => {
            let index = p.rsplit('/').next().unwrap_or("0");
            ResponseTemplate::new(200).insert_header("etag", format!("\"etag-{index}\"").as_str())
        }
        ("POST", "/rest/videos") if finalize => ResponseTemplate::new(200),
        ("GET", p) if p.starts_with("/rest/videos/") => {
            json_answer(fixture("n7_video_status_available.json"))
        }
        ("POST", "/rest/posts") => ResponseTemplate::new(201).insert_header("x-restli-id", POST),
        ("GET", p) if p.starts_with("/rest/posts/") => {
            json_answer(fixture("n10_post_published.json"))
        }
        ("GET", "/rest/organizationalEntityShareStatistics") => {
            json_answer(fixture("n12_stats_share.json"))
        }
        _ => ResponseTemplate::new(500).set_body_string("unexpected route"),
    }
}

/// A fake LinkedIn whose happy path is complete. `handler` sees every request first; `Some`
/// replaces the answer.
pub async fn fake<F>(handler: F) -> MockServer
where
    F: Fn(&Request) -> Option<ResponseTemplate> + Send + Sync + 'static,
{
    let server = MockServer::start().await;
    let counters = Arc::new(Counters::default());
    Mock::given(any())
        .respond_with(move |request: &Request| {
            handler(request).unwrap_or_else(|| happy_route(request, &counters))
        })
        .mount(&server)
        .await;
    server
}

pub async fn happy() -> MockServer {
    fake(|_| None).await
}

pub async fn seen(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.expect("recording is on")
}

pub fn header(request: &Request, name: &str) -> Option<String> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

pub fn body_json(request: &Request) -> serde_json::Value {
    serde_json::from_slice(&request.body).expect("a JSON body")
}

/// The requests with this method whose path starts with `prefix`.
pub fn matching<'a>(seen: &'a [Request], method: &str, prefix: &str) -> Vec<&'a Request> {
    seen.iter()
        .filter(|r| r.method.as_str() == method && r.url.path().starts_with(prefix))
        .collect()
}
