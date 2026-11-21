//! Telegram: the webhook check and the update payload.
//!
//! **The check.** When a webhook is set with a `secret_token`, every request carries it in the header
//! `X-Telegram-Bot-Api-Secret-Token`; [`verify_secret_token`] compares it in constant time. Telegram
//! signs nothing else: the FAQ also suggests a secret path in the URL, and the requests come from
//! `149.154.160.0/20` and `91.108.4.0/22` (`bots/webhooks`, read 21 Nov 2026). Answer with a `2xx`.
//!
//! **The payload** (`bots/api`, "Update"): `{"update_id":N,"message":{..}}`, with at most one of
//! `message`, `edited_message`, `channel_post`, `edited_channel_post`, `callback_query` and some
//! thirty other kinds. The first five are typed here; any other kind arrives as
//! [`UpdateKind::Other`] with its name and raw JSON, so nothing is lost. Updates are numbered in
//! sequence: [`Update::update_id`] is the key to drop a repeated delivery.
//!
//! A chat `id` can exceed 32 bits (the page says 52): ids are `i64`. An entity's `offset` and `length`
//! count UTF-16 units, not characters; entities are not read here.

use serde_json::Value;

use super::PLATFORM;
use crate::error::{Phase, SdkError};

/// True when `header` is the secret token this webhook was set with. An empty expected token never
/// matches.
pub fn verify_secret_token(expected: &str, header: &str) -> bool {
    crate::oauth::verify_state(expected, header.trim())
}

/// A chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub id: i64,
    /// `private`, `group`, `supergroup` or `channel`.
    pub kind: String,
    pub title: Option<String>,
    pub username: Option<String>,
}

/// A user or a bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub is_bot: bool,
    pub first_name: String,
    pub username: Option<String>,
}

/// A file in a message: a photo (its largest size), a video, an animation, an audio, a voice note, a
/// document, a video note or a sticker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    /// `photo`, `video`, `animation`, `audio`, `voice`, `document`, `video_note` or `sticker`.
    pub kind: String,
    /// To send it again, or to download it with [`Telegram::get_file`](super::Telegram).
    pub file_id: String,
    /// The same for every bot and every time.
    pub file_unique_id: String,
}

/// A message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub message_id: i64,
    pub chat: Chat,
    /// The sender; absent in a channel post.
    pub from: Option<User>,
    /// Unix seconds.
    pub date: i64,
    pub edit_date: Option<i64>,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub media: Option<Media>,
    pub reply_to_message_id: Option<i64>,
    pub thread_id: Option<i64>,
    /// The messages of one album share it.
    pub media_group_id: Option<String>,
    /// Set on the service message of a group that became a supergroup: the new chat id.
    pub migrate_to_chat_id: Option<i64>,
}

/// A press of an inline button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallbackQuery {
    /// Answer it with [`Telegram::answer_callback_query`](super::Telegram).
    pub id: String,
    pub from: User,
    /// The `callback_data` of the button.
    pub data: Option<String>,
    /// The message that held the button (absent when it is no longer accessible).
    pub chat_id: Option<i64>,
    pub message_id: Option<i64>,
    pub inline_message_id: Option<String>,
}

/// What an update holds.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateKind {
    Message(Message),
    EditedMessage(Message),
    ChannelPost(Message),
    EditedChannelPost(Message),
    CallbackQuery(CallbackQuery),
    /// Any other kind (`my_chat_member`, `inline_query`, `poll`, ...), with its name and its JSON.
    Other {
        name: String,
        raw: Value,
    },
}

/// An update.
#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    /// Sequential: the key to drop a repeated delivery, and one below the `offset` that confirms it.
    pub update_id: i64,
    pub kind: UpdateKind,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn user_of(value: &Value) -> Option<User> {
    Some(User {
        id: value.get("id")?.as_i64()?,
        is_bot: value
            .get("is_bot")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        first_name: text(value, "first_name").unwrap_or_default(),
        username: text(value, "username"),
    })
}

fn media_of(message: &Value) -> Option<Media> {
    for kind in [
        "photo",
        "video",
        "animation",
        "audio",
        "voice",
        "document",
        "video_note",
        "sticker",
    ] {
        let Some(value) = message.get(kind) else {
            continue;
        };
        // A photo is a list of sizes, the largest last.
        let item = match value {
            Value::Array(sizes) => sizes.last(),
            other => Some(other),
        };
        if let Some(item) = item
            && let Some(file_id) = text(item, "file_id")
        {
            return Some(Media {
                kind: kind.to_string(),
                file_id,
                file_unique_id: text(item, "file_unique_id").unwrap_or_default(),
            });
        }
    }
    None
}

fn message_of(value: &Value) -> Option<Message> {
    let chat = value.get("chat")?;
    Some(Message {
        message_id: value.get("message_id")?.as_i64()?,
        chat: Chat {
            id: chat.get("id")?.as_i64()?,
            kind: text(chat, "type").unwrap_or_default(),
            title: text(chat, "title"),
            username: text(chat, "username"),
        },
        from: value.get("from").and_then(user_of),
        date: value
            .get("date")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        edit_date: value.get("edit_date").and_then(Value::as_i64),
        text: text(value, "text"),
        caption: text(value, "caption"),
        media: media_of(value),
        reply_to_message_id: value
            .get("reply_to_message")
            .and_then(|m| m.get("message_id"))
            .and_then(Value::as_i64),
        thread_id: value.get("message_thread_id").and_then(Value::as_i64),
        media_group_id: text(value, "media_group_id"),
        migrate_to_chat_id: value.get("migrate_to_chat_id").and_then(Value::as_i64),
    })
}

fn callback_of(value: &Value) -> Option<CallbackQuery> {
    let message = value.get("message");
    Some(CallbackQuery {
        id: text(value, "id")?,
        from: value.get("from").and_then(user_of)?,
        data: text(value, "data"),
        chat_id: message
            .and_then(|m| m.get("chat"))
            .and_then(|c| c.get("id"))
            .and_then(Value::as_i64),
        message_id: message
            .and_then(|m| m.get("message_id"))
            .and_then(Value::as_i64),
        inline_message_id: text(value, "inline_message_id"),
    })
}

/// One update of a `getUpdates` list or of a webhook body; `None` when it has no `update_id`.
pub(crate) fn parse_update_value(value: &Value) -> Option<Update> {
    let update_id = value.get("update_id")?.as_i64()?;
    let object = value.as_object()?;
    let typed =
        |key: &str, make: fn(Message) -> UpdateKind| object.get(key).and_then(message_of).map(make);
    let kind = typed("message", UpdateKind::Message)
        .or_else(|| typed("edited_message", UpdateKind::EditedMessage))
        .or_else(|| typed("channel_post", UpdateKind::ChannelPost))
        .or_else(|| typed("edited_channel_post", UpdateKind::EditedChannelPost))
        .or_else(|| {
            object
                .get("callback_query")
                .and_then(callback_of)
                .map(UpdateKind::CallbackQuery)
        })
        .or_else(|| {
            object
                .iter()
                .find(|(key, _)| key.as_str() != "update_id")
                .map(|(name, raw)| UpdateKind::Other {
                    name: name.clone(),
                    raw: raw.clone(),
                })
        })?;
    Some(Update { update_id, kind })
}

/// Reads the body of a webhook request. A body that is not JSON, or has no `update_id`, is an
/// error. Nothing here trusts the body: check [`verify_secret_token`] first.
pub fn parse_update(body: &[u8]) -> Result<Update, SdkError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        SdkError::refused(
            PLATFORM,
            Phase::Read,
            "webhook_not_json",
            "the body is not JSON",
        )
    })?;
    parse_update_value(&value).ok_or_else(|| {
        SdkError::refused(
            PLATFORM,
            Phase::Read,
            "update_malformed",
            "the body is not an update",
        )
    })
}
