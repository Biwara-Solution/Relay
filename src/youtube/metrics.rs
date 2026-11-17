//! YouTube: reading the numbers of a post.
//!
//! Y11 (<https://developers.google.com/youtube/v3/docs/videos>, read 15 Nov 2026):
//! `statistics.viewCount`, `likeCount` and `commentCount` are `unsigned long` in the property
//! table but JSON **strings** in the example, so both spellings are read. `favoriteCount` is
//! deprecated since 28 Aug 2015 and always `0`: it is ignored. A field that is absent (a
//! channel can hide likes) is `None`, never `0`. YouTube reports views, likes and comments
//! only; shares, saves and reach are `None`.
//!
//! `videos.list` needs a read scope (`youtube.readonly`); a token without it gets `403`
//! `insufficientPermissions`, which is reported as `Unavailable("scope_missing")`, not as an
//! error: asking again cannot help until the member reconnects with the scope.

use serde_json::Value;

use super::YouTube;
use crate::error::{ErrorClass, SdkError};
use crate::metrics::{MetricsReading, PostMetrics};
use crate::secret::Secret;

/// A statistic as YouTube writes it (a string, or a number).
fn count(statistics: &Value, key: &str) -> Option<i64> {
    match statistics.get(key)? {
        Value::String(text) => text.trim().parse().ok(),
        Value::Number(number) => number.as_i64(),
        _ => None,
    }
}

/// The numbers of a `statistics` object.
pub fn parse_statistics(statistics: &Value) -> PostMetrics {
    PostMetrics {
        views: count(statistics, "viewCount"),
        likes: count(statistics, "likeCount"),
        comments: count(statistics, "commentCount"),
        shares: None,
        saves: None,
        reach: None,
    }
}

impl YouTube {
    /// The numbers of a published video (Y11).
    ///
    /// - the video does not exist (or is not visible to the member): `Unavailable("not_found")`;
    /// - the item has no `statistics` at all: `Pending`;
    /// - the token lacks the read scope or the channel has no access: `Unavailable`
    ///   (`scope_missing` for `insufficientPermissions`, else `forbidden`);
    /// - a quota or rate limit, an expired token and transport trouble are errors.
    pub async fn fetch_post_metrics(
        &self,
        access: &Secret<String>,
        video_id: &str,
    ) -> Result<MetricsReading, SdkError> {
        match self.fetch_video(access, video_id, "statistics").await {
            Ok(None) => Ok(MetricsReading::Unavailable("not_found".to_string())),
            Ok(Some(item)) => Ok(match item.get("statistics") {
                Some(statistics) if statistics.is_object() => {
                    MetricsReading::Metrics(parse_statistics(statistics))
                }
                _ => MetricsReading::Pending,
            }),
            Err(error) if error.status == Some(403) && error.class == ErrorClass::RuleRefused => {
                let code = if error.code == "insufficient_permissions" {
                    "scope_missing"
                } else {
                    "forbidden"
                };
                Ok(MetricsReading::Unavailable(code.to_string()))
            }
            Err(error) => Err(error),
        }
    }
}
