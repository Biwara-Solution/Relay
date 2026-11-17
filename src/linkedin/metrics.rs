//! LinkedIn: reading the numbers of a post.
//!
//! A member's posts have no readable statistics without restricted scopes, so they are
//! `Unavailable(scope_missing)` without a request. A page's posts come from
//! `GET /rest/organizationalEntityShareStatistics?q=organizationalEntity&organizationalEntity=<urn>
//! &shares=List(<urn>)` (a ugcPost goes in `ugcPosts[0]=<urn>`), scope `rw_organization_admin`,
//! lifetime figures when `timeIntervals` is omitted, within a rolling 12 months
//! (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/organizations/share-statistics>).
//!
//! `impressionCount` is views, `uniqueImpressionsCount` reach, `likeCount` likes, `commentCount`
//! comments, `shareCount` shares; saves are not reported. The page says a post missing from
//! `elements` "can be assumed to have counts of 0", but an unfinished count and a real zero cannot
//! be told apart there, so the answer is `Pending` and the caller asks again later. The unique
//! impressions figure is absent from the per-post samples and misspelled
//! (`uniqueImpressionsCounts`) in one: it is optional and both spellings are read. A number that
//! is not in the answer is `None`, never `0`.

use reqwest::Method;
use serde_json::Value;

use super::errors::{Api, api_error};
use super::identity::{encode_component, is_urn};
use crate::error::{Phase, SdkError};
use crate::metrics::{MetricsReading, PostMetrics};

fn count(statistics: &Value, key: &str) -> Option<i64> {
    statistics.get(key).and_then(Value::as_i64)
}

fn reading_of(statistics: &Value) -> MetricsReading {
    MetricsReading::Metrics(PostMetrics {
        views: count(statistics, "impressionCount"),
        likes: count(statistics, "likeCount"),
        comments: count(statistics, "commentCount"),
        shares: count(statistics, "shareCount"),
        saves: None,
        reach: count(statistics, "uniqueImpressionsCount")
            .or_else(|| count(statistics, "uniqueImpressionsCounts")),
    })
}

impl Api {
    /// The numbers of the post `post_urn` written by `author`.
    pub async fn fetch_post_metrics(
        &self,
        author: &str,
        post_urn: &str,
    ) -> Result<MetricsReading, SdkError> {
        if !is_urn(author, "organization") {
            return Ok(MetricsReading::Unavailable("scope_missing".to_string()));
        }
        let selector = if is_urn(post_urn, "share") {
            format!("shares=List({})", encode_component(post_urn))
        } else if is_urn(post_urn, "ugcPost") {
            format!("ugcPosts[0]={}", encode_component(post_urn))
        } else {
            return Ok(MetricsReading::Unavailable("invalid_post_urn".to_string()));
        };
        let url = self.url(&format!(
            "/rest/organizationalEntityShareStatistics?q=organizationalEntity&organizationalEntity={}&{selector}",
            encode_component(author)
        ));
        let answer = match self
            .call(Phase::Read, Method::GET, &url)
            .send(api_error)
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.status == Some(403) => {
                return Ok(MetricsReading::Unavailable("scope_missing".to_string()));
            }
            Err(error) => return Err(error),
        };
        let value: Value = answer.json()?;
        let element = value
            .get("elements")
            .and_then(Value::as_array)
            .and_then(|elements| {
                elements.iter().find(|element| {
                    ["share", "ugcPost"]
                        .iter()
                        .any(|key| element.get(*key).and_then(Value::as_str) == Some(post_urn))
                })
            });
        Ok(
            match element.and_then(|element| element.get("totalShareStatistics")) {
                Some(statistics) => reading_of(statistics),
                None => MetricsReading::Pending,
            },
        )
    }
}

/// The numbers of a post, as `fetch_post_metrics` of the other platforms is called.
pub async fn fetch_post_metrics(
    api: &Api,
    author: &str,
    post_urn: &str,
) -> Result<MetricsReading, SdkError> {
    api.fetch_post_metrics(author, post_urn).await
}
