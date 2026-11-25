//! Y10: reading a video back.

use std::sync::Arc;

use relay::clock::SystemClock;
use relay::error::ErrorClass;
use relay::youtube::{Privacy, VideoStatus, YouTube, YouTubeEndpoints, privacy_restricted};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::data::{assert_no_secrets, bearer, fixture, fixture_json, query_of, token};
use crate::support::fast_http;

fn render(status: &VideoStatus) -> String {
    let privacy = |p: &Option<Privacy>| p.map_or("-", Privacy::as_str).to_string();
    match status {
        VideoStatus::NotFound => "not_found".to_string(),
        VideoStatus::Processing { privacy: p } => format!("processing:{}", privacy(p)),
        VideoStatus::Published { privacy: p } => format!("published:{}", privacy(p)),
        VideoStatus::Failed { code } => format!("failed:{code}"),
        // The enum may grow: a new state needs a line here.
        other => panic!("a state this test does not render: {other:?}"),
    }
}

async fn client(status: u16, body: String) -> (MockServer, YouTube) {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/youtube/v3/videos"))
        .respond_with(ResponseTemplate::new(status).set_body_raw(body, "application/json"))
        .mount(&server)
        .await;
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&server.uri()),
        Arc::new(SystemClock),
    );
    (server, yt)
}

/// Recorded from the real API (2026-11-20): `videos.list` right after a private upload, while
/// YouTube is still processing it.
#[tokio::test]
async fn live_a_private_upload_still_processing_reads_as_processing_private() {
    let (_server, yt) = client(200, fixture("live_videos_list_processing.json")).await;
    let status = yt.video_status(&token(), "vid-1").await.expect("status");
    assert_eq!(render(&status), "processing:private");
}

#[tokio::test]
async fn q_y10_status_mapping() {
    let cases = fixture_json("y10_status_cases.json");
    let cases = cases.as_array().expect("cases");
    assert!(cases.len() >= 20);
    for case in cases {
        let (server, yt) = client(200, case["body"].to_string()).await;
        let status = yt.video_status(&token(), "vid-1").await.expect("status");
        assert_eq!(
            render(&status),
            case["expect"].as_str().expect("expectation"),
            "{}",
            case["name"]
        );
        let seen = server.received_requests().await.expect("recorded");
        assert_eq!(seen.len(), 1);
        let query = query_of(&format!("?{}", seen[0].url.query().unwrap_or("")));
        assert_eq!(
            query.get("part").map(String::as_str),
            Some("status,processingDetails,statistics")
        );
        assert_eq!(query.get("id").map(String::as_str), Some("vid-1"));
        assert_eq!(
            seen[0]
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            bearer()
        );
    }
}

#[test]
fn q_y10_a_video_more_private_than_asked_is_restricted() {
    use Privacy::{Private, Public, Unlisted};
    let table = [
        (Public, Some(Private), true),
        (Public, Some(Unlisted), true),
        (Unlisted, Some(Private), true),
        (Unlisted, Some(Public), false),
        (Private, Some(Public), false),
        (Private, Some(Private), false),
        (Public, Some(Public), false),
        (Public, None, false),
    ];
    for (requested, actual, restricted) in table {
        assert_eq!(
            privacy_restricted(requested, actual),
            restricted,
            "{requested:?} asked, {actual:?} found"
        );
    }
    assert!(Public.rank() < Unlisted.rank() && Unlisted.rank() < Private.rank());
}

#[tokio::test]
async fn q_y10_errors_are_classified_and_leak_nothing() {
    let (_server, yt) = client(401, fixture("error_auth_with_secrets.json")).await;
    let error = yt.video_status(&token(), "vid-1").await.unwrap_err();
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_no_secrets(&error.to_string());
    let (_server, yt) = client(403, fixture("error_quota.json")).await;
    let error = yt.video_status(&token(), "vid-1").await.unwrap_err();
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.code, "quota_exceeded");
}
