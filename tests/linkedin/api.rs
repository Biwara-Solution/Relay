//! N4: the version and Rest.li headers on every request the module makes.

use std::time::Duration;

use relay::error::ErrorClass;
use relay::linkedin::errors::{Api, ApiVersion, LinkedInEndpoints};
use relay::linkedin::publish::{PostContent, PostRequest};
use relay::linkedin::upload::VideoWait;
use relay::secret::Secret;

use crate::common::{ORG, PERSON, POST, TOKEN, VERSION, api_at, happy, seen};
use crate::support::fast_http;
use crate::support::source::{GeneratedSource, ScriptedSource};

#[tokio::test]
async fn q_n4_headers_on_every_request() {
    let server = happy().await;
    let api = api_at(&server.uri());

    api.identity().await.expect("identity");
    let orgs = api.administered_organizations().await.expect("orgs");
    api.organization_name(&orgs[0]).await.expect("name");
    api.upload_image(PERSON, &ScriptedSource::exact(b"12345", 5))
        .await
        .expect("image");
    let video = api
        .upload_video(PERSON, &GeneratedSource::new(5_000_000, "video/mp4"))
        .await
        .expect("video");
    let wait = VideoWait {
        interval: Duration::from_millis(1),
        max_polls: 3,
    };
    api.wait_available(&video, &wait).await.expect("wait");
    let request = PostRequest {
        author: PERSON.to_string(),
        commentary: "Hello".to_string(),
        content: PostContent::TextOnly,
    };
    api.create_post(&request).await.expect("post");
    api.read_post(POST).await.expect("read");
    api.fetch_post_metrics(ORG, POST).await.expect("metrics");

    let seen = seen(&server).await;
    let mut api_calls = 0;
    let mut part_calls = 0;
    for request in &seen {
        let path = request.url.path().to_string();
        let authorization = request
            .headers
            .get("authorization")
            .map(|v| v.to_str().expect("text").to_string());
        if path.starts_with("/dms-parts/") {
            // The Assets page: a video part must not carry the OAuth token.
            part_calls += 1;
            assert!(authorization.is_none(), "{path}");
            assert!(request.headers.get("linkedin-version").is_none(), "{path}");
            continue;
        }
        let expected = format!("Bearer {TOKEN}");
        assert_eq!(authorization.as_deref(), Some(expected.as_str()), "{path}");
        if path.starts_with("/dms-uploads/") {
            // The Assets page: the image upload call requires the token.
            continue;
        }
        api_calls += 1;
        let version = request.headers.get("linkedin-version").expect("version");
        assert_eq!(version.to_str().expect("text"), VERSION, "{path}");
        let restli = request
            .headers
            .get("x-restli-protocol-version")
            .expect("restli");
        assert_eq!(restli.to_str().expect("text"), "2.0.0", "{path}");
    }
    assert_eq!(api_calls, 10);
    assert_eq!(part_calls, 2);
}

#[tokio::test]
async fn q_n4_a_bad_version_is_rejected_when_the_client_is_built() {
    for bad in [
        "",
        "2026",
        "20269",
        "2026090",
        "2026-09",
        "abcdef",
        "２０２６０９",
    ] {
        let error = Api::new(
            fast_http(),
            LinkedInEndpoints::production(),
            bad,
            Secret::new(TOKEN.to_string()),
        )
        .expect_err(bad);
        assert_eq!(error.code, "invalid_api_version", "{bad}");
        assert_eq!(error.class, ErrorClass::RuleRefused);
        assert!(error.nothing_created());
    }
    assert!(ApiVersion::parse("202609").is_ok());
    assert_eq!(
        ApiVersion::parse("202610").expect("valid").as_str(),
        "202610"
    );
}

#[tokio::test]
async fn q_n4_no_request_is_sent_for_a_refused_client() {
    let server = happy().await;
    let built = Api::new(
        fast_http(),
        LinkedInEndpoints::at(&server.uri()),
        "latest",
        Secret::new(TOKEN.to_string()),
    );
    assert!(built.is_err());
    assert!(seen(&server).await.is_empty());
}

#[test]
fn the_debug_of_the_client_has_no_token() {
    let api = Api::new(
        fast_http(),
        LinkedInEndpoints::production(),
        VERSION,
        Secret::new(TOKEN.to_string()),
    )
    .expect("api");
    assert!(!format!("{api:?}").contains(TOKEN));
}
