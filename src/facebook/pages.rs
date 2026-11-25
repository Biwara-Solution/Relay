//! Facebook: the Pages a token manages and their Page access tokens.
//!
//! `GET /me/accounts?fields=id,name,category,tasks,access_token` (Pages overview and the
//! `user/accounts` reference, read 21 Nov 2026) answers
//! `{"data":[{"id","name","category","tasks":["CREATE_CONTENT",..],"access_token"}],"paging":{..}}`.
//! It needs `pages_show_list`. Every Page call after this one uses the **Page** token.

use reqwest::Method;
use serde_json::Value;

use super::{Facebook, PLATFORM, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// A Page the token manages, with its own token.
#[derive(Debug, Clone)]
pub struct FacebookPage {
    /// The Page id: the id every publish call uses.
    pub id: String,
    pub name: String,
    pub category: String,
    /// What the member may do on the Page: `CREATE_CONTENT`, `MODERATE`, `ANALYZE`, `ADVERTISE`,
    /// `MANAGE`, ...
    pub tasks: Vec<String>,
    /// The Page access token (long-lived when it comes from a long-lived user token).
    pub access_token: Secret<String>,
}

impl FacebookPage {
    /// True when the member holds `task` on this Page.
    pub fn can(&self, task: &str) -> bool {
        self.tasks.iter().any(|t| t == task)
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

impl Facebook {
    /// The Pages `access` manages (the first 100), each with its Page token. A Page without an id or
    /// a token in the answer is left out.
    pub async fn pages(&self, access: &Secret<String>) -> Result<Vec<FacebookPage>, SdkError> {
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.versioned("/me/accounts"),
            )
            .secret(access.expose())
            .query(&[
                ("fields", "id,name,category,tasks,access_token"),
                ("limit", "100"),
                ("access_token", access.expose().as_str()),
            ])
            .send(errors::read_error)
            .await?;
        let value: Value = answer.json()?;
        let Some(data) = value.get("data").and_then(Value::as_array) else {
            return Err(answer.malformed("pages_malformed", "the answer has no data list"));
        };
        let mut pages = Vec::new();
        for item in data {
            let id = match item.get("id") {
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => continue,
            };
            let token = text(item, "access_token");
            if token.is_empty() {
                continue;
            }
            pages.push(FacebookPage {
                id,
                name: text(item, "name"),
                category: text(item, "category"),
                tasks: item
                    .get("tasks")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|t| t.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default(),
                access_token: Secret::new(token),
            });
        }
        Ok(pages)
    }
}
