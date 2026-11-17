//! N12: the numbers of a post.

use relay::error::ErrorClass;
use relay::linkedin::metrics::fetch_post_metrics;
use relay::metrics::{MetricsReading, PostMetrics};
use wiremock::ResponseTemplate;

use crate::common::{
    ORG, PERSON, POST, api_at, error_answer, fake, fixture, happy, json_answer, seen,
};

fn is_stats(request: &wiremock::Request) -> bool {
    request.url.path() == "/rest/organizationalEntityShareStatistics"
}

#[tokio::test]
async fn q_n12_metrics() {
    let server = happy().await;
    let reading = api_at(&server.uri())
        .fetch_post_metrics(ORG, POST)
        .await
        .expect("metrics");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(5287),
            likes: Some(14),
            comments: Some(24),
            shares: Some(5),
            saves: None,
            reach: Some(4100),
        })
    );
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].url.query(),
        Some(
            "q=organizationalEntity&organizationalEntity=urn%3Ali%3Aorganization%3A2414183\
             &shares=List(urn%3Ali%3Ashare%3A7000000000000000001)"
        )
    );
}

#[tokio::test]
async fn q_n12_a_number_that_is_not_in_the_answer_is_none_and_a_reported_zero_is_zero() {
    let server =
        fake(|r| is_stats(r).then(|| json_answer(fixture("n12_stats_without_unique.json")))).await;
    let reading = api_at(&server.uri())
        .fetch_post_metrics(ORG, POST)
        .await
        .expect("metrics");
    assert_eq!(
        reading,
        MetricsReading::Metrics(PostMetrics {
            views: Some(5),
            likes: Some(0),
            comments: Some(0),
            shares: Some(0),
            saves: None,
            reach: None,
        })
    );
}

#[tokio::test]
async fn q_n12_the_misspelled_unique_impressions_key_is_read_and_ugc_posts_use_the_indexed_form() {
    let server =
        fake(|r| is_stats(r).then(|| json_answer(fixture("n12_stats_misspelled_unique.json"))))
            .await;
    let reading = api_at(&server.uri())
        .fetch_post_metrics(ORG, "urn:li:ugcPost:7000000000000000002")
        .await
        .expect("metrics");
    let MetricsReading::Metrics(metrics) = reading else {
        panic!("numbers");
    };
    assert_eq!(metrics.views, Some(331));
    assert_eq!(metrics.reach, Some(203));
    assert_eq!(metrics.likes, None);
    assert!(
        seen(&server).await[0]
            .url
            .query()
            .expect("query")
            .ends_with("&ugcPosts[0]=urn%3Ali%3AugcPost%3A7000000000000000002")
    );
}

#[tokio::test]
async fn q_n12_absent_element_is_all_none_and_pending() {
    let server = fake(|r| is_stats(r).then(|| json_answer(fixture("n12_stats_empty.json")))).await;
    let reading = api_at(&server.uri())
        .fetch_post_metrics(ORG, POST)
        .await
        .expect("reading");
    assert_eq!(reading, MetricsReading::Pending);

    // an answer about other shares only is the same fact for this one
    let other = fake(|r| {
        is_stats(r).then(|| {
            json_answer(fixture("n12_stats_share.json").replace("7000000000000000001", "7"))
        })
    })
    .await;
    let reading = api_at(&other.uri())
        .fetch_post_metrics(ORG, POST)
        .await
        .expect("reading");
    assert_eq!(reading, MetricsReading::Pending);
}

#[tokio::test]
async fn q_n12_member_posts_are_unavailable_scope_missing_without_a_request() {
    let server = happy().await;
    let reading = fetch_post_metrics(&api_at(&server.uri()), PERSON, POST)
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Unavailable("scope_missing".to_string())
    );
    assert!(seen(&server).await.is_empty());
}

#[tokio::test]
async fn q_n12_a_page_without_the_statistics_scope_is_unavailable_not_an_error() {
    let server = fake(|r| is_stats(r).then(|| error_answer(403, fixture("n11_403.json")))).await;
    let reading = api_at(&server.uri())
        .fetch_post_metrics(ORG, POST)
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Unavailable("scope_missing".to_string())
    );
}

#[tokio::test]
async fn q_n12_a_rate_limit_is_an_error_with_its_class() {
    let server = fake(|r| {
        is_stats(r).then(|| {
            ResponseTemplate::new(429)
                .insert_header("retry-after", "9")
                .set_body_raw(fixture("n11_429.json"), "application/json")
        })
    })
    .await;
    let error = api_at(&server.uri())
        .fetch_post_metrics(ORG, POST)
        .await
        .expect_err("limited");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after.map(|d| d.as_secs()), Some(9));
}

#[tokio::test]
async fn q_n12_an_odd_post_id_is_unavailable_without_a_request() {
    let server = happy().await;
    let reading = api_at(&server.uri())
        .fetch_post_metrics(ORG, "urn:li:image:1")
        .await
        .expect("reading");
    assert_eq!(
        reading,
        MetricsReading::Unavailable("invalid_post_urn".to_string())
    );
    assert!(seen(&server).await.is_empty());
}
