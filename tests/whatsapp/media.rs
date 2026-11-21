//! Media: upload, locate, download and delete; the phone number info.

use relay::error::ErrorClass;
use relay::whatsapp::{MediaInfo, check_upload, media_limit};
use serde_json::json;
use wiremock::MockServer;

use crate::{SENDER, TOKEN, client, json, mount, requests, token};

#[test]
fn the_documented_size_limits_by_type() {
    assert_eq!(media_limit("image/jpeg"), Some(5 * 1024 * 1024));
    assert_eq!(
        media_limit("audio/ogg; codecs=opus"),
        Some(16 * 1024 * 1024)
    );
    assert_eq!(media_limit("video/mp4"), Some(16 * 1024 * 1024));
    assert_eq!(media_limit("application/pdf"), Some(100 * 1024 * 1024));
    assert_eq!(media_limit("image/gif"), None);
    let code = |mime: &str, size: u64| check_upload(mime, size).unwrap_err().code;
    assert_eq!(code("image/gif", 10), "media_type_unsupported");
    assert_eq!(code("image/png", 0), "media_empty");
    assert_eq!(code("image/png", 5 * 1024 * 1024 + 1), "media_too_big");
    assert!(check_upload("image/png", 5 * 1024 * 1024).is_ok());
}

#[tokio::test]
async fn a_file_is_uploaded_as_multipart_and_answers_its_id() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{SENDER}/media"),
        json(200, json!({"id": "1479537139650973"})),
    )
    .await;
    let id = client(&server)
        .upload_media(&token(), SENDER, "a.jpg", "image/jpeg", b"JPEGDATA")
        .await
        .expect("uploaded");
    assert_eq!(id, "1479537139650973");
    let request = &requests(&server).await[0];
    let content_type = request
        .headers
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(content_type.starts_with("multipart/form-data; boundary="));
    assert_eq!(
        request
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("Bearer {TOKEN}")
    );
    let body = String::from_utf8_lossy(&request.body).into_owned();
    assert!(body.contains("name=\"messaging_product\"\r\n\r\nwhatsapp"));
    assert!(body.contains("name=\"type\"\r\n\r\nimage/jpeg"));
    assert!(body.contains(
        "name=\"file\"; filename=\"a.jpg\"\r\nContent-Type: image/jpeg\r\n\r\nJPEGDATA\r\n"
    ));
}

#[tokio::test]
async fn a_refused_file_or_a_bad_id_sends_no_request() {
    let server = MockServer::start().await;
    let whatsapp = client(&server);
    let error = whatsapp
        .upload_media(&token(), SENDER, "a.gif", "image/gif", b"x")
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(
        whatsapp
            .upload_media(&token(), "../x", "a.jpg", "image/jpeg", b"x")
            .await
            .expect_err("refused")
            .code,
        "phone_number_id_invalid"
    );
    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn a_media_is_located_with_its_url_hash_and_size() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v27.0/1479537139650973",
        json(
            200,
            json!({"messaging_product":"whatsapp","url":"https://lookaside.fbsbx.com/x?y=1",
                   "mime_type":"image/jpeg","sha256":"abc","file_size":"303","id":"1479537139650973"}),
        ),
    )
    .await;
    let info = client(&server)
        .media_info(&token(), "1479537139650973", Some(SENDER))
        .await
        .expect("info");
    assert_eq!(info.mime_type, "image/jpeg");
    assert_eq!(info.sha256, "abc");
    assert_eq!(info.file_size, Some(303));
    let q = requests(&server).await[0]
        .url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(q["phone_number_id"], SENDER);
}

#[tokio::test]
async fn a_download_sends_the_token_only_to_a_meta_host_and_returns_the_bytes() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/file/1",
        wiremock::ResponseTemplate::new(200).set_body_bytes(b"BYTES".to_vec()),
    )
    .await;
    let whatsapp = client(&server);
    let info = |url: String, size: Option<u64>| MediaInfo {
        id: "1".to_string(),
        url,
        mime_type: "image/jpeg".to_string(),
        sha256: String::new(),
        file_size: size,
    };
    let bytes = whatsapp
        .download_media(&token(), &info(format!("{}/file/1", server.uri()), Some(5)))
        .await
        .expect("bytes");
    assert_eq!(bytes, b"BYTES");
    assert_eq!(
        requests(&server).await[0]
            .headers
            .get("authorization")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("Bearer {TOKEN}")
    );
    // A URL on another host never gets the token, and a big file is left to the caller.
    let error = whatsapp
        .download_media(
            &token(),
            &info("https://evil.example.com/x".to_string(), None),
        )
        .await
        .expect_err("untrusted");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    let error = whatsapp
        .download_media(
            &token(),
            &info(format!("{}/file/1", server.uri()), Some(5 * 1024 * 1024)),
        )
        .await
        .expect_err("too large");
    assert_eq!(error.code, "media_too_large_for_inline_download");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_media_is_deleted() {
    let server = MockServer::start().await;
    mount(
        &server,
        "DELETE",
        "/v27.0/77",
        json(200, json!({"success": true})),
    )
    .await;
    client(&server)
        .delete_media(&token(), "77")
        .await
        .expect("deleted");
}

#[tokio::test]
async fn the_number_info_is_read() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        &format!("/v27.0/{SENDER}"),
        json(
            200,
            json!({"id":SENDER,"display_phone_number":"15555555555","verified_name":"Support",
                   "quality_rating":"RED","code_verification_status":"VERIFIED","name_status":"APPROVED"}),
        ),
    )
    .await;
    let info = client(&server)
        .phone_number(&token(), SENDER)
        .await
        .expect("number");
    assert_eq!(info.verified_name, "Support");
    assert!(info.quality_is_red());
    assert_eq!(info.name_status, "APPROVED");
}

fn production_client() -> relay::whatsapp::WhatsApp {
    relay::whatsapp::WhatsApp::new(
        crate::support::fast_http(),
        relay::whatsapp::WhatsAppEndpoints::production(),
        std::sync::Arc::new(relay::clock::SystemClock),
    )
}

#[tokio::test]
async fn a_url_that_only_looks_like_a_meta_host_never_gets_the_token() {
    let whatsapp = production_client();
    for url in [
        "https://graph.facebook.com.evil.example/x",
        "https://graph.facebook.com@evil.example/x",
        "https://evil.example\\@whatsapp.net/x",
        "https://evilfacebook.com/x",
        "http://lookaside.fbsbx.com/x",
    ] {
        let info = MediaInfo {
            id: "1".to_string(),
            url: url.to_string(),
            mime_type: "image/jpeg".to_string(),
            sha256: String::new(),
            file_size: None,
        };
        let error = whatsapp
            .download_media(&token(), &info)
            .await
            .expect_err("refused");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{url}");
        assert!(!error.connect_failed, "{url}");
    }
}

#[tokio::test]
async fn a_redirect_is_not_a_download_and_the_hash_is_checked() {
    use sha2::Digest;
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/file/r",
        wiremock::ResponseTemplate::new(302),
    )
    .await;
    mount(
        &server,
        "GET",
        "/file/ok",
        wiremock::ResponseTemplate::new(200).set_body_bytes(b"BYTES".to_vec()),
    )
    .await;
    let whatsapp = client(&server);
    let info = |path: &str, sha: String| MediaInfo {
        id: "1".to_string(),
        url: format!("{}{path}", server.uri()),
        mime_type: "image/jpeg".to_string(),
        sha256: sha,
        file_size: None,
    };
    let error = whatsapp
        .download_media(&token(), &info("/file/r", String::new()))
        .await
        .expect_err("redirect");
    assert_eq!(error.code, "http_302");
    let good = hex::encode(sha2::Sha256::digest(b"BYTES"));
    assert_eq!(
        whatsapp
            .download_media(&token(), &info("/file/ok", good.to_uppercase()))
            .await
            .expect("bytes"),
        b"BYTES"
    );
    let error = whatsapp
        .download_media(&token(), &info("/file/ok", "00".repeat(32)))
        .await
        .expect_err("mismatch");
    assert_eq!(error.code, "media_hash_mismatch");
}

#[tokio::test]
async fn the_multipart_boundary_differs_between_uploads() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        &format!("/v27.0/{SENDER}/media"),
        json(200, json!({"id": "1"})),
    )
    .await;
    let whatsapp = client(&server);
    for _ in 0..2 {
        whatsapp
            .upload_media(&token(), SENDER, "a.jpg", "image/jpeg", b"SAME")
            .await
            .expect("uploaded");
    }
    let sent = requests(&server).await;
    let boundary = |i: usize| {
        sent[i]
            .headers
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    };
    assert_ne!(boundary(0), boundary(1));
}
