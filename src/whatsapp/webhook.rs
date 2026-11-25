//! WhatsApp webhooks: the handshake, the signature and the notification payload.
//!
//! **Handshake and signature** are the Meta ones ([`crate::meta::webhook`]): a `GET` with
//! `hub.mode=subscribe`, `hub.verify_token` and `hub.challenge` is answered with the challenge as the
//! body of a `200`; each `POST` carries `X-Hub-Signature-256: sha256=<hex>`, the HMAC-SHA256 of the
//! body under the app secret (`webhooks/create-webhook-endpoint`, read 21 Nov 2026). Hash the **raw**
//! bytes: the page says "the JSON payload" and does not say raw, which is the safe reading.
//!
//! **Delivery**: a request that is not answered `200` is retried "with decreasing frequency" for up
//! to 7 days, and retries can reach an app more than once, so the same event may arrive again. Use
//! [`WebhookEvent::dedupe_key`]. Up to 1000 updates can be batched in one `POST`; [`parse`] returns
//! them all.
//!
//! **Payload** (`webhooks/reference/messages`, read 21 Nov 2026):
//! `{"object":"whatsapp_business_account","entry":[{"id":<waba>,"changes":[{"field":"messages",
//! "value":{"messaging_product":"whatsapp","metadata":{"display_phone_number","phone_number_id"},
//! "contacts":[{"profile":{"name"},"wa_id","user_id"}],"messages":[..]|"statuses":[..]}}]}]}`.
//! A user with a username may have no phone number: `from` and `wa_id` can be absent, and
//! `from_user_id` (the business-scoped id) is then the only key.
//!
//! Read and typed here: `text`, the `interactive` replies (`button_reply`, `list_reply`), `image`,
//! `video`, `audio`, `document`, `sticker`, a template quick-reply `button`, `reaction`, `location`,
//! `unsupported` (with its `errors`), and every status, plus the account-level
//! `message_template_status_update` and `message_template_quality_update` notifications. A message
//! of another type (`contacts`, ...) arrives as [`InboundKind::Other`] with the raw JSON of the
//! message, so nothing is lost. The `referral` object of a click-to-WhatsApp ad is not read.

use serde_json::Value;

use super::PLATFORM;
use crate::error::{Phase, SdkError};

pub use crate::meta::webhook::{verify_challenge, verify_signature};

/// A problem a webhook reports (`errors[]` of a failed status or an unsupported message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookError {
    pub code: i64,
    pub title: String,
    /// `error_data.details`.
    pub details: Option<String>,
}

/// What an inbound message holds.
#[derive(Debug, Clone, PartialEq)]
pub enum InboundKind {
    Text {
        body: String,
    },
    /// The user tapped a reply button; `context_message_id` of the message names the message that
    /// held the button.
    ButtonReply {
        id: String,
        title: String,
    },
    ListReply {
        id: String,
        title: String,
        description: Option<String>,
    },
    /// A type the Cloud API does not deliver (`unsupported.type`, for example `edit`), with its
    /// errors (`131051` message type unknown).
    Unsupported {
        what: String,
        errors: Vec<WebhookError>,
    },
    /// An image, with the id to download it by ([`WhatsApp::media_info`](super::WhatsApp)).
    Image {
        id: String,
        mime_type: String,
        sha256: String,
        caption: Option<String>,
    },
    Video {
        id: String,
        mime_type: String,
        sha256: String,
        caption: Option<String>,
    },
    /// `voice` is true for a voice note.
    Audio {
        id: String,
        mime_type: String,
        sha256: String,
        voice: bool,
    },
    Document {
        id: String,
        mime_type: String,
        sha256: String,
        filename: Option<String>,
        caption: Option<String>,
    },
    Sticker {
        id: String,
        mime_type: String,
        sha256: String,
        animated: bool,
    },
    /// The user tapped a quick-reply button of a template; `context_message_id` names the template
    /// message that held it.
    TemplateReply {
        payload: String,
        text: String,
    },
    /// A reaction to the message `message_id`; `emoji` is `None` when the user removed it.
    Reaction {
        message_id: String,
        emoji: Option<String>,
    },
    Location {
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    /// Any other type (`contacts`, ...), with the message object as it came.
    Other {
        kind: String,
        raw: Value,
    },
}

/// A message from a user.
#[derive(Debug, Clone, PartialEq)]
pub struct InboundMessage {
    /// The `wamid`.
    pub id: String,
    /// The sender's phone number, when the payload has one.
    pub from: Option<String>,
    /// The sender's business-scoped user id, when the payload has one.
    pub from_user_id: Option<String>,
    /// Unix seconds.
    pub timestamp: i64,
    /// The profile name of the sender.
    pub contact_name: Option<String>,
    /// The id of the number that received it (answer from this one).
    pub phone_number_id: String,
    pub display_phone_number: Option<String>,
    /// The WhatsApp Business Account id (`entry.id`).
    pub account_id: String,
    /// `context.id`: the message this one replies to.
    pub context_message_id: Option<String>,
    pub kind: InboundKind,
}

/// The state of a message the business sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryStatus {
    Sent,
    Delivered,
    Read,
    Failed,
    /// A voice message was played.
    Played,
    Other(String),
}

/// A status update of a message the business sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusUpdate {
    /// The `wamid` of the message that was sent.
    pub id: String,
    pub status: DeliveryStatus,
    /// Unix seconds.
    pub timestamp: i64,
    pub recipient_id: Option<String>,
    pub recipient_user_id: Option<String>,
    pub phone_number_id: String,
    pub account_id: String,
    /// `pricing.category` (`service`, `utility`, `marketing`, ...), when the status has pricing.
    pub pricing_category: Option<String>,
    /// `pricing.billable`.
    pub billable: Option<bool>,
    /// Why it failed (a `failed` status).
    pub errors: Vec<WebhookError>,
}

/// One event of a notification.
#[derive(Debug, Clone, PartialEq)]
pub enum WebhookEvent {
    Message(InboundMessage),
    Status(StatusUpdate),
    /// A template was approved, rejected, paused, disabled, ... (`message_template_status_update`).
    TemplateStatus(TemplateStatusUpdate),
    /// A template's quality score changed (`message_template_quality_update`).
    TemplateQuality(TemplateQualityUpdate),
}

/// A template changed status (`message_template_status_update`, read 21 Nov 2026).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateStatusUpdate {
    /// The WhatsApp Business Account id (`entry.id`).
    pub account_id: String,
    /// Unix seconds (`entry.time`): a template can return to a status it had before.
    pub timestamp: i64,
    /// `APPROVED`, `REJECTED`, `PENDING`, `PAUSED`, `DISABLED`, `FLAGGED`, `IN_APPEAL`, ...
    pub event: String,
    pub template_id: String,
    pub template_name: String,
    pub language: String,
    pub category: Option<String>,
    /// The rejection reason (`INVALID_FORMAT`, `PROMOTIONAL`, ...); `None` for `NONE` or absent.
    pub reason: Option<String>,
}

/// A template's quality score changed (`GREEN`, `YELLOW`, `RED`, `UNKNOWN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateQualityUpdate {
    pub account_id: String,
    /// Unix seconds (`entry.time`).
    pub timestamp: i64,
    pub template_id: String,
    pub template_name: String,
    pub language: String,
    pub previous_quality: String,
    pub new_quality: String,
}

impl WebhookEvent {
    /// A key that is the same for a repeated delivery of the same event: the `wamid` of a message,
    /// and `wamid:status` for a status (a message goes through several statuses).
    pub fn dedupe_key(&self) -> String {
        match self {
            WebhookEvent::Message(m) => m.id.clone(),
            WebhookEvent::TemplateStatus(t) => {
                format!("template:{}:{}:{}", t.template_id, t.event, t.timestamp)
            }
            WebhookEvent::TemplateQuality(t) => {
                format!(
                    "template:{}:quality:{}:{}",
                    t.template_id, t.new_quality, t.timestamp
                )
            }
            WebhookEvent::Status(s) => format!(
                "{}:{}",
                s.id,
                match &s.status {
                    DeliveryStatus::Sent => "sent",
                    DeliveryStatus::Delivered => "delivered",
                    DeliveryStatus::Read => "read",
                    DeliveryStatus::Failed => "failed",
                    DeliveryStatus::Played => "played",
                    DeliveryStatus::Other(other) => other.as_str(),
                }
            ),
        }
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn seconds(value: &Value, key: &str) -> i64 {
    match value.get(key) {
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}

fn errors_of(value: &Value) -> Vec<WebhookError> {
    value
        .get("errors")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|e| WebhookError {
                    code: match e.get("code") {
                        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
                        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
                        _ => 0,
                    },
                    title: text(e, "title")
                        .or_else(|| text(e, "message"))
                        .unwrap_or_default(),
                    details: e.get("error_data").and_then(|d| text(d, "details")),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn kind_of(message: &Value) -> InboundKind {
    let kind = text(message, "type").unwrap_or_default();
    match kind.as_str() {
        "text" => {
            if let Some(body) = message.get("text").and_then(|t| text(t, "body")) {
                return InboundKind::Text { body };
            }
        }
        "interactive" => {
            let interactive = message.get("interactive");
            if let Some(reply) = interactive.and_then(|i| i.get("button_reply")) {
                return InboundKind::ButtonReply {
                    id: text(reply, "id").unwrap_or_default(),
                    title: text(reply, "title").unwrap_or_default(),
                };
            }
            if let Some(reply) = interactive.and_then(|i| i.get("list_reply")) {
                return InboundKind::ListReply {
                    id: text(reply, "id").unwrap_or_default(),
                    title: text(reply, "title").unwrap_or_default(),
                    description: text(reply, "description"),
                };
            }
        }
        "image" | "video" | "audio" | "document" | "sticker" => {
            if let Some(media) = message.get(kind.as_str())
                && let Some(id) = text(media, "id")
            {
                let mime_type = text(media, "mime_type").unwrap_or_default();
                let sha256 = text(media, "sha256").unwrap_or_default();
                let caption = text(media, "caption");
                return match kind.as_str() {
                    "image" => InboundKind::Image {
                        id,
                        mime_type,
                        sha256,
                        caption,
                    },
                    "video" => InboundKind::Video {
                        id,
                        mime_type,
                        sha256,
                        caption,
                    },
                    "audio" => InboundKind::Audio {
                        id,
                        mime_type,
                        sha256,
                        voice: media.get("voice").and_then(Value::as_bool).unwrap_or(false),
                    },
                    "document" => InboundKind::Document {
                        id,
                        mime_type,
                        sha256,
                        filename: text(media, "filename"),
                        caption,
                    },
                    _ => InboundKind::Sticker {
                        id,
                        mime_type,
                        sha256,
                        animated: media
                            .get("animated")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    },
                };
            }
        }
        "button" => {
            if let Some(button) = message.get("button") {
                return InboundKind::TemplateReply {
                    payload: text(button, "payload").unwrap_or_default(),
                    text: text(button, "text").unwrap_or_default(),
                };
            }
        }
        "reaction" => {
            if let Some(reaction) = message.get("reaction")
                && let Some(message_id) = text(reaction, "message_id")
            {
                return InboundKind::Reaction {
                    message_id,
                    emoji: text(reaction, "emoji"),
                };
            }
        }
        "location" => {
            if let Some(location) = message.get("location") {
                let coordinate = |key: &str| match location.get(key) {
                    Some(Value::Number(n)) => n.as_f64(),
                    Some(Value::String(s)) => s.trim().parse().ok(),
                    _ => None,
                };
                if let (Some(latitude), Some(longitude)) =
                    (coordinate("latitude"), coordinate("longitude"))
                {
                    return InboundKind::Location {
                        latitude,
                        longitude,
                        name: text(location, "name"),
                        address: text(location, "address"),
                    };
                }
            }
        }
        "unsupported" => {
            return InboundKind::Unsupported {
                what: message
                    .get("unsupported")
                    .and_then(|u| text(u, "type"))
                    .unwrap_or_default(),
                errors: errors_of(message),
            };
        }
        _ => {}
    }
    InboundKind::Other {
        kind,
        raw: message.clone(),
    }
}

/// Reads a notification body into its events. A body that is not a WhatsApp notification (another
/// `object`, a `changes` field other than `messages`) gives no events; a body that is not JSON is an
/// error. Nothing here trusts the body: check [`verify_signature`] first.
pub fn parse(body: &[u8]) -> Result<Vec<WebhookEvent>, SdkError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        SdkError::refused(
            PLATFORM,
            Phase::Read,
            "webhook_not_json",
            "the body is not JSON",
        )
    })?;
    let mut events = Vec::new();
    if value.get("object").and_then(Value::as_str) != Some("whatsapp_business_account") {
        return Ok(events);
    }
    let entries = value.get("entry").and_then(Value::as_array);
    for entry in entries.into_iter().flatten() {
        let account_id = text(entry, "id").unwrap_or_default();
        let changes = entry.get("changes").and_then(Value::as_array);
        for change in changes.into_iter().flatten() {
            let Some(value) = change.get("value") else {
                continue;
            };
            match change.get("field").and_then(Value::as_str) {
                Some("messages") => {}
                Some("message_template_status_update") => {
                    if let Some(template_id) = text(value, "message_template_id") {
                        events.push(WebhookEvent::TemplateStatus(TemplateStatusUpdate {
                            account_id: account_id.clone(),
                            timestamp: seconds(entry, "time"),
                            event: text(value, "event").unwrap_or_default(),
                            template_id,
                            template_name: text(value, "message_template_name").unwrap_or_default(),
                            language: text(value, "message_template_language").unwrap_or_default(),
                            category: text(value, "message_template_category"),
                            reason: text(value, "reason").filter(|r| r != "NONE"),
                        }));
                    }
                    continue;
                }
                Some("message_template_quality_update") => {
                    if let Some(template_id) = text(value, "message_template_id") {
                        events.push(WebhookEvent::TemplateQuality(TemplateQualityUpdate {
                            account_id: account_id.clone(),
                            timestamp: seconds(entry, "time"),
                            template_id,
                            template_name: text(value, "message_template_name").unwrap_or_default(),
                            language: text(value, "message_template_language").unwrap_or_default(),
                            previous_quality: text(value, "previous_quality_score")
                                .unwrap_or_default(),
                            new_quality: text(value, "new_quality_score").unwrap_or_default(),
                        }));
                    }
                    continue;
                }
                _ => continue,
            }
            let metadata = value.get("metadata");
            let phone_number_id = metadata
                .and_then(|m| text(m, "phone_number_id"))
                .unwrap_or_default();
            let display = metadata.and_then(|m| text(m, "display_phone_number"));
            let contacts = value.get("contacts").and_then(Value::as_array);
            let name_of = |from: Option<&str>, user: Option<&str>| -> Option<String> {
                contacts?
                    .iter()
                    .find(|c| {
                        (from.is_some() && text(c, "wa_id").as_deref() == from)
                            || (user.is_some() && text(c, "user_id").as_deref() == user)
                    })
                    .and_then(|c| c.get("profile").and_then(|p| text(p, "name")))
            };
            for m in value
                .get("messages")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = text(m, "id") else { continue };
                let from = text(m, "from");
                let from_user_id = text(m, "from_user_id");
                let contact_name = name_of(from.as_deref(), from_user_id.as_deref());
                events.push(WebhookEvent::Message(InboundMessage {
                    id,
                    from,
                    from_user_id,
                    timestamp: seconds(m, "timestamp"),
                    contact_name,
                    phone_number_id: phone_number_id.clone(),
                    display_phone_number: display.clone(),
                    account_id: account_id.clone(),
                    context_message_id: m.get("context").and_then(|c| text(c, "id")),
                    kind: kind_of(m),
                }));
            }
            for s in value
                .get("statuses")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = text(s, "id") else { continue };
                let status = match text(s, "status").unwrap_or_default().as_str() {
                    "sent" => DeliveryStatus::Sent,
                    "delivered" => DeliveryStatus::Delivered,
                    "read" => DeliveryStatus::Read,
                    "failed" => DeliveryStatus::Failed,
                    "played" => DeliveryStatus::Played,
                    other => DeliveryStatus::Other(other.to_string()),
                };
                let pricing = s.get("pricing");
                events.push(WebhookEvent::Status(StatusUpdate {
                    id,
                    status,
                    timestamp: seconds(s, "timestamp"),
                    recipient_id: text(s, "recipient_id"),
                    recipient_user_id: text(s, "recipient_user_id"),
                    phone_number_id: phone_number_id.clone(),
                    account_id: account_id.clone(),
                    pricing_category: pricing.and_then(|p| text(p, "category")),
                    billable: pricing
                        .and_then(|p| p.get("billable"))
                        .and_then(Value::as_bool),
                    errors: errors_of(s),
                }));
            }
        }
    }
    Ok(events)
}
