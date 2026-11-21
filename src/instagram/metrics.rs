//! Instagram: reading the numbers of a media.
//!
//! I10 (<https://developers.facebook.com/documentation/instagram-platform/reference/instagram-media/insights>,
//! read 20 Nov 2026): `GET /{media}/insights?metric=..` answers
//! `{"data":[{"name":"reach","period":"lifetime","values":[{"value":12}]}]}`. Feed and reels offer
//! `views`, `reach`, `likes`, `comments`, `saved`, `shares`, `reposts` and `total_interactions`;
//! stories offer a different set (`reach`, `replies`, `shares`, `total_interactions`, `views`, ...),
//! and a metric a media type does not offer is refused (code 100). Data can lag by up to 48 hours.
//! The call needs `instagram_business_basic` and `instagram_business_manage_insights`.
//!
//! The mapping to [`PostMetrics`]: `views`, `likes`, `comments`, `shares`, `saves` (`saved`) and
//! `reach`. A number the answer does not carry is `None`, never `0`.
//!
//! - A token without `instagram_business_manage_insights` is refused with a permission code
//!   (`meta_10`, `meta_200`..`meta_299`): `Unavailable("scope_missing")`.
//! - The same code 10 also answers a story with fewer than 5 viewers ("Not enough viewers for the
//!   media to show insights"): that is `Pending`, told apart by its message.
//! - A media type that refuses the full metric set (code 100) is asked again with the set every
//!   type offers (`reach`, `likes`, `comments`, `saved`, `shares`).

use reqwest::Method;
use serde_json::Value;

use super::{Instagram, PLATFORM, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::metrics::{MetricsReading, PostMetrics};
use crate::secret::Secret;

const FULL_SET: &str = "views,reach,likes,comments,saved,shares";
const COMMON_SET: &str = "reach,likes,comments,saved,shares";
/// What a story offers (`views`, `reach`, `shares`, `total_interactions`, `replies`, `navigation`): it
/// has no `likes`, `comments` or `saved`, so both sets above are refused for a story.
const STORY_SET: &str = "views,reach,shares";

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
    PostMetrics {
        views: metric(data, "views"),
        likes: metric(data, "likes"),
        comments: metric(data, "comments"),
        shares: metric(data, "shares"),
        saves: metric(data, "saved"),
        reach: metric(data, "reach"),
    }
}

fn is_permission_code(code: &str) -> bool {
    crate::threads::metrics::is_permission_code(code)
}

impl Instagram {
    async fn insights_call(
        &self,
        access: &Secret<String>,
        media_id: &str,
        metrics: &str,
    ) -> Result<crate::http::Answer, SdkError> {
        self.http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(media_id.as_ref(), "/insights")?,
            )
            .secret(access.expose())
            .query(&[
                ("metric", metrics),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)
    }

    /// The numbers of a published media (I10).
    ///
    /// - no numbers in the answer, or a story with too few viewers: `Pending`;
    /// - the token lacks the insights permission: `Unavailable("scope_missing")`;
    /// - a rate limit, an expired token and transport trouble are errors.
    pub async fn fetch_post_metrics(
        &self,
        access: &Secret<String>,
        media_id: &str,
    ) -> Result<MetricsReading, SdkError> {
        let mut result = self.insights_call(access, media_id, FULL_SET).await;
        if let Err(error) = &result
            && error.class == ErrorClass::RuleRefused
            && error.code.starts_with("meta_100")
        {
            result = self.insights_call(access, media_id, COMMON_SET).await;
        }
        if let Err(error) = &result
            && error.class == ErrorClass::RuleRefused
            && error.code.starts_with("meta_100")
        {
            result = self.insights_call(access, media_id, STORY_SET).await;
        }
        let answer = match result {
            Ok(answer) => answer,
            Err(error)
                if error.class == ErrorClass::RuleRefused && is_permission_code(&error.code) =>
            {
                return Ok(if error.message.contains("viewers") {
                    MetricsReading::Pending
                } else {
                    MetricsReading::Unavailable("scope_missing".to_string())
                });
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
    fn the_numbers_are_mapped_and_missing_ones_stay_none() {
        let data = vec![
            json!({"name":"reach","values":[{"value":40}]}),
            json!({"name":"saved","values":[{"value":2}]}),
            json!({"name":"shares","total_value":{"value":0}}),
        ];
        let metrics = parse_insights(&data);
        assert_eq!(metrics.reach, Some(40));
        assert_eq!(metrics.saves, Some(2));
        assert_eq!(metrics.shares, Some(0));
        assert_eq!(metrics.views, None);
        assert_eq!(metrics.likes, None);
    }
}
