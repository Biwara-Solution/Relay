//! Media: the chunked upload and its limits.

use relay::error::ErrorClass;
use relay::x::{MediaCategory, check_media};
use serde_json::json;
use wiremock::MockServer;

use crate::{TOKEN, client, json, mount, query, quick_wait, requests, seen, token};

#[test]
fn the_limits_by_category() {
    let code =
        |c: MediaCategory, mime: &str, size: u64| check_media(c, mime, size).unwrap_err().code;
    assert!(check_media(MediaCategory::Image, "image/png", 5 * 1024 * 1024).is_ok());
    assert_eq!(
        code(MediaCategory::Image, "image/png", 5 * 1024 * 1024 + 1),
        "media_too_big"
    );
    assert_eq!(
        code(MediaCategory::Image, "video/mp4", 10),
        "media_type_unsupported"
    );
    assert_eq!(
        code(MediaCategory::Gif, "image/png", 10),
        "media_type_unsupported"
    );
    assert_eq!(
        code(MediaCategory::Gif, "image/gif", 15 * 1024 * 1024 + 1),
        "media_too_big"
    );
    assert_eq!(code(MediaCategory::Video, "video/mp4", 0), "media_empty");
    assert!(check_media(MediaCategory::Video, "video/mp4", 100 * 1024 * 1024).is_ok());
}

#[tokio::test]
async fn an_image_is_initialized_appended_and_finalized() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/media/upload/initialize",
        json(
            200,
            json!({"data":{"id":"mid1","media_key":"3_1","expires_after_secs":86400}}),
        ),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/mid1/append",
        json(200, json!({"data":{"expires_at":1}})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/mid1/finalize",
        json(200, json!({"data":{"id":"mid1"}})),
    )
    .await;
    let id = client(&server)
        .upload_media(
            &token(),
            MediaCategory::Image,
            "image/jpeg",
            b"JPEGDATA",
            &quick_wait(),
        )
        .await
        .expect("uploaded");
    assert_eq!(id.0, "mid1");
    assert_eq!(
        seen(&server).await,
        [
            "POST /2/media/upload/initialize",
            "POST /2/media/upload/mid1/append",
            "POST /2/media/upload/mid1/finalize"
        ]
    );
    let sent = requests(&server).await;
    let init: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
    assert_eq!(
        init,
        json!({"media_type":"image/jpeg","total_bytes":8,"media_category":"tweet_image"})
    );
    assert_eq!(
        sent[1]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("Bearer {TOKEN}")
    );
    let body = String::from_utf8_lossy(&sent[1].body).into_owned();
    assert!(body.contains("name=\"segment_index\"\r\n\r\n0"));
    assert!(body.contains("name=\"media\"; filename=\"chunk\""));
    assert!(body.contains("JPEGDATA"));
}

#[tokio::test]
async fn a_video_is_polled_until_processing_succeeds() {
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, ResponseTemplate};
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/media/upload/initialize",
        json(200, json!({"data":{"id":"v1"}})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v1/append",
        ResponseTemplate::new(204),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v1/finalize",
        json(
            200,
            json!({"data":{"id":"v1","processing_info":{"state":"pending","check_after_secs":1}}}),
        ),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/2/media/upload"))
        .and(query_param("command", "STATUS"))
        .and(query_param("media_id", "v1"))
        .respond_with(json(
            200,
            json!({"data":{"processing_info":{"state":"succeeded"}}}),
        ))
        .mount(&server)
        .await;
    let id = client(&server)
        .upload_media(
            &token(),
            MediaCategory::Video,
            "video/mp4",
            b"MP4",
            &quick_wait(),
        )
        .await
        .expect("uploaded");
    assert_eq!(id.0, "v1");
    let sent = requests(&server).await;
    assert_eq!(sent.last().unwrap().method.as_str(), "GET");
    assert_eq!(query(sent.last().unwrap())["media_id"], "v1");
}

#[tokio::test]
async fn processing_that_fails_is_a_refusal_and_one_that_never_ends_is_retryable() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/media/upload/initialize",
        json(200, json!({"data":{"id":"v2"}})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v2/append",
        json(200, json!({})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v2/finalize",
        json(200, json!({"data":{"processing_info":{"state":"failed","error":{"message":"InvalidMedia"}}}})),
    )
    .await;
    let error = client(&server)
        .upload_media(
            &token(),
            MediaCategory::Video,
            "video/mp4",
            b"MP4",
            &quick_wait(),
        )
        .await
        .expect_err("failed");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "media_processing_failed");

    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/media/upload/initialize",
        json(200, json!({"data":{"id":"v3"}})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v3/append",
        json(200, json!({})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v3/finalize",
        json(
            200,
            json!({"data":{"processing_info":{"state":"in_progress"}}}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/2/media/upload",
        json(
            200,
            json!({"data":{"processing_info":{"state":"in_progress"}}}),
        ),
    )
    .await;
    let error = client(&server)
        .upload_media(
            &token(),
            MediaCategory::Video,
            "video/mp4",
            b"MP4",
            &quick_wait(),
        )
        .await
        .expect_err("not ready");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert_eq!(error.code, "media_not_ready");
}

#[tokio::test]
async fn a_refused_file_or_a_hostile_media_id_sends_nothing_further() {
    let server = MockServer::start().await;
    let error = client(&server)
        .upload_media(
            &token(),
            MediaCategory::Image,
            "image/svg+xml",
            b"x",
            &quick_wait(),
        )
        .await
        .expect_err("refused");
    assert_eq!(error.code, "media_type_unsupported");
    assert!(requests(&server).await.is_empty());
    mount(
        &server,
        "POST",
        "/2/media/upload/initialize",
        json(200, json!({"data":{"id":"../../2/tweets"}})),
    )
    .await;
    let error = client(&server)
        .upload_media(
            &token(),
            MediaCategory::Image,
            "image/png",
            b"x",
            &quick_wait(),
        )
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "media_id_missing");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn the_server_hint_is_honoured_but_never_beyond_the_callers_interval() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "/2/media/upload/initialize",
        json(200, json!({"data":{"id":"v4"}})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v4/append",
        json(200, json!({})),
    )
    .await;
    mount(
        &server,
        "POST",
        "/2/media/upload/v4/finalize",
        json(
            200,
            json!({"data":{"processing_info":{"state":"pending","check_after_secs":3600}}}),
        ),
    )
    .await;
    mount(
        &server,
        "GET",
        "/2/media/upload",
        json(
            200,
            json!({"data":{"processing_info":{"state":"succeeded"}}}),
        ),
    )
    .await;
    let started = std::time::Instant::now();
    client(&server)
        .upload_media(
            &token(),
            MediaCategory::Video,
            "video/mp4",
            b"MP4",
            &quick_wait(),
        )
        .await
        .expect("uploaded");
    // check_after_secs of an hour is capped by the 1 ms interval of the test wait.
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}
