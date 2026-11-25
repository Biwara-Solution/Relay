//! YouTube live: a private upload, its status and metrics, then the video is deleted.
//!
//! Needs `RELAY_LIVE_YOUTUBE_ACCESS_TOKEN` (an access token with the `youtube.upload`,
//! `youtube.readonly` and `youtube.force-ssl` scopes of a throwaway channel) and
//! `RELAY_LIVE_YOUTUBE_VIDEO` (the path of a small MP4).

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use relay::SystemClock;
use relay::error::Phase;
use relay::youtube::upload::{
    DEFAULT_CHUNK, SinkError, UploadOutcome, UploadProgress, UploadRequest, UploadSession,
    UploadSessionSink,
};
use relay::youtube::{Privacy, YouTube, YouTubeEndpoints};
use reqwest::Method;

use crate::common::{self, FileSource};
use crate::{findings, recorder};

struct Sink(Mutex<Option<UploadSession>>);

#[async_trait]
impl UploadSessionSink for Sink {
    async fn session_started(&self, session: &UploadSession) -> Result<(), SinkError> {
        println!("upload session started for {} bytes", session.size);
        *self.0.lock().expect("sink lock") = Some(session.clone());
        Ok(())
    }
}

#[tokio::test]
#[ignore = "live: needs RELAY_LIVE=1 and a throwaway YouTube channel"]
async fn youtube_private_upload_status_metrics_then_delete() {
    let Some(token) = common::require("RELAY_LIVE_YOUTUBE_ACCESS_TOKEN") else {
        return;
    };
    let Some(path) = common::require("RELAY_LIVE_YOUTUBE_VIDEO") else {
        return;
    };
    let access = common::secret(token);
    let media = FileSource::open(&path, "video/mp4").expect("the video file opens");
    let http = common::http();
    let yt = YouTube::new(
        http.clone(),
        YouTubeEndpoints::production(),
        Arc::new(SystemClock),
    );
    let request = UploadRequest {
        title: "Relay live test (deleted right after)".to_string(),
        description: "Uploaded by the Relay live test. Private.".to_string(),
        privacy: Privacy::Private,
        made_for_kids: false,
        tags: Vec::new(),
        mime: "video/mp4".to_string(),
    };
    let sink = Sink(Mutex::new(None));
    let outcome = yt
        .upload_video(&access, &request, &media, &sink, DEFAULT_CHUNK)
        .await
        .expect("the upload ends with a video or a stored session");
    let video_id = match outcome {
        UploadOutcome::Done { video_id } => video_id,
        UploadOutcome::Stored { session } => match yt.query_upload(&access, &session).await {
            Ok(UploadProgress::Complete { video_id }) => video_id,
            other => panic!("the bytes are stored but there is no video yet: {other:?}"),
        },
        other => panic!("an outcome this test does not know: {other:?}"),
    };
    println!("uploaded {video_id}");

    // everything that can fail is read first: the video is deleted whatever these say
    let status = yt.video_status(&access, &video_id).await;
    let metrics = yt.fetch_post_metrics(&access, &video_id).await;
    let (listed, text) = common::probe(
        http.request(
            "youtube",
            Phase::Read,
            Method::GET,
            "https://www.googleapis.com/youtube/v3/videos",
        )
        .query(&[
            ("part", "status,statistics,processingDetails"),
            ("id", video_id.as_str()),
        ])
        .bearer(&access),
        relay::youtube::errors::read_error,
    )
    .await;
    let _ = recorder::record("youtube", "videos_list", listed, &text);

    let (deleted, body) = common::probe(
        http.request(
            "youtube",
            Phase::Commit,
            Method::DELETE,
            "https://www.googleapis.com/youtube/v3/videos",
        )
        .query(&[("id", video_id.as_str())])
        .bearer(&access),
        relay::youtube::errors::read_error,
    )
    .await;
    findings::from_status("youtube", "delete the test video", deleted, &body);

    println!("status: {status:?}");
    println!("metrics: {metrics:?}");
    assert!(status.is_ok(), "{status:?}");
    assert!(metrics.is_ok(), "{metrics:?}");
    assert_eq!(
        deleted, 204,
        "the test video was not deleted: delete {video_id} by hand"
    );
}
