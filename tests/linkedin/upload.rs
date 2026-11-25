//! N6 and N7: image and video upload, the video wait.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use relay::error::{ErrorClass, Phase};
use relay::linkedin::upload::{VideoReady, VideoWait};
use wiremock::ResponseTemplate;

use crate::common::{
    FOUR_MIB, PERSON, api_at, base_of, body_json, error_answer, fake, fixture, fixture_at, happy,
    header, json_answer, matching, seen,
};
use crate::support::source::{GeneratedSource, ScriptedSource, Step, matches_pattern};

fn is_init(request: &wiremock::Request, path: &str) -> bool {
    request.method.as_str() == "POST"
        && request.url.path() == path
        && request.url.query() == Some("action=initializeUpload")
}

fn quick(polls: u32) -> VideoWait {
    VideoWait {
        interval: Duration::from_millis(1),
        max_polls: polls,
    }
}

#[tokio::test]
async fn q_n6_image_two_phase_upload() {
    let server = happy().await;
    let urn = api_at(&server.uri())
        .upload_image(PERSON, &ScriptedSource::exact(b"12345", 2))
        .await
        .expect("image");
    assert_eq!(urn, "urn:li:image:C4E10AQFoyyAjHPMQ1");

    let seen = seen(&server).await;
    assert_eq!(seen.len(), 2);
    let init = &seen[0];
    assert_eq!(init.url.path(), "/rest/images");
    assert_eq!(init.url.query(), Some("action=initializeUpload"));
    assert_eq!(
        body_json(init),
        serde_json::json!({ "initializeUploadRequest": { "owner": PERSON } })
    );
    let put = &seen[1];
    assert_eq!(put.method.as_str(), "PUT");
    assert_eq!(put.url.path(), "/dms-uploads/image-1");
    assert_eq!(put.body, b"12345");
    assert_eq!(header(put, "content-length").as_deref(), Some("5"));
    // The image call carries the token (Assets page, "Upload the Image").
    assert!(header(put, "authorization").is_some());
}

#[tokio::test]
async fn q_n6_an_image_upload_that_fails_is_one_request_and_nothing_is_created() {
    let server = fake(|r| (r.method.as_str() == "PUT").then(|| ResponseTemplate::new(500))).await;
    let error = api_at(&server.uri())
        .upload_image(PERSON, &ScriptedSource::exact(b"12345", 5))
        .await
        .expect_err("failed");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    // A streamed body can be sent once, so the 500 is not repeated.
    let seen = seen(&server).await;
    assert_eq!(matching(&seen, "PUT", "/dms-uploads/").len(), 1);
    assert!(matching(&seen, "POST", "/rest/posts").is_empty());
}

#[tokio::test]
async fn q_n6_an_image_needs_an_owner_and_bytes() {
    let server = happy().await;
    let api = api_at(&server.uri());
    let error = api
        .upload_image("urn:li:company:1", &ScriptedSource::exact(b"1", 1))
        .await
        .expect_err("owner");
    assert_eq!(error.code, "invalid_owner");
    let error = api
        .upload_image(PERSON, &ScriptedSource::exact(b"", 1))
        .await
        .expect_err("empty");
    assert_eq!(error.code, "media_length_mismatch");
    assert!(seen(&server).await.is_empty());
}

#[tokio::test]
async fn q_n6_an_image_url_that_is_not_an_urn_is_refused_before_the_put() {
    let server = fake(|r| {
        is_init(r, "/rest/images").then(|| {
            json_answer(
                r#"{"value":{"uploadUrl":"http://x.invalid/u","image":"not-an-urn"}}"#.to_string(),
            )
        })
    })
    .await;
    let error = api_at(&server.uri())
        .upload_image(PERSON, &ScriptedSource::exact(b"12345", 5))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "image_urn_invalid");
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn q_n6_an_image_upload_address_on_a_foreign_host_never_gets_the_token() {
    for hostile in [
        "http://evil.example/u",
        "https://evil.example/u",
        "https://linkedin.com.evil.example/u",
        "https://127.0.0.1/u",
        "https://[::1]/u",
        "http://169.254.169.254/latest",
        "userinfo",
    ] {
        let server = fake(move |r| {
            is_init(r, "/rest/images").then(|| {
                let url = if hostile == "userinfo" {
                    let base = base_of(r).replacen("http://", "http://user:pw@", 1);
                    format!("{base}/dms-uploads/x?sig=SECRETSIG")
                } else {
                    format!("{hostile}?sig=SECRETSIG")
                };
                let value = serde_json::json!({
                    "value": { "uploadUrl": url, "image": "urn:li:image:C4E10AQFoyyAjHPMQ1" }
                });
                json_answer(value.to_string())
            })
        })
        .await;
        let error = api_at(&server.uri())
            .upload_image(PERSON, &ScriptedSource::exact(b"12345", 5))
            .await
            .expect_err("the address is refused");
        assert_eq!(error.code, "upload_url_untrusted", "{hostile}");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{hostile}");
        assert_eq!(error.phase, Phase::Upload);
        assert!(error.nothing_created(), "{hostile}");
        let text = format!("{error} {error:?}");
        assert!(
            !text.contains("SECRETSIG") && !text.contains("evil"),
            "{text}"
        );
        // Only the init call was made: no PUT, so no token and no bytes went anywhere.
        let seen = seen(&server).await;
        assert_eq!(seen.len(), 1, "{hostile}");
        assert!(matching(&seen, "PUT", "/").is_empty(), "{hostile}");
    }
}

async fn upload_with(
    init_fixture: &'static str,
    size: u64,
) -> (wiremock::MockServer, Result<String, relay::SdkError>) {
    let server = fake(move |r| {
        is_init(r, "/rest/videos").then(|| json_answer(fixture_at(init_fixture, &base_of(r))))
    })
    .await;
    let result = api_at(&server.uri())
        .upload_video(PERSON, &GeneratedSource::new(size, "video/mp4"))
        .await;
    (server, result)
}

#[tokio::test]
async fn q_n7_parts_follow_instructions_not_arithmetic() {
    // The instructions cut the file at 2 000 000 bytes, not at 4 MiB.
    let (server, result) = upload_with("n7_video_init_uneven_parts.json", 9_000_000).await;
    assert_eq!(result.expect("video"), "urn:li:video:VID2");
    let seen = seen(&server).await;
    let parts = matching(&seen, "PUT", "/dms-parts/");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].body.len(), 2_000_000);
    assert_eq!(parts[1].body.len(), 7_000_000);
    assert!(matches_pattern(&parts[0].body, 0));
    assert!(matches_pattern(&parts[1].body, 2_000_000));
    let finalize = seen.last().expect("finalize");
    assert_eq!(finalize.url.query(), Some("action=finalizeUpload"));
    assert_eq!(
        body_json(finalize),
        serde_json::json!({
            "finalizeUploadRequest": {
                "video": "urn:li:video:VID2",
                "uploadToken": "",
                "uploadedPartIds": ["etag-0", "etag-1"],
            }
        })
    );
}

#[tokio::test]
async fn q_n7_the_first_range_is_4_mib_and_the_last_range_may_be_odd() {
    // 9 000 000 bytes in the instructions' 4 MiB parts; the last range reaches 12 582 911, past
    // the end of the file, as the page's own sample does.
    let (server, result) = upload_with("n7_video_init_three_parts.json", 9_000_000).await;
    assert_eq!(result.expect("video"), "urn:li:video:VID1");
    let seen = seen(&server).await;
    let parts = matching(&seen, "PUT", "/dms-parts/");
    let lengths: Vec<usize> = parts.iter().map(|p| p.body.len()).collect();
    assert_eq!(lengths, vec![FOUR_MIB as usize, FOUR_MIB as usize, 611_392]);
    assert_eq!(FOUR_MIB, 4_194_304);
    assert!(matches_pattern(&parts[2].body, 8_388_608));
    for part in &parts {
        assert!(header(part, "authorization").is_none());
        assert_eq!(
            header(part, "content-type").as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(
            header(part, "content-length"),
            Some(part.body.len().to_string())
        );
    }
    // Init: the declared size.
    let init = &seen[0];
    assert_eq!(
        body_json(init),
        serde_json::json!({
            "initializeUploadRequest": {
                "owner": PERSON,
                "fileSizeBytes": 9_000_000,
                "uploadCaptions": false,
                "uploadThumbnail": false,
            }
        })
    );
    // Finalize: the token and the ETags in instruction order, quotes stripped.
    assert_eq!(
        body_json(seen.last().expect("finalize")),
        serde_json::json!({
            "finalizeUploadRequest": {
                "video": "urn:li:video:VID1",
                "uploadToken": "tok-UP",
                "uploadedPartIds": ["etag-0", "etag-1", "etag-2"],
            }
        })
    );
}

#[tokio::test]
async fn q_n7_etags_with_and_without_quotes_are_kept_in_order() {
    let server = fake(|r| {
        if r.method.as_str() == "PUT" && r.url.path() == "/dms-parts/0" {
            return Some(ResponseTemplate::new(200).insert_header("etag", "\"abc\""));
        }
        if r.method.as_str() == "PUT" && r.url.path() == "/dms-parts/1" {
            return Some(
                ResponseTemplate::new(200).insert_header("etag", "/ambry-video/signedId/x.bin"),
            );
        }
        None
    })
    .await;
    api_at(&server.uri())
        .upload_video(PERSON, &GeneratedSource::new(5_000_000, "video/mp4"))
        .await
        .expect("video");
    let seen = seen(&server).await;
    let ids = body_json(seen.last().expect("finalize"));
    assert_eq!(
        ids["finalizeUploadRequest"]["uploadedPartIds"],
        serde_json::json!(["abc", "/ambry-video/signedId/x.bin"])
    );
}

#[tokio::test]
async fn q_n7_a_part_without_an_etag_stops_before_finalize() {
    let server = fake(|r| (r.method.as_str() == "PUT").then(|| ResponseTemplate::new(200))).await;
    let error = api_at(&server.uri())
        .upload_video(PERSON, &GeneratedSource::new(5_000_000, "video/mp4"))
        .await
        .expect_err("no etag");
    assert_eq!(error.code, "etag_missing");
    assert!(error.nothing_created());
    let seen = seen(&server).await;
    assert_eq!(matching(&seen, "PUT", "/dms-parts/").len(), 1);
    assert!(
        seen.iter()
            .all(|r| r.url.query() != Some("action=finalizeUpload"))
    );
}

#[tokio::test]
async fn q_n7_instructions_that_do_not_cover_the_file_are_refused_before_any_part() {
    let cases = [
        ("n7_video_init_gap.json", 9_000_000u64),
        ("n7_video_init_short.json", 9_000_000),
        ("n7_video_init_extra_part.json", 4_194_304),
    ];
    for (name, size) in cases {
        let (server, result) = upload_with(name, size).await;
        let error = result.expect_err(name);
        assert_eq!(error.code, "upload_instructions_invalid", "{name}");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{name}");
        let seen = seen(&server).await;
        assert!(matching(&seen, "PUT", "/dms-parts/").is_empty(), "{name}");
        assert_eq!(seen.len(), 1, "{name}");
    }
}

#[tokio::test]
async fn q_n7_a_part_that_fails_is_repeated_then_stops_and_nothing_is_posted() {
    let server = fake(|r| {
        (r.method.as_str() == "PUT" && r.url.path() == "/dms-parts/1")
            .then(|| ResponseTemplate::new(500))
    })
    .await;
    let error = api_at(&server.uri())
        .upload_video(PERSON, &GeneratedSource::new(9_000_000, "video/mp4"))
        .await
        .expect_err("failed");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    let seen = seen(&server).await;
    // part 0 once, part 1 three times (the Upload phase retries), no finalize, no post
    assert_eq!(matching(&seen, "PUT", "/dms-parts/0").len(), 1);
    assert_eq!(matching(&seen, "PUT", "/dms-parts/1").len(), 3);
    assert!(
        seen.iter()
            .all(|r| r.url.query() != Some("action=finalizeUpload"))
    );
    assert!(matching(&seen, "POST", "/rest/posts").is_empty());
}

#[tokio::test]
async fn q_n7_an_expired_upload_url_is_a_refusal_of_the_url_not_of_the_member() {
    // The Videos page says 401 in one place and lists `400 EXPIRED_UPLOAD_URL` in its table.
    for answer in [
        error_answer(401, "{}".to_string()),
        error_answer(400, fixture("n11_400_expired_upload_url.json")),
    ] {
        let server = fake(move |r| {
            (r.method.as_str() == "PUT" && r.url.path() == "/dms-parts/0").then(|| answer.clone())
        })
        .await;
        let error = api_at(&server.uri())
            .upload_video(PERSON, &GeneratedSource::new(5_000_000, "video/mp4"))
            .await
            .expect_err("expired");
        assert_eq!(error.class, ErrorClass::RuleRefused);
        assert_eq!(error.code, "expired_upload_url");
        assert!(error.status.is_some());
        let seen = seen(&server).await;
        assert_eq!(matching(&seen, "PUT", "/dms-parts/").len(), 1);
    }
}

#[tokio::test]
async fn q_n7_the_upload_urls_never_reach_an_error() {
    let server = fake(|r| {
        if is_init(r, "/rest/videos") {
            return Some(json_answer(fixture_at(
                "n7_video_init_three_parts.json",
                &base_of(r),
            )));
        }
        if r.method.as_str() == "PUT" && r.url.path() == "/dms-parts/1" {
            let message = format!("refused {}/dms-parts/1?sau=SECRETSIG1", base_of(r));
            let body = serde_json::json!({ "message": message, "status": 403 });
            return Some(error_answer(403, body.to_string()));
        }
        None
    })
    .await;
    let error = api_at(&server.uri())
        .upload_video(PERSON, &GeneratedSource::new(9_000_000, "video/mp4"))
        .await
        .expect_err("refused");
    let text = format!("{error} {error:?}");
    assert!(!text.contains("SECRETSIG"), "{text}");
    assert_eq!(error.class, ErrorClass::RuleRefused);
}

#[tokio::test]
async fn q_n7_a_stream_that_ends_early_stops_after_the_parts_it_could_fill() {
    let server = happy().await;
    let source = ScriptedSource::new(9_000_000, vec![Step::Data(vec![7u8; 5_000_000])]);
    let error = api_at(&server.uri())
        .upload_video(PERSON, &source)
        .await
        .expect_err("short");
    assert_eq!(error.code, "media_length_mismatch");
    let seen = seen(&server).await;
    assert_eq!(matching(&seen, "PUT", "/dms-parts/").len(), 1);
    assert!(
        seen.iter()
            .all(|r| r.url.query() != Some("action=finalizeUpload"))
    );
}

#[tokio::test]
async fn q_n7_a_stream_that_is_longer_than_declared_never_sends_the_last_part() {
    let server = happy().await;
    let source = ScriptedSource::new(5_000_000, vec![Step::Data(vec![7u8; 5_000_001])]);
    let error = api_at(&server.uri())
        .upload_video(PERSON, &source)
        .await
        .expect_err("long");
    assert_eq!(error.code, "media_length_mismatch");
    let seen = seen(&server).await;
    assert_eq!(matching(&seen, "PUT", "/dms-parts/").len(), 1);
}

fn status_sequence(
    statuses: Vec<&'static str>,
) -> impl Fn(&wiremock::Request) -> Option<ResponseTemplate> {
    let calls = Arc::new(AtomicUsize::new(0));
    move |r| {
        if r.method.as_str() != "GET" || !r.url.path().starts_with("/rest/videos/") {
            return None;
        }
        let n = calls.fetch_add(1, Ordering::SeqCst);
        let name = statuses.get(n).or(statuses.last()).copied()?;
        Some(json_answer(fixture(name)))
    }
}

#[tokio::test]
async fn q_n7_available_after_two_processing_polls() {
    let server = fake(status_sequence(vec![
        "n7_video_status_processing.json",
        "n7_video_status_waiting.json",
        "n7_video_status_available.json",
    ]))
    .await;
    let ready = api_at(&server.uri())
        .wait_available("urn:li:video:VID1", &quick(12))
        .await
        .expect("available");
    assert_eq!(ready, VideoReady::Available);
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 3);
    for request in &seen {
        assert_eq!(request.url.path(), "/rest/videos/urn%3Ali%3Avideo%3AVID1");
    }
}

#[tokio::test]
async fn q_n7_processing_failed_is_a_refusal_with_nothing_posted() {
    let server = fake(status_sequence(vec!["n7_video_status_failed.json"])).await;
    let error = api_at(&server.uri())
        .wait_available("urn:li:video:VID1", &quick(12))
        .await
        .expect_err("failed");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "video_processing_failed");
    assert_eq!(error.status, Some(200));
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn q_n7_twelve_polls_then_video_processing_timeout() {
    let server = fake(status_sequence(vec!["n7_video_status_processing.json"])).await;
    let error = api_at(&server.uri())
        .wait_available("urn:li:video:VID1", &quick(12))
        .await
        .expect_err("timeout");
    // still processing is "ask again later", not a refusal
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(error.code, "video_processing_timeout");
    assert_eq!(error.status, Some(200));
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 12);
    assert!(matching(&seen, "POST", "/rest/posts").is_empty());
}

#[test]
fn the_default_wait_is_sixty_polls_five_seconds_apart() {
    let wait = VideoWait::default();
    assert_eq!(wait.max_polls, 60);
    assert_eq!(wait.interval, Duration::from_secs(5));
}

#[tokio::test]
async fn q_n7_a_403_on_the_status_poll_means_unchecked_not_failed() {
    let server = fake(|r| {
        r.url
            .path()
            .starts_with("/rest/videos/")
            .then(|| error_answer(403, fixture("n11_403_bare.json")))
    })
    .await;
    let ready = api_at(&server.uri())
        .wait_available("urn:li:video:VID1", &quick(12))
        .await
        .expect("unchecked");
    assert_eq!(ready, VideoReady::Unchecked);
}

#[tokio::test]
async fn q_n7_a_bad_video_urn_is_refused_without_a_request() {
    let server = happy().await;
    let error = api_at(&server.uri())
        .wait_available("urn:li:video:../x", &quick(2))
        .await
        .expect_err("bad urn");
    assert_eq!(error.code, "video_urn_invalid");
    assert!(seen(&server).await.is_empty());
}
