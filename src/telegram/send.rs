//! Telegram: sending, editing and deleting messages.
//!
//! Every method is `POST https://api.telegram.org/bot<token>/<method>` with a JSON body, or
//! `multipart/form-data` when a file is uploaded; the answer is `{"ok":true,"result":..}`
//! (`bots/api`, read 21 Nov 2026). A file is given **by `file_id`** (no size limit, but only the bot
//! that received it can reuse it), **by HTTP URL** (5 MB for a photo, 20 MB for the rest) or **by
//! upload** (10 MB for a photo, 50 MB for the rest). In an album an uploaded file is attached with
//! `attach://<part name>`.
//!
//! A send is a `Phase::Commit` call and is never repeated: a `5xx` or a lost answer is an unknown
//! outcome and the message may exist (Telegram has no idempotency key; read the chat before sending
//! again).

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::rules::*;
use super::{PLATFORM, Telegram, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// A chat: its numeric id (negative for a group or a channel), or `@channelusername`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatId {
    Id(i64),
    Username(String),
}

impl ChatId {
    fn to_json(&self) -> Value {
        match self {
            ChatId::Id(id) => json!(id),
            ChatId::Username(name) => json!(name),
        }
    }

    fn check(&self) -> Result<(), SdkError> {
        match self {
            ChatId::Id(0) => Err(refuse("chat_invalid", "a chat id is not 0")),
            ChatId::Username(name)
                if !name.starts_with('@')
                    || !(6..=33).contains(&name.len())
                    || !name.as_bytes()[1].is_ascii_alphabetic()
                    || !name[1..]
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
            {
                Err(refuse(
                    "chat_invalid",
                    "a channel is written @username: 5 to 32 letters, digits and _, starting with a letter",
                ))
            }
            _ => Ok(()),
        }
    }
}

/// How the text is formatted: see [`escape_html`](super::escape_html) and
/// [`escape_markdown_v2`](super::escape_markdown_v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseMode {
    Html,
    MarkdownV2,
}

impl ParseMode {
    fn as_str(self) -> &'static str {
        match self {
            ParseMode::Html => "HTML",
            ParseMode::MarkdownV2 => "MarkdownV2",
        }
    }
}

/// A button under a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineButton {
    /// Opens a link.
    Url { text: String, url: String },
    /// Sends `data` (1 to 64 bytes) back to the bot in a callback query.
    Callback { text: String, data: String },
}

/// Rows of buttons under a message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InlineKeyboard {
    pub rows: Vec<Vec<InlineButton>>,
}

impl InlineKeyboard {
    /// A keyboard with one row.
    pub fn row(buttons: Vec<InlineButton>) -> InlineKeyboard {
        InlineKeyboard {
            rows: vec![buttons],
        }
    }

    fn check(&self) -> Result<(), SdkError> {
        if self.rows.is_empty() || self.rows.iter().any(Vec::is_empty) {
            return Err(refuse("keyboard_empty", "a keyboard has rows of buttons"));
        }
        for button in self.rows.iter().flatten() {
            match button {
                InlineButton::Url { text, url } => {
                    if text.trim().is_empty() || url.trim().is_empty() {
                        return Err(refuse("button_invalid", "a button needs a text and a URL"));
                    }
                }
                InlineButton::Callback { text, data } => {
                    if text.trim().is_empty() {
                        return Err(refuse("button_invalid", "a button needs a text"));
                    }
                    if data.is_empty() || data.len() > CALLBACK_DATA_MAX_BYTES {
                        return Err(refuse(
                            "callback_data_length",
                            "callback data is 1 to 64 bytes",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn to_json(&self) -> Value {
        let rows: Vec<Value> = self
            .rows
            .iter()
            .map(|row| {
                Value::Array(
                    row.iter()
                        .map(|b| match b {
                            InlineButton::Url { text, url } => json!({"text": text, "url": url}),
                            InlineButton::Callback { text, data } => {
                                json!({"text": text, "callback_data": data})
                            }
                        })
                        .collect(),
                )
            })
            .collect();
        json!({ "inline_keyboard": rows })
    }
}

/// What a message is sent with, besides its content.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SendOptions {
    pub parse_mode: Option<ParseMode>,
    /// Send without a notification sound.
    pub silent: bool,
    /// Forbid forwarding and saving.
    pub protect_content: bool,
    /// The id of a message of the chat to reply to.
    pub reply_to: Option<i64>,
    /// The topic of a forum supergroup.
    pub thread_id: Option<i64>,
    /// Do not expand the first link into a preview (text messages).
    pub no_link_preview: bool,
    pub keyboard: Option<InlineKeyboard>,
}

impl SendOptions {
    fn apply(&self, params: &mut Map<String, Value>) -> Result<(), SdkError> {
        if let Some(mode) = self.parse_mode {
            params.insert("parse_mode".into(), json!(mode.as_str()));
        }
        if self.silent {
            params.insert("disable_notification".into(), json!(true));
        }
        if self.protect_content {
            params.insert("protect_content".into(), json!(true));
        }
        if let Some(id) = self.reply_to {
            params.insert("reply_parameters".into(), json!({ "message_id": id }));
        }
        if let Some(id) = self.thread_id {
            params.insert("message_thread_id".into(), json!(id));
        }
        if self.no_link_preview {
            params.insert("link_preview_options".into(), json!({"is_disabled": true}));
        }
        if let Some(keyboard) = &self.keyboard {
            keyboard.check()?;
            params.insert("reply_markup".into(), keyboard.to_json());
        }
        Ok(())
    }
}

/// A file to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaInput {
    /// A file already on Telegram.
    FileId(String),
    /// A public HTTP(S) URL that Telegram fetches (photos up to 5 MB, other files up to 20 MB).
    Url(String),
    /// Bytes uploaded with the request (photos up to 10 MB, other files up to 50 MB).
    Upload {
        filename: String,
        mime: String,
        bytes: Vec<u8>,
    },
}

/// What kind of file it is: it decides the method and the size limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Photo,
    Video,
    /// A GIF, or H.264 video without sound.
    Animation,
    Audio,
    /// A voice note (OGG with OPUS, MP3 or M4A).
    Voice,
    Document,
}

impl MediaKind {
    fn key(self) -> &'static str {
        match self {
            MediaKind::Photo => "photo",
            MediaKind::Video => "video",
            MediaKind::Animation => "animation",
            MediaKind::Audio => "audio",
            MediaKind::Voice => "voice",
            MediaKind::Document => "document",
        }
    }

    fn method(self) -> &'static str {
        match self {
            MediaKind::Photo => "sendPhoto",
            MediaKind::Video => "sendVideo",
            MediaKind::Animation => "sendAnimation",
            MediaKind::Audio => "sendAudio",
            MediaKind::Voice => "sendVoice",
            MediaKind::Document => "sendDocument",
        }
    }

    fn upload_limit(self) -> u64 {
        if self == MediaKind::Photo {
            PHOTO_UPLOAD_MAX_BYTES
        } else {
            FILE_UPLOAD_MAX_BYTES
        }
    }
}

/// One item of an album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumItem {
    pub kind: MediaKind,
    pub media: MediaInput,
    pub caption: Option<String>,
}

/// An album item: `kind` is a photo, a video, a document or an audio.
pub fn album_item(kind: MediaKind, media: MediaInput, caption: Option<&str>) -> AlbumItem {
    AlbumItem {
        kind,
        media,
        caption: caption.map(str::to_string),
    }
}

/// What a send answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    pub message_id: i64,
    pub chat_id: i64,
    /// Unix seconds.
    pub date: i64,
}

/// The bot itself (`getMe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotInfo {
    pub id: i64,
    pub username: String,
    pub first_name: String,
    pub can_join_groups: bool,
    pub can_read_all_group_messages: bool,
}

pub(crate) fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Read, code, message)
}

/// A text is checked for its length only when it is plain: with a parse mode the 4096 characters
/// count after the markup is removed, which only Telegram can tell.
fn check_text(
    text: &str,
    mode: Option<ParseMode>,
    max: usize,
    allow_empty: bool,
    code: &str,
) -> Result<(), SdkError> {
    if !allow_empty && text.trim().is_empty() {
        return Err(refuse("text_empty", "a message needs a text"));
    }
    if mode.is_none() && text.chars().count() > max {
        return Err(refuse(code, "the text is over the limit of Telegram"));
    }
    Ok(())
}

/// A part of a multipart body.
pub(crate) struct Upload {
    part: String,
    filename: String,
    mime: String,
    bytes: Vec<u8>,
}

fn multipart(params: &Map<String, Value>, uploads: &[Upload]) -> (Vec<u8>, String) {
    let all: Vec<&[u8]> = uploads.iter().map(|u| u.bytes.as_slice()).collect();
    let boundary = crate::meta::multipart_boundary(&all.concat());
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, '"' | '\r' | '\n'))
            .collect()
    };
    let mut body = Vec::new();
    for (name, value) in params {
        let text = match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{text}\r\n",
                clean(name)
            )
            .as_bytes(),
        );
    }
    for upload in uploads {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                clean(&upload.part),
                clean(&upload.filename),
                clean(&upload.mime)
            )
            .as_bytes(),
        );
        body.extend_from_slice(&upload.bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (body, boundary)
}

fn sent_of(value: &Value) -> Option<SentMessage> {
    Some(SentMessage {
        message_id: value.get("message_id")?.as_i64()?,
        chat_id: value
            .get("chat")
            .and_then(|c| c.get("id"))
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        date: value
            .get("date")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
    })
}

impl Telegram {
    /// One call of the Bot API: the JSON (or multipart) request, the envelope, the `result`.
    pub(crate) async fn call(
        &self,
        token: &Secret<String>,
        method: &str,
        phase: Phase,
        params: Map<String, Value>,
        uploads: Vec<Upload>,
        timeout: Option<std::time::Duration>,
    ) -> Result<Value, SdkError> {
        let url = self.method_url(token.expose(), method)?;
        let mut call = self
            .http
            .request(PLATFORM, phase, Method::POST, &url)
            .secret(token.expose());
        if phase == Phase::Commit {
            call = call.no_retry();
        }
        if let Some(timeout) = timeout {
            call = call.timeout(timeout);
        }
        call = if uploads.is_empty() {
            call.json(&Value::Object(params))
        } else {
            // A 50 MB upload takes longer than the default 30 seconds: allow a minute plus a second
            // per 100 kB (about 800 kbit/s), at most an hour.
            if timeout.is_none() {
                let total: usize = uploads.iter().map(|u| u.bytes.len()).sum();
                let seconds = (60 + total / 100_000).min(3600) as u64;
                call = call.timeout(std::time::Duration::from_secs(seconds));
            }
            let (body, boundary) = multipart(&params, &uploads);
            call.bytes(
                body.into(),
                &format!("multipart/form-data; boundary={boundary}"),
            )
        };
        let answer = call
            .send(errors::read_error)
            .await
            .map_err(errors::with_wait)?;
        let value: Value = answer.json()?;
        if value.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(answer.malformed("answer_not_ok", "the answer does not say ok"));
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| answer.malformed("result_missing", "the answer has no result"))
    }

    /// The bot behind a token: `getMe`. A cheap way to check a token.
    pub async fn get_me(&self, token: &Secret<String>) -> Result<BotInfo, SdkError> {
        let result = self
            .call(token, "getMe", Phase::Read, Map::new(), Vec::new(), None)
            .await?;
        let Some(id) = result.get("id").and_then(Value::as_i64) else {
            return Err(refuse("bot_malformed", "the bot has no id"));
        };
        let text = |key: &str| {
            result
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let flag = |key: &str| result.get(key).and_then(Value::as_bool).unwrap_or(false);
        Ok(BotInfo {
            id,
            username: text("username"),
            first_name: text("first_name"),
            can_join_groups: flag("can_join_groups"),
            can_read_all_group_messages: flag("can_read_all_group_messages"),
        })
    }

    /// Sends a text message. Checked first (a plain text is at most 4096 characters); sent once.
    pub async fn send_message(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        text: &str,
        options: &SendOptions,
    ) -> Result<SentMessage, SdkError> {
        chat.check()?;
        check_text(
            text,
            options.parse_mode,
            TEXT_MAX_CHARS,
            false,
            "text_too_long",
        )?;
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        params.insert("text".into(), json!(text));
        options.apply(&mut params)?;
        let result = self
            .call(
                token,
                "sendMessage",
                Phase::Commit,
                params,
                Vec::new(),
                None,
            )
            .await?;
        sent_of(&result)
            .ok_or_else(|| refuse("message_malformed", "the answer has no message id"))
            .map_err(unknown_outcome)
    }

    /// Sends a photo, a video, a GIF, an audio, a voice note or a document, with an optional
    /// caption (at most 1024 characters when plain).
    pub async fn send_media(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        kind: MediaKind,
        media: &MediaInput,
        caption: Option<&str>,
        options: &SendOptions,
    ) -> Result<SentMessage, SdkError> {
        chat.check()?;
        if let Some(caption) = caption {
            check_text(
                caption,
                options.parse_mode,
                CAPTION_MAX_CHARS,
                true,
                "caption_too_long",
            )?;
        }
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        let mut uploads = Vec::new();
        match media {
            MediaInput::FileId(id) => {
                check_file_id(id)?;
                params.insert(kind.key().into(), json!(id));
            }
            MediaInput::Url(url) => {
                check_url(url)?;
                params.insert(kind.key().into(), json!(url));
            }
            MediaInput::Upload {
                filename,
                mime,
                bytes,
            } => {
                check_upload(kind, bytes.len() as u64)?;
                uploads.push(Upload {
                    part: kind.key().to_string(),
                    filename: filename.clone(),
                    mime: mime.clone(),
                    bytes: bytes.clone(),
                });
            }
        }
        if let Some(caption) = caption
            && !caption.is_empty()
        {
            params.insert("caption".into(), json!(caption));
        }
        options.apply(&mut params)?;
        let result = self
            .call(token, kind.method(), Phase::Commit, params, uploads, None)
            .await?;
        sent_of(&result)
            .ok_or_else(|| refuse("message_malformed", "the answer has no message id"))
            .map_err(unknown_outcome)
    }

    /// Sends 2 to 10 photos, videos, documents or audios as one album. Documents and audios can only
    /// be grouped with items of their own kind. The caption of an item is shown with it.
    pub async fn send_album(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        items: &[AlbumItem],
        options: &SendOptions,
    ) -> Result<Vec<SentMessage>, SdkError> {
        chat.check()?;
        if !(ALBUM_MIN_ITEMS..=ALBUM_MAX_ITEMS).contains(&items.len()) {
            return Err(refuse("album_count", "an album has two to ten items"));
        }
        let kinds_ok = items.iter().all(|i| {
            matches!(
                i.kind,
                MediaKind::Photo | MediaKind::Video | MediaKind::Document | MediaKind::Audio
            )
        });
        if !kinds_ok {
            return Err(refuse(
                "album_kind",
                "an album holds photos, videos, documents or audios",
            ));
        }
        let first = items[0].kind;
        let grouped = |k: MediaKind| matches!(k, MediaKind::Document | MediaKind::Audio);
        if items
            .iter()
            .any(|i| (grouped(i.kind) || grouped(first)) && i.kind != first)
        {
            return Err(refuse(
                "album_mixed",
                "documents and audios can only be grouped with their own kind",
            ));
        }
        let mut media = Vec::new();
        let mut uploads = Vec::new();
        for (index, item) in items.iter().enumerate() {
            let mut entry = Map::new();
            entry.insert("type".into(), json!(item.kind.key()));
            match &item.media {
                MediaInput::FileId(id) => {
                    check_file_id(id)?;
                    entry.insert("media".into(), json!(id));
                }
                MediaInput::Url(url) => {
                    check_url(url)?;
                    entry.insert("media".into(), json!(url));
                }
                MediaInput::Upload {
                    filename,
                    mime,
                    bytes,
                } => {
                    check_upload(item.kind, bytes.len() as u64)?;
                    let part = format!("file{index}");
                    entry.insert("media".into(), json!(format!("attach://{part}")));
                    uploads.push(Upload {
                        part,
                        filename: filename.clone(),
                        mime: mime.clone(),
                        bytes: bytes.clone(),
                    });
                }
            }
            if let Some(caption) = &item.caption {
                check_text(
                    caption,
                    options.parse_mode,
                    CAPTION_MAX_CHARS,
                    true,
                    "caption_too_long",
                )?;
                if !caption.is_empty() {
                    entry.insert("caption".into(), json!(caption));
                    if let Some(mode) = options.parse_mode {
                        entry.insert("parse_mode".into(), json!(mode.as_str()));
                    }
                }
            }
            media.push(Value::Object(entry));
        }
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        params.insert("media".into(), Value::Array(media));
        // An album takes no inline keyboard and no parse mode of its own (the captions carry it).
        let mut shared = options.clone();
        shared.parse_mode = None;
        shared.keyboard = None;
        shared.no_link_preview = false;
        shared.apply(&mut params)?;
        let result = self
            .call(
                token,
                "sendMediaGroup",
                Phase::Commit,
                params,
                uploads,
                None,
            )
            .await?;
        let Some(list) = result.as_array() else {
            return Err(unknown_outcome(refuse(
                "album_malformed",
                "the answer is not a list of messages",
            )));
        };
        let sent: Vec<SentMessage> = list.iter().filter_map(sent_of).collect();
        if sent.len() != items.len() {
            return Err(unknown_outcome(refuse(
                "album_malformed",
                "the answer does not list every message of the album",
            )));
        }
        Ok(sent)
    }

    /// Changes the text of a message of the bot (`editMessageText`).
    pub async fn edit_message_text(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        message_id: i64,
        text: &str,
        options: &SendOptions,
    ) -> Result<SentMessage, SdkError> {
        chat.check()?;
        check_message_id(message_id)?;
        check_text(
            text,
            options.parse_mode,
            TEXT_MAX_CHARS,
            false,
            "text_too_long",
        )?;
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        params.insert("message_id".into(), json!(message_id));
        params.insert("text".into(), json!(text));
        if let Some(mode) = options.parse_mode {
            params.insert("parse_mode".into(), json!(mode.as_str()));
        }
        if options.no_link_preview {
            params.insert("link_preview_options".into(), json!({"is_disabled": true}));
        }
        if let Some(keyboard) = &options.keyboard {
            keyboard.check()?;
            params.insert("reply_markup".into(), keyboard.to_json());
        }
        let result = self
            .call(
                token,
                "editMessageText",
                Phase::Commit,
                params,
                Vec::new(),
                None,
            )
            .await?;
        sent_of(&result)
            .ok_or_else(|| refuse("message_malformed", "the answer has no message"))
            .map_err(unknown_outcome)
    }

    /// Changes the caption of a media message of the bot (`editMessageCaption`).
    pub async fn edit_message_caption(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        message_id: i64,
        caption: &str,
        options: &SendOptions,
    ) -> Result<SentMessage, SdkError> {
        chat.check()?;
        check_message_id(message_id)?;
        check_text(
            caption,
            options.parse_mode,
            CAPTION_MAX_CHARS,
            true,
            "caption_too_long",
        )?;
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        params.insert("message_id".into(), json!(message_id));
        params.insert("caption".into(), json!(caption));
        if let Some(mode) = options.parse_mode {
            params.insert("parse_mode".into(), json!(mode.as_str()));
        }
        if let Some(keyboard) = &options.keyboard {
            keyboard.check()?;
            params.insert("reply_markup".into(), keyboard.to_json());
        }
        let result = self
            .call(
                token,
                "editMessageCaption",
                Phase::Commit,
                params,
                Vec::new(),
                None,
            )
            .await?;
        sent_of(&result)
            .ok_or_else(|| refuse("message_malformed", "the answer has no message"))
            .map_err(unknown_outcome)
    }

    /// Deletes a message. A message of the bot can be deleted within 48 hours of being sent; the bot
    /// needs administrator rights to delete the messages of others in a group.
    pub async fn delete_message(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        message_id: i64,
    ) -> Result<(), SdkError> {
        chat.check()?;
        check_message_id(message_id)?;
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        params.insert("message_id".into(), json!(message_id));
        let result = self
            .call(
                token,
                "deleteMessage",
                Phase::Commit,
                params,
                Vec::new(),
                None,
            )
            .await?;
        if result.as_bool() == Some(true) {
            Ok(())
        } else {
            Err(unknown_outcome(refuse(
                "delete_not_confirmed",
                "the answer does not say true",
            )))
        }
    }

    /// Copies a message to another chat without a link to the original (`copyMessage`): the new
    /// message's id.
    pub async fn copy_message(
        &self,
        token: &Secret<String>,
        chat: &ChatId,
        from_chat: &ChatId,
        message_id: i64,
        options: &SendOptions,
    ) -> Result<i64, SdkError> {
        chat.check()?;
        from_chat.check()?;
        check_message_id(message_id)?;
        let mut params = Map::new();
        params.insert("chat_id".into(), chat.to_json());
        params.insert("from_chat_id".into(), from_chat.to_json());
        params.insert("message_id".into(), json!(message_id));
        options.apply(&mut params)?;
        let result = self
            .call(
                token,
                "copyMessage",
                Phase::Commit,
                params,
                Vec::new(),
                None,
            )
            .await?;
        result
            .get("message_id")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                unknown_outcome(refuse("message_malformed", "the answer has no message id"))
            })
    }

    /// Answers a button press (`answerCallbackQuery`), which stops the button's progress indicator.
    /// `text` (at most 200 characters) is shown to the user, as an alert when `show_alert`.
    pub async fn answer_callback_query(
        &self,
        token: &Secret<String>,
        callback_query_id: &str,
        text: Option<&str>,
        show_alert: bool,
    ) -> Result<(), SdkError> {
        if callback_query_id.is_empty() {
            return Err(refuse(
                "callback_id_missing",
                "the callback query id is empty",
            ));
        }
        let mut params = Map::new();
        params.insert("callback_query_id".into(), json!(callback_query_id));
        if let Some(text) = text {
            if text.chars().count() > CALLBACK_ANSWER_MAX_CHARS {
                return Err(refuse(
                    "answer_too_long",
                    "an answer is at most 200 characters",
                ));
            }
            params.insert("text".into(), json!(text));
        }
        if show_alert {
            params.insert("show_alert".into(), json!(true));
        }
        self.call(
            token,
            "answerCallbackQuery",
            Phase::Read,
            params,
            Vec::new(),
            None,
        )
        .await
        .map(|_| ())
    }
}

/// A send whose answer cannot be read: the message may exist.
fn unknown_outcome(mut error: SdkError) -> SdkError {
    error.class = crate::ErrorClass::OutcomeUnknown;
    error.phase = Phase::Commit;
    error
}

fn check_file_id(id: &str) -> Result<(), SdkError> {
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return Err(refuse(
            "file_id_invalid",
            "a file id is not empty and has no spaces",
        ));
    }
    Ok(())
}

fn check_url(url: &str) -> Result<(), SdkError> {
    if !(url.starts_with("https://") || url.starts_with("http://"))
        || url.chars().any(char::is_whitespace)
    {
        return Err(refuse("url_invalid", "a file URL is an http(s) URL"));
    }
    Ok(())
}

fn check_upload(kind: MediaKind, size: u64) -> Result<(), SdkError> {
    if size == 0 {
        return Err(refuse("upload_empty", "the file is empty"));
    }
    if size > kind.upload_limit() {
        return Err(refuse(
            "upload_too_big",
            "an upload is at most 10 MB for a photo and 50 MB for any other file",
        ));
    }
    Ok(())
}

fn check_message_id(id: i64) -> Result<(), SdkError> {
    if id <= 0 {
        return Err(refuse(
            "message_id_invalid",
            "a message id is a positive number",
        ));
    }
    Ok(())
}
