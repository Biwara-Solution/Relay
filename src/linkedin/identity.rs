//! LinkedIn: who the connected member is, which pages they administer, and URN helpers.
//!
//! Docs read 15 Nov 2026:
//! - identity: `GET https://api.linkedin.com/v2/userinfo` with scopes `openid profile`
//!   (<https://learn.microsoft.com/en-us/linkedin/consumer/integrations/self-serve/sign-in-with-linkedin-v2>).
//!   The page returns `sub` and never says it is the id of `urn:li:person:<id>`; its own
//!   discovery document even lists `subject_types_supported: ["pairwise"]`. The author URN
//!   `urn:li:person:<sub>` is therefore an assumption the owner checks with the first real post.
//! - pages: `GET /rest/organizationAcls?q=roleAssignee&role=ADMINISTRATOR&state=APPROVED&count=&start=`
//!   (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/organizations/organization-access-control-by-role>).
//!   The samples name the URN field `organization` in one place and `organizationTarget` in
//!   another: both are read. The paging block carries a `next` link.
//! - page names: `GET /rest/organizationsLookup?ids=List(<id>)` returns `localizedName` without
//!   administrator access
//!   (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/organizations/organization-lookup-api>).

use reqwest::Method;
use serde_json::Value;

use super::errors::{Api, api_error};
use crate::error::{Phase, SdkError};

/// A connected member.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Person {
    /// The `sub` claim of the userinfo answer.
    pub sub: String,
    /// `urn:li:person:<sub>`: the author of the member's posts.
    pub urn: String,
    /// The member's full name, when the answer has one.
    pub name: Option<String>,
}

/// A page (organization) the member administers: `urn:li:organization:<digits>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OrgUrn(pub String);

impl OrgUrn {
    /// The numeric id after the last colon.
    pub fn id(&self) -> &str {
        self.0.rsplit(':').next().unwrap_or("")
    }
}

/// How many ACL elements one request asks for.
const ACL_PAGE: usize = 50;
/// A member administering more pages than this is read no further.
const ACL_MAX_PAGES: usize = 20;

/// True for `urn:li:<kind>:<id>` where the id is letters, digits, `_` and `-`.
pub fn is_urn(value: &str, kind: &str) -> bool {
    let Some(rest) = value.strip_prefix("urn:li:") else {
        return false;
    };
    let Some(id) = rest
        .strip_prefix(kind)
        .and_then(|rest| rest.strip_prefix(':'))
    else {
        return false;
    };
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// True for the URN of an author: a member or a page.
pub fn is_author(value: &str) -> bool {
    is_urn(value, "person") || is_urn(value, "organization")
}

/// Percent-encodes a URN (or any text) for a path segment or a query value: every byte that is
/// not unreserved becomes `%XX`, so `urn:li:share:1` is `urn%3Ali%3Ashare%3A1`.
pub fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn organization_of(element: &Value) -> Option<OrgUrn> {
    let raw = element
        .get("organization")
        .or_else(|| element.get("organizationTarget"))
        .and_then(Value::as_str)?;
    is_urn(raw, "organization").then(|| OrgUrn(raw.to_string()))
}

impl Api {
    /// The member behind the token.
    pub async fn identity(&self) -> Result<Person, SdkError> {
        let url = self.url("/v2/userinfo");
        let answer = self
            .call(Phase::Read, Method::GET, &url)
            .send(api_error)
            .await?;
        let value: Value = answer.json()?;
        let sub = value
            .get("sub")
            .and_then(Value::as_str)
            .filter(|sub| is_urn(&format!("urn:li:person:{sub}"), "person"));
        let Some(sub) = sub else {
            return Err(answer.malformed("userinfo_malformed", "the userinfo has no usable sub"));
        };
        Ok(Person {
            sub: sub.to_string(),
            urn: format!("urn:li:person:{sub}"),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string),
        })
    }

    /// The pages the member administers (role `ADMINISTRATOR`, state `APPROVED`), all pages of
    /// the answer. Needs the scope `r_organization_admin`; without it LinkedIn answers 403.
    pub async fn administered_organizations(&self) -> Result<Vec<OrgUrn>, SdkError> {
        let mut found: Vec<OrgUrn> = Vec::new();
        let mut start = 0usize;
        for _ in 0..ACL_MAX_PAGES {
            let url = self.url(&format!(
                "/rest/organizationAcls?q=roleAssignee&role=ADMINISTRATOR&state=APPROVED&count={ACL_PAGE}&start={start}"
            ));
            let answer = self
                .call(Phase::Read, Method::GET, &url)
                .send(api_error)
                .await?;
            let value: Value = answer.json()?;
            let elements = value
                .get("elements")
                .and_then(Value::as_array)
                .ok_or_else(|| answer.malformed("acl_malformed", "the answer has no elements"))?;
            for element in elements {
                if let Some(org) = organization_of(element)
                    && !found.contains(&org)
                {
                    found.push(org);
                }
            }
            let has_next = value
                .get("paging")
                .and_then(|paging| paging.get("links"))
                .and_then(Value::as_array)
                .is_some_and(|links| {
                    links
                        .iter()
                        .any(|link| link.get("rel").and_then(Value::as_str) == Some("next"))
                });
            if elements.is_empty() || !(has_next || elements.len() >= ACL_PAGE) {
                break;
            }
            start += ACL_PAGE;
        }
        Ok(found)
    }

    /// The display name of a page, or `None` when LinkedIn will not say (a 403 or a page without
    /// a name). Best effort: the caller falls back to the id.
    pub async fn organization_name(&self, org: &OrgUrn) -> Result<Option<String>, SdkError> {
        let url = self.url(&format!("/rest/organizationsLookup?ids=List({})", org.id()));
        let answer = match self
            .call(Phase::Read, Method::GET, &url)
            .send(api_error)
            .await
        {
            Ok(answer) => answer,
            Err(error) if error.status == Some(403) || error.status == Some(404) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let value: Value = answer.json()?;
        Ok(value
            .get("results")
            .and_then(|results| results.get(org.id()))
            .and_then(|entry| entry.get("localizedName"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string))
    }
}
