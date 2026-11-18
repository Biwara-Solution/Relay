//! N6 (multi-image shape), N8: creating the post.

use relay::error::ErrorClass;
use relay::linkedin::publish::{MediaRef, PostContent, PostRequest, post_body};
use wiremock::ResponseTemplate;

use crate::common::{
    ORG, PERSON, POST, api_at, body_json, error_answer, fake, happy, header, matching, seen,
};
use crate::support::{Turn, scripted_server};

fn text_post(commentary: &str) -> PostRequest {
    PostRequest {
        author: PERSON.to_string(),
        commentary: commentary.to_string(),
        content: PostContent::TextOnly,
    }
}

fn images(count: usize) -> Vec<MediaRef> {
    (0..count)
        .map(|n| MediaRef::new(format!("urn:li:image:IMG{n}")))
        .collect()
}

fn is_post(request: &wiremock::Request) -> bool {
    request.method.as_str() == "POST" && request.url.path() == "/rest/posts"
}

#[tokio::test]
async fn q_n8_201_id_in_header() {
    let server = happy().await;
    let urn = api_at(&server.uri())
        .create_post(&text_post("Hello #rust (beta)"))
        .await
        .expect("post");
    assert_eq!(urn.0, POST);
    assert_eq!(
        urn.public_url(),
        "https://www.linkedin.com/feed/update/urn:li:share:7000000000000000001/"
    );
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        body_json(&seen[0]),
        serde_json::json!({
            "author": PERSON,
            "visibility": "PUBLIC",
            "distribution": {
                "feedDistribution": "MAIN_FEED",
                "targetEntities": [],
                "thirdPartyDistributionChannels": [],
            },
            "lifecycleState": "PUBLISHED",
            "isReshareDisabledByAuthor": false,
            "commentary": "Hello #rust \\(beta\\)",
        })
    );
}

#[tokio::test]
async fn q_n8_a_ugc_post_id_is_accepted_too() {
    let server = fake(|r| {
        is_post(r).then(|| {
            ResponseTemplate::new(201)
                .insert_header("x-restli-id", "urn:li:ugcPost:68447855235931240")
        })
    })
    .await;
    let urn = api_at(&server.uri())
        .create_post(&text_post("x"))
        .await
        .expect("post");
    assert_eq!(urn.0, "urn:li:ugcPost:68447855235931240");
}

#[tokio::test]
async fn q_n8_201_without_header_is_unknown() {
    let server = fake(|r| is_post(r).then(|| ResponseTemplate::new(201))).await;
    let error = api_at(&server.uri())
        .create_post(&text_post("x"))
        .await
        .expect_err("no id");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.code, "post_id_missing");
    assert_eq!(error.status, Some(201));
    assert!(!error.nothing_created());
    assert_eq!(
        matching(&seen(&server).await, "POST", "/rest/posts").len(),
        1
    );
}

#[tokio::test]
async fn q_n8_a_header_that_is_not_a_post_urn_is_unknown() {
    let server = fake(|r| {
        is_post(r).then(|| ResponseTemplate::new(201).insert_header("x-restli-id", "12345"))
    })
    .await;
    let error = api_at(&server.uri())
        .create_post(&text_post("x"))
        .await
        .expect_err("no id");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
}

#[tokio::test]
async fn q_n8_500_on_create_is_one_request_and_unknown() {
    let server = fake(|r| is_post(r).then(|| ResponseTemplate::new(500))).await;
    let error = api_at(&server.uri())
        .create_post(&text_post("x"))
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.status, Some(500));
    assert!(!error.nothing_created());
    assert_eq!(seen(&server).await.len(), 1);
}

#[test]
fn q_n6_multi_image_shape_two_to_twenty_and_twenty_one_refused() {
    for count in [2, 3, 20] {
        let body = post_body(&PostRequest {
            author: PERSON.to_string(),
            commentary: "x".to_string(),
            content: PostContent::MultiImage(images(count)),
        })
        .expect("body");
        let list = body["content"]["multiImage"]["images"]
            .as_array()
            .expect("images");
        assert_eq!(list.len(), count);
        assert_eq!(list[0], serde_json::json!({ "id": "urn:li:image:IMG0" }));
        assert!(body["content"].get("media").is_none());
    }
    for count in [0, 1, 21] {
        let error = post_body(&PostRequest {
            author: PERSON.to_string(),
            commentary: "x".to_string(),
            content: PostContent::MultiImage(images(count)),
        })
        .expect_err("refused");
        assert_eq!(error.code, "image_count", "{count}");
        assert_eq!(error.class, ErrorClass::RuleRefused);
        assert!(error.nothing_created());
    }
}

#[test]
fn q_n6_one_image_is_a_single_media_entry_with_its_alt_text() {
    let mut image = MediaRef::new("urn:li:image:IMG0");
    image.alt_text = Some("A chart".to_string());
    let body = post_body(&PostRequest {
        author: ORG.to_string(),
        commentary: "x".to_string(),
        content: PostContent::Image(image),
    })
    .expect("body");
    assert_eq!(body["author"], ORG);
    assert_eq!(
        body["content"],
        serde_json::json!({ "media": { "id": "urn:li:image:IMG0", "altText": "A chart" } })
    );
}

#[test]
fn a_video_is_a_single_media_entry() {
    let body = post_body(&PostRequest {
        author: PERSON.to_string(),
        commentary: String::new(),
        content: PostContent::Video(MediaRef::new("urn:li:video:VID1")),
    })
    .expect("body");
    assert_eq!(
        body["content"],
        serde_json::json!({ "media": { "id": "urn:li:video:VID1" } })
    );
}

#[test]
fn a_blank_caption_is_left_out_when_there_is_media_and_refused_when_there_is_not() {
    let with_media = post_body(&PostRequest {
        author: PERSON.to_string(),
        commentary: "  \n".to_string(),
        content: PostContent::Image(MediaRef::new("urn:li:image:IMG0")),
    })
    .expect("body");
    assert!(with_media.get("commentary").is_none());
    let error = post_body(&text_post("   ")).expect_err("empty");
    assert_eq!(error.code, "empty_post");
}

#[test]
fn local_refusals_for_authors_ids_and_alt_texts() {
    let mut request = text_post("x");
    request.author = "urn:li:company:1".to_string();
    assert_eq!(
        post_body(&request).expect_err("author").code,
        "invalid_author"
    );

    let wrong_kind = PostRequest {
        author: PERSON.to_string(),
        commentary: "x".to_string(),
        content: PostContent::Video(MediaRef::new("urn:li:image:IMG0")),
    };
    assert_eq!(
        post_body(&wrong_kind).expect_err("kind").code,
        "media_urn_invalid"
    );

    let mut long = MediaRef::new("urn:li:image:IMG0");
    long.alt_text = Some("a".repeat(4087));
    let too_long = PostRequest {
        author: PERSON.to_string(),
        commentary: "x".to_string(),
        content: PostContent::Image(long.clone()),
    };
    assert_eq!(
        post_body(&too_long).expect_err("alt").code,
        "alt_text_too_long"
    );
    long.alt_text = Some("a".repeat(4086));
    let ok = PostRequest {
        content: PostContent::Image(long),
        ..too_long
    };
    assert!(post_body(&ok).is_ok());
}

#[tokio::test]
async fn a_refused_post_sends_nothing() {
    let server = happy().await;
    let mut request = text_post("x");
    request.author = "nope".to_string();
    let error = api_at(&server.uri())
        .create_post(&request)
        .await
        .expect_err("refused");
    assert_eq!(error.code, "invalid_author");
    assert!(seen(&server).await.is_empty());
}

async fn create_with(status: u16, body: &str) -> (relay::error::SdkError, usize) {
    let body = body.to_string();
    let server =
        fake(move |request| is_post(request).then(|| error_answer(status, body.clone()))).await;
    let error = api_at(&server.uri())
        .create_post(&text_post("Hello"))
        .await
        .expect_err("the create is refused");
    let creates = matching(&seen(&server).await, "POST", "/rest/posts").len();
    (error, creates)
}

#[tokio::test]
async fn a_401_on_create_is_an_expired_credential_and_nothing_was_created() {
    let (error, creates) = create_with(
        401,
        r#"{"status":401,"code":"REVOKED_ACCESS_TOKEN","message":"The token has been revoked"}"#,
    )
    .await;
    assert_eq!(error.class, ErrorClass::AuthExpired, "{error}");
    assert_eq!(error.status, Some(401));
    assert!(error.nothing_created(), "{error}");
    assert_eq!(creates, 1, "a create is sent once");
}

#[tokio::test]
async fn a_409_on_create_does_not_say_whether_the_post_exists() {
    let (error, creates) = create_with(409, r#"{"status":409,"message":"conflict"}"#).await;
    assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
    assert!(!error.nothing_created(), "{error}");
    assert_eq!(creates, 1);
}

#[tokio::test]
async fn a_duplicate_post_is_refused_not_retried_and_not_unknown() {
    // The body shape of LinkedIn's duplicate answer is UNCONFIRMED until the live run (Tier 5);
    // what is pinned here is the class of a 422: refused, nothing created, sent once.
    let (error, creates) = create_with(
        422,
        r#"{"status":422,"message":"Content is a duplicate of urn:li:share:7000000000000000009"}"#,
    )
    .await;
    assert_eq!(error.class, ErrorClass::RuleRefused, "{error}");
    assert_eq!(error.status, Some(422));
    assert!(error.nothing_created(), "{error}");
    assert_eq!(creates, 1);
}

#[tokio::test(start_paused = true)]
async fn a_create_that_times_out_is_unknown_and_sent_once() {
    // The host reads the request and never answers. The clock is paused, so the 60 s timeout of the
    // call fires as soon as the runtime is idle.
    let (addr, log) = scripted_server(vec![Turn::Hang {
        real: std::time::Duration::from_secs(5),
    }]);
    let error = api_at(&format!("http://{addr}"))
        .create_post(&text_post("Hello"))
        .await
        .expect_err("the call times out");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
    assert!(!error.nothing_created(), "{error}");
    // With the clock paused the timeout can fire before the host has logged the request, so give
    // the host thread a moment of real time. A repeat would need a second connection and the host
    // serves only one.
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        log.lock().expect("log lock").len() <= 1,
        "a create is sent at most once"
    );
}

#[tokio::test]
async fn a_lost_answer_to_a_create_is_unknown_and_sent_once() {
    let (addr, log) = scripted_server(vec![Turn::DropAfterRequest]);
    let error = api_at(&format!("http://{addr}"))
        .create_post(&text_post("Hello"))
        .await
        .expect_err("the answer is lost");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{error}");
    assert!(!error.nothing_created(), "{error}");
    assert_eq!(log.lock().expect("log lock").len(), 1);
}
