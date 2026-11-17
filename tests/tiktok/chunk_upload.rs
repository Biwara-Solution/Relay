//! The chunk upload against a fake upload host: ranges, answers, repeats, and what each failure
//! proves.

use std::io;

use async_trait::async_trait;
use relay::error::{ErrorClass, Phase};
use relay::media::{ByteStream, MediaSource};
use relay::secret::Secret;
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK, upload_chunks};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request};

use crate::support::answer_once_then_vanish;
use crate::support::fast_http;
use crate::support::source::{GeneratedSource, ScriptedSource, Step, matches_pattern};
use crate::{ChunkResponder, OnChunk, header, parse_range};

pub const MIB: u64 = 1024 * 1024;
pub const UPLOAD_SECRET: &str = "SECRET-UP-1";

pub async fn upload_host(mode: OnChunk) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/upload/abc"))
        .respond_with(ChunkResponder::new(mode))
        .mount(&server)
        .await;
    server
}

pub fn upload_url(server: &MockServer) -> Secret<String> {
    Secret::new(format!(
        "{}/upload/abc?upload_id={UPLOAD_SECRET}",
        server.uri()
    ))
}

pub async fn puts(server: &MockServer) -> Vec<Request> {
    server
        .received_requests()
        .await
        .expect("recorded")
        .into_iter()
        .filter(|request| request.method.as_str() == "PUT")
        .collect()
}

#[tokio::test]
async fn q_k7_206_then_201() {
    let server = upload_host(OnChunk::Normal).await;
    let size = 25 * MIB;
    let source = GeneratedSource::new(size, "video/mp4");
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect("uploaded");
    let sent = puts(&server).await;
    assert_eq!(sent.len(), 2);
    let mut next = 0;
    for request in &sent {
        assert_eq!(request.method.as_str(), "PUT");
        assert_eq!(header(request, "content-type"), "video/mp4");
        assert!(
            request.headers.get("authorization").is_none(),
            "the upload host gets no token"
        );
        let (first, last, total) = parse_range(&header(request, "content-range"));
        assert_eq!(first, next);
        assert_eq!(total, size);
        assert_eq!(request.body.len() as u64, last - first + 1);
        assert_eq!(
            header(request, "content-length"),
            request.body.len().to_string()
        );
        assert!(matches_pattern(&request.body, first), "bytes at {first}");
        next = last + 1;
    }
    assert_eq!(next, size);
    assert_eq!(
        header(&sent[0], "content-range"),
        "bytes 0-10485759/26214400"
    );
    assert_eq!(
        header(&sent[1], "content-range"),
        "bytes 10485760-26214399/26214400"
    );
}

#[tokio::test]
async fn q_k7_the_content_type_is_the_files() {
    let server = upload_host(OnChunk::Normal).await;
    let source = GeneratedSource::new(MIB, "video/quicktime");
    let plan = ChunkPlan::new(MIB, DEFAULT_CHUNK).expect("plan");
    upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/quicktime",
    )
    .await
    .expect("uploaded");
    assert_eq!(
        header(&puts(&server).await[0], "content-type"),
        "video/quicktime"
    );
}

#[tokio::test]
async fn q_k7_403_404_416_400_end_unknown_and_nothing_is_repeated_or_restarted() {
    for (status, code) in [
        (403, "upload_url_expired"),
        (404, "upload_task_missing"),
        (416, "range_mismatch"),
        (400, "chunk_rejected"),
    ] {
        let server = upload_host(OnChunk::FailChunk {
            first: 10 * MIB,
            status,
        })
        .await;
        let size = 25 * MIB;
        let source = GeneratedSource::new(size, "video/mp4");
        let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
        let error = upload_chunks(
            &fast_http(),
            &upload_url(&server),
            &source,
            &plan,
            "video/mp4",
        )
        .await
        .expect_err("the second chunk fails");
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{status}");
        assert_eq!(error.status, Some(status));
        assert_eq!(error.code, code);
        assert_eq!(error.phase, Phase::Commit);
        assert!(!error.nothing_created(), "{status}");
        // The first chunk once, the failing chunk once: a 4xx is not repeated.
        assert_eq!(puts(&server).await.len(), 2, "{status}");
    }
}

#[tokio::test]
async fn q_k7_5xx_on_a_chunk_is_repeated_at_most_twice_then_unknown() {
    let server = upload_host(OnChunk::FailChunk {
        first: 0,
        status: 500,
    })
    .await;
    let size = 25 * MIB;
    let source = GeneratedSource::new(size, "video/mp4");
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    let error = upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect_err("the first chunk never works");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.status, Some(500));
    let sent = puts(&server).await;
    assert_eq!(sent.len(), 3, "one request and two repeats");
    for request in &sent {
        assert_eq!(
            header(request, "content-range"),
            "bytes 0-10485759/26214400"
        );
        assert!(
            matches_pattern(&request.body, 0),
            "the same bytes each time"
        );
    }
}

#[tokio::test]
async fn q_k7_a_chunk_that_works_on_the_repeat_goes_on() {
    let server = upload_host(OnChunk::FailRequest {
        nth: 1,
        status: 503,
    })
    .await;
    let size = 25 * MIB;
    let source = GeneratedSource::new(size, "video/mp4");
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect("uploaded");
    let sent = puts(&server).await;
    assert_eq!(sent.len(), 3);
    assert_eq!(
        header(&sent[0], "content-range"),
        header(&sent[1], "content-range")
    );
    assert_eq!(
        header(&sent[2], "content-range"),
        "bytes 10485760-26214399/26214400"
    );
}

#[tokio::test]
async fn q_k7_the_answers_must_be_206_then_201() {
    // 201 before the last chunk: TikTok thinks the upload is complete. Unknown.
    let server = upload_host(OnChunk::AlwaysCreated).await;
    let size = 25 * MIB;
    let source = GeneratedSource::new(size, "video/mp4");
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    let error = upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect_err("premature 201");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(puts(&server).await.len(), 1);

    // 206 to the last chunk: TikTok still waits for more. Unknown.
    let server = upload_host(OnChunk::AlwaysPartial).await;
    let source = GeneratedSource::new(MIB, "video/mp4");
    let plan = ChunkPlan::new(MIB, DEFAULT_CHUNK).expect("plan");
    let error = upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect_err("206 to the last chunk");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(puts(&server).await.len(), 1);
}

#[tokio::test]
async fn q_k7_a_host_that_cannot_be_reached_proves_nothing_was_sent() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr")
    };
    let url = Secret::new(format!(
        "http://{closed}/upload/abc?upload_id={UPLOAD_SECRET}"
    ));
    let source = GeneratedSource::new(MIB, "video/mp4");
    let plan = ChunkPlan::new(MIB, DEFAULT_CHUNK).expect("plan");
    let error = upload_chunks(&fast_http(), &url, &source, &plan, "video/mp4")
        .await
        .expect_err("nobody listens");
    assert!(error.connect_failed);
    assert!(error.nothing_created());
    assert!(!format!("{error} {error:?}").contains(UPLOAD_SECRET));
}

#[tokio::test]
async fn q_k7_a_repeat_that_cannot_connect_after_a_5xx_is_unknown_never_not_sent() {
    // The host answers 500 to a chunk (the bytes may be stored) and is gone for the repeat: the
    // first attempt sent bytes, so "could not connect" must not read as "nothing was sent".
    for size in [MIB, 25 * MIB] {
        let addr = answer_once_then_vanish(500);
        let text = format!("http://{addr}/upload/abc?upload_id={UPLOAD_SECRET}");
        let url = Secret::new(text);
        let source = GeneratedSource::new(size, "video/mp4");
        let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
        let error = upload_chunks(&fast_http(), &url, &source, &plan, "video/mp4")
            .await
            .expect_err("the repeat cannot connect");
        assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{size}");
        assert!(!error.connect_failed, "{size}");
        assert!(!error.nothing_created(), "{size}");
        assert_eq!(error.phase, Phase::Commit);
        assert!(!format!("{error} {error:?}").contains(UPLOAD_SECRET));
    }
}

#[tokio::test]
async fn q_k7_the_upload_url_is_in_no_error() {
    let server = upload_host(OnChunk::FailChunk {
        first: 0,
        status: 403,
    })
    .await;
    let source = GeneratedSource::new(MIB, "video/mp4");
    let plan = ChunkPlan::new(MIB, DEFAULT_CHUNK).expect("plan");
    let url = upload_url(&server);
    let error = upload_chunks(&fast_http(), &url, &source, &plan, "video/mp4")
        .await
        .expect_err("expired");
    let text = format!("{error} | {error:?}");
    assert!(!text.contains(UPLOAD_SECRET), "{text}");
    assert!(!text.contains(url.expose().as_str()), "{text}");
}

#[tokio::test]
async fn q_k7_a_stream_that_fails_in_the_middle_proves_nothing_was_posted() {
    let server = upload_host(OnChunk::Normal).await;
    let size = 25 * MIB;
    let source = ScriptedSource::new(
        size,
        vec![
            Step::Data(vec![7u8; (10 * MIB) as usize]),
            Step::Fail("the disk went away"),
        ],
    );
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    let error = upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect_err("unreadable");
    assert_eq!(error.code, "media_unreadable");
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(
        error.nothing_created(),
        "the last chunk never left, so no post can exist"
    );
    assert_eq!(puts(&server).await.len(), 1);
}

/// Declares one size and delivers another.
pub struct Lying {
    pub declared: u64,
    pub inner: GeneratedSource,
}

#[async_trait]
impl MediaSource for Lying {
    fn size(&self) -> u64 {
        self.declared
    }

    fn mime(&self) -> &str {
        "video/mp4"
    }

    async fn open(&self) -> Result<ByteStream, io::Error> {
        self.inner.open().await
    }
}

#[tokio::test]
async fn q_k7_a_plan_for_another_size_is_refused_before_anything_is_sent() {
    let server = upload_host(OnChunk::Normal).await;
    let source = GeneratedSource::new(6 * MIB, "video/mp4");
    let plan = ChunkPlan::new(7 * MIB, DEFAULT_CHUNK).expect("plan");
    let error = upload_chunks(
        &fast_http(),
        &upload_url(&server),
        &source,
        &plan,
        "video/mp4",
    )
    .await
    .expect_err("mismatch");
    assert_eq!(error.code, "media_length_mismatch");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(puts(&server).await.is_empty());
}
