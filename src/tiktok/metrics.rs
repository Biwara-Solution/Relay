//! TikTok: reading the numbers of a post.
//!
//! Page (read 15 Nov 2026): `https://developers.tiktok.com/doc/tiktok-api-v2-video-query`.
//! `POST /v2/video/query/?fields=id,view_count,like_count,comment_count,share_count` with
//! `{"filters": {"video_ids": [..]}}` (at most 20 ids), scope `video.list`. The answer is
//! `data.videos`, a list of video objects holding the requested fields. TikTok gives views, likes,
//! comments and shares; saves and reach are not offered and stay `None`. The page lists no error
//! codes; the shared table applies, and `401 scope_not_authorized` means the account did not
//! grant `video.list`.

use reqwest::Method;
use serde_json::Value;

use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::metrics::{MetricsReading, PostMetrics};
use crate::secret::Secret;

use super::errors::{PLATFORM, checked, read_error};
use super::oauth::TikTokEndpoints;

fn count(video: &Value, field: &str) -> Option<i64> {
    video.get(field).and_then(Value::as_i64)
}

/// Reads the numbers of one video. A number the platform did not send is `None`, never `0`; a
/// missing scope is `Unavailable("scope_missing")`, not an error; a video TikTok does not list
/// (yet) is `Pending`.
pub async fn fetch_post_metrics(
    http: &Http,
    endpoints: &TikTokEndpoints,
    access: &Secret<String>,
    video_id: &str,
) -> Result<MetricsReading, SdkError> {
    let result = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::POST,
            &endpoints.api("/v2/video/query/"),
        )
        .query(&[(
            "fields",
            "id,view_count,like_count,comment_count,share_count",
        )])
        .bearer(access)
        .json(&serde_json::json!({ "filters": { "video_ids": [video_id] } }))
        .send(read_error)
        .await;
    let answer = match result {
        Ok(answer) => answer,
        Err(error) if error.code == "scope_not_authorized" => {
            return Ok(MetricsReading::Unavailable("scope_missing".to_string()));
        }
        Err(error) => return Err(error),
    };
    let value = match checked(&answer) {
        Ok(value) => value,
        Err(error) if error.code == "scope_not_authorized" => {
            return Ok(MetricsReading::Unavailable("scope_missing".to_string()));
        }
        Err(error) => return Err(error),
    };
    let video = value
        .get("data")
        .and_then(|data| data.get("videos"))
        .and_then(Value::as_array)
        .and_then(|videos| {
            videos.iter().find(|video| match video.get("id") {
                Some(Value::String(id)) => id == video_id,
                Some(Value::Number(id)) => id.to_string() == video_id,
                _ => false,
            })
        });
    let Some(video) = video else {
        return Ok(MetricsReading::Pending);
    };
    Ok(MetricsReading::Metrics(PostMetrics {
        views: count(video, "view_count"),
        likes: count(video, "like_count"),
        comments: count(video, "comment_count"),
        shares: count(video, "share_count"),
        saves: None,
        reach: None,
    }))
}
