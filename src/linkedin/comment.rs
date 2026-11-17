//! LinkedIn: the first comment on a post.
//!
//! Docs read 15 Nov 2026:
//! <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/comments-api>.
//!
//! - `POST /rest/socialActions/<share or ugcPost URN, encoded>/comments` with
//!   `{actor, object, message:{text}}`. `actor` is the person or organization that comments;
//!   `object` is the share or ugcPost the comment is on. The answer is `201` with the id of the
//!   comment in the `x-restli-id` header.
//! - Permissions: `w_member_social_feed` for a member, `w_organization_social_feed` for a page
//!   (organization roles ADMINISTRATOR, DIRECT_SPONSORED_CONTENT_POSTER, RECRUITING_POSTER).
//!   The names are the ones the page's permission table lists; see `oauth::MEMBER_COMMENT_SCOPE`
//!   and `oauth::ORGANIZATION_COMMENT_SCOPE`. The Documents and Posts pages list the older
//!   `w_member_social` / `w_organization_social` for posting; the comment table is the one for
//!   this call.
//! - `429` `Comment create throttled: creation rate limit exceeded for member` is the short
//!   term (one minute) limit; it is `RateLimited`.
//! - The page gives NO text limit. The cap of [`COMMENT_MAX_CHARS`] is ours (UNCONFIRMED against
//!   LinkedIn; a longer text is refused locally before any request).
//! - The text is plain: `@` and `#` stay literal, and the reserved-character escaping of a
//!   post's commentary does not apply (the page's comment samples carry plain text; mentions
//!   need `message.attributes`, which are not built here).
//!
//! The request is sent once: it is in the commit phase, so a lost answer or a 5xx is
//! `OutcomeUnknown` and nobody repeats it.

use std::time::Duration;

use reqwest::Method;

use super::errors::{Api, PLATFORM, api_error};
use super::identity::{encode_component, is_author};
use super::publish::is_post_urn;
use crate::error::{Phase, SdkError};

/// The longest comment this client sends, in characters (ours).
pub const COMMENT_MAX_CHARS: usize = 1250;

/// The id of a created comment (the `x-restli-id` header).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommentId(pub String);

fn refused(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Commit, code, message)
}

/// The JSON body of the create request, or the local refusal that says why none can be built.
pub fn comment_body(
    post_urn: &str,
    actor: &str,
    text: &str,
) -> Result<serde_json::Value, SdkError> {
    if !is_post_urn(post_urn) {
        return Err(refused(
            "invalid_post_urn",
            "the post id is not a LinkedIn post URN",
        ));
    }
    if !is_author(actor) {
        return Err(refused(
            "invalid_author",
            "the author is not a member or page URN",
        ));
    }
    if text.trim().is_empty() {
        return Err(refused("empty_comment", "the comment has no text"));
    }
    if text.chars().count() > COMMENT_MAX_CHARS {
        return Err(refused("comment_too_long", "the comment is too long"));
    }
    Ok(serde_json::json!({
        "actor": actor,
        "object": post_urn,
        "message": { "text": text },
    }))
}

/// Comments on `post_urn` as `actor`.
pub async fn create(
    api: &Api,
    post_urn: &str,
    actor: &str,
    text: &str,
) -> Result<CommentId, SdkError> {
    let body = comment_body(post_urn, actor, text)?;
    let url = api.url(&format!(
        "/rest/socialActions/{}/comments",
        encode_component(post_urn)
    ));
    let answer = api
        .call(Phase::Commit, Method::POST, &url)
        .json(&body)
        .timeout(Duration::from_secs(60))
        .send(api_error)
        .await?;
    if !(200..300).contains(&answer.status) {
        return Err(answer.unexpected());
    }
    match answer.header("x-restli-id").map(str::trim) {
        Some(id) if !id.is_empty() => Ok(CommentId(id.to_string())),
        _ => Err(answer.malformed(
            "comment_id_missing",
            "the comment was accepted but its id is not in the answer",
        )),
    }
}
