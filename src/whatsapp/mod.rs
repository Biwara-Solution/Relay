//! WhatsApp Business Platform (Cloud API) client: sending a message (text, template, media,
//! location, reaction, interactive buttons and lists), marking a message read, the webhook
//! handshake, signature and payload, and the error table.
//!
//! This is **messaging, not publishing**: nothing here posts to a feed, and a `200` only means the
//! message was accepted. Delivery, read and failure arrive later by webhook ([`webhook`]).
//!
//! Sources, read on 21 Nov 2026 (Meta's WhatsApp Business Platform documentation, under
//! <https://developers.facebook.com/documentation/business-messaging/whatsapp/>):
//! - `messages/send-messages` and the per-type pages (`text-messages`, `image-messages`,
//!   `document-messages`, `audio-messages`, `video-messages`, `sticker-messages`,
//!   `location-messages`, `reaction-messages`, `interactive-reply-buttons-messages`,
//!   `interactive-list-messages`, `contextual-replies`, `mark-message-as-read`)
//! - `webhooks/overview`, `webhooks/create-webhook-endpoint`, `webhooks/reference/messages` (and its
//!   `text`, `interactive`, `unsupported`, `status` pages)
//! - `support/error-codes`, `templates/overview`, `templates/components`, `messaging-limits`,
//!   `throughput`
//!
//! **Not verified live.** The answers are modelled on the documentation and a local fake. What the
//! documentation read does not say, and this client therefore does not guess, is listed in
//! `docs/design/meta-platforms.md`: the send-side JSON of `currency`, `date_time` and media-header
//! template parameters (the [`send::TemplateParam::Raw`] escape hatch carries them), the payload of
//! a quick-reply template button on send, the inbound `contacts` shape (returned as
//! [`webhook::InboundKind::Other`] with the raw JSON), and the `referral` object of an ad.
//!
//! Also here: [`media`] (upload, locate, download up to 1 MiB, delete), [`templates`] (check, create,
//! list, read, delete) and [`number`] (the sending number's name and quality).
//!
//! **Sending is never repeated by the client** (`Phase::Commit`): a second send is a second message.
//!
//! The token is a system-user token (or a Business Integration System User token from Embedded
//! Signup); there is no OAuth flow here and nothing to refresh. The `phone-number-id` is the
//! sender's id in the Meta dashboard, **not** the phone number.

pub mod errors;
pub mod media;
pub mod number;
pub mod rules;
pub mod send;
pub mod templates;
pub mod webhook;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::http::Http;

pub use media::{MediaInfo, check_upload, media_limit};
pub use number::PhoneNumberInfo;
pub use rules::{
    BUTTON_TITLE_MAX, CAPTION_MAX_CHARS, INTERACTIVE_BUTTONS_MAX, LIST_ROWS_MAX, TEXT_MAX_CHARS,
};
pub use send::{
    InteractiveButton, ListRow, ListSection, MediaRef, MessageContent, OutgoingMessage,
    SentMessage, TemplateComponent, TemplateParam, check_message,
};
pub use templates::{
    TemplateButton, TemplateCategory, TemplateCreated, TemplateDraft, TemplateInfo, TemplatesPage,
    check_template,
};

/// The platform name in errors and logs.
pub const PLATFORM: &str = "whatsapp";

/// Where the calls go. The defaults are the production https endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatsAppEndpoints {
    /// Origin of the Graph API (`graph.facebook.com`).
    pub api_base: String,
    /// The API version in the path. The documentation's examples use `v27.0`.
    pub version: String,
}

impl WhatsAppEndpoints {
    /// The production endpoint.
    pub fn production() -> WhatsAppEndpoints {
        WhatsAppEndpoints {
            api_base: "https://graph.facebook.com".to_string(),
            version: "v27.0".to_string(),
        }
    }

    /// Everything under one origin, for a local fake server (`origin` without a trailing slash).
    pub fn at(origin: &str) -> WhatsAppEndpoints {
        WhatsAppEndpoints {
            api_base: origin.trim_end_matches('/').to_string(),
            version: "v27.0".to_string(),
        }
    }
}

impl Default for WhatsAppEndpoints {
    fn default() -> WhatsAppEndpoints {
        WhatsAppEndpoints::production()
    }
}

/// The WhatsApp client.
#[derive(Clone)]
pub struct WhatsApp {
    pub(crate) http: Http,
    pub(crate) endpoints: WhatsAppEndpoints,
    #[allow(dead_code)]
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for WhatsApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WhatsApp")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

impl WhatsApp {
    /// A client over `http`.
    pub fn new(http: Http, endpoints: WhatsAppEndpoints, clock: Arc<dyn Clock>) -> WhatsApp {
        WhatsApp {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &WhatsAppEndpoints {
        &self.endpoints
    }

    /// `path` (starting with `/`) under the versioned Graph origin.
    pub(crate) fn versioned(&self, path: &str) -> String {
        format!(
            "{}/{}{}",
            self.endpoints.api_base.trim_end_matches('/'),
            self.endpoints.version.trim_matches('/'),
            path
        )
    }
}
