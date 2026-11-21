//! Telegram Bot API client: sending text, photos, videos, documents, audio, voice, animations and
//! albums to a chat or channel, editing and deleting messages, inline keyboards, reading the bot,
//! updates by webhook or long polling, and the answer to a button press.
//!
//! Sources, read on 21 Nov 2026 (<https://core.telegram.org/bots/api>, Bot API 10.4 of 9 Nov 2026,
//! <https://core.telegram.org/bots/faq> and <https://core.telegram.org/bots/webhooks>). The design
//! notes and what was not verified are in `docs/design/meta-platforms.md` (section 16).
//!
//! **No OAuth.** A bot has one secret, its token (`123456:ABC...` from BotFather), which sits **in the
//! URL path** (`https://api.telegram.org/bot<token>/METHOD`). Every call registers the token for
//! redaction, so it is not in an error text, and a token that is not of the documented shape is
//! refused before it reaches a path. A bot posts to a channel only when it is an administrator of it;
//! it writes to a user only after the user started the bot (`403`: "bot can't initiate conversation").
//!
//! **Not verified live.** The answers are modelled on the documentation and a local fake. The error
//! descriptions of the `400`, `401`, `403` and `409` answers are not listed on the pages read, so the
//! error table classifies by status and keeps the description as the code.
//!
//! Limits the client checks before a request: a text is at most 4096 characters and a caption 1024
//! (Telegram counts them **after** entity parsing, so the check is made only for plain text), an album
//! has 2 to 10 items, a callback payload is 1 to 64 bytes, an upload is at most 10 MB for a photo and
//! 50 MB for any other file. The sending rate (about one message a second to one chat, 20 a minute to
//! one group, 30 a second overall) is not enforced: a `429` says how long to wait
//! ([`SdkError::retry_after`](crate::SdkError)). Every send is a `Phase::Commit` call and is never
//! repeated.

pub mod errors;
pub mod files;
pub mod format;
pub mod rules;
pub mod send;
pub mod updates;
pub mod webhook;

use std::fmt;
use std::sync::Arc;

use crate::clock::Clock;
use crate::error::{Phase, SdkError};
use crate::http::Http;

pub use errors::migrated_chat_id;
pub use files::FileInfo;
pub use format::{escape_html, escape_markdown_v2};
pub use send::{
    AlbumItem, BotInfo, ChatId, InlineButton, InlineKeyboard, MediaInput, MediaKind, ParseMode,
    SendOptions, SentMessage, album_item,
};
pub use updates::{WebhookInfo, is_valid_secret_token};
pub use webhook::{CallbackQuery, Chat, Media, Message, Update, UpdateKind, User};

/// The platform name in errors and logs.
pub const PLATFORM: &str = "telegram";

/// Where the calls go. The default is the production https endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramEndpoints {
    /// Origin of the Bot API (`api.telegram.org`).
    pub api_base: String,
}

impl TelegramEndpoints {
    /// The production endpoint.
    pub fn production() -> TelegramEndpoints {
        TelegramEndpoints {
            api_base: "https://api.telegram.org".to_string(),
        }
    }

    /// Everything under one origin, for a local fake server (`origin` without a trailing slash).
    pub fn at(origin: &str) -> TelegramEndpoints {
        TelegramEndpoints {
            api_base: origin.trim_end_matches('/').to_string(),
        }
    }
}

impl Default for TelegramEndpoints {
    fn default() -> TelegramEndpoints {
        TelegramEndpoints::production()
    }
}

/// The Telegram client.
#[derive(Clone)]
pub struct Telegram {
    pub(crate) http: Http,
    pub(crate) endpoints: TelegramEndpoints,
    #[allow(dead_code)]
    pub(crate) clock: Arc<dyn Clock>,
}

impl fmt::Debug for Telegram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Telegram")
            .field("endpoints", &self.endpoints)
            .finish_non_exhaustive()
    }
}

/// True for a bot token of the documented shape: a number, a colon, then letters, digits, `_` or `-`.
/// The token goes into a URL path, so anything else is refused.
pub fn is_valid_token(token: &str) -> bool {
    let Some((id, secret)) = token.split_once(':') else {
        return false;
    };
    !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && !secret.is_empty()
        && secret.len() <= 128
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Telegram {
    /// A client over `http`.
    pub fn new(http: Http, endpoints: TelegramEndpoints, clock: Arc<dyn Clock>) -> Telegram {
        Telegram {
            http,
            endpoints,
            clock,
        }
    }

    /// The endpoints in use.
    pub fn endpoints(&self) -> &TelegramEndpoints {
        &self.endpoints
    }

    /// `https://api.telegram.org/bot<token>/<method>`, after the token is checked.
    pub(crate) fn method_url(&self, token: &str, method: &str) -> Result<String, SdkError> {
        if !is_valid_token(token) {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "token_invalid",
                "a bot token looks like 123456:ABC-def (from BotFather)",
            ));
        }
        Ok(format!(
            "{}/bot{token}/{method}",
            self.endpoints.api_base.trim_end_matches('/')
        ))
    }
}
