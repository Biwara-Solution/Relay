//! WhatsApp: sending a message and marking one read.
//!
//! `POST /{phone-number-id}/messages` with
//! `{"messaging_product":"whatsapp","recipient_type":"individual","to":..,"type":..,"<type>":{..}}`
//! answers `{"messaging_product":"whatsapp","contacts":[{"input","wa_id"}],"messages":[{"id":"wamid.."}]}`
//! (`messages/send-messages`, read 21 Nov 2026). A `200` only means accepted. Free-form messages may
//! be sent only inside the 24-hour window that a message from the recipient opens; outside it only an
//! approved template may be sent (error `131047` otherwise). The recipient must have opted in.
//!
//! The request is a `Phase::Commit` call and is **never repeated**: a repeat is another message.

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::rules::*;
use super::{PLATFORM, WhatsApp, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// A media file, by a public link (Meta fetches it and caches it for ten minutes) or by the id an
/// upload answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaRef {
    Link(String),
    Id(String),
}

impl MediaRef {
    fn json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        match self {
            MediaRef::Link(url) => map.insert("link".into(), json!(url)),
            MediaRef::Id(id) => map.insert("id".into(), json!(id)),
        };
        map
    }

    fn is_empty(&self) -> bool {
        match self {
            MediaRef::Link(v) | MediaRef::Id(v) => v.trim().is_empty(),
        }
    }
}

/// One parameter of a template component.
#[derive(Debug, Clone, PartialEq)]
pub enum TemplateParam {
    /// `{"type":"text","text":..}`; `name` is the `parameter_name` of a template with named
    /// variables.
    Text { text: String, name: Option<String> },
    /// A parameter object passed as it is: for `currency`, `date_time`, and the image, document or
    /// video parameter of a header, whose send-side shapes the documentation read for this client
    /// does not give.
    Raw(Value),
}

impl TemplateParam {
    /// A positional text parameter.
    pub fn text(text: &str) -> TemplateParam {
        TemplateParam::Text {
            text: text.to_string(),
            name: None,
        }
    }

    fn json(&self) -> Value {
        match self {
            TemplateParam::Text { text, name } => {
                let mut map = Map::new();
                map.insert("type".into(), json!("text"));
                if let Some(name) = name {
                    map.insert("parameter_name".into(), json!(name));
                }
                map.insert("text".into(), json!(text));
                Value::Object(map)
            }
            TemplateParam::Raw(value) => value.clone(),
        }
    }
}

/// One component of a template send: `header`, `body` or `button` (with its `sub_type` and `index`).
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateComponent {
    pub kind: String,
    pub sub_type: Option<String>,
    pub index: Option<u32>,
    pub parameters: Vec<TemplateParam>,
}

impl TemplateComponent {
    /// The body component with text parameters in order.
    pub fn body(texts: &[&str]) -> TemplateComponent {
        TemplateComponent {
            kind: "body".to_string(),
            sub_type: None,
            index: None,
            parameters: texts.iter().map(|t| TemplateParam::text(t)).collect(),
        }
    }

    fn json(&self) -> Value {
        let mut map = Map::new();
        map.insert("type".into(), json!(self.kind));
        if let Some(sub) = &self.sub_type {
            map.insert("sub_type".into(), json!(sub));
        }
        if let Some(index) = self.index {
            // The documentation writes the index as a string.
            map.insert("index".into(), json!(index.to_string()));
        }
        map.insert(
            "parameters".into(),
            Value::Array(self.parameters.iter().map(TemplateParam::json).collect()),
        );
        Value::Object(map)
    }
}

/// A reply button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractiveButton {
    pub id: String,
    pub title: String,
}

/// A row of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRow {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
}

/// A section of a list (`title` is required when there is more than one section).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListSection {
    pub title: Option<String>,
    pub rows: Vec<ListRow>,
}

/// What a message holds.
#[derive(Debug, Clone, PartialEq)]
pub enum MessageContent {
    Text {
        body: String,
        /// Render a link preview of the first URL.
        preview_url: bool,
    },
    Template {
        name: String,
        /// The language code the template was approved in (`en_US`).
        language: String,
        components: Vec<TemplateComponent>,
    },
    Image {
        media: MediaRef,
        caption: Option<String>,
    },
    Video {
        media: MediaRef,
        caption: Option<String>,
    },
    Document {
        media: MediaRef,
        caption: Option<String>,
        filename: Option<String>,
    },
    /// `voice: true` sends a voice note (it must be `.ogg` with OPUS).
    Audio {
        media: MediaRef,
        voice: bool,
    },
    Sticker {
        media: MediaRef,
    },
    Location {
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    /// A reaction to a message of the thread. It cannot be a contextual reply.
    Reaction {
        message_id: String,
        emoji: String,
    },
    /// Up to three reply buttons.
    Buttons {
        body: String,
        footer: Option<String>,
        buttons: Vec<InteractiveButton>,
    },
    /// A list: one button that opens up to ten rows in up to ten sections.
    List {
        body: String,
        footer: Option<String>,
        button: String,
        sections: Vec<ListSection>,
    },
}

/// A message to one recipient.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingMessage {
    /// The recipient's phone number with the country code (a `+` and punctuation are accepted).
    pub to: String,
    /// The `wamid` of a message of the thread to quote (`context.message_id`).
    pub reply_to: Option<String>,
    pub content: MessageContent,
}

impl OutgoingMessage {
    /// A message with `content` to `to`.
    pub fn new(to: &str, content: MessageContent) -> OutgoingMessage {
        OutgoingMessage {
            to: to.to_string(),
            reply_to: None,
            content,
        }
    }

    /// A plain text message.
    pub fn text(to: &str, body: &str) -> OutgoingMessage {
        OutgoingMessage::new(
            to,
            MessageContent::Text {
                body: body.to_string(),
                preview_url: false,
            },
        )
    }

    /// An approved template with a body of text parameters: the only message allowed outside the
    /// 24-hour window.
    pub fn template(to: &str, name: &str, language: &str, body_texts: &[&str]) -> OutgoingMessage {
        let components = if body_texts.is_empty() {
            Vec::new()
        } else {
            vec![TemplateComponent::body(body_texts)]
        };
        OutgoingMessage::new(
            to,
            MessageContent::Template {
                name: name.to_string(),
                language: language.to_string(),
                components,
            },
        )
    }

    /// Quotes a message of the thread.
    pub fn replying_to(mut self, message_id: &str) -> OutgoingMessage {
        self.reply_to = Some(message_id.to_string());
        self
    }

    /// The request body.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("messaging_product".into(), json!("whatsapp"));
        map.insert("recipient_type".into(), json!("individual"));
        map.insert("to".into(), json!(self.to));
        if let Some(id) = &self.reply_to {
            map.insert("context".into(), json!({ "message_id": id }));
        }
        let (kind, body) = content_json(&self.content);
        map.insert("type".into(), json!(kind));
        map.insert(kind.into(), body);
        Value::Object(map)
    }
}

fn with_caption(mut media: Map<String, Value>, caption: &Option<String>) -> Value {
    if let Some(caption) = caption {
        media.insert("caption".into(), json!(caption));
    }
    Value::Object(media)
}

fn content_json(content: &MessageContent) -> (&'static str, Value) {
    match content {
        MessageContent::Text { body, preview_url } => {
            let mut text = Map::new();
            if *preview_url {
                text.insert("preview_url".into(), json!(true));
            }
            text.insert("body".into(), json!(body));
            ("text", Value::Object(text))
        }
        MessageContent::Template {
            name,
            language,
            components,
        } => {
            let mut template = Map::new();
            template.insert("name".into(), json!(name));
            template.insert("language".into(), json!({ "code": language }));
            if !components.is_empty() {
                template.insert(
                    "components".into(),
                    Value::Array(components.iter().map(TemplateComponent::json).collect()),
                );
            }
            ("template", Value::Object(template))
        }
        MessageContent::Image { media, caption } => ("image", with_caption(media.json(), caption)),
        MessageContent::Video { media, caption } => ("video", with_caption(media.json(), caption)),
        MessageContent::Document {
            media,
            caption,
            filename,
        } => {
            let mut map = media.json();
            if let Some(filename) = filename {
                map.insert("filename".into(), json!(filename));
            }
            ("document", with_caption(map, caption))
        }
        MessageContent::Audio { media, voice } => {
            let mut map = media.json();
            if *voice {
                map.insert("voice".into(), json!(true));
            }
            ("audio", Value::Object(map))
        }
        MessageContent::Sticker { media } => ("sticker", Value::Object(media.json())),
        MessageContent::Location {
            latitude,
            longitude,
            name,
            address,
        } => {
            // The documentation writes the coordinates as strings of decimal degrees.
            let mut map = Map::new();
            map.insert("latitude".into(), json!(latitude.to_string()));
            map.insert("longitude".into(), json!(longitude.to_string()));
            if let Some(name) = name {
                map.insert("name".into(), json!(name));
            }
            if let Some(address) = address {
                map.insert("address".into(), json!(address));
            }
            ("location", Value::Object(map))
        }
        MessageContent::Reaction { message_id, emoji } => (
            "reaction",
            json!({ "message_id": message_id, "emoji": emoji }),
        ),
        MessageContent::Buttons {
            body,
            footer,
            buttons,
        } => {
            let mut interactive = Map::new();
            interactive.insert("type".into(), json!("button"));
            interactive.insert("body".into(), json!({ "text": body }));
            if let Some(footer) = footer {
                interactive.insert("footer".into(), json!({ "text": footer }));
            }
            let buttons: Vec<Value> = buttons
                .iter()
                .map(|b| json!({ "type": "reply", "reply": { "id": b.id, "title": b.title } }))
                .collect();
            interactive.insert("action".into(), json!({ "buttons": buttons }));
            ("interactive", Value::Object(interactive))
        }
        MessageContent::List {
            body,
            footer,
            button,
            sections,
        } => {
            let mut interactive = Map::new();
            interactive.insert("type".into(), json!("list"));
            interactive.insert("body".into(), json!({ "text": body }));
            if let Some(footer) = footer {
                interactive.insert("footer".into(), json!({ "text": footer }));
            }
            let sections: Vec<Value> = sections
                .iter()
                .map(|s| {
                    let rows: Vec<Value> = s
                        .rows
                        .iter()
                        .map(|r| {
                            let mut row = Map::new();
                            row.insert("id".into(), json!(r.id));
                            row.insert("title".into(), json!(r.title));
                            if let Some(description) = &r.description {
                                row.insert("description".into(), json!(description));
                            }
                            Value::Object(row)
                        })
                        .collect();
                    let mut section = Map::new();
                    if let Some(title) = &s.title {
                        section.insert("title".into(), json!(title));
                    }
                    section.insert("rows".into(), Value::Array(rows));
                    Value::Object(section)
                })
                .collect();
            interactive.insert(
                "action".into(),
                json!({ "button": button, "sections": sections }),
            );
            ("interactive", Value::Object(interactive))
        }
    }
}

/// What the send answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    /// The `wamid` of the message: the key of its later status webhooks.
    pub message_id: String,
    /// The recipient's WhatsApp id, when the answer had it.
    pub wa_id: Option<String>,
    /// `accepted`, `held_for_quality_assessment` or `paused` for a template; empty otherwise.
    pub status: Option<String>,
}

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Read, code, message)
}

fn too_long(text: &str, max: usize) -> bool {
    text.chars().count() > max
}

/// Checks a message against what the documentation allows, before any request: nothing is sent for
/// a message that Meta would refuse for its shape.
pub fn check_message(message: &OutgoingMessage) -> Result<(), SdkError> {
    if message.to.trim().is_empty() {
        return Err(refuse("recipient_missing", "the message has no recipient"));
    }
    if message
        .reply_to
        .as_deref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return Err(refuse("reply_to_empty", "the quoted message id is empty"));
    }
    match &message.content {
        MessageContent::Text { body, .. } => {
            if body.trim().is_empty() {
                return Err(refuse("body_missing", "a text message needs a body"));
            }
            if too_long(body, TEXT_MAX_CHARS) {
                return Err(refuse(
                    "body_too_long",
                    "a text body is at most 4096 characters",
                ));
            }
        }
        MessageContent::Template { name, language, .. } => {
            if name.trim().is_empty() || language.trim().is_empty() {
                return Err(refuse(
                    "template_incomplete",
                    "a template needs a name and a language code",
                ));
            }
        }
        MessageContent::Image { media, caption } | MessageContent::Video { media, caption } => {
            media_check(media)?;
            caption_check(caption)?;
        }
        MessageContent::Document { media, caption, .. } => {
            media_check(media)?;
            caption_check(caption)?;
        }
        MessageContent::Audio { media, .. } | MessageContent::Sticker { media } => {
            media_check(media)?;
        }
        MessageContent::Location {
            latitude,
            longitude,
            ..
        } => {
            if !(-90.0..=90.0).contains(latitude) || !(-180.0..=180.0).contains(longitude) {
                return Err(refuse("location_range", "the coordinates are out of range"));
            }
        }
        MessageContent::Reaction { message_id, emoji } => {
            if message_id.trim().is_empty() || emoji.trim().is_empty() {
                return Err(refuse(
                    "reaction_incomplete",
                    "a reaction needs a message id and an emoji",
                ));
            }
            if message.reply_to.is_some() {
                return Err(refuse(
                    "reaction_with_context",
                    "a reaction cannot be sent as a contextual reply",
                ));
            }
        }
        MessageContent::Buttons {
            body,
            footer,
            buttons,
        } => {
            if body.trim().is_empty() || too_long(body, INTERACTIVE_BODY_MAX_CHARS) {
                return Err(refuse(
                    "body_invalid",
                    "a button body is 1 to 1024 characters",
                ));
            }
            footer_check(footer)?;
            if buttons.is_empty() || buttons.len() > INTERACTIVE_BUTTONS_MAX {
                return Err(refuse(
                    "buttons_count",
                    "a message has one to three reply buttons",
                ));
            }
            let mut titles = std::collections::BTreeSet::new();
            let mut ids = std::collections::BTreeSet::new();
            for b in buttons {
                if b.id.is_empty() || b.id.chars().count() > BUTTON_ID_MAX {
                    return Err(refuse("button_id", "a button id is 1 to 256 characters"));
                }
                if b.title.is_empty() || too_long(&b.title, BUTTON_TITLE_MAX) {
                    return Err(refuse(
                        "button_title",
                        "a button title is 1 to 20 characters",
                    ));
                }
                if !ids.insert(b.id.as_str()) {
                    return Err(refuse("button_id_duplicate", "button ids must be unique"));
                }
                if !titles.insert(b.title.as_str()) {
                    return Err(refuse(
                        "button_title_duplicate",
                        "button titles must be unique",
                    ));
                }
            }
        }
        MessageContent::List {
            body,
            footer,
            button,
            sections,
        } => {
            if body.trim().is_empty() || too_long(body, LIST_BODY_MAX_CHARS) {
                return Err(refuse(
                    "body_invalid",
                    "a list body is 1 to 4096 characters",
                ));
            }
            footer_check(footer)?;
            if button.is_empty() || too_long(button, LIST_BUTTON_MAX) {
                return Err(refuse(
                    "list_button",
                    "the list button is 1 to 20 characters",
                ));
            }
            if sections.is_empty() || sections.len() > LIST_SECTIONS_MAX {
                return Err(refuse("list_sections", "a list has one to ten sections"));
            }
            let rows: usize = sections.iter().map(|s| s.rows.len()).sum();
            if rows == 0 || rows > LIST_ROWS_MAX {
                return Err(refuse("list_rows", "a list has one to ten rows in all"));
            }
            for s in sections {
                if sections.len() > 1 && s.title.as_deref().is_none_or(str::is_empty) {
                    return Err(refuse(
                        "section_title_missing",
                        "a section needs a title when there are several",
                    ));
                }
                if s.title
                    .as_deref()
                    .is_some_and(|t| too_long(t, SECTION_TITLE_MAX))
                {
                    return Err(refuse(
                        "section_title",
                        "a section title is at most 24 characters",
                    ));
                }
                for r in &s.rows {
                    if r.id.is_empty() || r.id.chars().count() > ROW_ID_MAX {
                        return Err(refuse("row_id", "a row id is 1 to 200 characters"));
                    }
                    if r.title.is_empty() || too_long(&r.title, ROW_TITLE_MAX) {
                        return Err(refuse("row_title", "a row title is 1 to 24 characters"));
                    }
                    if r.description
                        .as_deref()
                        .is_some_and(|d| too_long(d, ROW_DESCRIPTION_MAX))
                    {
                        return Err(refuse(
                            "row_description",
                            "a row description is at most 72 characters",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn media_check(media: &MediaRef) -> Result<(), SdkError> {
    if media.is_empty() {
        return Err(refuse(
            "media_missing",
            "a media message needs a link or an id",
        ));
    }
    if let MediaRef::Link(url) = media
        && !url.starts_with("https://")
    {
        return Err(refuse(
            "media_link_not_https",
            "a media link must be an https URL",
        ));
    }
    Ok(())
}

fn caption_check(caption: &Option<String>) -> Result<(), SdkError> {
    if caption
        .as_deref()
        .is_some_and(|c| too_long(c, CAPTION_MAX_CHARS))
    {
        return Err(refuse(
            "caption_too_long",
            "a caption is at most 1024 characters",
        ));
    }
    Ok(())
}

fn footer_check(footer: &Option<String>) -> Result<(), SdkError> {
    if footer
        .as_deref()
        .is_some_and(|f| too_long(f, FOOTER_MAX_CHARS))
    {
        return Err(refuse(
            "footer_too_long",
            "a footer is at most 60 characters",
        ));
    }
    Ok(())
}

/// An id that goes into a path must be a plain number (the sender, an account, a media, a template).
pub(crate) fn numeric_id(id: &str, code: &str) -> Result<(), SdkError> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(refuse(
            code,
            "the id is the numeric id from the Meta dashboard or from a previous answer",
        ));
    }
    Ok(())
}

fn sender_check(phone_number_id: &str) -> Result<(), SdkError> {
    numeric_id(phone_number_id, "phone_number_id_invalid")
}

impl WhatsApp {
    /// Sends `message` from the number `phone_number_id`. The message is checked first
    /// ([`check_message`]); the request is sent once and never repeated.
    pub async fn send(
        &self,
        access: &Secret<String>,
        phone_number_id: &str,
        message: &OutgoingMessage,
    ) -> Result<SentMessage, SdkError> {
        sender_check(phone_number_id)?;
        check_message(message)?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.versioned(&format!("/{phone_number_id}/messages")),
            )
            .bearer(access)
            .no_retry()
            .json(&message.to_json())
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let first = value
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|list| list.first());
        let Some(message_id) = first
            .and_then(|m| m.get("id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return Err(answer.malformed(
                "message_id_missing",
                "the answer has no message id: the message may have been accepted",
            ));
        };
        let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_string);
        Ok(SentMessage {
            message_id: message_id.to_string(),
            wa_id: text(
                value
                    .get("contacts")
                    .and_then(Value::as_array)
                    .and_then(|c| c.first())
                    .and_then(|c| c.get("wa_id")),
            ),
            status: text(first.and_then(|m| m.get("message_status"))),
        })
    }

    /// Marks an inbound message (and the ones before it in the thread) read; with `typing` it also
    /// shows the typing indicator, which goes away when a message is sent or after 25 seconds.
    /// `message_id` is the `id` of the inbound message from the webhook, at most 30 days old.
    pub async fn mark_read(
        &self,
        access: &Secret<String>,
        phone_number_id: &str,
        message_id: &str,
        typing: bool,
    ) -> Result<(), SdkError> {
        sender_check(phone_number_id)?;
        if message_id.trim().is_empty() {
            return Err(refuse("message_id_missing", "the message id is empty"));
        }
        let mut body = json!({
            "messaging_product": "whatsapp",
            "status": "read",
            "message_id": message_id,
        });
        if typing {
            body["typing_indicator"] = json!({ "type": "text" });
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::POST,
                &self.versioned(&format!("/{phone_number_id}/messages")),
            )
            .bearer(access)
            .json(&body)
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(answer.malformed("read_not_confirmed", "the answer does not say success"))
        }
    }
}
