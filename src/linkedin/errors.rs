//! LinkedIn: the error table of the platform, the headers every request carries, and the
//! client handle ([`Api`]) the other files hang their calls on.
//!
//! Docs read 15 Nov 2026:
//! - versioning: <https://learn.microsoft.com/en-us/linkedin/marketing/versioning>. Every
//!   versioned call names its version in `Linkedin-Version: YYYYMM`; a call without it, or with a
//!   sunset one, is refused. The page lists 202610 as the latest version and says a version is
//!   supported for at least one year, so `202609` is inside the window; only 202511 is announced
//!   as sunset (16 Nov 2026).
//! - the Rest.li header `X-Restli-Protocol-Version: 2.0.0` is required by the Posts, Images,
//!   Videos and organization pages
//!   (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/posts-api>).
//! - error table:
//!   <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/posts-api#api-error-details>
//!   (`401 EMPTY_ACCESS_TOKEN`, `403 ACCESS_DENIED`, `400 MISSING_FIELD` and friends, `404`,
//!   `409 CONFLICT` "retry", `422`, `429`, `500`, `503`). The body is
//!   `{ "message", "status", "code"? , "serviceErrorCode"? }`.

use reqwest::Method;
use serde_json::Value;

use crate::error::{Hint, Phase, SdkError};
use crate::http::{ApiError, Call, Http, is_trusted_upload_url, untrusted_upload_url};
use crate::secret::Secret;

/// The platform name in every [`SdkError`].
pub const PLATFORM: &str = "linkedin";

/// Where the LinkedIn calls go. Production by default; tests point it at a local fake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedInEndpoints {
    /// `https://www.linkedin.com/oauth/v2/authorization`.
    pub authorize_url: String,
    /// `https://www.linkedin.com/oauth/v2/accessToken`.
    pub token_url: String,
    /// `https://api.linkedin.com`; the REST paths (`/rest/...`) and `/v2/userinfo` follow it.
    pub api_base: String,
}

impl LinkedInEndpoints {
    /// The real LinkedIn.
    pub fn production() -> LinkedInEndpoints {
        LinkedInEndpoints {
            authorize_url: "https://www.linkedin.com/oauth/v2/authorization".to_string(),
            token_url: "https://www.linkedin.com/oauth/v2/accessToken".to_string(),
            api_base: "https://api.linkedin.com".to_string(),
        }
    }

    /// Every endpoint under one base URL (a local fake server).
    pub fn at(base: &str) -> LinkedInEndpoints {
        let base = base.trim_end_matches('/');
        LinkedInEndpoints {
            authorize_url: format!("{base}/oauth/v2/authorization"),
            token_url: format!("{base}/oauth/v2/accessToken"),
            api_base: base.to_string(),
        }
    }
}

impl Default for LinkedInEndpoints {
    fn default() -> LinkedInEndpoints {
        LinkedInEndpoints::production()
    }
}

/// A `Linkedin-Version` value: six digits, `YYYYMM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiVersion(String);

impl ApiVersion {
    /// Accepts exactly six ASCII digits (`LINKEDIN_API_VERSION` is a stack literal such as
    /// `202609`).
    pub fn parse(raw: &str) -> Result<ApiVersion, SdkError> {
        let valid = raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_digit());
        if !valid {
            return Err(SdkError::refused(
                PLATFORM,
                Phase::Read,
                "invalid_api_version",
                "the LinkedIn API version must be six digits (YYYYMM)",
            ));
        }
        Ok(ApiVersion(raw.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Reads the body of an answer with a status of 400 or more.
///
/// The code is the body's `code` (`ACCESS_DENIED`, `EXPIRED_UPLOAD_URL`, `MISSING_FIELD`, ...),
/// else `access_denied` for a bare 403 (the Images and Videos pages answer 403 with only a
/// message), else `http_<status>`. The hint is left to the status: 401 is the credential, 403
/// `ACCESS_DENIED` is a refusal that does not flag the account, 409 and 5xx are unsure in the
/// Commit phase.
pub fn api_error(status: u16, body: &[u8]) -> ApiError {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let text = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let code = text("code").unwrap_or_else(|| match status {
        403 => "access_denied".to_string(),
        _ => format!("http_{status}"),
    });
    ApiError {
        code,
        message: text("message").unwrap_or_default(),
        hint: Hint::None,
    }
}

/// Reads the body of an answer to a media-part upload, a request that carries no token.
///
/// The Videos page says an expired upload URL answers `401`
/// (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/videos-api>,
/// `uploadUrlsExpireAt`) and its error table says `400 EXPIRED_UPLOAD_URL`. Since no credential
/// was sent, a 401 here is never the member's token: it is a refusal of that URL.
pub fn part_error(status: u16, body: &[u8]) -> ApiError {
    let mut error = api_error(status, body);
    if status == 401 {
        error.code = "expired_upload_url".to_string();
        error.hint = Hint::Refused;
    }
    error
}

/// The calls of one member's (or page's) access token. Cheap to clone.
#[derive(Clone)]
pub struct Api {
    http: Http,
    endpoints: LinkedInEndpoints,
    version: ApiVersion,
    access: Secret<String>,
}

impl Api {
    /// Fails with a local refusal when `api_version` is not `YYYYMM`: the version is checked once,
    /// here, so no request is ever sent without a valid `Linkedin-Version`.
    pub fn new(
        http: Http,
        endpoints: LinkedInEndpoints,
        api_version: &str,
        access: Secret<String>,
    ) -> Result<Api, SdkError> {
        Ok(Api {
            http,
            endpoints,
            version: ApiVersion::parse(api_version)?,
            access,
        })
    }

    /// `<api base><path and query>`.
    pub(super) fn url(&self, path_and_query: &str) -> String {
        let base = self.endpoints.api_base.trim_end_matches('/');
        format!("{base}{path_and_query}")
    }

    /// A call to LinkedIn's API: bearer token and both version headers.
    pub(super) fn call(&self, phase: Phase, method: Method, url: &str) -> Call {
        self.http
            .request(PLATFORM, phase, method, url)
            .bearer(&self.access)
            .header("linkedin-version", self.version.as_str())
            .header("x-restli-protocol-version", "2.0.0")
    }

    /// A call to an upload URL: no headers of ours (the Videos page says a part upload must not
    /// carry the OAuth token). The URL itself is a secret.
    pub(super) fn upload_call(&self, phase: Phase, method: Method, url: &str) -> Call {
        self.http.request(PLATFORM, phase, method, url).secret(url)
    }

    /// The image upload: the Assets page says this call, unlike the video one, requires the
    /// token in `Authorization`
    /// (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/vector-asset-api#upload-the-image>).
    ///
    /// The token goes only to an address on LinkedIn's own hosts (the API origin's registrable
    /// domain) or to the configured origin; any other address is refused before a request is made
    /// (`upload_url_untrusted`, nothing sent, the address not in the message).
    pub(super) fn image_upload_call(&self, url: &str) -> Result<Call, SdkError> {
        if !is_trusted_upload_url(url, &self.endpoints.api_base) {
            return Err(untrusted_upload_url(PLATFORM, Phase::Upload));
        }
        let call = self
            .upload_call(Phase::Upload, Method::PUT, url)
            .bearer(&self.access);
        Ok(call)
    }
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}
