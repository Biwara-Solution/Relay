//! S6: the video service flow: limits, service auth, upload, job polling and its failures.

use std::time::Duration;

use relay::bluesky::blob::BlobRef;
use relay::bluesky::publish::{Embed, PostRecord, create_post};
use relay::bluesky::rules::check_post;
use relay::bluesky::video::{VideoOptions, upload_video};
use relay::error::{ErrorClass, Phase};
use relay::rules::MediaFacts;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::common::{
    DID, answer, body_json, count, credential, header, mount, query_value, requests_at, requests_to,
};
use crate::support::fast_http;
use crate::support::source::{GeneratedSource, matches_pattern};

const GET_SESSION: &str = "com.atproto.server.getSession";
const SERVICE_AUTH: &str = "com.atproto.server.getServiceAuth";
const CREATE_RECORD: &str = "com.atproto.repo.createRecord";
const LIMITS: &str = "/video/xrpc/app.bsky.video.getUploadLimits";
const UPLOAD: &str = "/video/xrpc/app.bsky.video.uploadVideo";
const JOB: &str = "/video/xrpc/app.bsky.video.getJobStatus";

/// Answers a service-auth request with a token that names its purpose.
struct ServiceAuth;

impl Respond for ServiceAuth {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let lxm = query_value(request, "lxm").unwrap_or_default();
        answer(200, &json!({ "token": format!("svc-{lxm}") }).to_string())
    }
}

async fn on_video(server: &MockServer, verb: &str, request_path: &str, response: ResponseTemplate) {
    Mock::given(method(verb))
        .and(path(request_path))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn on_video_n(
    server: &MockServer,
    verb: &str,
    request_path: &str,
    times: u64,
    response: ResponseTemplate,
) {
    Mock::given(method(verb))
        .and(path(request_path))
        .respond_with(response)
        .up_to_n_times(times)
        .mount(server)
        .await;
}

/// A server that plays the PDS and the video service (under `/video`). A test mounts the
/// upload and job answers it needs (the first mock that matches a request answers it).
async fn fake() -> MockServer {
    fake_with(fixture!("s6_upload_limits_ok.json")).await
}

async fn fake_with(limits: &str) -> MockServer {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_SESSION,
        answer(200, fixture!("s6_get_session.json")),
    )
    .await;
    Mock::given(method("GET"))
        .and(path(format!("/xrpc/{SERVICE_AUTH}")))
        .respond_with(ServiceAuth)
        .mount(&server)
        .await;
    on_video(&server, "GET", LIMITS, answer(200, limits)).await;
    server
}

async fn job_created(server: &MockServer) {
    on_video(
        server,
        "POST",
        UPLOAD,
        answer(200, fixture!("s6_job_created.json")),
    )
    .await;
}

fn options(server: &MockServer, max_polls: u32) -> VideoOptions {
    VideoOptions {
        video_service: format!("{}/video", server.uri()),
        poll_interval: Duration::from_millis(1),
        max_polls,
    }
}

fn expected_blob() -> BlobRef {
    let wire: serde_json::Value =
        serde_json::from_str(fixture!("s6_job_completed.json")).expect("json");
    serde_json::from_value(wire["jobStatus"]["blob"].clone()).expect("a blob")
}

fn clip(size: u64) -> GeneratedSource {
    GeneratedSource::new(size, "video/mp4")
}

#[tokio::test]
async fn q_s6_video_flow() {
    let server = fake().await;
    job_created(&server).await;
    on_video_n(
        &server,
        "GET",
        JOB,
        2,
        answer(200, fixture!("s6_job_processing.json")),
    )
    .await;
    on_video(
        &server,
        "GET",
        JOB,
        answer(200, fixture!("s6_job_completed.json")),
    )
    .await;
    mount(
        &server,
        "POST",
        CREATE_RECORD,
        answer(200, fixture!("s5_create_record.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let before = chrono::Utc::now().timestamp();

    let uploaded = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect("uploaded");
    assert_eq!(uploaded, expected_blob());

    // the order of the calls: e-mail check, limits, service auth for the upload, the upload, 3 polls
    let all: Vec<String> = server
        .received_requests()
        .await
        .expect("recorded")
        .iter()
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(
        all,
        vec![
            format!("/xrpc/{GET_SESSION}"),
            format!("/xrpc/{SERVICE_AUTH}"),
            LIMITS.to_string(),
            format!("/xrpc/{SERVICE_AUTH}"),
            UPLOAD.to_string(),
            JOB.to_string(),
            JOB.to_string(),
            JOB.to_string(),
        ]
    );

    // service auth: audience, lxm, expiry about 30 minutes ahead, the session as the bearer
    let auths = requests_to(&server, SERVICE_AUTH).await;
    assert_eq!(auths.len(), 2);
    let bearer = format!("Bearer {}", session.access_jwt.expose());
    for auth in &auths {
        assert_eq!(header(auth, "authorization"), Some(bearer.clone()));
        let exp: i64 = query_value(auth, "exp")
            .expect("exp")
            .parse()
            .expect("a number");
        assert!(
            (exp - (before + 1800)).abs() <= 30,
            "exp {exp} is about 30 minutes ahead"
        );
    }
    assert_eq!(
        query_value(&auths[0], "lxm").as_deref(),
        Some("app.bsky.video.getUploadLimits")
    );
    let video_host = server
        .uri()
        .trim_start_matches("http://")
        .replace(':', "%3A");
    assert_eq!(
        query_value(&auths[0], "aud"),
        Some(format!("did:web:{video_host}"))
    );
    assert_eq!(
        query_value(&auths[1], "lxm").as_deref(),
        Some("com.atproto.repo.uploadBlob")
    );
    assert_eq!(
        query_value(&auths[1], "aud").as_deref(),
        Some("did:web:pds.example.com")
    );

    // the limits call carries the service token made for it
    let limits = requests_at(&server, LIMITS).await;
    assert_eq!(
        header(&limits[0], "authorization").as_deref(),
        Some("Bearer svc-app.bsky.video.getUploadLimits")
    );

    // the upload: query, headers, the raw body
    let uploads = requests_at(&server, UPLOAD).await;
    assert_eq!(uploads.len(), 1);
    assert_eq!(query_value(&uploads[0], "did").as_deref(), Some(DID));
    assert_eq!(
        query_value(&uploads[0], "name").as_deref(),
        Some("clip.mp4")
    );
    assert_eq!(
        header(&uploads[0], "authorization").as_deref(),
        Some("Bearer svc-com.atproto.repo.uploadBlob")
    );
    assert_eq!(
        header(&uploads[0], "content-type").as_deref(),
        Some("video/mp4")
    );
    assert_eq!(
        header(&uploads[0], "content-length").as_deref(),
        Some("5000")
    );
    assert!(header(&uploads[0], "transfer-encoding").is_none());
    assert_eq!(uploads[0].body.len(), 5000);
    assert!(matches_pattern(&uploads[0].body, 0));

    // the polls name the job and carry no credential
    let polls = requests_at(&server, JOB).await;
    assert_eq!(polls.len(), 3);
    for poll in &polls {
        assert_eq!(query_value(poll, "jobId").as_deref(), Some("job1"));
        assert!(header(poll, "authorization").is_none());
    }

    // and the post refers to the blob with its aspect ratio
    let record = PostRecord::new("clip").with_embed(Embed::Video {
        blob: uploaded,
        width: 1080,
        height: 1920,
        alt: Some("a short clip".to_string()),
    });
    create_post(&fast_http(), &session, &record)
        .await
        .expect("created");
    let created = requests_to(&server, CREATE_RECORD).await;
    let embed = &body_json(&created[0])["record"]["embed"];
    assert_eq!(embed["$type"], "app.bsky.embed.video");
    assert_eq!(
        embed["aspectRatio"],
        json!({ "width": 1080, "height": 1920 })
    );
    assert_eq!(embed["alt"], "a short clip");
    assert_eq!(embed["video"]["ref"]["$link"], "bafkreivideo0123456789");
}

#[tokio::test]
async fn q_s6_already_exists_on_upload_carries_the_blob() {
    let server = fake().await;
    on_video(
        &server,
        "POST",
        UPLOAD,
        answer(409, fixture!("s6_already_exists.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let uploaded = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect("the existing blob is used");
    assert_eq!(uploaded, expected_blob());
    assert_eq!(requests_at(&server, JOB).await.len(), 0);
}

#[tokio::test]
async fn q_s6_already_exists_on_a_poll_carries_the_blob() {
    let server = fake().await;
    job_created(&server).await;
    let failed_with_blob = format!(r#"{{"jobStatus":{}}}"#, fixture!("s6_already_exists.json"));
    on_video(&server, "GET", JOB, answer(200, &failed_with_blob)).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let uploaded = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect("the blob wins over the failed state");
    assert_eq!(uploaded, expected_blob());

    // the same inside an error answer
    let server = fake().await;
    job_created(&server).await;
    on_video(
        &server,
        "GET",
        JOB,
        answer(409, fixture!("s6_already_exists.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let uploaded = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect("an error answer that carries the blob");
    assert_eq!(uploaded, expected_blob());
}

#[tokio::test]
async fn q_s6_a_failed_job_is_refused_and_nothing_is_posted() {
    let server = fake().await;
    job_created(&server).await;
    on_video(
        &server,
        "GET",
        JOB,
        answer(200, fixture!("s6_job_failed.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect_err("failed");
    assert_eq!(error.code, "video_processing_failed");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.phase, Phase::Upload);
    assert_eq!(error.status, None);
    assert_eq!(requests_at(&server, JOB).await.len(), 1);
    assert_eq!(count(&server, CREATE_RECORD).await, 0);
}

#[tokio::test]
async fn q_s6_twelve_polls_without_a_blob_is_a_timeout() {
    let server = fake().await;
    job_created(&server).await;
    on_video(
        &server,
        "GET",
        JOB,
        answer(200, fixture!("s6_job_processing.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect_err("timeout");
    assert_eq!(error.code, "video_processing_timeout");
    // still processing is "ask again later", not a refusal
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(requests_at(&server, JOB).await.len(), 12);
    assert_eq!(count(&server, CREATE_RECORD).await, 0);
}

#[tokio::test]
async fn q_s6_can_upload_false_fails_before_the_upload() {
    let server = fake_with(fixture!("s6_upload_limits_denied.json")).await;
    job_created(&server).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect_err("denied");
    assert_eq!(error.code, "daily_limit");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(requests_at(&server, UPLOAD).await.len(), 0);
    assert_eq!(requests_at(&server, JOB).await.len(), 0);
    assert_eq!(
        count(&server, SERVICE_AUTH).await,
        1,
        "no token for the upload was asked for"
    );
}

#[tokio::test]
async fn q_s6_an_unverified_email_is_refused_before_anything_else() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_SESSION,
        answer(200, fixture!("s6_get_session_unverified.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect_err("unverified");
    assert_eq!(error.code, "email_unverified");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(count(&server, SERVICE_AUTH).await, 0);
}

#[tokio::test]
async fn q_s6_a_refusal_by_the_video_service_is_not_a_reason_to_reconnect() {
    let server = fake().await;
    on_video(
        &server,
        "POST",
        UPLOAD,
        answer(401, r#"{"error":"AuthRequired","message":"bad token"}"#),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect_err("401");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(401));
    assert!(error.nothing_created());
}

#[tokio::test]
async fn q_s6_a_server_error_during_the_upload_is_not_a_post() {
    let server = fake().await;
    on_video(&server, "POST", UPLOAD, answer(502, "{}")).await;
    let session = credential(&server.uri(), 3600, 86_400);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &clip(5000),
        "clip.mp4",
    )
    .await
    .expect_err("502");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(count(&server, CREATE_RECORD).await, 0);
}

#[tokio::test]
async fn q_s6_a_video_that_is_not_mp4_or_too_big_is_refused_without_a_request() {
    let server = fake().await;
    let session = credential(&server.uri(), 3600, 86_400);
    let wrong_type = GeneratedSource::new(100, "video/quicktime");
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &wrong_type,
        "a.mov",
    )
    .await
    .expect_err("type");
    assert_eq!(error.code, "file_type");
    let too_big = clip(100 * 1024 * 1024 + 1);
    let error = upload_video(
        &fast_http(),
        &options(&server, 12),
        &session,
        &too_big,
        "a.mp4",
    )
    .await
    .expect_err("size");
    assert_eq!(error.code, "video_too_big");
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

#[test]
fn q_s6_the_aspect_ratio_is_required_and_the_video_limits_are_ours() {
    let video = |size: u64, width, height, ms| MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: size,
        width,
        height,
        duration_ms: ms,
    };
    let violation = check_post("x", &[video(100, None, None, Some(1000))]).expect_err("no size");
    assert_eq!(violation.name, "videoDimensions");
    assert_eq!(
        check_post("x", &[video(100, Some(1080), None, None)])
            .expect_err("no height")
            .name,
        "videoDimensions"
    );
    assert!(check_post("x", &[video(100, Some(1080), Some(1920), Some(15_000))]).is_ok());
    // a length that is not known is allowed, one over 180 s is not
    assert!(check_post("x", &[video(100, Some(1), Some(1), None)]).is_ok());
    assert_eq!(
        check_post("x", &[video(100, Some(1), Some(1), Some(180_001))])
            .expect_err("long")
            .name,
        "videoTooLong"
    );
    assert!(check_post("x", &[video(100, Some(1), Some(1), Some(180_000))]).is_ok());
    // 100 MiB passes, one byte more does not
    let limit = 100 * 1024 * 1024;
    assert!(check_post("x", &[video(limit, Some(1), Some(1), None)]).is_ok());
    assert_eq!(
        check_post("x", &[video(limit + 1, Some(1), Some(1), None)])
            .expect_err("big")
            .name,
        "videoTooBig"
    );
}
