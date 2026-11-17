//! Bluesky: reading the numbers of a post.
//!
//! `app.bsky.feed.getPosts?uris=<at-uri>` on the public AppView needs no sign-in and answers
//! `postView`s with `likeCount`, `replyCount`, `repostCount`, `quoteCount` (and `bookmarkCount`
//! where the view defines it). The pages of the API reference could not be read (they are
//! script-rendered), so the field names are the plan's and a field that is absent is `None`,
//! never `0`. Mapping: likes from `likeCount`, comments from `replyCount`, shares from
//! `repostCount`, saves from `bookmarkCount`; views and reach do not exist on Bluesky.

use reqwest::Method;
use serde_json::Value;

use super::errors::{PLATFORM, service_error_reader};
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;
use crate::metrics::{MetricsReading, PostMetrics};

/// The public AppView, which needs no sign-in.
pub const PUBLIC_APPVIEW: &str = "https://public.api.bsky.app";

fn count(post: &Value, key: &str) -> Option<i64> {
    post.get(key).and_then(Value::as_i64)
}

/// Reads the counts of one post. A post the AppView does not return (not indexed yet, or
/// deleted) is `Pending`: the caller asks again later.
pub async fn fetch_post_metrics(
    http: &Http,
    appview: &str,
    post_uri: &str,
) -> Result<MetricsReading, SdkError> {
    let base = validate_service(appview)?;
    let answer = http
        .request(
            PLATFORM,
            Phase::Read,
            Method::GET,
            &xrpc(base.as_str(), "app.bsky.feed.getPosts"),
        )
        .query(&[("uris", post_uri)])
        .send(service_error_reader)
        .await?;
    let value: Value = answer.json()?;
    let Some(posts) = value.get("posts").and_then(Value::as_array) else {
        return Err(answer.malformed("metrics_malformed", "the posts answer is not usable"));
    };
    let post = posts
        .iter()
        .find(|post| post.get("uri").and_then(Value::as_str) == Some(post_uri));
    let Some(post) = post else {
        return Ok(MetricsReading::Pending);
    };
    Ok(MetricsReading::Metrics(PostMetrics {
        views: None,
        likes: count(post, "likeCount"),
        comments: count(post, "replyCount"),
        shares: count(post, "repostCount"),
        saves: count(post, "bookmarkCount"),
        reach: None,
    }))
}
