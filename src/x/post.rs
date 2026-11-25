//! X: creating and deleting a post.
//!
//! `POST /2/tweets` (`x-api/posts/creation-of-a-post`, read 21 Nov 2026) takes
//! `{"text", "reply":{"in_reply_to_tweet_id"}, "media":{"media_ids":[..]}, "poll":{"options",
//! "duration_minutes"}, "reply_settings"}` and answers **`201`** `{"data":{"id","text"}}`. It needs
//! `tweet.read`, `tweet.write` and `users.read`. `text` is "required unless media is provided" and is
//! at most 280 characters unless the account has X Premium. A thread is a chain of replies: there is
//! no thread endpoint. Quote posts (`quote_tweet_id`) need Enterprise and are not offered.
//! `DELETE /2/tweets/{id}` answers **`200`** `{"data":{"deleted":true}}` and needs `tweet.write`.
//!
//! Costs on pay-per-use: $0.015 a post, **$0.20 a post that carries a URL**.
//!
//! A publish is a `Phase::Commit` call and is never repeated. X refuses a duplicate post with a
//! `403`; after an unknown outcome read the account's newest posts before posting again.

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::rules::*;
use super::{PLATFORM, X, errors};
use crate::error::{ErrorClass, Phase, SdkError};
use crate::secret::Secret;

/// A poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XPoll {
    /// Two to four options of at most 25 characters.
    pub options: Vec<String>,
    /// How long it runs: 5 to 10,080 minutes.
    pub duration_minutes: u32,
}

/// A post.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct XPost {
    pub text: String,
    /// The id of the post to reply to (a thread is a chain of these).
    pub reply_to: Option<String>,
    /// Media ids from [`X::upload_media`]: up to four photos, or one GIF or video.
    pub media_ids: Vec<String>,
    pub poll: Option<XPoll>,
    /// `following`, `mentionedUsers`, `subscribers` or `verified`: who may reply.
    pub reply_settings: Option<String>,
    /// Set for an account with X Premium, which may post more than 280 characters: the length is then
    /// left to X.
    pub long_text: bool,
}

impl XPost {
    /// A text post.
    pub fn text(text: &str) -> XPost {
        XPost {
            text: text.to_string(),
            ..XPost::default()
        }
    }

    /// A reply to the post `id`.
    pub fn reply_to(mut self, id: &str) -> XPost {
        self.reply_to = Some(id.to_string());
        self
    }

    /// Attaches uploaded media.
    pub fn with_media(mut self, media_ids: &[&str]) -> XPost {
        self.media_ids = media_ids.iter().map(|m| m.to_string()).collect();
        self
    }

    /// Adds a poll.
    pub fn with_poll(mut self, options: &[&str], duration_minutes: u32) -> XPost {
        self.poll = Some(XPoll {
            options: options.iter().map(|o| o.to_string()).collect(),
            duration_minutes,
        });
        self
    }

    /// The request body.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        if !self.text.is_empty() {
            map.insert("text".into(), json!(self.text));
        }
        if let Some(id) = &self.reply_to {
            map.insert("reply".into(), json!({ "in_reply_to_tweet_id": id }));
        }
        if !self.media_ids.is_empty() {
            map.insert("media".into(), json!({ "media_ids": self.media_ids }));
        }
        if let Some(poll) = &self.poll {
            map.insert(
                "poll".into(),
                json!({ "options": poll.options, "duration_minutes": poll.duration_minutes }),
            );
        }
        if let Some(settings) = &self.reply_settings {
            map.insert("reply_settings".into(), json!(settings));
        }
        Value::Object(map)
    }
}

/// What a post answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedTweet {
    pub id: String,
    pub text: String,
}

/// A thread that stopped: the posts that were made, the index of the one that failed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadFailure {
    pub posted: Vec<PostedTweet>,
    pub failed_index: usize,
    pub error: SdkError,
}

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Read, code, message)
}

/// The weight of one character as X has long counted it (twitter-text): Latin and the common
/// punctuation ranges weigh 1, every other character (CJK, Hangul, kana, emoji) weighs 2.
fn char_weight(c: char) -> usize {
    match c as u32 {
        0x0000..=0x10FF | 0x2000..=0x200D | 0x2010..=0x201F | 0x2032..=0x2037 => 1,
        _ => 2,
    }
}

fn weight_of(text: &str) -> usize {
    text.chars().map(char_weight).sum()
}

/// The length X is likely to count, as weighted characters. A link counts as 23 wherever it sits in
/// a word (`(https://x.com/a)`, `see:https://x.com`, `HTTPS://X.COM`), with the punctuation that
/// closes it counted on its own. The pages read do not state the counting rules, so this is an
/// estimate of the twitter-text rules: it is used to refuse only what is surely too long.
pub fn estimated_length(text: &str) -> usize {
    let mut total = 0;
    let mut word = String::new();
    let flush = |word: &mut String, total: &mut usize| {
        let lower = word.to_ascii_lowercase();
        let start = lower.find("https://").or_else(|| lower.find("http://"));
        match start {
            Some(start) => {
                let (before, rest) = word.split_at(start);
                let link = rest.trim_end_matches(|c: char| ".,;:!?)]}'\"".contains(c));
                *total += weight_of(before) + LINK_ESTIMATED_CHARS + weight_of(&rest[link.len()..]);
            }
            None => *total += weight_of(word),
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_whitespace() {
            flush(&mut word, &mut total);
            total += 1;
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut total);
    total
}

/// Checks a post before any request: nothing is sent for a post X would refuse for its shape.
pub fn check_post(post: &XPost) -> Result<(), SdkError> {
    if post.text.trim().is_empty() && post.media_ids.is_empty() && post.poll.is_none() {
        return Err(refuse("post_empty", "a post needs text, media or a poll"));
    }
    if !post.long_text && estimated_length(&post.text) > POST_MAX_CHARS {
        return Err(refuse(
            "text_too_long",
            "a post is at most 280 characters unless the account has X Premium (set long_text)",
        ));
    }
    if post.media_ids.len() > MEDIA_PER_POST_MAX {
        return Err(refuse("media_count", "a post holds at most four media"));
    }
    if post.media_ids.iter().any(|id| id.trim().is_empty()) {
        return Err(refuse("media_id_empty", "a media id is empty"));
    }
    if let Some(poll) = &post.poll {
        if !post.media_ids.is_empty() {
            return Err(refuse(
                "poll_with_media",
                "a post cannot hold a poll and media",
            ));
        }
        if !(POLL_OPTIONS_MIN..=POLL_OPTIONS_MAX).contains(&poll.options.len()) {
            return Err(refuse("poll_options", "a poll has two to four options"));
        }
        if poll
            .options
            .iter()
            .any(|o| o.is_empty() || o.chars().count() > POLL_OPTION_MAX_CHARS)
        {
            return Err(refuse(
                "poll_option_length",
                "a poll option is 1 to 25 characters",
            ));
        }
        if !(POLL_DURATION_MIN_MINUTES..=POLL_DURATION_MAX_MINUTES).contains(&poll.duration_minutes)
        {
            return Err(refuse("poll_duration", "a poll runs 5 to 10,080 minutes"));
        }
    }
    if post
        .reply_to
        .as_deref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return Err(refuse("reply_to_empty", "the post to reply to has no id"));
    }
    if let Some(settings) = &post.reply_settings
        && !["following", "mentionedUsers", "subscribers", "verified"].contains(&settings.as_str())
    {
        return Err(refuse("reply_settings_invalid", "unknown reply setting"));
    }
    Ok(())
}

impl X {
    /// Posts `post`. Checked first ([`check_post`]); sent once and never repeated.
    pub async fn create_post(
        &self,
        access: &Secret<String>,
        post: &XPost,
    ) -> Result<PostedTweet, SdkError> {
        check_post(post)?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.url("/2/tweets"),
            )
            .bearer(access)
            .no_retry()
            .json(&post.to_json())
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let data = value.get("data");
        let id = data.and_then(|d| d.get("id")).and_then(Value::as_str);
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            return Err(answer.malformed(
                "post_id_missing",
                "the answer has no post id: the post may have been made",
            ));
        };
        Ok(PostedTweet {
            id: id.to_string(),
            text: data
                .and_then(|d| d.get("text"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// Posts a thread: each post after the first replies to the one before it (any `reply_to` of
    /// the first post starts the chain under that post). Every post is checked before the first is
    /// sent. A failure stops the thread and says which posts were made.
    pub async fn publish_thread(
        &self,
        access: &Secret<String>,
        posts: &[XPost],
    ) -> Result<Vec<PostedTweet>, Box<ThreadFailure>> {
        if posts.is_empty() {
            return Err(Box::new(ThreadFailure {
                posted: Vec::new(),
                failed_index: 0,
                error: refuse("thread_empty", "a thread needs at least one post"),
            }));
        }
        for (index, post) in posts.iter().enumerate() {
            check_post(post).map_err(|error| {
                Box::new(ThreadFailure {
                    posted: Vec::new(),
                    failed_index: index,
                    error,
                })
            })?;
        }
        let mut posted: Vec<PostedTweet> = Vec::new();
        for (index, post) in posts.iter().enumerate() {
            let mut next = post.clone();
            if let Some(previous) = posted.last() {
                next.reply_to = Some(previous.id.clone());
            }
            match self.create_post(access, &next).await {
                Ok(made) => posted.push(made),
                Err(error) => {
                    return Err(Box::new(ThreadFailure {
                        posted,
                        failed_index: index,
                        error,
                    }));
                }
            }
        }
        Ok(posted)
    }

    /// Deletes a post of the member: `DELETE /2/tweets/{id}`.
    pub async fn delete_post(&self, access: &Secret<String>, id: &str) -> Result<(), SdkError> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err(refuse("post_id_invalid", "a post id is a number"));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::DELETE,
                &self.url(&format!("/2/tweets/{id}")),
            )
            .bearer(access)
            .no_retry()
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        if value
            .get("data")
            .and_then(|d| d.get("deleted"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            Ok(())
        } else {
            // A definite "not deleted" is a refusal, not an unknown outcome.
            let said_false = value
                .get("data")
                .and_then(|d| d.get("deleted"))
                .and_then(Value::as_bool)
                == Some(false);
            if said_false {
                Err(SdkError::new(
                    PLATFORM,
                    Phase::Commit,
                    ErrorClass::RuleRefused,
                    "post_not_deleted",
                    "X answered that the post was not deleted",
                    &[],
                ))
            } else {
                Err(answer.malformed("delete_not_confirmed", "the answer does not say deleted"))
            }
        }
    }
}
