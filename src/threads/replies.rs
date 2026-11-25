//! Threads: reading the replies to a post and moderating them.
//!
//! T11 (<https://developers.facebook.com/documentation/threads/retrieve-and-manage-replies/replies-and-conversations>,
//! read 20 Nov 2026): `GET /{post}/replies` answers the top-level replies, and
//! `GET /{post}/conversation` all the replies at every depth, flattened (only for a post that has no
//! parent). Both take `reverse` (the default is `true`, newest first), `fields` and the paging
//! parameters, and answer `{"data":[..],"paging":{"cursors":{"before","after"}}}`. `hide_status` is
//! `NOT_HUSHED`, `UNHUSHED`, `HIDDEN`, `COVERED`, `BLOCKED` or `RESTRICTED`. Both need
//! `threads_basic` and `threads_read_replies`.
//!
//! T12 (<https://developers.facebook.com/documentation/threads/reply-management>):
//! `POST /{reply}/manage_reply` with `hide=true|false` hides or shows a top-level reply (and all its
//! nested replies) and answers `{"success":true}`. Reply approvals: a post made with
//! `enable_reply_approvals` collects replies in `GET /{post}/pending_replies` (`approval_status`
//! `pending` or `ignored`, case-sensitive; the extra field `reply_approval_status`), and
//! `POST /{reply}/manage_pending_reply` with `approve=true|false` approves or ignores one (an ignored
//! reply can still be approved later). Both need `threads_manage_replies`.
//!
//! Paging uses cursors only: a page carries `before` and `after`, and the last page may still carry
//! a cursor, so a page with no replies ends the walk. `before` and `after` are not sent together.

use reqwest::Method;
use serde_json::Value;

use super::{PLATFORM, Threads, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// A reply as Threads describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ThreadsReply {
    pub id: String,
    /// The text; empty for a reply without any.
    pub text: String,
    pub username: Option<String>,
    /// As Threads writes it (`2026-11-20T02:37:09+0000`).
    pub timestamp: Option<String>,
    pub permalink: Option<String>,
    /// `NOT_HUSHED`, `UNHUSHED`, `HIDDEN`, `COVERED`, `BLOCKED` or `RESTRICTED`.
    pub hide_status: Option<String>,
    /// `pending` or `ignored`; only in the list of pending replies.
    pub reply_approval_status: Option<String>,
    pub has_replies: bool,
}

/// One page of replies and the cursors around it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepliesPage {
    pub replies: Vec<ThreadsReply>,
    /// Pass as [`PageRequest::after`] for the next page.
    pub after: Option<String>,
    pub before: Option<String>,
}

/// Which page of replies to read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageRequest {
    /// Replies per page, kept between 1 and 100; Threads' default is 25.
    pub limit: Option<u32>,
    /// The `after` cursor of the previous page.
    pub after: Option<String>,
    /// `Some(false)` asks for the oldest first; Threads' default is newest first.
    pub reverse: Option<bool>,
}

const REPLY_FIELDS: &str = "id,text,username,timestamp,permalink,hide_status,has_replies";
const PENDING_FIELDS: &str =
    "id,text,username,timestamp,permalink,hide_status,has_replies,reply_approval_status";

fn reply_of(value: &Value) -> Option<ThreadsReply> {
    let id = match value.get("id")? {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    Some(ThreadsReply {
        id,
        text: text("text").unwrap_or_default(),
        username: text("username"),
        timestamp: text("timestamp"),
        permalink: text("permalink"),
        hide_status: text("hide_status"),
        reply_approval_status: text("reply_approval_status"),
        has_replies: value
            .get("has_replies")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

impl Threads {
    async fn replies_call(
        &self,
        access: &Secret<String>,
        path: &str,
        fields: &str,
        request: &PageRequest,
        approval_status: Option<&str>,
    ) -> Result<RepliesPage, SdkError> {
        let limit = request.limit.map(|l| l.clamp(1, 100).to_string());
        let mut query: Vec<(&str, &str)> = vec![
            ("fields", fields),
            ("access_token", access.expose().as_str()),
        ];
        if let Some(limit) = &limit {
            query.push(("limit", limit.as_str()));
        }
        if let Some(after) = &request.after {
            query.push(("after", after.as_str()));
        }
        if let Some(reverse) = request.reverse {
            query.push(("reverse", if reverse { "true" } else { "false" }));
        }
        if let Some(status) = approval_status {
            query.push(("approval_status", status));
        }
        let answer = self
            .http
            .request(PLATFORM, Phase::Read, Method::GET, &self.versioned(path))
            .secret(access.expose())
            .query(&query)
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(list) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("replies_malformed", "the answer has no data list"));
        };
        let cursor = |name: &str| {
            value
                .get("paging")
                .and_then(|p| p.get("cursors"))
                .and_then(|c| c.get(name))
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_string)
        };
        Ok(RepliesPage {
            replies: list.iter().filter_map(reply_of).collect(),
            after: cursor("after"),
            before: cursor("before"),
        })
    }

    /// The top-level replies to a post (T11).
    pub async fn list_replies(
        &self,
        access: &Secret<String>,
        post_id: &str,
        request: &PageRequest,
    ) -> Result<RepliesPage, SdkError> {
        self.replies_call(
            access,
            &format!("/{post_id}/replies"),
            REPLY_FIELDS,
            request,
            None,
        )
        .await
    }

    /// All the replies to a post at every depth, flattened (T11). Only for a post that is not
    /// itself a reply.
    pub async fn list_conversation(
        &self,
        access: &Secret<String>,
        post_id: &str,
        request: &PageRequest,
    ) -> Result<RepliesPage, SdkError> {
        self.replies_call(
            access,
            &format!("/{post_id}/conversation"),
            REPLY_FIELDS,
            request,
            None,
        )
        .await
    }

    /// The replies waiting for approval on a post made with `enable_reply_approvals` (T12).
    /// `approval_status` is `pending` or `ignored` (case-sensitive); `None` lets Threads choose.
    pub async fn list_pending_replies(
        &self,
        access: &Secret<String>,
        post_id: &str,
        request: &PageRequest,
        approval_status: Option<&str>,
    ) -> Result<RepliesPage, SdkError> {
        self.replies_call(
            access,
            &format!("/{post_id}/pending_replies"),
            PENDING_FIELDS,
            request,
            approval_status,
        )
        .await
    }

    /// `POST {reply}/{action}` with one flag; the answer must say `success`.
    async fn reply_switch(
        &self,
        access: &Secret<String>,
        reply_id: &str,
        action: &str,
        flag: (&str, bool),
    ) -> Result<(), SdkError> {
        let value = if flag.1 { "true" } else { "false" };
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.checked_path(reply_id.as_ref(), &format!("/{action}"))?,
            )
            .secret(access.expose())
            .no_retry()
            .form(&[(flag.0, value), ("access_token", access.expose().as_str())])
            .send(errors::read_error)
            .await?;
        let body: Value = answer.json()?;
        if body.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(answer.malformed("switch_not_confirmed", "the answer does not say success"))
        }
    }

    /// Hides (`true`) or shows (`false`) a top-level reply and its nested replies (T12). Needs
    /// `threads_manage_replies`. Sent once.
    pub async fn hide_reply(
        &self,
        access: &Secret<String>,
        reply_id: &str,
        hidden: bool,
    ) -> Result<(), SdkError> {
        self.reply_switch(access, reply_id, "manage_reply", ("hide", hidden))
            .await
    }

    /// Approves (`true`) or ignores (`false`) a pending reply (T12). An ignored reply can still be
    /// approved later. Needs `threads_manage_replies`. Sent once.
    pub async fn approve_reply(
        &self,
        access: &Secret<String>,
        reply_id: &str,
        approve: bool,
    ) -> Result<(), SdkError> {
        self.reply_switch(
            access,
            reply_id,
            "manage_pending_reply",
            ("approve", approve),
        )
        .await
    }
}
