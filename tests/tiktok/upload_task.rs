//! `upload_video`: the task is handed to the sink before the first byte, and every failure after
//! `init` carries the publish id.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use relay::error::ErrorClass;
use relay::tiktok::publish::InitRequest;
use relay::tiktok::rules::{Privacy, TikTokOptions};
use relay::tiktok::upload::{
    ChunkPlan, DEFAULT_CHUNK, SinkError, UploadTask, UploadTaskSink, upload_video,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::chunk_upload::MIB;
use crate::support::fast_http;
use crate::support::source::GeneratedSource;
use crate::{ChunkResponder, OnChunk, endpoints, init_answer, json_response, token};

fn options() -> TikTokOptions {
    TikTokOptions {
        privacy: Privacy::SelfOnly,
        disable_comments: true,
        disable_duet: true,
        disable_stitch: true,
        branded_content: false,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    }
}

/// A fake that answers `init` and takes chunks, so one server is both the API and the upload host.
async fn host(mode: OnChunk) -> Arc<MockServer> {
    let server = Arc::new(MockServer::start().await);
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

async fn puts(server: &MockServer) -> usize {
    server
        .received_requests()
        .await
        .expect("recorded")
        .iter()
        .filter(|request| request.method.as_str() == "PUT")
        .count()
}

/// Records what it was given and how many chunks had already been sent when it was asked.
struct Sink {
    server: Arc<MockServer>,
    seen: Mutex<Vec<(UploadTask, usize)>>,
    fail: bool,
}

#[async_trait]
impl UploadTaskSink for Sink {
    async fn task_started(&self, task: &UploadTask) -> Result<(), SinkError> {
        let sent = puts(&self.server).await;
        self.seen
            .lock()
            .expect("seen lock")
            .push((task.clone(), sent));
        if self.fail {
            Err(SinkError::new("disk_full"))
        } else {
            Ok(())
        }
    }
}

fn sink(server: &Arc<MockServer>, fail: bool) -> Sink {
    Sink {
        server: server.clone(),
        seen: Mutex::new(Vec::new()),
        fail,
    }
}

async fn run(
    server: &Arc<MockServer>,
    sink: &Sink,
    size: u64,
) -> Result<String, relay::tiktok::upload::UploadFailure> {
    let plan = ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan");
    let options = options();
    upload_video(
        &fast_http(),
        &endpoints(server),
        &token(),
        &InitRequest {
            title: "x",
            options: &options,
            plan,
        },
        &GeneratedSource::new(size, "video/mp4"),
        "video/mp4",
        sink,
    )
    .await
}

#[tokio::test]
async fn the_task_reaches_the_sink_before_the_first_byte_and_the_publish_id_is_returned() {
    let server = host(OnChunk::Normal).await;
    let sink = sink(&server, false);
    let id = run(&server, &sink, 25 * MIB).await.expect("uploaded");
    assert_eq!(id, "v_pub_file~v2.123456789");
    assert_eq!(puts(&server).await, 2);
    let seen = sink.seen.lock().expect("seen lock");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0.publish_id, id);
    assert_eq!(seen[0].0.video_size, 25 * MIB);
    assert_eq!(
        seen[0].1, 0,
        "no chunk had been sent when the sink was asked"
    );
    assert!(
        !format!("{:?}", seen[0].0).contains("SECRET-UP-1"),
        "the address is a secret"
    );
}

#[tokio::test]
async fn a_sink_that_fails_stops_the_upload_before_any_byte_and_the_failure_has_the_id() {
    let server = host(OnChunk::Normal).await;
    let sink = sink(&server, true);
    let failure = run(&server, &sink, 25 * MIB)
        .await
        .expect_err("the sink failed");
    assert_eq!(failure.error.code, "task_not_saved");
    assert_eq!(failure.error.class, ErrorClass::Retryable);
    assert!(failure.error.nothing_created());
    assert_eq!(
        failure.publish_id.as_deref(),
        Some("v_pub_file~v2.123456789")
    );
    assert_eq!(puts(&server).await, 0, "no byte may leave");
}

#[tokio::test]
async fn a_chunk_failure_carries_the_publish_id_so_the_status_can_be_read() {
    for status in [403u16, 416] {
        let server = host(OnChunk::FailChunk { first: 0, status }).await;
        let sink = sink(&server, false);
        let failure = run(&server, &sink, 25 * MIB)
            .await
            .expect_err("a chunk fails");
        assert_eq!(failure.error.class, ErrorClass::OutcomeUnknown, "{status}");
        assert_eq!(
            failure.publish_id.as_deref(),
            Some("v_pub_file~v2.123456789"),
            "{status}"
        );
        assert!(!failure.to_string().is_empty());
    }
}

#[tokio::test]
async fn a_failed_init_has_no_publish_id() {
    let server = Arc::new(MockServer::start().await);
    Mock::given(method("POST"))
        .respond_with(json_response(
            400,
            serde_json::json!({"error": {"code": "invalid_param", "message": "x"}}),
        ))
        .mount(&server)
        .await;
    let sink = sink(&server, false);
    let failure = run(&server, &sink, 25 * MIB).await.expect_err("init fails");
    assert_eq!(failure.publish_id, None);
    assert!(
        sink.seen.lock().expect("seen lock").is_empty(),
        "no task, nothing to keep"
    );
}
