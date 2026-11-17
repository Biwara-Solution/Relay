//! N10: reading a post back.

use relay::error::ErrorClass;
use relay::linkedin::read::PostState;

use crate::common::{POST, api_at, error_answer, fake, fixture, happy, json_answer, seen};

fn is_read(request: &wiremock::Request) -> bool {
    request.method.as_str() == "GET" && request.url.path().starts_with("/rest/posts/")
}

#[tokio::test]
async fn q_n10_read_states() {
    let table = [
        ("n10_post_published.json", PostState::Published),
        ("n10_post_requested.json", PostState::Processing),
        ("n10_post_processing.json", PostState::Processing),
        ("n10_post_failed.json", PostState::Failed),
        (
            "n10_post_draft.json",
            PostState::Unknown("DRAFT".to_string()),
        ),
    ];
    for (name, expected) in table {
        let server = fake(move |r| is_read(r).then(|| json_answer(fixture(name)))).await;
        let state = api_at(&server.uri()).read_post(POST).await.expect(name);
        assert_eq!(state, expected, "{name}");
    }
}

#[tokio::test]
async fn q_n10_the_urn_is_encoded_in_the_path_and_the_view_is_the_authors() {
    let server = happy().await;
    api_at(&server.uri()).read_post(POST).await.expect("read");
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].url.path(),
        "/rest/posts/urn%3Ali%3Ashare%3A7000000000000000001"
    );
    assert_eq!(seen[0].url.query(), Some("viewContext=AUTHOR"));
}

#[tokio::test]
async fn q_n10_403_is_a_refusal_that_changes_nothing() {
    let server = fake(|r| is_read(r).then(|| error_answer(403, fixture("n11_403.json")))).await;
    let error = api_at(&server.uri())
        .read_post(POST)
        .await
        .expect_err("forbidden");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "access_denied");
    assert_eq!(error.status, Some(403));
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn q_n10_404_is_a_refusal_with_the_status() {
    let server = fake(|r| is_read(r).then(|| error_answer(404, fixture("n11_404.json")))).await;
    let error = api_at(&server.uri())
        .read_post(POST)
        .await
        .expect_err("missing");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(404));
}

#[tokio::test]
async fn q_n10_a_post_without_a_lifecycle_state_is_malformed_and_a_bad_urn_is_not_asked() {
    let server = fake(|r| is_read(r).then(|| json_answer("{}".to_string()))).await;
    let api = api_at(&server.uri());
    let error = api.read_post(POST).await.expect_err("malformed");
    assert_eq!(error.code, "post_malformed");
    let before = seen(&server).await.len();
    for bad in ["", "urn:li:image:1", "urn:li:share:../x", "7000"] {
        let error = api.read_post(bad).await.expect_err(bad);
        assert_eq!(error.code, "invalid_post_urn", "{bad}");
    }
    assert_eq!(seen(&server).await.len(), before);
}
