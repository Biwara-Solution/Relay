//! Threads: reading the numbers of a post.
//!
//! T10 (<https://developers.facebook.com/documentation/threads/insights>, read 20 Nov 2026):
//! `GET /{post}/insights?metric=views,likes,replies,reposts,quotes` answers
//! `{"data":[{"name":"likes","period":"lifetime","values":[{"value":3}],...}]}`; the call needs
//! `threads_basic` and `threads_manage_insights`. The page lists `views` and `shares` as "in
//! development"; `shares` is not asked for. A repost has no insights (`REPOST_FACADE` answers an
//! empty `data`).
//!
//! The mapping to [`PostMetrics`]: `views`, `likes`; `comments` is `replies` (a root post's total
//! replies); `shares` is `reposts` plus `quotes` (the two ways another member passes a post on),
//! `None` when the answer carries neither. `saves` and `reach` are not reported by Threads. A
//! number the answer does not carry is `None`, never `0`.
//!
//! A token without `threads_manage_insights` is refused with a permission code (`meta_10`,
//! `meta_200`..`meta_299`): that is `Unavailable("scope_missing")`, not an error, because asking
//! again cannot help until the member reconnects.

use reqwest::Method;
use serde_json::Value;

use super::{PLATFORM, Threads, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::metrics::{MetricsReading, PostMetrics};
use crate::secret::Secret;

/// The value of one metric of an insights answer: `values[0].value`, or `total_value.value`.
fn metric(data: &[Value], name: &str) -> Option<i64> {
    let item = data
        .iter()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(name))?;
    let value = item
        .get("values")
        .and_then(Value::as_array)
        .and_then(|values| values.first())
        .and_then(|first| first.get("value"))
        .or_else(|| item.get("total_value").and_then(|total| total.get("value")))?;
    match value {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// The numbers of an insights `data` list.
pub fn parse_insights(data: &[Value]) -> PostMetrics {
    let reposts = metric(data, "reposts");
    let quotes = metric(data, "quotes");
    PostMetrics {
        views: metric(data, "views"),
        likes: metric(data, "likes"),
        comments: metric(data, "replies"),
        shares: match (reposts, quotes) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        },
        saves: None,
        reach: None,
    }
}

/// True for the codes of a missing permission: `meta_10`, `meta_200`..`meta_299`, with or without a
/// subcode.
pub(crate) fn is_permission_code(code: &str) -> bool {
    let Some(rest) = code.strip_prefix("meta_") else {
        return false;
    };
    let number = rest.split('_').next().unwrap_or("");
    matches!(number.parse::<u32>(), Ok(10) | Ok(200..=299))
}

impl Threads {
    /// The numbers of a published post (T10).
    ///
    /// - no numbers in the answer (a repost, or a post too new): `Pending`;
    /// - the token lacks `threads_manage_insights`: `Unavailable("scope_missing")`;
    /// - a rate limit, an expired token and transport trouble are errors.
    pub async fn fetch_post_metrics(
        &self,
        access: &Secret<String>,
        post_id: &str,
    ) -> Result<MetricsReading, SdkError> {
        let result = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.versioned(&format!("/{post_id}/insights")),
            )
            .secret(access.expose())
            .query(&[
                ("metric", "views,likes,replies,reposts,quotes"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await;
        let answer = match result {
            Ok(answer) => answer,
            Err(error)
                if error.class == ErrorClass::RuleRefused && is_permission_code(&error.code) =>
            {
                return Ok(MetricsReading::Unavailable("scope_missing".to_string()));
            }
            Err(error) => return Err(error),
        };
        let value: Value = answer.json()?;
        let Some(data) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("insights_malformed", "the answer has no data list"));
        };
        if data.is_empty() {
            return Ok(MetricsReading::Pending);
        }
        Ok(MetricsReading::Metrics(parse_insights(data)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn permission_codes_are_read_with_or_without_a_subcode() {
        assert!(is_permission_code("meta_10"));
        assert!(is_permission_code("meta_200"));
        assert!(is_permission_code("meta_283_2"));
        assert!(!is_permission_code("meta_190"));
        assert!(!is_permission_code("meta_100"));
        assert!(!is_permission_code("threads_api__x"));
    }

    #[test]
    fn shares_are_reposts_plus_quotes_and_missing_numbers_stay_none() {
        let data = vec![
            json!({"name":"likes","values":[{"value":4}]}),
            json!({"name":"reposts","values":[{"value":2}]}),
            json!({"name":"quotes","total_value":{"value":1}}),
        ];
        let metrics = parse_insights(&data);
        assert_eq!(metrics.likes, Some(4));
        assert_eq!(metrics.shares, Some(3));
        assert_eq!(metrics.views, None);
        assert_eq!(metrics.comments, None);
        let only_likes = parse_insights(&[json!({"name":"likes","values":[{"value":0}]})]);
        assert_eq!(only_likes.likes, Some(0));
        assert_eq!(only_likes.shares, None);
    }
}
