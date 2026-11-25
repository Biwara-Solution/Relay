//! WhatsApp: what Meta says about a sending number.
//!
//! `GET /{phone-number-id}?fields=id,display_phone_number,verified_name,quality_rating,
//! code_verification_status,name_status` (phone-number reference, read 21 Nov 2026). `quality_rating`
//! is `GREEN`, `YELLOW`, `RED` or `NA`; `name_status` is one of `APPROVED`, `AVAILABLE_WITHOUT_REVIEW`,
//! `DECLINED`, `EXPIRED`, `PENDING_REVIEW`, `NONE`. The reference does not list `messaging_limit_tier`
//! or the shape of `throughput` on this node, so they are not asked for.

use reqwest::Method;
use serde_json::Value;

use super::send::numeric_id;
use super::{PLATFORM, WhatsApp, errors};
use crate::error::{Phase, SdkError};
use crate::secret::Secret;

/// A sending number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneNumberInfo {
    pub id: String,
    pub display_phone_number: String,
    pub verified_name: String,
    /// `GREEN`, `YELLOW`, `RED` or `NA`; empty when the answer did not say.
    pub quality_rating: String,
    pub code_verification_status: String,
    pub name_status: String,
}

impl PhoneNumberInfo {
    /// True when the number's quality is `RED` (messages may be limited).
    pub fn quality_is_red(&self) -> bool {
        self.quality_rating == "RED"
    }
}

impl WhatsApp {
    /// Reads a sending number: its display number, verified name and quality rating.
    pub async fn phone_number(
        &self,
        access: &Secret<String>,
        phone_number_id: &str,
    ) -> Result<PhoneNumberInfo, SdkError> {
        numeric_id(phone_number_id, "phone_number_id_invalid")?;
        let answer = self
            .http
            .request(
                PLATFORM,
                Phase::Read,
                Method::GET,
                &self.versioned(&format!("/{phone_number_id}")),
            )
            .bearer(access)
            .query(&[(
                "fields",
                "id,display_phone_number,verified_name,quality_rating,code_verification_status,name_status",
            )])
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
        let id = text("id");
        if id.is_empty() {
            return Err(answer.malformed("number_malformed", "the answer has no id"));
        }
        Ok(PhoneNumberInfo {
            id,
            display_phone_number: text("display_phone_number"),
            verified_name: text("verified_name"),
            quality_rating: text("quality_rating"),
            code_verification_status: text("code_verification_status"),
            name_status: text("name_status"),
        })
    }
}
