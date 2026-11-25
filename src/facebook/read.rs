//! Facebook: reading a post, the newest posts, comments, and the numbers of a post.
//!
//! - `GET /{post}?fields=id,message,created_time,permalink_url,status_type,is_published,
//!   full_picture,shares,comments.summary(true).limit(0)` (Page Post reference, read 21 Nov 2026).
//!   It does not return Reels.
//! - `GET /{page}/published_posts?limit=` (at most 100 per call) answers
//!   `{"data":[..],"paging":{"cursors":{"after"},"next"}}`.
//! - Comments: `GET /{object}/comments?filter=toplevel|stream&order=..`, `POST /{object}/comments`
//!   (`message`), `POST /{comment}` with `is_hidden`, `DELETE /{comment}`.
//! - Numbers: `GET /{post}/insights?metric=..` answers
//!   `{"data":[{"name","period":"lifetime","values":[{"value"}]}]}`. The impressions metrics were
//!   deprecated on 15 Jun and 15 Nov 2025 in favour of `post_media_view` and
//!   `post_total_media_view_unique` (deprecated-metrics page); Meta announced a further batch for
//!   15 Jun 2026 whose list was not found, so every metric is confirmed by a live call.
//!   Post insights need `read_insights` and `pages_read_engagement`, the `ANALYZE` task, and a
//!   public post (`2932001`); a Page under 100 followers has none (`2874008`).

use reqwest::Method;
use serde_json::Value;

use super::{Facebook, PLATFORM, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::metrics::{MetricsReading, PostMetrics};
use crate::secret::Secret;

/// List the member's Pages and read their tokens.
pub const SCOPE_SHOW_LIST: &str = "pages_show_list";
/// Read a Page's posts and engagement.
pub const SCOPE_ENGAGEMENT: &str = "pages_read_engagement";
/// Publish, edit and delete posts.
pub const SCOPE_MANAGE_POSTS: &str = "pages_manage_posts";
/// Write, hide and delete comments.
pub const SCOPE_MANAGE_ENGAGEMENT: &str = "pages_manage_engagement";
/// Read insights.
pub const SCOPE_INSIGHTS: &str = "read_insights";

const POST_FIELDS: &str = "id,message,created_time,permalink_url,status_type,is_published,full_picture,shares,comments.summary(true).limit(0)";
const COMMENT_FIELDS: &str = "id,message,created_time,from{name},like_count,comment_count";
const POST_METRICS: &str =
    "post_media_view,post_total_media_view_unique,post_reactions_by_type_total";
/// A list of posts does not ask for the comment summary: a hundred of them make Graph answer "reduce the amount of data".
const LIST_FIELDS: &str =
    "id,message,created_time,permalink_url,status_type,is_published,full_picture,shares";

/// A post read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacebookPostInfo {
    pub id: String,
    pub message: String,
    pub created_time: String,
    pub permalink_url: String,
    /// `added_photos`, `added_video`, `mobile_status_update`, `shared_story`, ...
    pub status_type: String,
    /// Only meaningful for a scheduled post; `None` when the answer did not say.
    pub is_published: Option<bool>,
    pub shares: Option<i64>,
    pub comment_count: Option<i64>,
}

/// A video or a Reel read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacebookVideoInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub created_time: String,
    pub permalink_url: String,
    /// The `video_status`: `ready`, `processing`, `uploading`, `error`, `expired`, ...
    pub status: String,
}

/// One page of the newest posts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostsPage {
    pub posts: Vec<FacebookPostInfo>,
    /// Pass it as `after` to read the next page; `None` at the end.
    pub next_cursor: Option<String>,
}

/// A comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacebookComment {
    pub id: String,
    pub message: String,
    pub created_time: String,
    pub from_name: String,
    pub like_count: Option<i64>,
    pub reply_count: Option<i64>,
}

/// One page of comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentsPage {
    pub comments: Vec<FacebookComment>,
    pub next_cursor: Option<String>,
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn number(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn post_of(value: &Value) -> Option<FacebookPostInfo> {
    let id = match value.get("id")? {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    Some(FacebookPostInfo {
        id,
        message: text(value, "message"),
        created_time: text(value, "created_time"),
        permalink_url: text(value, "permalink_url"),
        status_type: text(value, "status_type"),
        is_published: value.get("is_published").and_then(Value::as_bool),
        shares: number(value.get("shares").and_then(|s| s.get("count"))),
        comment_count: number(
            value
                .get("comments")
                .and_then(|c| c.get("summary"))
                .and_then(|s| s.get("total_count")),
        ),
    })
}

fn cursor_of(value: &Value) -> Option<String> {
    let paging = value.get("paging")?;
    // No `next` link means the end, whatever the cursors say.
    paging.get("next")?;
    paging
        .get("cursors")?
        .get("after")?
        .as_str()
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

fn metric<'a>(data: &'a [Value], name: &str) -> Option<&'a Value> {
    let item = data
        .iter()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(name))?;
    item.get("values")
        .and_then(Value::as_array)
        .and_then(|values| values.first())
        .and_then(|first| first.get("value"))
}

fn metric_number(data: &[Value], name: &str) -> Option<i64> {
    number(metric(data, name))
}

/// The numbers of an insights `data` list. `likes` is the sum of all reactions.
pub fn parse_insights(data: &[Value]) -> PostMetrics {
    let reactions = metric(data, "post_reactions_by_type_total").and_then(Value::as_object);
    PostMetrics {
        views: metric_number(data, "post_media_view"),
        reach: metric_number(data, "post_total_media_view_unique"),
        likes: reactions.map(|map| {
            map.values()
                .filter_map(|v| number(Some(v)))
                .fold(0i64, i64::saturating_add)
        }),
        ..PostMetrics::default()
    }
}

impl Facebook {
    /// A post, with its share and comment counts: `GET /{post_id}`.
    pub async fn get_post(
        &self,
        access: &Secret<String>,
        post_id: &str,
    ) -> Result<FacebookPostInfo, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(post_id.as_ref(), "")?,
            )
            .secret(access.expose())
            .query(&[
                ("fields", POST_FIELDS),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        post_of(&value).ok_or_else(|| answer.malformed("post_malformed", "the post has no id"))
    }

    /// A video or a Reel by its video id: `GET /{video}?fields=id,title,description,created_time,
    /// permalink_url,status`. A video node has none of the fields of a post (`message`,
    /// `status_type`, `shares`), so [`Facebook::get_post`] does not answer for one. `status` is the
    /// `video_status` (`ready`, `processing`, `error`, ...).
    pub async fn get_video(
        &self,
        access: &Secret<String>,
        video_id: &str,
    ) -> Result<FacebookVideoInfo, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(video_id, "")?,
            )
            .secret(access.expose())
            .query(&[
                (
                    "fields",
                    "id,title,description,created_time,permalink_url,status",
                ),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let id = match value.get("id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => return Err(answer.malformed("video_malformed", "the video has no id")),
        };
        Ok(FacebookVideoInfo {
            id,
            title: text(&value, "title"),
            description: text(&value, "description"),
            created_time: text(&value, "created_time"),
            permalink_url: text(&value, "permalink_url"),
            status: value
                .get("status")
                .and_then(|s| s.get("video_status"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// The newest published posts of a Page, newest first. `limit` is kept between 1 and 100. Use it
    /// to find a post whose publish ended with an unknown outcome.
    pub async fn recent_posts(
        &self,
        access: &Secret<String>,
        page_id: &str,
        limit: u32,
        after: Option<&str>,
    ) -> Result<PostsPage, SdkError> {
        let limit = limit.clamp(1, 100).to_string();
        let mut pairs = vec![
            ("fields", LIST_FIELDS),
            ("limit", limit.as_str()),
            ("access_token", access.expose().as_str()),
        ];
        if let Some(after) = after {
            pairs.push(("after", after));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(page_id.as_ref(), "/published_posts")?,
            )
            .secret(access.expose())
            .query(&pairs)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(data) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("posts_malformed", "the answer has no data list"));
        };
        Ok(PostsPage {
            posts: data.iter().filter_map(post_of).collect(),
            next_cursor: cursor_of(&value),
        })
    }

    /// The comments of a post (or a comment). `all_levels` reads replies too, in order
    /// (`filter=stream`), which is what moderation wants; otherwise only top-level comments.
    pub async fn list_comments(
        &self,
        access: &Secret<String>,
        object_id: &str,
        limit: u32,
        after: Option<&str>,
        all_levels: bool,
    ) -> Result<CommentsPage, SdkError> {
        let limit = limit.clamp(1, 100).to_string();
        let mut pairs = vec![
            ("fields", COMMENT_FIELDS),
            ("limit", limit.as_str()),
            ("filter", if all_levels { "stream" } else { "toplevel" }),
            ("access_token", access.expose().as_str()),
        ];
        if let Some(after) = after {
            pairs.push(("after", after));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(object_id.as_ref(), "/comments")?,
            )
            .secret(access.expose())
            .query(&pairs)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(data) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("comments_malformed", "the answer has no data list"));
        };
        let comments = data
            .iter()
            .filter_map(|c| {
                let id = c.get("id").and_then(Value::as_str)?.to_string();
                Some(FacebookComment {
                    id,
                    message: text(c, "message"),
                    created_time: text(c, "created_time"),
                    from_name: c.get("from").map(|f| text(f, "name")).unwrap_or_default(),
                    like_count: number(c.get("like_count")),
                    reply_count: number(c.get("comment_count")),
                })
            })
            .collect();
        Ok(CommentsPage {
            comments,
            next_cursor: cursor_of(&value),
        })
    }

    /// Writes a comment on a post or a comment as the Page and returns its id. Sent once.
    pub async fn create_comment(
        &self,
        access: &Secret<String>,
        object_id: &str,
        message: &str,
    ) -> Result<String, SdkError> {
        if message.trim().is_empty() {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "comment_empty",
                "a comment needs a message",
            ));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.checked_path(object_id.as_ref(), "/comments")?,
            )
            .secret(access.expose())
            .no_retry()
            .form(&[
                ("message", message),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        value
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| answer.malformed("comment_id_missing", "the answer has no comment id"))
    }

    /// Hides (or shows again) a comment on the Page's post: `POST /{comment}` with `is_hidden`.
    pub async fn hide_comment(
        &self,
        access: &Secret<String>,
        comment_id: &str,
        hidden: bool,
    ) -> Result<(), SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::POST,
                &self.checked_path(comment_id.as_ref(), "")?,
            )
            .secret(access.expose())
            .form(&[
                ("is_hidden", if hidden { "true" } else { "false" }),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(answer.malformed("hide_not_confirmed", "the answer does not say success"))
        }
    }

    /// Deletes a comment: `DELETE /{comment}`.
    pub async fn delete_comment(
        &self,
        access: &Secret<String>,
        comment_id: &str,
    ) -> Result<(), SdkError> {
        self.delete_object(access, comment_id).await
    }

    /// The numbers of a post: views, reach and reactions from the insights, comments and shares
    /// from the post itself.
    ///
    /// - a Page token without the insights permission or task: `Unavailable("scope_missing")`;
    /// - a post that is not public (`2932001`): `Unavailable("post_not_public")`; a Page with fewer
    ///   than 100 followers (`2874008`): `Unavailable("page_too_small")`;
    /// - no numbers in the answer: `Pending`;
    /// - a rate limit, an expired token and transport trouble are errors.
    pub async fn fetch_post_metrics(
        &self,
        access: &Secret<String>,
        post_id: &str,
    ) -> Result<MetricsReading, SdkError> {
        let answer = match self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.checked_path(post_id.as_ref(), "/insights")?,
            )
            .secret(access.expose())
            .query(&[
                ("metric", POST_METRICS),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.class == ErrorClass::RuleRefused => {
                return match errors::subcode_of(&error.code) {
                    Some(2_932_001) => {
                        Ok(MetricsReading::Unavailable("post_not_public".to_string()))
                    }
                    Some(2_874_008) => {
                        Ok(MetricsReading::Unavailable("page_too_small".to_string()))
                    }
                    _ if errors::is_permission_error(&error.code) => {
                        Ok(MetricsReading::Unavailable("scope_missing".to_string()))
                    }
                    _ => Err(error),
                };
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
        let mut metrics = parse_insights(data);
        if metrics == PostMetrics::default() {
            // Metrics with no value (an empty `values` list) are not numbers yet.
            return Ok(MetricsReading::Pending);
        }
        // Comments and shares are on the post, not in the insights; a post that cannot be read here
        // keeps the numbers it has.
        if let Ok(info) = self.get_post(access, post_id).await {
            metrics.comments = info.comment_count;
            metrics.shares = info.shares;
        }
        Ok(MetricsReading::Metrics(metrics))
    }
}
