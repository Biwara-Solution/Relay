//! Answers the real Threads service gave on 2026-11-20 (a throwaway tester account; ids and names
//! replaced). The fixtures are in `tests/fixtures/threads/live_*.json`.

use relay::metrics::{MetricsReading, PostMetrics};
use relay::threads::{ContainerId, ContainerStatus};
use wiremock::MockServer;

use crate::{USER, client, fixture, json, mount, token};

#[tokio::test]
async fn the_profile_of_a_real_answer_is_read() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/me",
        json(200, fixture("live_me.json")),
    )
    .await;
    let found = client(&server).discover(&token()).await.expect("profile");
    assert_eq!(found.id, USER);
    assert_eq!(found.username, "relay_test");
    assert_eq!(found.name, "Relay Test");
}

#[tokio::test]
async fn a_container_after_its_publish_reads_as_published() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/17900000000000002",
        json(200, fixture("live_container_published.json")),
    )
    .await;
    let status = client(&server)
        .container_status(&token(), &ContainerId("17900000000000002".to_string()))
        .await
        .expect("status");
    assert_eq!(status, ContainerStatus::Published);
}

#[tokio::test]
async fn a_text_post_with_a_topic_tag_is_read_back() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/17900000000000001",
        json(200, fixture("live_post.json")),
    )
    .await;
    let post = client(&server)
        .get_post(&token(), "17900000000000001")
        .await
        .expect("post");
    assert_eq!(post.id, "17900000000000001");
    assert_eq!(post.text, "Relay live test, deleted right after.");
    assert_eq!(post.media_type, "TEXT_POST");
    assert_eq!(post.timestamp.as_deref(), Some("2026-11-20T11:54:42+0000"));
    assert!(post.permalink.is_some());
}

#[tokio::test]
async fn a_new_posts_numbers_are_zero_not_missing_and_shares_are_reposts_plus_quotes() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "/v1.0/17900000000000001/insights",
        json(200, fixture("live_insights.json")),
    )
    .await;
    let reading = client(&server)
        .fetch_post_metrics(&token(), "17900000000000001")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(0),
            likes: Some(0),
            comments: Some(0),
            shares: Some(0),
            saves: None,
            reach: None,
        })
    );
}
