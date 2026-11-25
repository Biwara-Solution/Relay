//! S8 and S9: the numbers of a post, and reading a post back.

use relay::bluesky::metrics::fetch_post_metrics;
use relay::bluesky::publish::post_url;
use relay::bluesky::read::{AtUri, RecordReading, get_record, parse_at_uri};
use relay::error::ErrorClass;
use relay::metrics::{MetricsReading, PostMetrics};
use wiremock::MockServer;

use crate::common::{DID, POST_URI, answer, count, header, mount, query_value, requests_to};
use crate::support::fast_http;

const GET_POSTS: &str = "app.bsky.feed.getPosts";
const GET_RECORD: &str = "com.atproto.repo.getRecord";

/// Recorded from the real service (2026-11-20): `getRecord` of a post that carries a `#tag`. It is
/// read as found with its cid, and the tag facet Relay builds for the same text has exactly the
/// UTF-8 byte offsets the service stored.
#[tokio::test]
async fn live_get_record_is_found_and_the_tag_facet_offsets_match() {
    let body = fixture!("live_get_record_with_tag.json");
    let value: serde_json::Value = serde_json::from_str(body).expect("json");
    let uri = value["uri"].as_str().expect("uri").to_string();
    let server = MockServer::start().await;
    mount(&server, "GET", GET_RECORD, answer(200, body)).await;
    let found = get_record(&fast_http(), &server.uri(), &uri)
        .await
        .expect("read");
    assert_eq!(
        found,
        RecordReading::Found {
            uri: uri.clone(),
            cid: value["cid"].as_str().map(str::to_string),
        }
    );
    let text = value["value"]["text"].as_str().expect("text");
    let stored = &value["value"]["facets"][0]["index"];
    let built = relay::bluesky::facets::tag_facets(text);
    assert_eq!(built.len(), 1);
    assert_eq!(
        built[0].index.byte_start as u64,
        stored["byteStart"].as_u64().unwrap()
    );
    assert_eq!(
        built[0].index.byte_end as u64,
        stored["byteEnd"].as_u64().unwrap()
    );
}

#[tokio::test]
async fn q_s8_metrics_missing_fields_are_none() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_POSTS,
        answer(200, fixture!("s8_get_posts_partial.json")),
    )
    .await;
    let reading = fetch_post_metrics(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect("read");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: None,
            likes: Some(12),
            // a reported zero is a zero
            comments: Some(0),
            shares: None,
            saves: None,
            reach: None,
        })
    );
    let seen = requests_to(&server, GET_POSTS).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(query_value(&seen[0], "uris").as_deref(), Some(POST_URI));
    assert!(
        header(&seen[0], "authorization").is_none(),
        "the public AppView needs no sign-in"
    );
}

#[tokio::test]
async fn q_s8_every_reported_count_is_mapped() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_POSTS,
        answer(200, fixture!("s8_get_posts_full.json")),
    )
    .await;
    let reading = fetch_post_metrics(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect("read");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: None,
            likes: Some(12),
            comments: Some(3),
            shares: Some(5),
            saves: Some(7),
            reach: None,
        })
    );
}

#[tokio::test]
async fn q_s8_a_post_the_appview_does_not_return_is_pending() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_POSTS,
        answer(200, fixture!("s8_get_posts_empty.json")),
    )
    .await;
    let reading = fetch_post_metrics(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect("read");
    assert_eq!(reading, MetricsReading::Pending);
}

#[tokio::test]
async fn q_s8_a_rate_limit_and_a_broken_answer_are_errors() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_POSTS,
        answer(429, fixture!("s3_rate_limit.json")),
    )
    .await;
    let error = fetch_post_metrics(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect_err("429");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, None);

    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_POSTS,
        answer(200, r#"{"unexpected":true}"#),
    )
    .await;
    let error = fetch_post_metrics(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "metrics_malformed");
}

#[tokio::test]
async fn q_s9_read_found_and_record_not_found() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        GET_RECORD,
        answer(200, fixture!("s9_get_record.json")),
    )
    .await;
    let found = get_record(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect("read");
    assert_eq!(
        found,
        RecordReading::Found {
            uri: POST_URI.to_string(),
            cid: Some("bafyreicidcidcidcid".to_string()),
        }
    );
    let seen = requests_to(&server, GET_RECORD).await;
    assert_eq!(query_value(&seen[0], "repo").as_deref(), Some(DID));
    assert_eq!(
        query_value(&seen[0], "collection").as_deref(),
        Some("app.bsky.feed.post")
    );
    assert_eq!(query_value(&seen[0], "rkey").as_deref(), Some("3kpost1"));
    assert!(header(&seen[0], "authorization").is_none());

    for status in [400u16, 404] {
        let server = MockServer::start().await;
        mount(
            &server,
            "GET",
            GET_RECORD,
            answer(status, fixture!("s9_record_not_found.json")),
        )
        .await;
        let missing = get_record(&fast_http(), &server.uri(), POST_URI)
            .await
            .expect("a missing record is an answer, not an error");
        assert_eq!(missing, RecordReading::NotFound, "{status}");
        assert_eq!(count(&server, GET_RECORD).await, 1);
    }
}

#[tokio::test]
async fn q_s9_a_read_that_cannot_be_made_is_an_error_and_a_bad_id_sends_nothing() {
    let server = MockServer::start().await;
    mount(&server, "GET", GET_RECORD, answer(500, "{}")).await;
    let error = get_record(&fast_http(), &server.uri(), POST_URI)
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::Retryable);

    let server = MockServer::start().await;
    let error = get_record(&fast_http(), &server.uri(), "upload:target-1")
        .await
        .expect_err("not an AT-URI");
    assert_eq!(error.code, "bad_record_id");
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

#[test]
fn q_s9_at_uris_and_post_urls() {
    assert_eq!(
        parse_at_uri(POST_URI),
        Some(AtUri {
            repo: DID.to_string(),
            collection: "app.bsky.feed.post".to_string(),
            rkey: "3kpost1".to_string(),
        })
    );
    for bad in [
        "",
        "https://bsky.app/profile/x",
        "at://",
        "at://did:plc:a",
        "at://did:plc:a/app.bsky.feed.post",
        "at://did:plc:a/app.bsky.feed.post/",
        "at://did:plc:a/app.bsky.feed.post/k/extra",
    ] {
        assert_eq!(parse_at_uri(bad), None, "{bad}");
    }
    assert_eq!(
        post_url("alice.bsky.social", POST_URI).as_deref(),
        Some("https://bsky.app/profile/alice.bsky.social/post/3kpost1")
    );
    assert_eq!(
        post_url("@alice.bsky.social", POST_URI).as_deref(),
        Some("https://bsky.app/profile/alice.bsky.social/post/3kpost1")
    );
    assert_eq!(post_url("", POST_URI), None);
}
