//! S5: images. At most 4, each at most 1 000 000 bytes, raw upload with a known length, alt text
//! by position, and an oversize image that only the platform refuses at `createRecord`.

use relay::bluesky::blob::{BlobRef, upload_blob};
use relay::bluesky::publish::{Embed, ImageEmbed, PostRecord, create_post};
use relay::bluesky::rules::check_post;
use relay::error::{ErrorClass, Phase};
use relay::rules::MediaFacts;
use serde_json::json;
use wiremock::MockServer;

use crate::common::{answer, body_json, count, credential, header, mount, requests_to};
use crate::support::fast_http;
use crate::support::source::{GeneratedSource, matches_pattern};

const UPLOAD: &str = "com.atproto.repo.uploadBlob";
const CREATE_RECORD: &str = "com.atproto.repo.createRecord";

fn image(mime: &str, size: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: size,
        width: Some(800),
        height: Some(600),
        duration_ms: None,
    }
}

fn video(size: u64, width: Option<u32>, height: Option<u32>, ms: Option<u64>) -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: size,
        width,
        height,
        duration_ms: ms,
    }
}

fn many(file: MediaFacts, count: usize) -> Vec<MediaFacts> {
    vec![file; count]
}

fn blob() -> BlobRef {
    let wire: serde_json::Value =
        serde_json::from_str(fixture!("s5_upload_blob.json")).expect("json");
    serde_json::from_value(wire["blob"].clone()).expect("a blob")
}

#[test]
fn q_s5_images_rules() {
    let png = |size| image("image/png", size);
    // four pass, the fifth is refused
    assert!(check_post("x", &many(png(10), 4)).is_ok());
    let violation = check_post("x", &many(png(10), 5)).expect_err("five images");
    assert_eq!(violation.name, "maxImages");
    assert_eq!(violation.param("limit"), Some("4"));
    // 1 000 000 bytes pass as they are (the official number, not LEGACY's 2 000 000). A PNG or a
    // JPEG over it is converted at publish time (owner decision 1), so the static check accepts
    // it up to 40 MiB; a WebP is never re-encoded, so it is refused.
    assert!(check_post("x", &[png(1_000_000)]).is_ok());
    assert!(check_post("x", &[png(1_000_001)]).is_ok());
    assert!(check_post("x", &[image("image/jpeg", 1_500_000)]).is_ok());
    assert!(check_post("x", &[png(40 * 1024 * 1024)]).is_ok());
    let violation = check_post("x", &[png(40 * 1024 * 1024 + 1)]).expect_err("too big");
    assert_eq!(violation.name, "imageTooBig");
    assert_eq!(violation.param("limit"), Some("1000000"));
    let violation = check_post("x", &[image("image/webp", 1_000_001)]).expect_err("webp");
    assert_eq!(violation.name, "imageTooBig");
    // types
    for mime in ["image/jpeg", "image/png", "image/webp"] {
        assert!(check_post("x", &[image(mime, 10)]).is_ok(), "{mime}");
    }
    let violation = check_post("x", &[image("image/gif", 10)]).expect_err("gif");
    assert_eq!(violation.name, "fileType");
    assert_eq!(
        check_post("x", &[image("application/pdf", 10)])
            .expect_err("pdf")
            .name,
        "fileType"
    );
    // an image and a video do not mix; two videos do not either
    let mixed = [png(10), video(100, Some(1), Some(1), Some(1000))];
    assert_eq!(
        check_post("x", &mixed).expect_err("mixed").name,
        "imagesOrVideo"
    );
    let two = [
        video(100, Some(1), Some(1), None),
        video(100, Some(1), Some(1), None),
    ];
    assert_eq!(check_post("x", &two).expect_err("two").name, "oneVideo");
    // a post may be media only
    assert!(check_post("", &[png(10)]).is_ok());
}

#[tokio::test]
async fn q_s5_images_upload_is_a_raw_body_with_its_length() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        UPLOAD,
        answer(200, fixture!("s5_upload_blob.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let source = GeneratedSource::new(1234, "image/png");
    let uploaded = upload_blob(&fast_http(), &session, &source, "image/png")
        .await
        .expect("uploaded");
    assert_eq!(uploaded, blob());
    assert_eq!(uploaded.reference.link, "bafkreiabcdefghijklmnop");
    assert_eq!(uploaded.mime_type, "image/png");
    assert_eq!(uploaded.size, 1234);

    let seen = requests_to(&server, UPLOAD).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method.as_str(), "POST");
    assert_eq!(
        header(&seen[0], "content-type").as_deref(),
        Some("image/png")
    );
    assert_eq!(header(&seen[0], "content-length").as_deref(), Some("1234"));
    assert!(header(&seen[0], "transfer-encoding").is_none());
    assert_eq!(
        header(&seen[0], "authorization"),
        Some(format!("Bearer {}", session.access_jwt.expose()))
    );
    assert_eq!(seen[0].body.len(), 1234);
    assert!(
        matches_pattern(&seen[0].body, 0),
        "the body is the file, byte for byte"
    );
}

#[tokio::test]
async fn q_s5_the_size_limit_is_exact() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        UPLOAD,
        answer(200, fixture!("s5_upload_blob.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);

    let exact = GeneratedSource::new(1_000_000, "image/jpeg");
    upload_blob(&fast_http(), &session, &exact, "image/jpeg")
        .await
        .expect("1 000 000 bytes pass");
    assert_eq!(count(&server, UPLOAD).await, 1);

    let over = GeneratedSource::new(1_000_001, "image/jpeg");
    let error = upload_blob(&fast_http(), &session, &over, "image/jpeg")
        .await
        .expect_err("1 000 001 bytes are refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "image_too_big");
    assert_eq!(error.status, None, "refused here, not by the platform");
    assert_eq!(error.phase, Phase::Upload);
    assert_eq!(
        count(&server, UPLOAD).await,
        1,
        "nothing was sent for the refused one"
    );
}

#[tokio::test]
async fn q_s5_a_failed_upload_is_not_a_post() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        UPLOAD,
        answer(500, r#"{"error":"InternalServerError"}"#),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let source = GeneratedSource::new(100, "image/png");
    let error = upload_blob(&fast_http(), &session, &source, "image/png")
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(count(&server, CREATE_RECORD).await, 0);
}

#[tokio::test]
async fn q_s5_alt_by_position_and_empty_for_an_untouched_image() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE_RECORD,
        answer(200, fixture!("s5_create_record.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let record = PostRecord::new("two pictures").with_embed(Embed::Images(vec![
        ImageEmbed {
            blob: blob(),
            alt: "a red door".to_string(),
        },
        ImageEmbed {
            blob: blob(),
            alt: String::new(),
        },
    ]));
    create_post(&fast_http(), &session, &record)
        .await
        .expect("created");
    let seen = requests_to(&server, CREATE_RECORD).await;
    let embed = &body_json(&seen[0])["record"]["embed"];
    assert_eq!(embed["$type"], "app.bsky.embed.images");
    let images = embed["images"].as_array().expect("images");
    assert_eq!(images.len(), 2);
    assert_eq!(images[0]["alt"], "a red door");
    assert_eq!(images[1]["alt"], "");
    assert_eq!(
        images[0]["image"],
        json!({
            "$type": "blob",
            "ref": { "$link": "bafkreiabcdefghijklmnop" },
            "mimeType": "image/png",
            "size": 1234
        })
    );
}

#[tokio::test]
async fn q_s5_an_oversize_image_is_refused_by_the_platform_at_create_record() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE_RECORD,
        answer(400, fixture!("s5_oversize_image.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let mut big = blob();
    big.size = 1_000_001;
    let record = PostRecord::new("big").with_embed(Embed::Images(vec![ImageEmbed {
        blob: big,
        alt: String::new(),
    }]));
    let error = create_post(&fast_http(), &session, &record)
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(400));
    assert_eq!(error.code, "invalid_request");
    assert!(error.nothing_created());
    assert_eq!(count(&server, CREATE_RECORD).await, 1);
}
