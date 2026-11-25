//! TikTok live: a `SELF_ONLY` upload, then the publish status. TikTok has no call to delete a post,
//! so the post stays on the throwaway account: delete it by hand.
//!
//! Needs `RELAY_LIVE_TIKTOK_ACCESS_TOKEN` (scopes `video.publish`, `video.upload`, `video.list`)
//! and `RELAY_LIVE_TIKTOK_VIDEO` (the path of a small MP4).

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use relay::error::Phase;
use relay::media::MediaSource;
use relay::tiktok::creator::creator_info;
use relay::tiktok::oauth::TikTokEndpoints;
use relay::tiktok::publish::InitRequest;
use relay::tiktok::rules::{Privacy, TikTokOptions};
use relay::tiktok::status::publish_status;
use relay::tiktok::upload::{
    ChunkPlan, DEFAULT_CHUNK, SinkError, UploadTask, UploadTaskSink, upload_video,
};
use reqwest::Method;

use crate::common::{self, FileSource};
use crate::{findings, recorder};

struct Sink(Mutex<Option<String>>);

#[async_trait]
impl UploadTaskSink for Sink {
    async fn task_started(&self, task: &UploadTask) -> Result<(), SinkError> {
        println!(
            "upload task {} for {} bytes",
            task.publish_id, task.video_size
        );
        *self.0.lock().expect("sink lock") = Some(task.publish_id.clone());
        Ok(())
    }
}

#[tokio::test]
#[ignore = "live: needs RELAY_LIVE=1 and a throwaway TikTok account"]
async fn tiktok_self_only_upload_then_status() {
    let Some(token) = common::require("RELAY_LIVE_TIKTOK_ACCESS_TOKEN") else {
        return;
    };
    let Some(path) = common::require("RELAY_LIVE_TIKTOK_VIDEO") else {
        return;
    };
    let access = common::secret(token);
    let http = common::http();
    let endpoints = TikTokEndpoints::default();

    let creator = creator_info(&http, &endpoints, &access)
        .await
        .expect("creator info");
    println!("posting as {:?}", creator.handle());
    assert!(
        creator.offers("SELF_ONLY"),
        "this account does not offer SELF_ONLY"
    );

    let media = FileSource::open(&path, "video/mp4").expect("the video file opens");
    let plan = ChunkPlan::new(media.size(), DEFAULT_CHUNK).expect("a plan for this size");
    let options = TikTokOptions {
        privacy: Privacy::SelfOnly,
        disable_comments: true,
        disable_duet: true,
        disable_stitch: true,
        branded_content: false,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    };
    let sink = Sink(Mutex::new(None));
    let publish_id = upload_video(
        &http,
        &endpoints,
        &access,
        &InitRequest {
            title: "Relay live test",
            options: &options,
            plan,
        },
        &media,
        "video/mp4",
        &sink,
    )
    .await
    .expect("the upload ends with a publish id");
    assert_eq!(
        sink.0.lock().expect("sink lock").as_deref(),
        Some(publish_id.as_str())
    );

    // TikTok processes the video after the last chunk: ask a few times
    let mut last = None;
    for _ in 0..10 {
        let status = publish_status(&http, &endpoints, &access, &publish_id).await;
        println!("status: {status:?}");
        let done = !matches!(
            &status,
            Ok(relay::tiktok::status::PublishStatus::Processing)
        );
        last = Some(status);
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let (raw, text) = common::probe(
        http.request(
            "tiktok",
            Phase::Read,
            Method::POST,
            "https://open.tiktokapis.com/v2/post/publish/status/fetch/",
        )
        .bearer(&access)
        .json(&serde_json::json!({ "publish_id": publish_id })),
        relay::tiktok::errors::read_error,
    )
    .await;
    let _ = recorder::record("tiktok", "publish_status", raw, &text);
    findings::finding(
        "tiktok",
        "delete the test post",
        "CONFIRMED",
        &format!(
            "TikTok has no API call to delete it: delete publish id {publish_id} on the account by hand"
        ),
    );
    assert!(last.is_some_and(|status| status.is_ok()));
}
