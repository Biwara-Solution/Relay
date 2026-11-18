//! LinkedIn: reading a post back.
//!
//! `GET /rest/posts/<urn-encoded>?viewContext=AUTHOR`
//! (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/posts-api#get-posts-by-urn>)
//! answers the post with its `lifecycleState`: `PUBLISHED`, `PUBLISH_REQUESTED` ("submitted for
//! publishing but not yet ready for rendering", published later by itself), `PUBLISH_FAILED` and
//! `DRAFT`. The page also says the `AUTHOR` view can show a post in the state `PROCESSING`.
//! Reading a member's own post may need the restricted `r_member_social`: the answer is then
//! `403 ACCESS_DENIED`, which is an error here (`RuleRefused`, code `access_denied`) and changes
//! nothing about the post.

use reqwest::Method;
use serde_json::Value;

use super::errors::{Api, PLATFORM, api_error};
use super::identity::encode_component;
use super::publish::is_post_urn;
use crate::error::{Phase, SdkError};

/// What a post's lifecycle says.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PostState {
    Published,
    /// `PUBLISH_REQUESTED` or `PROCESSING`.
    Processing,
    /// `PUBLISH_FAILED`.
    Failed,
    /// `DRAFT`, or a value this client does not know.
    Unknown(String),
}

impl Api {
    /// The state of a post.
    pub async fn read_post(&self, post_urn: &str) -> Result<PostState, SdkError> {
        if !is_post_urn(post_urn) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "invalid_post_urn",
                "the post id is not a LinkedIn post URN",
            ));
        }
        let url = self.url(&format!(
            "/rest/posts/{}?viewContext=AUTHOR",
            encode_component(post_urn)
        ));
        let answer = self
            .call(Phase::Read, Method::GET, &url)
            .send(api_error)
            .await?;
        let value: Value = answer.json()?;
        let state = value
            .get("lifecycleState")
            .and_then(Value::as_str)
            .ok_or_else(|| answer.malformed("post_malformed", "the post has no lifecycleState"))?;
        Ok(match state {
            "PUBLISHED" => PostState::Published,
            "PUBLISH_REQUESTED" | "PROCESSING" => PostState::Processing,
            "PUBLISH_FAILED" => PostState::Failed,
            other => PostState::Unknown(other.to_string()),
        })
    }
}
