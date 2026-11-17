//! The five cases of the previous implementation's `FILE_UPLOAD` patch, re-expressed against the
//! Rust client: init plus chunks, with the fake serving both.

use relay::error::ErrorClass;
use relay::secret::Secret;
use relay::tiktok::publish::{InitRequest, init_video};
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK, upload_chunks};
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request};

use crate::chunk_upload::{Lying, MIB, puts};
use crate::init_video::options;
use crate::support::fast_http;
use crate::support::source::{GeneratedSource, matches_pattern};
use crate::{
    ChunkResponder, OnChunk, endpoints, header, init_answer, json_response, parse_range, token,
};

/// A fake with an `init` endpoint and an upload host on the same server.
async fn tiktok(mode: OnChunk) -> MockServer {
    let server = MockServer::start().await;
    let upload = format!("{}/upload/abc?upload_id=SECRET-UP-1", server.uri());
    Mock::given(method("POST"))
        .and(path("/v2/post/publish/video/init/"))
        .respond_with(json_response(200, init_answer(&upload)))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/abc"))
        .respond_with(ChunkResponder::new(mode))
        .mount(&server)
        .await;
    server
}

async fn inits(server: &MockServer) -> Vec<Request> {
    server
        .received_requests()
        .await
        .expect("recorded")
        .into_iter()
        .filter(|request| request.url.path().ends_with("/video/init/"))
        .collect()
}

/// init, then the chunks, as the adapter does it.
async fn publish(
    server: &MockServer,
    declared: u64,
    source: &dyn relay::media::MediaSource,
) -> Result<(), relay::error::SdkError> {
    let options = options();
    let plan = ChunkPlan::new(declared, DEFAULT_CHUNK).expect("plan");
    let init = init_video(
        &fast_http(),
        &endpoints(server),
        &token(),
        &InitRequest {
            title: "caption",
            options: &options,
            plan,
        },
    )
    .await
    .expect("init");
    let url: &Secret<String> = &init.upload_url;
    upload_chunks(&fast_http(), url, source, &plan, "video/mp4").await
}

#[tokio::test]
async fn q_k8_25_mib_is_chunked_with_contiguous_ranges_and_one_init() {
    let server = tiktok(OnChunk::Normal).await;
    let size = 25 * MIB;
    publish(&server, size, &GeneratedSource::new(size, "video/mp4"))
        .await
        .expect("published");

    let sent_inits = inits(&server).await;
    assert_eq!(sent_inits.len(), 1);
    let body: Value = serde_json::from_slice(&sent_inits[0].body).expect("json");
    let info = &body["source_info"];
    assert_eq!(info["source"], "FILE_UPLOAD");
    assert_eq!(info["video_size"], 26_214_400);
    let chunk = info["chunk_size"].as_u64().expect("chunk_size");
    let count = info["total_chunk_count"].as_u64().expect("count");
    assert_eq!(count, size / chunk);

    let sent = puts(&server).await;
    assert_eq!(sent.len() as u64, count);
    let mut next = 0;
    for request in &sent {
        let (first, last, total) = parse_range(&header(request, "content-range"));
        assert_eq!(first, next);
        assert_eq!(total, size);
        assert_eq!(request.body.len() as u64, last - first + 1);
        assert!(matches_pattern(&request.body, first));
        next = last + 1;
    }
    assert_eq!(next, size);
    // The largest body held is one planned chunk; the last one takes the remainder.
    let largest = sent.iter().map(|r| r.body.len() as u64).max().expect("max");
    assert_eq!(largest, size - chunk * (count - 1));
    assert!(largest < 2 * chunk);
}

#[tokio::test]
async fn q_k8_blob_like_small_file_is_one_chunk() {
    let server = tiktok(OnChunk::Normal).await;
    let size = 6 * MIB;
    publish(&server, size, &GeneratedSource::new(size, "video/mp4"))
        .await
        .expect("published");
    let sent = puts(&server).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(
        header(&sent[0], "content-range"),
        format!("bytes 0-{}/{}", size - 1, size)
    );
}

#[tokio::test]
async fn q_k8_chunk_500_ends_unknown_and_never_sends_a_second_init() {
    let server = tiktok(OnChunk::FailChunk {
        first: 0,
        status: 500,
    })
    .await;
    let size = 25 * MIB;
    let error = publish(&server, size, &GeneratedSource::new(size, "video/mp4"))
        .await
        .expect_err("the chunk never works");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(inits(&server).await.len(), 1);
    assert_eq!(
        puts(&server).await.len(),
        3,
        "the same chunk, at most twice more"
    );
}

#[tokio::test]
async fn q_k8_wrong_stream_length_fails_before_the_last_chunk() {
    let declared = 25 * MIB;
    for actual in [declared - MIB, declared + MIB] {
        let server = tiktok(OnChunk::Normal).await;
        let source = Lying {
            declared,
            inner: GeneratedSource::new(actual, "video/mp4"),
        };
        let error = publish(&server, declared, &source)
            .await
            .expect_err("the stream is not the declared size");
        assert_eq!(error.code, "media_length_mismatch", "{actual}");
        assert_eq!(error.class, ErrorClass::RuleRefused);
        assert!(error.nothing_created());
        assert_eq!(
            puts(&server).await.len(),
            1,
            "only the first chunk left; the last one was never sent ({actual})"
        );
        assert_eq!(inits(&server).await.len(), 1);
    }
}
