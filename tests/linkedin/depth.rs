//! Stage 5 depth: the document upload (N13, N15), the carousel limits and title (N14), the first
//! comment (N16), the comment scopes asked at every connect, and a document post's lifecycle
//! (N17).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use relay::error::ErrorClass;
use relay::linkedin::comment::{self, COMMENT_MAX_CHARS};
use relay::linkedin::document::{self, DocumentWait};
use relay::linkedin::errors::LinkedInEndpoints;
use relay::linkedin::oauth as linkedin_oauth;
use relay::linkedin::publish::{PostContent, PostRequest, post_body};
use relay::linkedin::read::PostState;
use relay::linkedin::rules::{carousel_rules, check_carousel};
use relay::oauth::OAuthApp;
use relay::rules::MediaFacts;
use relay::secret::Secret;
use wiremock::{Request, ResponseTemplate};

use crate::common::{
    ORG, PERSON, POST, TOKEN, VERSION, api_at, base_of, body_json, error_answer, fake, fixture,
    fixture_at, header, json_answer, matching, seen,
};

const DOC: &str = "urn:li:document:C5F10AQGKQg_6y2a4sQ";
const COMMENT: &str = "6643206422739898368";
const MIB: u64 = 1024 * 1024;

fn quick(polls: u32) -> DocumentWait {
    DocumentWait {
        interval: Duration::from_millis(1),
        max_polls: polls,
    }
}

fn is_doc_init(request: &Request) -> bool {
    request.method.as_str() == "POST"
        && request.url.path() == "/rest/documents"
        && request.url.query() == Some("action=initializeUpload")
}

fn is_doc_poll(request: &Request) -> bool {
    request.method.as_str() == "GET" && request.url.path().starts_with("/rest/documents/")
}

fn is_comment(request: &Request) -> bool {
    request.method.as_str() == "POST" && request.url.path().starts_with("/rest/socialActions/")
}

/// A fake whose document routes answer: init, `processing` polls of `PROCESSING`, then
/// `AVAILABLE`; the upload and the post are the happy route's.
fn documents(processing: usize) -> impl Fn(&Request) -> Option<ResponseTemplate> + Send + Sync {
    let polls = Arc::new(AtomicUsize::new(0));
    move |request: &Request| {
        if is_doc_init(request) {
            return Some(json_answer(fixture_at(
                "depth_document_init.json",
                &base_of(request),
            )));
        }
        if is_doc_poll(request) {
            let n = polls.fetch_add(1, Ordering::SeqCst);
            let name = if n < processing {
                "depth_document_processing.json"
            } else {
                "depth_document_available.json"
            };
            return Some(json_answer(fixture(name)));
        }
        None
    }
}

fn facts(mime: &str, size: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms: None,
    }
}

fn png(size: u64) -> MediaFacts {
    facts("image/png", size)
}

fn document_post(title: &str) -> PostRequest {
    PostRequest {
        author: PERSON.to_string(),
        commentary: "Five slides".to_string(),
        content: PostContent::Document {
            id: DOC.to_string(),
            title: title.to_string(),
        },
    }
}

/* ------------------------------------------------------------- N13: the document flow ---- */

#[tokio::test]
async fn q_n13_document_flow_in_order() {
    let server = fake(documents(2)).await;
    let api = api_at(&server.uri());
    let pdf = Bytes::from_static(b"%PDF-1.7 the exact bytes of the carousel");

    let init = document::initialize_upload(&api, PERSON)
        .await
        .expect("init");
    assert_eq!(init.document, DOC);
    document::upload(&api, &init.upload_url, pdf.clone())
        .await
        .expect("upload");
    document::wait_available(&api, &init.document, &quick(12))
        .await
        .expect("available");
    let urn = api
        .create_post(&document_post("Five slides"))
        .await
        .expect("post");
    assert_eq!(urn.0, POST);

    let seen = seen(&server).await;
    let steps: Vec<String> = seen
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert_eq!(
        steps,
        vec![
            "POST /rest/documents".to_string(),
            "PUT /dms-uploads/doc-1".to_string(),
            format!("GET /rest/documents/{}", DOC.replace(':', "%3A")),
            format!("GET /rest/documents/{}", DOC.replace(':', "%3A")),
            format!("GET /rest/documents/{}", DOC.replace(':', "%3A")),
            "POST /rest/posts".to_string(),
        ]
    );

    // The initialisation names the owner, and nothing else.
    assert_eq!(
        body_json(&seen[0]),
        serde_json::json!({ "initializeUploadRequest": { "owner": PERSON } })
    );
    // The file is sent as it is, with the token.
    let put = &seen[1];
    assert_eq!(put.body, pdf.as_ref());
    assert_eq!(header(put, "content-length"), Some(pdf.len().to_string()));
    assert_eq!(
        header(put, "authorization"),
        Some(format!("Bearer {TOKEN}"))
    );
    // Every API request carries both versioning headers.
    for request in [&seen[0], &seen[2], &seen[5]] {
        assert_eq!(
            header(request, "linkedin-version").as_deref(),
            Some(VERSION)
        );
        assert_eq!(
            header(request, "x-restli-protocol-version").as_deref(),
            Some("2.0.0")
        );
    }
    // The post is the document with its title, and nothing was posted before AVAILABLE.
    let post = body_json(&seen[5]);
    assert_eq!(post["author"], PERSON);
    assert_eq!(
        post["content"],
        serde_json::json!({ "media": { "title": "Five slides", "id": DOC } })
    );
    assert_eq!(matching(&seen, "POST", "/rest/posts").len(), 1);
}

#[tokio::test]
async fn q_n13_processing_failed_and_timeout_send_no_post() {
    // PROCESSING_FAILED on the first poll.
    let server =
        fake(|r| is_doc_poll(r).then(|| json_answer(fixture("depth_document_failed.json")))).await;
    let error = document::wait_available(&api_at(&server.uri()), DOC, &quick(12))
        .await
        .expect_err("failed");
    assert_eq!(error.code, "document_processing_failed");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(200));
    let requests = seen(&server).await;
    assert_eq!(matching(&requests, "GET", "/rest/documents/").len(), 1);
    assert!(matching(&requests, "POST", "/rest/posts").is_empty());

    // Twelve polls of PROCESSING, then the timeout.
    let server =
        fake(|r| is_doc_poll(r).then(|| json_answer(fixture("depth_document_processing.json"))))
            .await;
    let error = document::wait_available(&api_at(&server.uri()), DOC, &quick(12))
        .await
        .expect_err("timeout");
    assert_eq!(error.code, "document_processing_timeout");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(200));
    assert!(error.nothing_created());
    let requests = seen(&server).await;
    assert_eq!(matching(&requests, "GET", "/rest/documents/").len(), 12);
    assert!(matching(&requests, "POST", "/rest/posts").is_empty());
}

#[tokio::test]
async fn q_n13_a_poll_that_is_refused_is_an_error_not_an_assumption() {
    let server = fake(|r| is_doc_poll(r).then(|| error_answer(403, fixture("n11_403.json")))).await;
    let error = document::wait_available(&api_at(&server.uri()), DOC, &quick(12))
        .await
        .expect_err("refused");
    assert_eq!(error.code, "access_denied");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    let seen = seen(&server).await;
    assert_eq!(matching(&seen, "GET", "/rest/documents/").len(), 1);
    assert!(matching(&seen, "POST", "/rest/posts").is_empty());
}

#[tokio::test]
async fn q_n13_synchronous_upload_never_requested() {
    let server = fake(documents(0)).await;
    let api = api_at(&server.uri());
    document::initialize_upload(&api, ORG).await.expect("init");
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 1);
    let text = String::from_utf8_lossy(&seen[0].body).to_string();
    assert!(!text.contains("SYNCHRONOUS"), "{text}");
    assert!(!text.contains("sync"), "{text}");
    assert_eq!(
        body_json(&seen[0]),
        serde_json::json!({ "initializeUploadRequest": { "owner": ORG } })
    );
}

#[tokio::test]
async fn q_n13_an_owner_must_be_a_member_or_a_page() {
    let server = fake(documents(0)).await;
    let api = api_at(&server.uri());
    for owner in ["urn:li:company:1", "urn:li:sponsoredAccount:1", "", "abc"] {
        let error = document::initialize_upload(&api, owner)
            .await
            .expect_err("owner");
        assert_eq!(error.code, "invalid_owner", "{owner}");
    }
    assert!(seen(&server).await.is_empty());
}

#[tokio::test]
async fn q_n13_the_upload_address_must_be_on_linkedins_own_hosts() {
    let hostile = [
        "https://upload.other.example/dms-uploads/doc-9?ut=SECRET-UPLOAD-TOKEN",
        "http://127.0.0.1:1/dms-uploads/doc-9?ut=SECRET-UPLOAD-TOKEN",
        "https://user:pw@127.0.0.1/dms-uploads/doc-9",
    ];
    for address in hostile {
        let server = fake(move |r| {
            is_doc_init(r).then(|| {
                json_answer(
                    serde_json::json!({ "value": { "uploadUrl": address, "document": DOC } })
                        .to_string(),
                )
            })
        })
        .await;
        let api = api_at(&server.uri());
        let init = document::initialize_upload(&api, PERSON)
            .await
            .expect("init");
        let error = document::upload(&api, &init.upload_url, Bytes::from_static(b"%PDF"))
            .await
            .expect_err("untrusted");
        assert_eq!(error.code, "upload_url_untrusted", "{address}");
        assert!(!error.message.contains("SECRET-UPLOAD-TOKEN"));
        assert!(!error.message.contains("other.example"));
        let seen = seen(&server).await;
        assert!(matching(&seen, "PUT", "/").is_empty(), "{address}");
    }
}

#[tokio::test]
async fn q_n13_an_empty_document_is_not_sent() {
    let server = fake(documents(0)).await;
    let api = api_at(&server.uri());
    let init = document::initialize_upload(&api, PERSON)
        .await
        .expect("init");
    let error = document::upload(&api, &init.upload_url, Bytes::new())
        .await
        .expect_err("empty");
    assert_eq!(error.code, "empty_document");
    assert!(matching(&seen(&server).await, "PUT", "/").is_empty());
}

#[tokio::test]
async fn q_n13_a_malformed_document_urn_is_refused() {
    let server = fake(|r| {
        is_doc_init(r).then(|| {
            json_answer(
                serde_json::json!({ "value": { "uploadUrl": "x", "document": "urn:li:image:A" } })
                    .to_string(),
            )
        })
    })
    .await;
    let error = document::initialize_upload(&api_at(&server.uri()), PERSON)
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "document_urn_invalid");
    let error = document::wait_available(&api_at(&server.uri()), "urn:li:image:A", &quick(1))
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "document_urn_invalid");
}

/* ---------------------------------------------------- N14: the title and the limits ---- */

#[test]
fn q_n14_title_required_and_100() {
    let ok = |title: &str| post_body(&document_post(title));
    let title_100 = "é".repeat(100);
    let body = ok(title_100.as_str()).expect("100 characters");
    assert_eq!(
        body["content"],
        serde_json::json!({ "media": { "title": title_100, "id": DOC } })
    );
    // The title is trimmed.
    let body = ok("  Five slides  ").expect("trimmed");
    assert_eq!(body["content"]["media"]["title"], "Five slides");
    for bad in ["", "   ", "\n"] {
        let error = ok(bad).expect_err("blank");
        assert_eq!(error.code, "document_title_invalid", "{bad:?}");
    }
    let title_101 = "é".repeat(101);
    let error = ok(title_101.as_str()).expect_err("101 characters");
    assert_eq!(error.code, "document_title_invalid");
    // The id must be a document.
    let mut wrong = document_post("x");
    wrong.content = PostContent::Document {
        id: "urn:li:image:ABC".to_string(),
        title: "x".to_string(),
    };
    assert_eq!(
        post_body(&wrong).expect_err("not a document").code,
        "media_urn_invalid"
    );
    // A page can post a document too.
    let mut page = document_post("x");
    page.author = ORG.to_string();
    assert_eq!(post_body(&page).expect("page")["author"], ORG);
}

#[test]
fn q_n14_limits() {
    let name = |media: &[MediaFacts]| check_carousel("caption", media).err().map(|v| v.name);
    let two = [png(MIB), png(MIB)];
    assert_eq!(name(&two), None);

    // One image, and twenty-one.
    assert_eq!(name(&[png(MIB)]), Some("minImages"));
    let many: Vec<MediaFacts> = std::iter::repeat_n(png(1000), 21).collect();
    assert_eq!(name(&many), Some("maxImages"));
    let twenty: Vec<MediaFacts> = std::iter::repeat_n(png(1000), 20).collect();
    assert_eq!(name(&twenty), None);

    // 16 000 000 pixels fit, 16 000 001 do not.
    let sized = |pixels: u32| MediaFacts {
        width: Some(pixels),
        height: Some(1),
        ..png(MIB)
    };
    assert_eq!(name(&[sized(16_000_000), png(MIB)]), None);
    let violation = check_carousel("c", &[png(MIB), sized(16_000_001)]).expect_err("pixels");
    assert_eq!(violation.name, "imageTooManyPixels");
    assert_eq!(violation.param("pixels"), Some("16000001"));
    assert_eq!(violation.param("limit"), Some("16000000"));

    // A page over 20 MiB, and 41 MiB together with each page within 20 MiB.
    assert_eq!(name(&[png(20 * MIB + 1), png(MIB)]), Some("imageTooBig"));
    assert_eq!(name(&[png(20 * MIB), png(20 * MIB)]), None);
    let violation =
        check_carousel("c", &[png(20 * MIB), png(20 * MIB), png(MIB)]).expect_err("total");
    assert_eq!(violation.name, "linkedinCarouselTotal");
    assert_eq!(
        violation.param("size"),
        Some((41 * MIB).to_string().as_str())
    );
    assert_eq!(
        violation.param("limit"),
        Some((40 * MIB).to_string().as_str())
    );

    // A video, a video with images, a WebP, a GIF.
    assert_eq!(name(&[facts("video/mp4", 5 * MIB)]), Some("fileType"));
    assert_eq!(
        name(&[facts("video/mp4", MIB), png(MIB), png(MIB)]),
        Some("imagesOrVideo")
    );
    assert_eq!(
        name(&[facts("image/webp", MIB), png(MIB)]),
        Some("fileType")
    );
    assert_eq!(name(&[facts("image/gif", MIB), png(MIB)]), Some("fileType"));
    // Not a single image of the post's conversion: a 25 MiB PNG is not converted for a carousel.
    assert!(
        carousel_rules()
            .image
            .is_some_and(|rule| rule.convert_from.is_empty())
    );

    // Nothing at all, and a caption of more than 3000 characters.
    assert_eq!(name(&[]), Some("needsMedia"));
    assert_eq!(
        check_carousel(&"a".repeat(3001), &two)
            .err()
            .map(|v| v.name),
        Some("tooLong")
    );
}

/* -------------------------------------------------------- N15: who may use a document ---- */

#[tokio::test]
async fn q_n15_forbidden_document_flags_no_account() {
    for body in [
        "depth_document_forbidden.json",
        "depth_document_forbidden_code.json",
    ] {
        let server = fake(move |r| is_doc_init(r).then(|| error_answer(403, fixture(body)))).await;
        let error = document::initialize_upload(&api_at(&server.uri()), ORG)
            .await
            .expect_err("forbidden");
        // Only AuthExpired makes the service ask the member to connect again.
        assert_eq!(error.class, ErrorClass::RuleRefused, "{body}");
        assert_eq!(error.code, "access_denied", "{body}");
        assert_eq!(error.status, Some(403));
        assert!(error.nothing_created());
        assert_eq!(seen(&server).await.len(), 1);
    }
}

/* -------------------------------------------------------------- N16: the first comment ---- */

fn comment_created() -> impl Fn(&Request) -> Option<ResponseTemplate> + Send + Sync {
    |request: &Request| {
        is_comment(request)
            .then(|| ResponseTemplate::new(201).insert_header("x-restli-id", COMMENT))
    }
}

#[tokio::test]
async fn q_n16_comment_body_actor_object_message() {
    let server = fake(comment_created()).await;
    let api = api_at(&server.uri());
    let text = "Read the slides first (#tag @there) _plain_";
    let id = comment::create(&api, POST, PERSON, text)
        .await
        .expect("comment");
    assert_eq!(id.0, COMMENT);
    let id = comment::create(&api, POST, ORG, "As the page")
        .await
        .expect("comment");
    assert_eq!(id.0, COMMENT);

    let seen = seen(&server).await;
    assert_eq!(seen.len(), 2);
    let first = &seen[0];
    assert_eq!(first.method.as_str(), "POST");
    assert_eq!(
        first.url.path(),
        "/rest/socialActions/urn%3Ali%3Ashare%3A7000000000000000001/comments"
    );
    // The text is plain: nothing is escaped.
    assert_eq!(
        body_json(first),
        serde_json::json!({
            "actor": PERSON,
            "object": POST,
            "message": { "text": text },
        })
    );
    assert_eq!(body_json(&seen[1])["actor"], ORG);
    assert_eq!(body_json(&seen[1])["object"], POST);
    assert_eq!(
        header(first, "authorization"),
        Some(format!("Bearer {TOKEN}"))
    );
    assert_eq!(header(first, "linkedin-version").as_deref(), Some(VERSION));
    assert_eq!(
        header(first, "x-restli-protocol-version").as_deref(),
        Some("2.0.0")
    );
}

#[tokio::test]
async fn q_n16_429_throttle_is_rate_limited() {
    let server = fake(|r| {
        is_comment(r).then(|| {
            ResponseTemplate::new(429)
                .insert_header("retry-after", "30")
                .set_body_raw(fixture("depth_comment_429.json"), "application/json")
        })
    })
    .await;
    let error = comment::create(&api_at(&server.uri()), POST, PERSON, "hello")
        .await
        .expect_err("throttled");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(Duration::from_secs(30)));
    assert_eq!(
        matching(&seen(&server).await, "POST", "/rest/socialActions/").len(),
        1
    );
}

#[tokio::test]
async fn q_n16_500_is_one_request_and_unknown() {
    let server =
        fake(|r| is_comment(r).then(|| error_answer(500, fixture("depth_comment_500.json")))).await;
    let error = comment::create(&api_at(&server.uri()), POST, PERSON, "hello")
        .await
        .expect_err("500");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    assert_eq!(
        matching(&seen(&server).await, "POST", "/rest/socialActions/").len(),
        1
    );

    // A 201 that does not name the comment is unknown as well.
    let server = fake(|r| is_comment(r).then(|| ResponseTemplate::new(201))).await;
    let error = comment::create(&api_at(&server.uri()), POST, PERSON, "hello")
        .await
        .expect_err("no id");
    assert_eq!(error.code, "comment_id_missing");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn q_n16_403_and_401_are_told_apart() {
    let server = fake(|r| is_comment(r).then(|| error_answer(403, fixture("n11_403.json")))).await;
    let error = comment::create(&api_at(&server.uri()), POST, PERSON, "hello")
        .await
        .expect_err("denied");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "access_denied");
    assert!(error.nothing_created());

    let server = fake(|r| is_comment(r).then(|| error_answer(401, fixture("n11_401.json")))).await;
    let error = comment::create(&api_at(&server.uri()), POST, PERSON, "hello")
        .await
        .expect_err("expired");
    assert_eq!(error.class, ErrorClass::AuthExpired);
}

#[tokio::test]
async fn q_n16_comment_text_and_ids_are_checked_before_any_request() {
    let server = fake(comment_created()).await;
    let api = api_at(&server.uri());
    for text in ["", "   ", "\n"] {
        let error = comment::create(&api, POST, PERSON, text)
            .await
            .expect_err("blank");
        assert_eq!(error.code, "empty_comment");
    }
    let error = comment::create(&api, POST, PERSON, &"a".repeat(COMMENT_MAX_CHARS + 1))
        .await
        .expect_err("long");
    assert_eq!(error.code, "comment_too_long");
    let error = comment::create(&api, "urn:li:person:abc", PERSON, "hello")
        .await
        .expect_err("not a post");
    assert_eq!(error.code, "invalid_post_urn");
    let error = comment::create(&api, POST, "urn:li:company:1", "hello")
        .await
        .expect_err("not an author");
    assert_eq!(error.code, "invalid_author");
    assert!(seen(&server).await.is_empty());

    // 1250 characters (counted as characters) are sent.
    comment::create(&api, POST, PERSON, &"é".repeat(COMMENT_MAX_CHARS))
        .await
        .expect("1250 characters");
    assert_eq!(seen(&server).await.len(), 1);
    assert_eq!(COMMENT_MAX_CHARS, 1250);
}

#[test]
fn q_n16_every_connect_requests_the_comment_scope() {
    // The names are those of the Comments API permission table (read 15 Nov 2026).
    assert_eq!(linkedin_oauth::MEMBER_COMMENT_SCOPE, "w_member_social_feed");
    assert_eq!(
        linkedin_oauth::ORGANIZATION_COMMENT_SCOPE,
        "w_organization_social_feed"
    );
    let member = linkedin_oauth::scopes(false);
    assert!(member.contains(&"w_member_social_feed"));
    assert!(!member.contains(&"w_organization_social_feed"));

    let pages = linkedin_oauth::scopes(true);
    assert!(pages.contains(&"w_member_social_feed"));
    assert!(pages.contains(&"w_organization_social_feed"));
    // The page scopes come together, in one request.
    for scope in ["r_organization_admin", "w_organization_social"] {
        assert!(pages.contains(&scope), "{scope}");
    }

    // The same through the authorize address: no switch, no extra argument.
    let app = OAuthApp {
        client_id: "cid-1".to_string(),
        client_secret: Secret::new("APP-SECRET-xyz".to_string()),
    };
    let endpoints = LinkedInEndpoints::at("http://127.0.0.1:9");
    let url = |organizations: bool| {
        linkedin_oauth::authorize_url(
            &endpoints,
            &app,
            "http://127.0.0.1:9/cb",
            organizations,
            "s",
        )
        .expect("url")
    };
    let member = url(false);
    assert!(member.contains("w_member_social_feed"), "{member}");
    assert!(!member.contains("w_organization_social_feed"), "{member}");
    let pages = url(true);
    assert!(pages.contains("w_member_social_feed"), "{pages}");
    assert!(pages.contains("w_organization_social_feed"), "{pages}");
}

/* ------------------------------------------------------- N17: a document post's state ---- */

#[tokio::test]
async fn q_n17_part_waits_for_published() {
    // A document post reports its lifecycle like any post; the comment is sent only after
    // `Published` (the engine's rule), so the read must tell Published from Processing.
    for (name, expected) in [
        ("depth_post_document_published.json", PostState::Published),
        ("depth_post_document_requested.json", PostState::Processing),
    ] {
        let server = fake(move |r| {
            (r.method.as_str() == "GET" && r.url.path().starts_with("/rest/posts/"))
                .then(|| json_answer(fixture(name)))
        })
        .await;
        let state = api_at(&server.uri()).read_post(POST).await.expect("state");
        assert_eq!(state, expected, "{name}");
    }
}
