//! Telegram: the error answers of the platform.
//!
//! A failure is `{"ok":false,"error_code":<int>,"description":"<text>","parameters":{"retry_after":N,
//! "migrate_to_chat_id":N}}` (`bots/api`, read 21 Nov 2026). The HTTP status is the `error_code`. The
//! pages read list no description strings, so the class is decided by the status and the description
//! is kept as the error code (`message_is_too_long`, `chat_not_found`, `bot_was_blocked_by_the_user`).
//!
//! | status | meaning | class |
//! |---|---|---|
//! | `401` | the bot token is wrong or revoked | auth expired |
//! | `429` | flood control: `parameters.retry_after` seconds to wait | rate limited (with the wait) |
//! | `400` | a parameter is wrong (a text too long, a chat or a message not found, a file id that does not exist, entities that cannot be parsed) | refused |
//! | `403` | the bot was blocked, kicked, is not an administrator, or cannot start a chat | refused |
//! | `409` | a webhook is set while polling, or two pollers run | refused |
//! | `5xx` while sending | unknown outcome |
//!
//! A group that became a supergroup answers `400` with `parameters.migrate_to_chat_id`: the new id is
//! put into the error message (`migrated to chat id N`), and every later call must use it.

use std::time::Duration;

use serde_json::Value;

use crate::error::{Hint, SdkError};
use crate::http::ApiError;

/// Reads an error answer of the Bot API.
pub fn read_error(status: u16, body: &[u8]) -> ApiError {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let description = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let code_number = value
        .get("error_code")
        .and_then(Value::as_i64)
        .unwrap_or(i64::from(status));
    let parameters = value.get("parameters");
    let retry_after = parameters
        .and_then(|p| p.get("retry_after"))
        .and_then(Value::as_u64);
    let migrated = parameters
        .and_then(|p| p.get("migrate_to_chat_id"))
        .and_then(Value::as_i64);

    // `Bad Request: message is too long` -> `message is too long`.
    let reason = description
        .split_once(": ")
        .map(|(_, rest)| rest)
        .unwrap_or(description)
        .trim();
    let code = if migrated.is_some() {
        "chat_migrated".to_string()
    } else if reason.is_empty() {
        format!("telegram_{code_number}")
    } else {
        reason.chars().take(60).collect()
    };
    let mut message = description.to_string();
    if let Some(seconds) = retry_after
        && !message.contains("retry after")
    {
        message.push_str(&format!(" (retry after {seconds})"));
    }
    if let Some(new_id) = migrated {
        message.push_str(&format!(" (migrated to chat id {new_id})"));
    }
    let hint = match status {
        401 => Hint::AuthExpired,
        // A token that is not known to Telegram is answered `404 Not Found` on some paths.
        404 if description.eq_ignore_ascii_case("not found") => Hint::AuthExpired,
        429 => Hint::RateLimited,
        400 | 403 | 404 | 409 => Hint::Refused,
        _ => Hint::None,
    };
    ApiError {
        code,
        message,
        hint,
    }
}

/// The seconds a message says to wait (`retry after 35`), set as the error's `retry_after`.
pub(crate) fn with_wait(mut error: SdkError) -> SdkError {
    if error.retry_after.is_none()
        && let Some(position) = error.message.find("retry after ")
    {
        let digits: String = error.message[position + "retry after ".len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(seconds) = digits.parse::<u64>() {
            error.retry_after = Some(Duration::from_secs(seconds));
        }
    }
    error
}

/// The new id of a group that became a supergroup, read from the error of a call that used the old id
/// (`chat_migrated`). Use it for every later call.
pub fn migrated_chat_id(error: &SdkError) -> Option<i64> {
    if error.code != "chat_migrated" {
        return None;
    }
    let marker = "migrated to chat id ";
    let position = error.message.find(marker)? + marker.len();
    let text: String = error.message[position..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    text.parse().ok()
}
