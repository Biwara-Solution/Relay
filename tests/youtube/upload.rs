//! Y5 to Y8: the resumable upload against a fake that follows the documented protocol.

use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use relay::clock::SystemClock;
use relay::error::{ErrorClass, Phase, SdkError};
use relay::secret::Secret;
use relay::youtube::{
    CHUNK_ALIGN, DEFAULT_CHUNK, MAX_RESUMES, Privacy, UploadOutcome, UploadProgress, UploadRequest,
    UploadSession, YouTube, YouTubeEndpoints,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::data::{assert_no_secrets, bearer, fixture, query_of, token};
use crate::fake::{Fake, Fault, RecordingSink, StatusFault, UPLOAD_ID};
use crate::support::fast_http;
use crate::support::serve_then_vanish;
use crate::support::source::{GeneratedSource, ScriptedSource, Step};

const KIB: u64 = 1024;
const CHUNK: u64 = 256 * KIB;

struct World {
    fake: Fake,
    log: Arc<Mutex<Vec<String>>>,
    yt: YouTube,
}

async fn world() -> World {
    let log = Arc::new(Mutex::new(Vec::new()));
    let fake = Fake::start(log.clone()).await;
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&fake.origin()),
        Arc::new(SystemClock),
    );
    World { fake, log, yt }
}

impl World {
    fn log(&self) -> Vec<String> {
        self.log.lock().expect("log lock").clone()
    }

    fn sink(&self) -> RecordingSink {
        RecordingSink::new(self.log.clone())
    }

    async fn upload(&self, size: u64, sink: &RecordingSink) -> Result<UploadOutcome, SdkError> {
        self.yt
            .upload_video(
                &token(),
                &request(),
                &GeneratedSource::new(size, "video/mp4"),
                sink,
                CHUNK,
            )
            .await
    }
}

fn request() -> UploadRequest {
    UploadRequest {
        title: "Hi".to_string(),
        description: "Hello".to_string(),
        privacy: Privacy::Public,
        made_for_kids: false,
        tags: Vec::new(),
        mime: "video/mp4".to_string(),
    }
}

fn done() -> UploadOutcome {
    UploadOutcome::Done {
        video_id: "vid-1".to_string(),
    }
}

fn reset(keep: u64) -> Fault {
    Fault::Reset { keep }
}

fn reply(status: u16, fixture_name: &str) -> Fault {
    Fault::Reply {
        status,
        body: fixture(fixture_name),
        keep: 0,
    }
}

fn clean(world: &World) {
    world.fake.seen(|seen| {
        assert_eq!(
            seen.gaps, 0,
            "a chunk did not start where the stored bytes end"
        );
        assert!(!seen.wrong_bytes, "the stored bytes are not the file");
        assert!(seen.other.is_empty(), "{:?}", seen.other);
    });
}

fn session_of(world: &World, size: u64) -> UploadSession {
    UploadSession {
        url: Secret::new(format!(
            "{}/session/s1?upload_id={UPLOAD_ID}",
            world.fake.origin()
        )),
        size,
        mime: "video/mp4".to_string(),
        started_at: Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap(),
    }
}

#[tokio::test]
async fn q_y5_session_saved_before_first_byte() {
    let w = world().await;
    let sink = w.sink();
    let size = 3 * CHUNK + 1000;
    assert_eq!(w.upload(size, &sink).await.expect("uploaded"), done());

    let log = w.log();
    let head: Vec<&str> = log.iter().take(3).map(String::as_str).collect();
    assert_eq!(head, ["init", "sink", "chunk:0-262143"]);

    let inits = w.fake.inits();
    assert_eq!(inits.len(), 1);
    let init = &inits[0];
    assert_eq!(init.header("authorization"), Some(bearer().as_str()));
    assert_eq!(
        init.header("content-type"),
        Some("application/json; charset=UTF-8")
    );
    assert_eq!(
        init.header("x-upload-content-length"),
        Some(size.to_string().as_str())
    );
    assert_eq!(init.header("x-upload-content-type"), Some("video/mp4"));
    let query = query_of(&init.path_and_query);
    assert_eq!(
        query.get("uploadType").map(String::as_str),
        Some("resumable")
    );
    assert_eq!(
        query.get("part").map(String::as_str),
        Some("snippet,status")
    );
    assert_eq!(
        init.body,
        serde_json::json!({
            "snippet": { "title": "Hi", "description": "Hello" },
            "status": { "privacyStatus": "public", "selfDeclaredMadeForKids": false }
        })
    );

    let sessions = sink.sessions.lock().expect("sessions lock");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].size, size);
    assert_eq!(sessions[0].mime, "video/mp4");
    assert!(sessions[0].url.expose().contains(UPLOAD_ID));
    assert_no_secrets(&format!("{:?}", sessions[0]));
    clean(&w);
}

#[tokio::test]
async fn q_y5_the_privacy_is_always_sent() {
    for privacy in [Privacy::Public, Privacy::Unlisted, Privacy::Private] {
        let w = world().await;
        let mut req = request();
        req.privacy = privacy;
        req.made_for_kids = true;
        w.yt.upload_video(
            &token(),
            &req,
            &GeneratedSource::new(1000, "video/mp4"),
            &w.sink(),
            CHUNK,
        )
        .await
        .expect("uploaded");
        let init = &w.fake.inits()[0];
        assert_eq!(init.body["status"]["privacyStatus"], privacy.as_str());
        assert_eq!(init.body["status"]["selfDeclaredMadeForKids"], true);
    }
}

#[tokio::test]
async fn q_y5_a_sink_that_fails_aborts_with_nothing_created() {
    let w = world().await;
    let sink = RecordingSink::failing(w.log.clone());
    let error = w.upload(2 * CHUNK, &sink).await.unwrap_err();
    assert_eq!(error.code, "session_not_saved");
    assert_eq!(error.phase, Phase::Upload);
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert!(w.fake.chunks().is_empty(), "no byte may leave");
    assert_eq!(w.log(), ["init", "sink"]);
}

#[tokio::test]
async fn q_y5_an_answer_without_an_upload_address_sends_nothing() {
    let w = world().await;
    w.fake
        .script(|s| s.init_reply = Some((200, "{}".to_string())));
    let sink = w.sink();
    let error = w.upload(2 * CHUNK, &sink).await.unwrap_err();
    assert_eq!(error.code, "session_uri_missing");
    assert!(error.nothing_created());
    assert!(!w.log().contains(&"sink".to_string()));
    assert!(w.fake.chunks().is_empty());
}

#[tokio::test]
async fn q_y5_init_refusals_are_classified_and_leak_nothing() {
    let cases = [
        (
            401,
            "error_auth_with_secrets.json",
            ErrorClass::AuthExpired,
            "auth_error",
        ),
        (
            403,
            "error_quota.json",
            ErrorClass::RateLimited,
            "quota_exceeded",
        ),
        (
            403,
            "error_forbidden.json",
            ErrorClass::RuleRefused,
            "forbidden",
        ),
        (
            400,
            "error_invalid_metadata.json",
            ErrorClass::RuleRefused,
            "invalid_video_metadata",
        ),
    ];
    for (status, body, class, code) in cases {
        let w = world().await;
        w.fake
            .script(|s| s.init_reply = Some((status, fixture(body))));
        let sink = w.sink();
        let error = w.upload(2 * CHUNK, &sink).await.unwrap_err();
        assert_eq!(error.class, class, "{status} {code}");
        assert_eq!(error.code, code);
        assert_eq!(error.status, Some(status));
        assert!(error.nothing_created());
        assert_eq!(w.fake.inits().len(), 1, "a refusal is not repeated");
        assert_no_secrets(&error.to_string());
        assert_no_secrets(&format!("{error:?}"));
        assert!(sink.sessions.lock().expect("sessions lock").is_empty());
    }
}

#[tokio::test]
async fn q_y5_a_server_error_on_init_is_retried_because_nothing_exists_yet() {
    let w = world().await;
    w.fake
        .script(|s| s.init_reply = Some((500, fixture("error_backend.json"))));
    let sink = w.sink();
    let error = w.upload(2 * CHUNK, &sink).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(w.fake.inits().len(), 3);
    assert!(sink.sessions.lock().expect("sessions lock").is_empty());
}

#[tokio::test]
async fn q_y6_chunk_arithmetic_headers_and_308_range() {
    assert_eq!(DEFAULT_CHUNK, 8 * 1024 * 1024);
    assert!(DEFAULT_CHUNK.is_multiple_of(CHUNK_ALIGN));

    let w = world().await;
    let size = 3 * CHUNK + 1000;
    assert_eq!(w.upload(size, &w.sink()).await.expect("uploaded"), done());
    let chunks = w.fake.chunks();
    assert_eq!(chunks.len(), 4);
    for (index, chunk) in chunks.iter().enumerate() {
        let len = if index < 3 { CHUNK } else { 1000 };
        assert_eq!(chunk.first, index as u64 * CHUNK, "contiguous");
        assert_eq!(chunk.last, chunk.first + len - 1);
        assert_eq!(chunk.len as u64, len);
        assert_eq!(chunk.total, size);
        assert_eq!(
            chunk.content_length.as_deref(),
            Some(len.to_string().as_str())
        );
        assert_eq!(
            chunk.content_range,
            format!("bytes {}-{}/{size}", chunk.first, chunk.last)
        );
        assert_eq!(chunk.content_type.as_deref(), Some("video/mp4"));
        assert_eq!(chunk.authorization.as_deref(), Some(bearer().as_str()));
        if index < 3 {
            assert!(len.is_multiple_of(CHUNK_ALIGN), "a multiple of 256 KiB");
        }
    }
    let largest = chunks.iter().map(|c| c.len).max().expect("chunks");
    assert_eq!(largest as u64, CHUNK, "the largest body is the chunk size");
    w.fake.seen(|seen| assert_eq!(seen.stored, size));
    assert!(
        w.fake.statuses().is_empty(),
        "no status query on a clean run"
    );
    clean(&w);
}

#[tokio::test]
async fn q_y6_sizes_at_the_edges() {
    // An exact multiple: the last chunk is as long as the others.
    let w = world().await;
    assert_eq!(
        w.upload(2 * CHUNK, &w.sink()).await.expect("uploaded"),
        done()
    );
    assert_eq!(w.fake.ranges(), [(0, CHUNK - 1), (CHUNK, 2 * CHUNK - 1)]);
    // Less than one chunk: one request, and it is the last.
    let w = world().await;
    assert_eq!(w.upload(1000, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(w.fake.ranges(), [(0, 999)]);
    // A one-byte file.
    let w = world().await;
    assert_eq!(w.upload(1, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(w.fake.ranges(), [(0, 0)]);
    // 200 is accepted as well as 201 for the completion answer.
    let w = world().await;
    w.fake.script(|s| s.video_status = 200);
    assert_eq!(
        w.upload(CHUNK + 5, &w.sink()).await.expect("uploaded"),
        done()
    );
}

#[tokio::test]
async fn q_y6_a_bad_chunk_size_or_an_empty_file_sends_nothing() {
    let w = world().await;
    for chunk in [0, CHUNK + 1, CHUNK - 1, 1000] {
        let error =
            w.yt.upload_video(
                &token(),
                &request(),
                &GeneratedSource::new(1000, "video/mp4"),
                &w.sink(),
                chunk,
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "bad_chunk_size");
        assert!(error.nothing_created());
    }
    let error = w.upload(0, &w.sink()).await.unwrap_err();
    assert_eq!(error.code, "empty_media");
    assert!(w.fake.inits().is_empty(), "not one request");
}

#[tokio::test]
async fn q_y6_server_stored_less_than_sent_continues_from_range() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(0, Fault::Partial { keep: 1000 })));
    let size = 2 * CHUNK + 10;
    assert_eq!(w.upload(size, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(
        w.fake.ranges(),
        [
            (0, CHUNK - 1),
            (1000, CHUNK + 999),
            (CHUNK + 1000, size - 1)
        ]
    );
    assert!(w.fake.statuses().is_empty(), "a 308 is not a failure");
    clean(&w);
}

#[tokio::test]
async fn q_y6_server_forgetting_older_bytes_rereads_the_source() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, Fault::Forget { to: 100 })));
    let size = 4 * CHUNK;
    assert_eq!(w.upload(size, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(
        w.fake.ranges(),
        [
            (0, CHUNK - 1),
            (CHUNK, 2 * CHUNK - 1),
            (100, CHUNK + 99),
            (CHUNK + 100, 2 * CHUNK + 99),
            (2 * CHUNK + 100, 3 * CHUNK + 99),
            (3 * CHUNK + 100, size - 1),
        ]
    );
    clean(&w);
}

#[tokio::test]
async fn q_y6_all_bytes_stored_without_a_video_is_stored_and_can_be_asked() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, Fault::NoVideoYet)));
    let sink = w.sink();
    let size = 2 * CHUNK;
    let outcome = w.upload(size, &sink).await.expect("not an error");
    let UploadOutcome::Stored { session } = outcome else {
        panic!("expected Stored, got {outcome:?}");
    };
    assert_eq!(session.size, size);
    // Asked again, the fake knows every byte and answers with the video.
    let progress =
        w.yt.query_upload(&token(), &session)
            .await
            .expect("progress");
    assert_eq!(
        progress,
        UploadProgress::Complete {
            video_id: "vid-1".to_string()
        }
    );
}

#[tokio::test]
async fn q_y6_a_stream_that_does_not_match_its_size_never_sends_the_last_chunk() {
    // Shorter than declared: the third chunk cannot be read.
    let w = world().await;
    let short = ScriptedSource::new(
        3 * CHUNK,
        vec![Step::Data(vec![1; (2 * CHUNK + 500) as usize])],
    );
    let error =
        w.yt.upload_video(&token(), &request(), &short, &w.sink(), CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "media_length_mismatch");
    assert!(error.nothing_created());
    assert_eq!(w.fake.chunks().len(), 2);

    // Longer than declared: the last chunk is held back until the end of the stream is proven.
    let w = world().await;
    let long = ScriptedSource::new(
        2 * CHUNK,
        vec![Step::Data(vec![1; (2 * CHUNK + 5) as usize])],
    );
    let error =
        w.yt.upload_video(&token(), &request(), &long, &w.sink(), CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "media_length_mismatch");
    assert!(error.nothing_created());
    assert_eq!(w.fake.chunks().len(), 1, "the last chunk was not sent");

    // A stream that fails: nothing was sent that could finish the upload.
    let w = world().await;
    let broken = ScriptedSource::new(
        3 * CHUNK,
        vec![Step::Data(vec![1; CHUNK as usize]), Step::Fail("disk")],
    );
    let error =
        w.yt.upload_video(&token(), &request(), &broken, &w.sink(), CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "media_unreadable");
    assert!(error.nothing_created());
    assert_eq!(w.fake.chunks().len(), 1);
}

#[tokio::test]
async fn q_y7_a_source_that_fails_after_an_open_outcome_leaves_the_outcome_open() {
    // The second chunk is cut off after half of it landed, so the upload resumes in the middle of
    // it and has to read the rest from the source. The source fails there: the video may exist,
    // so the outcome stays open and the code says why the source was not read.
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reset(CHUNK / 2))));
    let broken = ScriptedSource::new(
        4 * CHUNK,
        vec![
            Step::Data(vec![1; (2 * CHUNK) as usize]),
            Step::Fail("disk"),
        ],
    );
    let error =
        w.yt.upload_video(&token(), &request(), &broken, &w.sink(), CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "media_unreadable");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.phase, Phase::Commit);
    assert!(!error.nothing_created());
    assert_eq!(
        w.fake.chunks().len(),
        2,
        "nothing was sent after the failure"
    );
}

#[tokio::test]
async fn q_y7_a_source_that_ends_early_after_an_open_outcome_is_unknown_too() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reset(CHUNK / 2))));
    // Declared 4 chunks; the stream ends 100 bytes after the second one.
    let short = ScriptedSource::new(
        4 * CHUNK,
        vec![Step::Data(vec![1; (2 * CHUNK + 100) as usize])],
    );
    let error =
        w.yt.upload_video(&token(), &request(), &short, &w.sink(), CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "media_length_mismatch");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.phase, Phase::Commit);
    assert!(!error.nothing_created());
    assert_eq!(w.fake.chunks().len(), 2);
}

#[tokio::test]
async fn q_y5_a_non_success_answer_below_400_to_the_session_request_sends_nothing() {
    // A 304 is not an error status for the HTTP layer and not a success for the upload: it is an
    // unexpected answer, and no byte leaves.
    let w = world().await;
    w.fake.script(|s| s.init_reply = Some((304, String::new())));
    let sink = w.sink();
    let error = w.upload(2 * CHUNK, &sink).await.unwrap_err();
    assert_eq!(error.status, Some(304));
    assert!(error.nothing_created());
    assert!(w.fake.chunks().is_empty(), "no byte may leave");
    assert!(sink.sessions.lock().expect("sessions lock").is_empty());
    assert!(!w.log().contains(&"sink".to_string()));
}

#[tokio::test]
async fn q_y7_connection_reset_status_query_then_resume() {
    // The chunk landed, the answer did not: the status query says so and the upload goes on.
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reset(CHUNK))));
    let size = 4 * CHUNK;
    assert_eq!(w.upload(size, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(
        w.fake.ranges(),
        [
            (0, CHUNK - 1),
            (CHUNK, 2 * CHUNK - 1),
            (2 * CHUNK, 3 * CHUNK - 1),
            (3 * CHUNK, size - 1),
        ]
    );
    let statuses = w.fake.statuses();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].content_length.as_deref(), Some("0"));
    assert_eq!(
        statuses[0].content_range.as_deref(),
        Some(format!("bytes */{size}").as_str())
    );
    assert_eq!(statuses[0].body_len, 0);
    assert_eq!(
        statuses[0].authorization.as_deref(),
        Some(bearer().as_str())
    );
    let log = w.log();
    let order: Vec<&str> = log.iter().map(String::as_str).collect();
    assert_eq!(
        order,
        [
            "init",
            "sink",
            "chunk:0-262143",
            "chunk:262144-524287",
            "status",
            "chunk:524288-786431",
            "chunk:786432-1048575",
        ]
    );
    clean(&w);

    // Nothing of the chunk landed: the same range is sent again, from the held bytes.
    let w = world().await;
    w.fake.script(|s| drop(s.chunk_faults.insert(1, reset(0))));
    assert_eq!(w.upload(size, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(
        w.fake.ranges(),
        [
            (0, CHUNK - 1),
            (CHUNK, 2 * CHUNK - 1),
            (CHUNK, 2 * CHUNK - 1),
            (2 * CHUNK, 3 * CHUNK - 1),
            (3 * CHUNK, size - 1),
        ]
    );
    clean(&w);

    // Half of the chunk landed: the upload continues in the middle of it.
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reset(CHUNK / 2))));
    assert_eq!(w.upload(size, &w.sink()).await.expect("uploaded"), done());
    assert_eq!(w.fake.ranges()[2].0, CHUNK + CHUNK / 2);
    clean(&w);
}

#[tokio::test]
async fn q_y7_a_final_chunk_that_landed_is_found_by_the_status_query_not_sent_twice() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reset(CHUNK))));
    assert_eq!(
        w.upload(2 * CHUNK, &w.sink()).await.expect("uploaded"),
        done()
    );
    assert_eq!(w.fake.chunks().len(), 2, "the last chunk went out once");
    assert_eq!(w.fake.statuses().len(), 1);
}

#[tokio::test]
async fn q_y7_three_failed_resumes_end_unknown_with_the_session() {
    assert_eq!(MAX_RESUMES, 3);
    let w = world().await;
    w.fake.script(|s| s.all_chunks = Some(reset(0)));
    let sink = w.sink();
    let error = w.upload(3 * CHUNK, &sink).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.phase, Phase::Commit);
    assert!(!error.nothing_created());
    assert_eq!(error.status, None);
    assert_eq!(w.fake.chunks().len(), 4, "the first try and three resumes");
    assert_eq!(w.fake.statuses().len(), 3);
    assert_eq!(sink.sessions.lock().expect("sessions lock").len(), 1);
    assert_no_secrets(&error.to_string());
    assert_no_secrets(&format!("{error:?}"));
}

#[tokio::test]
async fn q_y7_progress_resets_the_count_of_failed_resumes() {
    let w = world().await;
    w.fake.script(|s| {
        for index in [1, 2, 3, 5, 6, 7] {
            s.chunk_faults.insert(index, reset(0));
        }
    });
    assert_eq!(
        w.upload(5 * CHUNK, &w.sink()).await.expect("uploaded"),
        done()
    );
    assert_eq!(w.fake.chunks().len(), 11);
    assert_eq!(w.fake.statuses().len(), 6);
    clean(&w);
}

#[tokio::test]
async fn q_y7_a_500_on_the_last_chunk_is_asked_about_then_sent_once_more() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reply(500, "error_backend.json"))));
    assert_eq!(
        w.upload(2 * CHUNK, &w.sink()).await.expect("uploaded"),
        done()
    );
    assert_eq!(
        w.fake.ranges(),
        [
            (0, CHUNK - 1),
            (CHUNK, 2 * CHUNK - 1),
            (CHUNK, 2 * CHUNK - 1)
        ]
    );
    assert_eq!(w.fake.statuses().len(), 1);
    clean(&w);
}

#[tokio::test]
async fn q_y7_a_500_on_the_last_chunk_and_no_answer_to_the_query_is_unknown_after_one_request() {
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults.insert(1, reply(500, "error_backend.json"));
        s.all_status = Some(StatusFault::Reply {
            status: 503,
            body: fixture("error_backend.json"),
        });
    });
    let sink = w.sink();
    let error = w.upload(2 * CHUNK, &sink).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    let last_chunk_requests = w
        .fake
        .ranges()
        .iter()
        .filter(|(first, _)| *first == CHUNK)
        .count();
    assert_eq!(last_chunk_requests, 1, "the last chunk is not sent blind");
    assert!(!w.fake.statuses().is_empty());
}

#[tokio::test]
async fn q_y7_a_status_query_that_loses_the_connection_is_unknown_too() {
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults.insert(1, reset(0));
        s.all_status = Some(StatusFault::Reset);
    });
    let error = w.upload(2 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    assert_eq!(w.fake.chunks().len(), 2, "no chunk is sent blind");
}

#[tokio::test]
async fn q_y7_a_500_and_then_a_host_that_is_gone_is_unknown_never_not_sent() {
    // The init works, the chunk answers 500 (its bytes may be stored), and the host is gone for
    // the status query: after bytes were sent no transport failure may read as "nothing sent".
    let location = format!("http://{{addr}}/session/s1?upload_id={UPLOAD_ID}");
    let addr = serve_then_vanish(&[(200, &[("location", location.as_str())]), (500, &[])]);
    let yt = YouTube::new(
        fast_http(),
        YouTubeEndpoints::at(&format!("http://{addr}")),
        Arc::new(SystemClock),
    );
    let sink = RecordingSink::new(Arc::new(Mutex::new(Vec::new())));
    let error = yt
        .upload_video(
            &token(),
            &request(),
            &GeneratedSource::new(1000, "video/mp4"),
            &sink,
            CHUNK,
        )
        .await
        .expect_err("the host is gone");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.connect_failed);
    assert!(!error.nothing_created());
    assert_eq!(error.phase, Phase::Commit);
    assert_no_secrets(&format!("{error} {error:?}"));
}

#[tokio::test]
async fn q_y5_a_session_address_on_a_foreign_host_never_gets_the_token() {
    for hostile in [
        "http://evil.example/s",
        "https://evil.example/s",
        "https://googleapis.com.evil.example/s",
        "https://127.0.0.1/s",
        "https://[::1]/s",
        "http://169.254.169.254/s",
        "userinfo",
    ] {
        let server = MockServer::start().await;
        let location = if hostile == "userinfo" {
            let base = server.uri().replacen("http://", "http://user:pw@", 1);
            format!("{base}/session/s1?upload_id={UPLOAD_ID}")
        } else {
            format!("{hostile}?upload_id={UPLOAD_ID}")
        };
        let answer = ResponseTemplate::new(200).insert_header("location", location.as_str());
        Mock::given(method("POST"))
            .and(path("/upload/youtube/v3/videos"))
            .respond_with(answer)
            .mount(&server)
            .await;
        let yt = YouTube::new(
            fast_http(),
            YouTubeEndpoints::at(&server.uri()),
            Arc::new(SystemClock),
        );
        let sink = RecordingSink::new(Arc::new(Mutex::new(Vec::new())));
        let error = yt
            .upload_video(
                &token(),
                &request(),
                &GeneratedSource::new(1000, "video/mp4"),
                &sink,
                CHUNK,
            )
            .await
            .expect_err("the address is refused");
        assert_eq!(error.code, "upload_url_untrusted", "{hostile}");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{hostile}");
        assert_eq!(error.phase, Phase::Upload);
        assert!(error.nothing_created(), "{hostile}");
        let text = format!("{error} {error:?}");
        assert!(
            !text.contains(UPLOAD_ID) && !text.contains("evil"),
            "{text}"
        );
        assert_no_secrets(&text);
        assert!(sink.sessions.lock().expect("sessions").is_empty());
        // Only the init request was made: no chunk, so the token went nowhere.
        let requests = server.received_requests().await.expect("recorded");
        assert_eq!(requests.len(), 1, "{hostile}");
    }
}

#[tokio::test]
async fn q_y7_a_saved_session_on_a_foreign_host_is_not_asked() {
    let w = world().await;
    let mut session = session_of(&w, 1000);
    session.url = Secret::new(format!("https://evil.example/s?upload_id={UPLOAD_ID}"));
    let asked = w.yt.query_upload(&token(), &session).await;
    let error = asked.expect_err("refused");
    assert_eq!(error.code, "upload_url_untrusted");
    assert!(error.nothing_created());
    assert!(w.fake.statuses().is_empty());
}

#[tokio::test]
async fn q_y7_a_500_that_never_stops_ends_unknown_after_the_resumes() {
    let w = world().await;
    w.fake
        .script(|s| s.all_chunks = Some(reply(500, "error_backend.json")));
    let error = w.upload(1000, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.status, Some(500));
    assert_eq!(error.code, "backend_error");
    assert_eq!(w.fake.chunks().len(), 4);
    assert_eq!(w.fake.statuses().len(), 3);
}

#[tokio::test]
async fn q_y7_other_failures_are_permanent_and_not_resumed() {
    // A 5xx outside 500, 502, 503, 504 is permanent, but a chunk may have landed: unknown.
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults.insert(
            1,
            Fault::Reply {
                status: 501,
                body: "{}".to_string(),
                keep: 0,
            },
        );
    });
    let error = w.upload(2 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.status, Some(501));
    assert!(w.fake.statuses().is_empty());

    // A refusal of the chunk: nothing was created.
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults
            .insert(1, reply(400, "error_invalid_metadata.json"));
    });
    let error = w.upload(2 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.nothing_created());
    assert!(w.fake.statuses().is_empty());

    // A quota answer.
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, reply(403, "error_quota.json"))));
    let error = w.upload(2 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.code, "quota_exceeded");

    // The access token ran out during a long upload: the account is not blamed.
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults
            .insert(1, reply(401, "error_auth_with_secrets.json"));
    });
    let error = w.upload(2 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.code, "access_token_expired");
    assert_eq!(error.status, Some(401));
    assert_no_secrets(&error.to_string());
}

#[tokio::test]
async fn q_y8_404_never_starts_a_new_session() {
    let w = world().await;
    w.fake
        .script(|s| drop(s.chunk_faults.insert(1, Fault::Gone)));
    let error = w.upload(3 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(error.code, "session_expired");
    assert_eq!(error.status, Some(404));
    assert!(!error.nothing_created());
    assert_eq!(w.fake.inits().len(), 1, "exactly one init request");
    assert!(w.fake.statuses().is_empty());

    // The session found gone by the status query after a reset: the same.
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults.insert(1, reset(0));
        s.all_status = Some(StatusFault::Reply {
            status: 404,
            body: "{}".to_string(),
        });
    });
    let error = w.upload(3 * CHUNK, &w.sink()).await.unwrap_err();
    assert_eq!(error.code, "session_expired");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert_eq!(w.fake.inits().len(), 1);
}

#[tokio::test]
async fn q_y7_query_upload_reads_the_session_without_sending_bytes() {
    let w = world().await;
    w.fake.script(|s| {
        s.chunk_faults
            .insert(1, reply(400, "error_invalid_metadata.json"));
    });
    let sink = w.sink();
    let size = 3 * CHUNK;
    w.upload(size, &sink).await.unwrap_err();
    let session = sink.sessions.lock().expect("sessions lock")[0].clone();

    // One chunk is stored.
    assert_eq!(
        w.yt.query_upload(&token(), &session)
            .await
            .expect("progress"),
        UploadProgress::Incomplete { received: CHUNK }
    );
    // Nothing stored: no Range header.
    let fresh = world().await;
    assert_eq!(
        fresh
            .yt
            .query_upload(&token(), &session_of(&fresh, size))
            .await
            .expect("progress"),
        UploadProgress::Incomplete { received: 0 }
    );
    // The completion answer of a finished upload.
    w.fake.script(|s| {
        s.all_status = Some(StatusFault::Reply {
            status: 200,
            body: fixture("y5_video_created.json"),
        });
    });
    assert_eq!(
        w.yt.query_upload(&token(), &session)
            .await
            .expect("progress"),
        UploadProgress::Complete {
            video_id: "vid-1".to_string()
        }
    );
    // A session that is gone.
    w.fake.script(|s| {
        s.all_status = Some(StatusFault::Reply {
            status: 404,
            body: "{}".to_string(),
        });
    });
    assert_eq!(
        w.yt.query_upload(&token(), &session)
            .await
            .expect("progress"),
        UploadProgress::Expired
    );
    // Only empty PUTs were sent by the queries.
    assert!(w.fake.statuses().iter().all(|s| s.body_len == 0));
    assert_eq!(w.fake.chunks().len(), 2);
}

#[tokio::test]
async fn q_y7_a_saved_session_is_resumed_from_what_youtube_holds() {
    let w = world().await;
    let size = 4 * CHUNK;
    // The first run stores chunk 0 and ends when chunk 1 is refused.
    w.fake.script(|s| {
        s.chunk_faults
            .insert(1, reply(400, "error_invalid_metadata.json"));
    });
    let sink = w.sink();
    w.upload(size, &sink).await.unwrap_err();
    let session = sink.sessions.lock().expect("sessions lock")[0].clone();

    // A new process with the saved session: the fault is gone, the session continues.
    w.fake.script(|s| s.chunk_faults.clear());
    let media = GeneratedSource::new(size, "video/mp4");
    let outcome =
        w.yt.resume_upload(&token(), &session, &media, CHUNK)
            .await
            .expect("resumed");
    assert_eq!(outcome, done());
    let ranges = w.fake.ranges();
    assert_eq!(
        &ranges[ranges.len() - 3..],
        [
            (CHUNK, 2 * CHUNK - 1),
            (2 * CHUNK, 3 * CHUNK - 1),
            (3 * CHUNK, size - 1)
        ],
        "the resume sends only what YouTube does not hold"
    );
    assert_eq!(w.fake.inits().len(), 1, "no second session is started");
    assert_eq!(sink.sessions.lock().expect("sessions lock").len(), 1);
    clean(&w);
}

#[tokio::test]
async fn q_y7_resuming_a_finished_or_vanished_session_sends_no_byte() {
    let w = world().await;
    let size = 3 * CHUNK;
    let session = session_of(&w, size);
    let media = GeneratedSource::new(size, "video/mp4");

    // The upload had in fact finished: the answer is the video.
    w.fake.script(|s| {
        s.all_status = Some(StatusFault::Reply {
            status: 200,
            body: fixture("y5_video_created.json"),
        });
    });
    assert_eq!(
        w.yt.resume_upload(&token(), &session, &media, CHUNK)
            .await
            .expect("finished"),
        done()
    );

    // The session is gone: unknown, never a new session.
    w.fake.script(|s| {
        s.all_status = Some(StatusFault::Reply {
            status: 404,
            body: "{}".to_string(),
        });
    });
    let error =
        w.yt.resume_upload(&token(), &session, &media, CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "session_expired");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
    assert!(w.fake.chunks().is_empty(), "no byte was sent");
    assert!(w.fake.inits().is_empty(), "no new session was started");
}

#[tokio::test]
async fn q_y7_resuming_with_another_file_or_a_bad_chunk_size_asks_nothing() {
    let w = world().await;
    let session = session_of(&w, 3 * CHUNK);
    let other = GeneratedSource::new(2 * CHUNK, "video/mp4");
    let error =
        w.yt.resume_upload(&token(), &session, &other, CHUNK)
            .await
            .unwrap_err();
    assert_eq!(error.code, "media_length_mismatch");
    assert!(error.nothing_created());
    let same = GeneratedSource::new(3 * CHUNK, "video/mp4");
    let error =
        w.yt.resume_upload(&token(), &session, &same, CHUNK + 1)
            .await
            .unwrap_err();
    assert_eq!(error.code, "bad_chunk_size");
    assert!(w.fake.statuses().is_empty(), "no request was made");
}
