//! X: reading a post and its numbers.
//!
//! `GET /2/tweets/{id}?post.fields=created_at,public_metrics,conversation_id` answers
//! `{"data":{"id","text","created_at","conversation_id","public_metrics":{"repost_count",
//! "reply_count","like_count","quote_count","bookmark_count","impression_count"}}}`
//! (`x-api/posts/get-post-by-id`, read 21 Nov 2026). The docs now name the field list `post.fields`;
//! whether the older `tweet.fields` is still accepted was not confirmed. It needs `tweet.read` and
//! `users.read`. A read costs $0.005 on pay-per-use and is limited to 900 a 15-minute window per
//! user (450 per app).
//!
//! `non_public_metrics` and `organic_metrics` exist but their fields are not listed on the pages
//! read, so only the public ones are mapped: `impression_count` is the views, `reply_count` the
//! comments, `repost_count` the shares and `bookmark_count` the saves. X reports no reach.

use reqwest::Method;
use serde_json::Value;

use super::{PLATFORM, X, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::metrics::{MetricsReading, PostMetrics};
use crate::secret::Secret;

const POST_FIELDS: &str = "created_at,public_metrics,conversation_id";

/// A post read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XPostInfo {
    pub id: String,
    pub text: String,
    pub created_at: String,
    pub conversation_id: String,
    pub metrics: PostMetrics,
}

fn count(metrics: Option<&Value>, key: &str) -> Option<i64> {
    match metrics?.get(key)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

impl X {
    /// A post with its public numbers.
    pub async fn get_post(&self, access: &Secret<String>, id: &str) -> Result<XPostInfo, SdkError> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "post_id_invalid",
                "a post id is a number",
            ));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.url(&format!("/2/tweets/{id}")),
            )
            .bearer(access)
            .query(&[("post.fields", POST_FIELDS)])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(data) = value.get("data") else {
            // A post that is gone is a 200 with an `errors` list (`resource-not-found`,
            // `resource-unavailable`), not a 404: say so, as a refusal that names the problem.
            if let Some(problem) = value
                .get("errors")
                .and_then(Value::as_array)
                .and_then(|list| list.first())
            {
                let kind = problem
                    .get("type")
                    .and_then(Value::as_str)
                    .and_then(|t| t.rsplit('/').next())
                    .filter(|k| !k.is_empty())
                    .unwrap_or("post_error");
                let detail = problem
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or("the post could not be read");
                return Err(SdkError::new(
                    PLATFORM,
                    Phase::Read,
                    ErrorClass::RuleRefused,
                    kind,
                    detail,
                    &[],
                ));
            }
            return Err(answer.malformed("post_malformed", "the answer has no data"));
        };
        let text = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let id = text("id");
        if id.is_empty() {
            return Err(answer.malformed("post_malformed", "the post has no id"));
        }
        let metrics = data.get("public_metrics");
        Ok(XPostInfo {
            id,
            text: text("text"),
            created_at: text("created_at"),
            conversation_id: text("conversation_id"),
            metrics: PostMetrics {
                views: count(metrics, "impression_count"),
                likes: count(metrics, "like_count"),
                comments: count(metrics, "reply_count"),
                shares: count(metrics, "repost_count"),
                saves: count(metrics, "bookmark_count"),
                reach: None,
            },
        })
    }

    /// The public numbers of a post.
    ///
    /// - a post without `public_metrics` in the answer: `Pending`;
    /// - a post that is gone or not visible (`404`, `resource-not-found`, `resource-unavailable`,
    ///   `not-authorized-for-resource`): `Unavailable("post_unavailable")`;
    /// - a rate limit, an expired token and transport trouble are errors.
    pub async fn fetch_post_metrics(
        &self,
        access: &Secret<String>,
        id: &str,
    ) -> Result<MetricsReading, SdkError> {
        match self.get_post(access, id).await {
            Ok(info) => {
                if info.metrics == PostMetrics::default() {
                    Ok(MetricsReading::Pending)
                } else {
                    Ok(MetricsReading::Metrics(info.metrics))
                }
            }
            // Gone (a 404, or a 200 with `resource-not-found` / `resource-unavailable`) or not visible
            // to this member. Any other refusal (a missing scope, an app that is not enrolled, an
            // IP block) is an error, so its real cause is not hidden.
            Err(error)
                if error.class == ErrorClass::RuleRefused
                    && (error.status == Some(404)
                        || matches!(
                            error.code.as_str(),
                            "resource_not_found"
                                | "resource_unavailable"
                                | "not_authorized_for_resource"
                        )) =>
            {
                Ok(MetricsReading::Unavailable("post_unavailable".to_string()))
            }
            Err(error) => Err(error),
        }
    }
}
