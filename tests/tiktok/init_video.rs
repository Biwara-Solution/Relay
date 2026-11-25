//! `init`: the body of a Direct Post, its answer, and the documented errors.

use std::sync::atomic::{AtomicUsize, Ordering};

use relay::error::{ErrorClass, Phase};
use relay::tiktok::publish::{InitRequest, init_video};
use relay::tiktok::rules::{Privacy, TikTokOptions};
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::support::fast_http;
use crate::{ACCESS, endpoints, fixture, header, init_answer, json_response, token};

pub fn options() -> TikTokOptions {
    TikTokOptions {
        privacy: Privacy::SelfOnly,
        disable_comments: false,
        disable_duet: true,
        disable_stitch: false,
        branded_content: false,
        own_brand: true,
        ai_generated: true,
        consent_given: true,
    }
}

const UPLOAD_URL: &str = "https://upload.tiktok-test.example/up/abc?upload_id=SECRET-UP-1";

/// The upload address of a fake: on the fake's own origin, which is what a trusted address is
/// in a test (an address on another host is refused, see `strict_host` and `upload_url_trust`).
fn local_upload(server: &MockServer) -> String {
    format!("{}/up/abc?upload_id=SECRET-UP-1", server.uri())
}

async fn serving(status: u16, mut body: Value) -> MockServer {
    let server = MockServer::start().await;
    if body["data"]["upload_url"] == UPLOAD_URL {
        body["data"]["upload_url"] = Value::String(local_upload(&server));
    }
    Mock::given(method("POST"))
        .and(path("/v2/post/publish/video/init/"))
        .respond_with(json_response(status, body))
        .mount(&server)
        .await;
    server
}

fn plan(size: u64) -> ChunkPlan {
    ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan")
}

#[tokio::test]
async fn q_k6_the_init_body_is_the_documented_one() {
    let server = serving(200, init_answer(UPLOAD_URL)).await;
    let options = options();
    let size = 25 * 1024 * 1024;
    let response = init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "hello #tag",
            options: &options,
            plan: plan(size),
        },
    )
    .await
    .expect("init");
    assert_eq!(response.publish_id, "v_pub_file~v2.123456789");
    assert_eq!(response.upload_url.expose(), &local_upload(&server));
    assert!(
        !format!("{response:?}").contains("SECRET-UP-1"),
        "the upload URL is a secret"
    );

    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        format!("Bearer {ACCESS}")
    );
    assert!(header(&seen[0], "content-type").starts_with("application/json"));
    let body: Value = serde_json::from_slice(&seen[0].body).expect("json body");
    assert_eq!(
        body,
        json!({
            "post_info": {
                "title": "hello #tag",
                "privacy_level": "SELF_ONLY",
                "disable_duet": true,
                "disable_stitch": false,
                "disable_comment": false,
                "brand_content_toggle": false,
                "brand_organic_toggle": true,
                "is_aigc": true
            },
            "source_info": {
                "source": "FILE_UPLOAD",
                "video_size": 26_214_400,
                "chunk_size": 10_485_760,
                "total_chunk_count": 2
            }
        })
    );
}

#[tokio::test]
async fn q_k8_unverified_url_origin_is_not_a_path_at_all() {
    // There is no PULL_FROM_URL code path: every init asks for FILE_UPLOAD and never names a URL.
    let server = serving(200, init_answer(UPLOAD_URL)).await;
    let options = options();
    init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "",
            options: &options,
            plan: plan(6 * 1024 * 1024),
        },
    )
    .await
    .expect("init");
    let seen = server.received_requests().await.expect("recorded");
    let body: Value = serde_json::from_slice(&seen[0].body).expect("json body");
    assert_eq!(body["source_info"]["source"], "FILE_UPLOAD");
    assert!(body["source_info"].get("video_url").is_none());
    assert!(
        body["post_info"].get("title").is_none(),
        "an empty caption is left out"
    );
    assert_eq!(body["source_info"]["total_chunk_count"], 1);
    assert_eq!(body["source_info"]["chunk_size"], 6 * 1024 * 1024);
}

#[tokio::test]
async fn q_k6_unaudited_init_error() {
    let server = serving(403, fixture("k6_init_error_unaudited.json")).await;
    let options = options();
    let error = init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "x",
            options: &options,
            plan: plan(6 * 1024 * 1024),
        },
    )
    .await
    .expect_err("blocked");
    assert_eq!(
        error.code,
        "unaudited_client_can_only_post_to_private_accounts"
    );
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(403));
    assert!(error.nothing_created());
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1);
}

#[tokio::test]
async fn q_k6_the_other_documented_errors_have_their_classes() {
    for (status, name, class, code) in [
        (
            403,
            "k6_init_error_privacy_mismatch.json",
            ErrorClass::RuleRefused,
            "privacy_level_option_mismatch",
        ),
        (
            400,
            "k6_init_error_invalid_param.json",
            ErrorClass::RuleRefused,
            "invalid_param",
        ),
        (
            401,
            "k5_error_401_access_token_invalid.json",
            ErrorClass::AuthExpired,
            "access_token_invalid",
        ),
        (
            429,
            "k5_error_429_rate_limit.json",
            ErrorClass::RateLimited,
            "rate_limit_exceeded",
        ),
        (
            200,
            "k5_error_200_too_many_posts.json",
            ErrorClass::RateLimited,
            "spam_risk_too_many_posts",
        ),
    ] {
        let server = serving(status, fixture(name)).await;
        let options = options();
        let error = init_video(
            &fast_http(),
            &endpoints(&server),
            &token(),
            &InitRequest {
                title: "x",
                options: &options,
                plan: plan(6 * 1024 * 1024),
            },
        )
        .await
        .expect_err(name);
        assert_eq!(error.code, code, "{name}");
        assert_eq!(error.class, class, "{name}");
        assert_eq!(error.phase, Phase::Upload);
    }
}

/// Answers 500 a number of times and then the init answer.
struct Flaky {
    failures: usize,
    seen: AtomicUsize,
    answer: Value,
}

impl Respond for Flaky {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        if self.seen.fetch_add(1, Ordering::SeqCst) < self.failures {
            ResponseTemplate::new(500)
        } else {
            ResponseTemplate::new(200).set_body_json(self.answer.clone())
        }
    }
}

#[tokio::test]
async fn q_k6_init_creates_no_post_so_a_server_error_is_repeated() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(Flaky {
            failures: 2,
            seen: AtomicUsize::new(0),
            answer: init_answer(&local_upload(&server)),
        })
        .mount(&server)
        .await;
    let options = options();
    let request = InitRequest {
        title: "x",
        options: &options,
        plan: plan(6 * 1024 * 1024),
    };
    init_video(&fast_http(), &endpoints(&server), &token(), &request)
        .await
        .expect("the third attempt works");
    assert_eq!(server.received_requests().await.expect("recorded").len(), 3);

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let error = init_video(&fast_http(), &endpoints(&server), &token(), &request)
        .await
        .expect_err("down");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(
        error.nothing_created(),
        "no video was sent, so no post exists"
    );
    assert_eq!(server.received_requests().await.expect("recorded").len(), 3);
}

#[tokio::test]
async fn q_k6_an_answer_without_an_upload_url_is_malformed() {
    let server = serving(200, fixture("k6_init_answer_without_upload_url.json")).await;
    let options = options();
    let error = init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "x",
            options: &options,
            plan: plan(6 * 1024 * 1024),
        },
    )
    .await
    .expect_err("malformed");
    assert_eq!(error.code, "init_answer_malformed");
}

#[tokio::test]
async fn q_k6_no_error_text_carries_the_token() {
    let server = serving(
        400,
        json!({
            "data": {},
            "error": {
                "code": "invalid_param",
                "message": format!("token {ACCESS} was refused, see {UPLOAD_URL}"),
                "log_id": "x"
            }
        }),
    )
    .await;
    let options = options();
    let error = init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "x",
            options: &options,
            plan: plan(6 * 1024 * 1024),
        },
    )
    .await
    .expect_err("refused");
    let text = format!("{error} | {error:?}");
    assert!(!text.contains(ACCESS), "{text}");
    assert!(!text.contains("SECRET-UP-1"), "{text}");
}
