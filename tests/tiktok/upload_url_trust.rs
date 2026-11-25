//! The upload address TikTok names receives the video: it must be https on a TikTok host (or, in a
//! test, the configured origin), and anything else is refused before a byte is sent.

use relay::error::{ErrorClass, Phase};
use relay::http::is_trusted_upload_url;
use relay::secret::Secret;
use relay::tiktok::inbox::{InboxVideoRequest, init_video as init_inbox_video};
use relay::tiktok::publish::{InitRequest, SourceInfo, init_video};
use relay::tiktok::rules::{Privacy, TikTokOptions};
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK, upload_chunks};
use serde_json::Value;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer};

use crate::support::fast_http;
use crate::support::source::GeneratedSource;
use crate::{endpoints, init_answer, json_response, token};

const PRODUCTION_API: &str = "https://open.tiktokapis.com";

#[test]
fn only_tiktok_hosts_over_https_are_trusted_in_production() {
    for good in [
        "https://open-upload.tiktokapis.com/video/?upload_id=1&upload_token=x",
        "https://open.tiktokapis.com/upload/abc",
    ] {
        assert!(is_trusted_upload_url(good, PRODUCTION_API), "{good}");
    }
    for bad in [
        "http://open-upload.tiktokapis.com/video/",
        "https://open-upload.tiktokapis.com.evil.example/video/",
        "https://evil.example/open-upload.tiktokapis.com",
        "https://tiktokapis.com.evil.example/",
        "https://user:pass@open-upload.tiktokapis.com/video/",
        "https://open-upload.tiktokapis.com:8443/video/",
        "https://127.0.0.1/video/",
        "ftp://open-upload.tiktokapis.com/video/",
        "not a url",
        "",
    ] {
        assert!(!is_trusted_upload_url(bad, PRODUCTION_API), "{bad}");
    }
}

async fn serving(path: &str, upload_url: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(wiremock::matchers::path(path))
        .respond_with(json_response(200, init_answer(upload_url)))
        .mount(&server)
        .await;
    server
}

fn options() -> TikTokOptions {
    TikTokOptions {
        privacy: Privacy::SelfOnly,
        disable_comments: true,
        disable_duet: true,
        disable_stitch: true,
        branded_content: false,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    }
}

#[tokio::test]
async fn an_upload_address_on_a_foreign_host_is_refused_by_init_and_by_the_inbox_init() {
    let plan = ChunkPlan::new(8 * 1024 * 1024, DEFAULT_CHUNK).expect("plan");
    let options = options();
    for foreign in [
        "https://evil.example/up/abc?upload_id=SECRET-UP-1",
        "http://upload.tiktok-test.example/up/abc",
        "https://127.0.0.1:1/up/abc",
    ] {
        let server = serving("/v2/post/publish/video/init/", foreign).await;
        let error = init_video(
            &fast_http(),
            &endpoints(&server),
            &token(),
            &InitRequest {
                title: "x",
                options: &options,
                plan,
            },
        )
        .await
        .expect_err("a foreign address is refused");
        assert_eq!(error.code, "upload_url_untrusted", "{foreign}");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{foreign}");
        assert_eq!(error.phase, Phase::Upload, "{foreign}");
        assert!(error.nothing_created(), "{foreign}");
        assert!(
            !error.to_string().contains("SECRET-UP-1"),
            "the address is in no error"
        );

        let server = serving("/v2/post/publish/inbox/video/init/", foreign).await;
        let error = init_inbox_video(
            &fast_http(),
            &endpoints(&server),
            &token(),
            &InboxVideoRequest {
                source_info: SourceInfo::file_upload(&plan),
            },
        )
        .await
        .expect_err("a foreign address is refused");
        assert_eq!(error.code, "upload_url_untrusted", "inbox {foreign}");
    }
}

#[tokio::test]
async fn the_chunk_upload_refuses_an_address_that_is_not_https_or_loopback() {
    // upload_chunks is public: a caller can hand it any address, so it checks the scheme itself.
    let size = 6 * 1024 * 1024;
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    let source = GeneratedSource::new(size, "video/mp4");
    for bad in [
        "http://upload.example/up/abc",
        "ftp://upload.example/up/abc",
        "file:///etc/passwd",
        "https://user:pass@upload.example/up/abc",
        "not a url",
    ] {
        let error = upload_chunks(
            &fast_http(),
            &Secret::new(bad.to_string()),
            &source,
            &plan,
            "video/mp4",
        )
        .await
        .expect_err("the address is refused");
        assert_eq!(error.code, "upload_url_untrusted", "{bad}");
        assert!(error.nothing_created(), "{bad}");
    }
    let _ = Value::Null;
}
