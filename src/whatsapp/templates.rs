//! WhatsApp: managing message templates (the only message type allowed outside the 24-hour window).
//!
//! (`reference/whatsapp-business-account/message-template-api`, `templates/components` and
//! `templates/template-management`, read 21 Nov 2026.)
//!
//! - List: `GET /{waba-id}/message_templates?fields=..&limit=&after=&status=approved` answers
//!   `{"data":[{id,name,language,category,status,quality_score,rejected_reason,components}],
//!   "paging":{"cursors":{"before","after"},"next"}}`. Only the lower-case `status` filter is
//!   documented; filters by name, language and category are not, so they are not offered.
//! - Create: `POST /{waba-id}/message_templates` with `name`, `language`, `category`, `components`
//!   (and `parameter_format`, `allow_category_change`) answers `{"id","status","category"}`; a new
//!   template is usually `PENDING` until Meta reviews it, and its status arrives by the
//!   `message_template_status_update` webhook ([`super::webhook`]).
//! - Delete: `DELETE /{waba-id}/message_templates?name=<name>[&hsm_id=<id>]` answers
//!   `{"success":true}`; without `hsm_id` every language of the name is deleted, and a name cannot be
//!   reused for 30 days after an approved template is deleted.
//! - Limits: a name is `^[a-z0-9_]+$`, at most 512 characters; the body is at most 1024 characters,
//!   a text header and a footer at most 60; at most 10 buttons, 2 URL buttons, 1 phone button and 1
//!   copy-code button; a button text is at most 25 characters. A template with variables needs
//!   example values. 250 templates per account when unverified, 6,000 verified; 100 created per hour.
//!
//! Editing (`POST /{template-id}`) and header media (`header_handle` of the Resumable Upload API) are
//! not offered. Variables are positional (`{{1}}`).

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::send::numeric_id;
use super::{PLATFORM, WhatsApp, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// The longest template body, in characters.
pub const TEMPLATE_BODY_MAX: usize = 1024;
/// The longest text header and footer.
pub const TEMPLATE_HEADER_MAX: usize = 60;
/// The longest button text.
pub const TEMPLATE_BUTTON_TEXT_MAX: usize = 25;

/// What a template is for (it decides the price and the review). Authentication templates are not
/// offered: Meta generates their body and they need a one-time-password button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateCategory {
    Utility,
    Marketing,
}

impl TemplateCategory {
    fn as_str(self) -> &'static str {
        match self {
            TemplateCategory::Utility => "UTILITY",
            TemplateCategory::Marketing => "MARKETING",
        }
    }
}

/// A button of a template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateButton {
    QuickReply {
        text: String,
    },
    /// A URL button; `example` is required when the URL ends in `{{1}}`.
    Url {
        text: String,
        url: String,
        example: Option<String>,
    },
    PhoneNumber {
        text: String,
        phone_number: String,
    },
}

/// A template to create. The body may use positional variables `{{1}}`, `{{2}}`, ...
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateDraft {
    /// Lower-case letters, digits and underscores.
    pub name: String,
    /// The language code (`en_US`, `id`).
    pub language: String,
    pub category: TemplateCategory,
    pub header_text: Option<String>,
    pub body: String,
    /// One example value per variable of the body, in order.
    pub body_examples: Vec<String>,
    pub footer: Option<String>,
    pub buttons: Vec<TemplateButton>,
    /// Let Meta change the category instead of rejecting the template.
    pub allow_category_change: bool,
}

fn refuse(code: &str, message: &str) -> SdkError {
    SdkError::refused(PLATFORM, Phase::Read, code, message)
}

/// The number of distinct positional variables (`{{1}}`) a text uses: the highest index, which must
/// be consecutive from 1.
fn variables(text: &str) -> Result<usize, SdkError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            return Err(refuse(
                "variable_unclosed",
                "a {{ in the text has no closing }}",
            ));
        };
        let inner = &after[..end];
        if inner.is_empty() || inner.starts_with('0') || !inner.chars().all(|c| c.is_ascii_digit())
        {
            return Err(refuse(
                "variable_not_positional",
                "variables are positional: {{1}}, {{2}}, ... with no space",
            ));
        }
        let index: usize = inner.parse().map_err(|_| {
            refuse(
                "variable_not_positional",
                "variables are positional: {{1}}, {{2}}, ...",
            )
        })?;
        seen.insert(index);
        rest = &after[end + 2..];
    }
    let count = seen.len();
    if seen.iter().copied().ne(1..=count) {
        return Err(refuse(
            "variable_gap",
            "positional variables must run from {{1}} without a gap",
        ));
    }
    Ok(count)
}

fn too_long(text: &str, max: usize) -> bool {
    text.chars().count() > max
}

/// Checks a template before any request.
pub fn check_template(draft: &TemplateDraft) -> Result<(), SdkError> {
    let name = &draft.name;
    if name.is_empty()
        || name.len() > 512
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        return Err(refuse(
            "template_name_invalid",
            "a template name is 1 to 512 lower-case letters, digits or underscores",
        ));
    }
    if draft.language.trim().is_empty() {
        return Err(refuse(
            "template_language_missing",
            "a template needs a language code",
        ));
    }
    if draft.body.trim().is_empty() || too_long(&draft.body, TEMPLATE_BODY_MAX) {
        return Err(refuse(
            "template_body_invalid",
            "a template body is 1 to 1024 characters",
        ));
    }
    if variables(&draft.body)? != draft.body_examples.len() {
        return Err(refuse(
            "template_examples_mismatch",
            "give one example value for each variable of the body",
        ));
    }
    if let Some(header) = &draft.header_text
        && (header.trim().is_empty()
            || too_long(header, TEMPLATE_HEADER_MAX)
            || variables(header)? > 0)
    {
        return Err(refuse(
            "template_header_invalid",
            "a text header is 1 to 60 characters and has no variable here",
        ));
    }
    if draft
        .footer
        .as_deref()
        .is_some_and(|f| f.trim().is_empty() || too_long(f, TEMPLATE_HEADER_MAX))
    {
        return Err(refuse(
            "template_footer_invalid",
            "a footer is 1 to 60 characters",
        ));
    }
    if draft.buttons.len() > 10 {
        return Err(refuse(
            "template_buttons_count",
            "a template has at most 10 buttons",
        ));
    }
    let urls = draft
        .buttons
        .iter()
        .filter(|b| matches!(b, TemplateButton::Url { .. }))
        .count();
    let phones = draft
        .buttons
        .iter()
        .filter(|b| matches!(b, TemplateButton::PhoneNumber { .. }))
        .count();
    if urls > 2 || phones > 1 {
        return Err(refuse(
            "template_buttons_kind",
            "at most 2 URL buttons and 1 phone button",
        ));
    }
    let quick: Vec<usize> = draft
        .buttons
        .iter()
        .enumerate()
        .filter(|(_, b)| matches!(b, TemplateButton::QuickReply { .. }))
        .map(|(i, _)| i)
        .collect();
    if let (Some(first), Some(last)) = (quick.first(), quick.last())
        && last - first + 1 != quick.len()
    {
        return Err(refuse(
            "template_buttons_order",
            "quick-reply buttons must be grouped together, before or after the other buttons",
        ));
    }
    for button in &draft.buttons {
        let (text, extra) = match button {
            TemplateButton::QuickReply { text } => (text, true),
            TemplateButton::Url { text, url, example } => {
                let needs_example = url.contains("{{1}}");
                (
                    text,
                    url.starts_with("https://")
                        && url.len() <= 2000
                        && (!needs_example || example.as_deref().is_some_and(|e| !e.is_empty())),
                )
            }
            TemplateButton::PhoneNumber { text, phone_number } => (
                text,
                phone_number.starts_with('+') && phone_number.len() <= 20,
            ),
        };
        if text.trim().is_empty() || too_long(text, TEMPLATE_BUTTON_TEXT_MAX) || !extra {
            return Err(refuse(
                "template_button_invalid",
                "a button needs a text of at most 25 characters, an https URL (with an example if it ends in {{1}}) or a +number",
            ));
        }
    }
    Ok(())
}

impl TemplateDraft {
    /// The request body.
    pub fn to_json(&self) -> Value {
        let mut components = Vec::new();
        if let Some(header) = &self.header_text {
            components.push(json!({"type": "HEADER", "format": "TEXT", "text": header}));
        }
        let mut body = Map::new();
        body.insert("type".into(), json!("BODY"));
        body.insert("text".into(), json!(self.body));
        if !self.body_examples.is_empty() {
            body.insert(
                "example".into(),
                json!({ "body_text": [self.body_examples] }),
            );
        }
        components.push(Value::Object(body));
        if let Some(footer) = &self.footer {
            components.push(json!({"type": "FOOTER", "text": footer}));
        }
        if !self.buttons.is_empty() {
            let buttons: Vec<Value> = self
                .buttons
                .iter()
                .map(|b| match b {
                    TemplateButton::QuickReply { text } => {
                        json!({"type": "QUICK_REPLY", "text": text})
                    }
                    TemplateButton::Url { text, url, example } => {
                        let mut button = json!({"type": "URL", "text": text, "url": url});
                        if let Some(example) = example {
                            button["example"] = json!([example]);
                        }
                        button
                    }
                    TemplateButton::PhoneNumber { text, phone_number } => {
                        json!({"type": "PHONE_NUMBER", "text": text, "phone_number": phone_number})
                    }
                })
                .collect();
            components.push(json!({"type": "BUTTONS", "buttons": buttons}));
        }
        let mut map = Map::new();
        map.insert("name".into(), json!(self.name));
        map.insert("language".into(), json!(self.language));
        map.insert("category".into(), json!(self.category.as_str()));
        map.insert("parameter_format".into(), json!("POSITIONAL"));
        if self.allow_category_change {
            map.insert("allow_category_change".into(), json!(true));
        }
        map.insert("components".into(), Value::Array(components));
        Value::Object(map)
    }
}

/// What a create answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateCreated {
    pub id: String,
    /// Usually `PENDING` until Meta reviews it.
    pub status: String,
    pub category: String,
}

/// A template as listed.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateInfo {
    pub id: String,
    pub name: String,
    pub language: String,
    pub category: String,
    /// `APPROVED`, `PENDING`, `REJECTED`, `PAUSED`, `DISABLED`, ...
    pub status: String,
    /// `GREEN`, `YELLOW`, `RED` or `UNKNOWN`.
    pub quality: Option<String>,
    /// Why it was rejected (`INVALID_FORMAT`, `PROMOTIONAL`, ...); `None` unless `REJECTED`.
    pub rejected_reason: Option<String>,
    /// The components as Meta stores them.
    pub components: Value,
}

/// One page of templates.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplatesPage {
    pub templates: Vec<TemplateInfo>,
    pub next_cursor: Option<String>,
}

const LIST_FIELDS: &str =
    "id,name,language,category,status,quality_score,rejected_reason,components";

fn template_of(value: &Value) -> Option<TemplateInfo> {
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let id = match value.get("id")? {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    Some(TemplateInfo {
        id,
        name: text("name"),
        language: text("language"),
        category: text("category"),
        status: text("status"),
        quality: value
            .get("quality_score")
            .and_then(|q| q.get("score"))
            .and_then(Value::as_str)
            .map(str::to_string),
        rejected_reason: value
            .get("rejected_reason")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty() && *r != "NONE")
            .map(str::to_string),
        components: value.get("components").cloned().unwrap_or(Value::Null),
    })
}

impl WhatsApp {
    /// Creates a template under the account `waba_id`. Checked first ([`check_template`]); sent once
    /// (a repeat is a duplicate name, error `2388024`).
    pub async fn create_template(
        &self,
        access: &Secret<String>,
        waba_id: &str,
        draft: &TemplateDraft,
    ) -> Result<TemplateCreated, SdkError> {
        numeric_id(waba_id, "waba_id_invalid")?;
        check_template(draft)?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::POST,
                &self.versioned(&format!("/{waba_id}/message_templates")),
            )
            .bearer(access)
            .no_retry()
            .json(&draft.to_json())
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let id = match value.get("id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => {
                return Err(
                    answer.malformed("template_id_missing", "the answer has no template id")
                );
            }
        };
        Ok(TemplateCreated {
            id,
            status: text("status"),
            category: text("category"),
        })
    }

    /// The templates of an account. `status` filters by status (lower case, for example
    /// `approved`). `limit` is kept at 1 or more.
    pub async fn list_templates(
        &self,
        access: &Secret<String>,
        waba_id: &str,
        status: Option<&str>,
        limit: u32,
        after: Option<&str>,
    ) -> Result<TemplatesPage, SdkError> {
        numeric_id(waba_id, "waba_id_invalid")?;
        let limit = limit.max(1).to_string();
        let mut pairs = vec![("fields", LIST_FIELDS), ("limit", limit.as_str())];
        if let Some(status) = status {
            pairs.push(("status", status));
        }
        if let Some(after) = after {
            pairs.push(("after", after));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.versioned(&format!("/{waba_id}/message_templates")),
            )
            .bearer(access)
            .query(&pairs)
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        let Some(data) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("templates_malformed", "the answer has no data list"));
        };
        let paging = value.get("paging");
        let next_cursor = paging
            .and_then(|p| p.get("next"))
            .and_then(|_| paging?.get("cursors")?.get("after")?.as_str())
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        Ok(TemplatesPage {
            templates: data.iter().filter_map(template_of).collect(),
            next_cursor,
        })
    }

    /// One template by id.
    pub async fn get_template(
        &self,
        access: &Secret<String>,
        template_id: &str,
    ) -> Result<TemplateInfo, SdkError> {
        numeric_id(template_id, "template_id_invalid")?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.versioned(&format!("/{template_id}")),
            )
            .bearer(access)
            .query(&[("fields", LIST_FIELDS)])
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        template_of(&value)
            .ok_or_else(|| answer.malformed("template_malformed", "the template has no id"))
    }

    /// Deletes a template by name (every language) or, with `hsm_id`, one language of it.
    pub async fn delete_template(
        &self,
        access: &Secret<String>,
        waba_id: &str,
        name: &str,
        hsm_id: Option<&str>,
    ) -> Result<(), SdkError> {
        numeric_id(waba_id, "waba_id_invalid")?;
        if name.is_empty() {
            return Err(refuse(
                "template_name_invalid",
                "the template name is empty",
            ));
        }
        let mut pairs = vec![("name", name)];
        if let Some(id) = hsm_id {
            numeric_id(id, "template_id_invalid")?;
            pairs.push(("hsm_id", id));
        }
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Commit,
                Method::DELETE,
                &self.versioned(&format!("/{waba_id}/message_templates")),
            )
            .bearer(access)
            .no_retry()
            .query(&pairs)
            .send(errors::read_error)
            .await
            .map_err(errors::retag)?;
        let value: Value = answer.json()?;
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(answer.malformed("delete_not_confirmed", "the answer does not say success"))
        }
    }
}
