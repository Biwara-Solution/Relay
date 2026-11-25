//! What the Meta platforms (Threads now; Instagram and WhatsApp later) have in common: the shape of
//! an error answer and what its codes say about the credential and the limits.
//!
//! Meta's Graph API answers a failure with
//! `{"error":{"message":"..","type":"OAuthException","code":190,"error_subcode":463,"fbtrace_id":".."}}`
//! (<https://developers.facebook.com/docs/graph-api/guides/error-handling>). The Threads OAuth
//! endpoints are documented with a flat body instead,
//! `{"error_type":"OAuthException","code":400,"error_message":".."}`
//! (<https://developers.facebook.com/documentation/threads/get-started/get-access-tokens-and-permissions>),
//! and a string code such as `THREADS_API__LINK_LIMIT_EXCEEDED` is documented for a post with too
//! many links (<https://developers.facebook.com/documentation/threads/posts>). All three shapes are
//! read here.
//!
//! The error code of an [`SdkError`](crate::SdkError) built from these answers is the platform's string code when
//! it sent one (snake_case), and `meta_<code>` or `meta_<code>_<subcode>` when it sent numbers,
//! for example `meta_190` for an expired token and `meta_190_463` with its subcode.
//!
//! The numeric codes that decide the class (WhatsApp's table is at
//! <https://developers.facebook.com/documentation/business-messaging/whatsapp/support/error-codes>,
//! the platform-wide ones at the Graph API error page and the rate-limiting page):
//!
//! | code | meaning | class |
//! |---|---|---|
//! | `190` | the access token expired or was revoked | auth expired |
//! | `102` | the session is no longer valid | auth expired |
//! | `4`, `17`, `32`, `613`, `80000`..`80014` | an app, user, page or business-use-case limit | rate limited |
//! | `130429`, `131056` | WhatsApp throughput and pair limits | rate limited |
//! | `3`, `10`, `200`..`299` | a permission is missing | refused |
//! | `100`, `368`, `131047`, `131026`, ... | the request or the account is not allowed | refused |
//! | `1`, `2`, or `is_transient` | an unknown or temporary error | retryable; **unknown outcome** while committing |
//!
//! Nothing here reads a token: an error text never carries one (the HTTP layer redacts what the
//! call registered as a secret, and Meta does not echo a token in its answer).

pub mod webhook;

use std::time::Duration;

use serde_json::Value;

use crate::error::Hint;
use crate::http::ApiError;

/// How long a publish waits for its container (Threads and Instagram both advise asking about once a
/// minute for five minutes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishWait {
    /// The pause between two status calls.
    pub interval: Duration,
    /// How many status calls at most.
    pub max_polls: u32,
}

impl Default for PublishWait {
    fn default() -> PublishWait {
        PublishWait {
            interval: Duration::from_secs(15),
            max_polls: 20,
        }
    }
}

/// True when `candidate` may be sent a credential: it is exactly the `own_origin` (scheme, host and
/// port, which is how a local fake is trusted), or an `https` URL on port 443 with no user info
/// whose host is one of `suffixes` or a subdomain of one (a dot boundary: `evilfacebook.com` and
/// `facebook.com.evil.example` are not). The URL is parsed, not matched as text, so `\` and `@`
/// tricks name the host the request really goes to.
pub(crate) fn is_meta_url(candidate: &str, own_origin: &str, suffixes: &[&str]) -> bool {
    let Ok(url) = url::Url::parse(candidate) else {
        return false;
    };
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if let Ok(own) = url::Url::parse(own_origin)
        && url.scheme() == own.scheme()
        && url.host_str() == own.host_str()
        && url.port_or_known_default() == own.port_or_known_default()
    {
        return true;
    }
    if url.scheme() != "https" || url.port_or_known_default() != Some(443) {
        return false;
    }
    let Some(url::Host::Domain(domain)) = url.host() else {
        return false;
    };
    suffixes
        .iter()
        .any(|s| domain == *s || domain.ends_with(&format!(".{s}")))
}

/// A multipart boundary that is random and does not occur in `content`.
pub(crate) fn multipart_boundary(content: &[u8]) -> String {
    loop {
        let boundary = format!(
            "relay-{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        let needle = boundary.as_bytes();
        if !content.windows(needle.len()).any(|w| w == needle) {
            return boundary;
        }
    }
}

/// Refuses an id that is not a plain Graph id (digits, and `_` between the parts of a post id)
/// before it is put into a request path: `../v1.0/x`, `me/accounts?x` and `123#` would otherwise
/// retarget the call the token is sent to.
pub(crate) fn check_graph_id(platform: &'static str, id: &str) -> Result<(), crate::SdkError> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(crate::SdkError::refused(
            platform,
            crate::error::Phase::Read,
            "id_invalid",
            "an id is made of letters, digits and _ only",
        ));
    }
    Ok(())
}

/// The error of a code exchange that may have spent the code: a retryable failure after the code was
/// sent is an unknown outcome, because the same code would only be answered "already used" and the
/// token it bought (an hour long) is lost. The caller starts a new authorization.
pub(crate) fn code_maybe_spent(mut error: crate::SdkError) -> crate::SdkError {
    if error.class == crate::ErrorClass::Retryable {
        error.class = crate::ErrorClass::OutcomeUnknown;
    }
    error
}

/// The longest lifetime that is believed for a token: ten years, in seconds.
pub(crate) const MAX_TOKEN_LIFETIME_SECONDS: u64 = 315_360_000;

/// The codes of an expired or revoked credential.
const AUTH_EXPIRED_CODES: [i64; 2] = [190, 102];

/// The codes of a limit (the business-use-case codes `80000`..`80014` are matched as a range).
const RATE_LIMITED_CODES: [i64; 6] = [4, 17, 32, 613, 130_429, 131_056];

/// The codes of a refusal that would otherwise be read by its status alone.
const REFUSED_CODES: [i64; 4] = [3, 10, 100, 368];

fn number(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn text(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Reads an error answer of a Meta platform: the code, the message and what the code says about the
/// credential and the limits.
pub fn graph_error(status: u16, body: &[u8]) -> ApiError {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error = value.get("error").filter(|e| e.is_object());
    // The envelope, or the flat shape of the Threads OAuth endpoints.
    let source = error.unwrap_or(&value);
    let code_value = source.get("code");
    let numeric = number(code_value);
    let word = code_value.and_then(Value::as_str).filter(|s| {
        // A string that is only a number is a numeric code that was written as text.
        !s.trim().is_empty() && s.trim().parse::<i64>().is_err()
    });
    let subcode = number(source.get("error_subcode"));
    let code = match (word, numeric, subcode) {
        (Some(word), _, _) => word.to_string(),
        (None, Some(code), Some(sub)) => format!("meta_{code}_{sub}"),
        (None, Some(code), None) => format!("meta_{code}"),
        (None, None, _) => text(value.get("error").filter(|e| e.is_string()))
            .unwrap_or_else(|| format!("http_{status}")),
    };
    let message = text(source.get("error_user_msg"))
        .or_else(|| text(source.get("message")))
        .or_else(|| text(source.get("error_message")))
        .or_else(|| text(value.get("error").filter(|e| e.is_string())))
        .unwrap_or_default();
    // `is_transient` is Graph's own word for "try again": the call may still have worked.
    let transient = source.get("is_transient").and_then(Value::as_bool) == Some(true);
    let hint = match numeric {
        Some(n) if AUTH_EXPIRED_CODES.contains(&n) => Hint::AuthExpired,
        Some(n) if RATE_LIMITED_CODES.contains(&n) || (80_000..=80_014).contains(&n) => {
            Hint::RateLimited
        }
        Some(n) if REFUSED_CODES.contains(&n) || (200..=299).contains(&n) => Hint::Refused,
        Some(1 | 2) => Hint::Unknown,
        _ if transient => Hint::Unknown,
        _ => Hint::None,
    };
    ApiError {
        code,
        message,
        hint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: [&str; 3] = ["facebook.com", "fbsbx.com", "whatsapp.net"];

    #[test]
    fn a_credential_goes_only_to_the_own_origin_or_a_real_meta_host() {
        let own = "https://graph.facebook.com";
        for ok in [
            "https://graph.facebook.com/v27.0/1",
            "https://lookaside.fbsbx.com/whatsapp_business/attachments/?mid=1",
            "https://mmg.whatsapp.net/x",
            "https://facebook.com/x",
        ] {
            assert!(is_meta_url(ok, own, &META), "{ok}");
        }
        for bad in [
            "https://graph.facebook.com.evil.example/x",
            "https://graph.facebook.com@evil.example/x",
            "https://evil.example\\@whatsapp.net/x",
            "https://whatsapp.net@evil.example/x",
            "https://evilfacebook.com/x",
            "https://lookaside.fbsbx.com.evil.example/x",
            "http://lookaside.fbsbx.com/x",
            "https://lookaside.fbsbx.com:8443/x",
            "https://[::1]/x",
            "https://127.0.0.1/x",
            "not a url",
            "",
        ] {
            assert!(!is_meta_url(bad, own, &META), "{bad}");
        }
    }

    #[test]
    fn a_local_fake_is_trusted_only_by_its_exact_origin() {
        let own = "http://127.0.0.1:4010";
        assert!(is_meta_url("http://127.0.0.1:4010/file/1", own, &META));
        assert!(!is_meta_url("http://127.0.0.1:40100/file/1", own, &META));
        assert!(!is_meta_url("http://127.0.0.1:4011/file/1", own, &META));
        assert!(!is_meta_url(
            "http://127.0.0.1:4010@evil.example/",
            own,
            &META
        ));
    }

    #[test]
    fn a_multipart_boundary_is_random_and_absent_from_the_content() {
        let a = multipart_boundary(b"abc");
        let b = multipart_boundary(b"abc");
        assert_ne!(a, b);
        assert!(a.starts_with("relay-"));
    }

    fn read(status: u16, body: &str) -> ApiError {
        graph_error(status, body.as_bytes())
    }

    #[test]
    fn the_envelope_is_read_with_its_subcode() {
        let api = read(
            400,
            r#"{"error":{"message":"Error validating access token","type":"OAuthException","code":190,"error_subcode":463,"fbtrace_id":"x"}}"#,
        );
        assert_eq!(api.code, "meta_190_463");
        assert_eq!(api.hint, Hint::AuthExpired);
        assert_eq!(api.message, "Error validating access token");
    }

    #[test]
    fn the_flat_oauth_shape_of_threads_is_read() {
        let api = read(
            400,
            r#"{"error_type":"OAuthException","code":400,"error_message":"Matching code was not found or was already used"}"#,
        );
        assert_eq!(api.code, "meta_400");
        assert_eq!(api.hint, Hint::None);
        assert!(api.message.starts_with("Matching code"));
    }

    #[test]
    fn a_string_code_is_kept_as_it_is() {
        let api = read(
            400,
            r#"{"error":{"message":"too many links","code":"THREADS_API__LINK_LIMIT_EXCEEDED"}}"#,
        );
        assert_eq!(api.code, "THREADS_API__LINK_LIMIT_EXCEEDED");
        assert_eq!(api.hint, Hint::None);
    }

    #[test]
    fn limits_permissions_and_requests_are_told_apart() {
        for (code, hint) in [
            (4, Hint::RateLimited),
            (17, Hint::RateLimited),
            (613, Hint::RateLimited),
            (80_002, Hint::RateLimited),
            (130_429, Hint::RateLimited),
            (10, Hint::Refused),
            (200, Hint::Refused),
            (299, Hint::Refused),
            (100, Hint::Refused),
            (1, Hint::Unknown),
            (2, Hint::Unknown),
            (190, Hint::AuthExpired),
            (102, Hint::AuthExpired),
        ] {
            let body = format!(r#"{{"error":{{"message":"m","code":{code}}}}}"#);
            assert_eq!(read(400, &body).hint, hint, "code {code}");
        }
    }

    #[test]
    fn a_transient_flag_or_code_one_or_two_is_an_unknown_outcome_while_committing() {
        use crate::error::{ErrorClass, Phase, SdkError};
        for body in [
            r#"{"error":{"message":"m","code":2,"is_transient":true}}"#,
            r#"{"error":{"message":"m","code":1}}"#,
            r#"{"error":{"message":"m","code":9999,"is_transient":true}}"#,
        ] {
            let api = read(400, body);
            assert_eq!(api.hint, Hint::Unknown, "{body}");
            let commit =
                SdkError::from_answer("meta", Phase::Commit, 400, api.hint, &api.code, "m", &[]);
            assert_eq!(commit.class, ErrorClass::OutcomeUnknown, "{body}");
            let read_phase =
                SdkError::from_answer("meta", Phase::Read, 400, api.hint, &api.code, "m", &[]);
            assert_eq!(read_phase.class, ErrorClass::Retryable, "{body}");
        }
        // A limit or a permission code is never softened by the flag.
        let api = read(
            400,
            r#"{"error":{"message":"m","code":4,"is_transient":true}}"#,
        );
        assert_eq!(api.hint, Hint::RateLimited);
    }

    #[test]
    fn only_plain_graph_ids_may_go_into_a_path() {
        for ok in [
            "1",
            "m1",
            "17841400000000000",
            "100000000000001_200000000000002",
        ] {
            assert!(check_graph_id("meta", ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "../v1.0/1",
            "me/accounts?x",
            "123#",
            "123/feed",
            "1 2",
            "1%2f2",
            &"1".repeat(65),
        ] {
            assert!(check_graph_id("meta", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_body_that_is_not_json_has_a_status_code() {
        let api = read(502, "<html>bad gateway</html>");
        assert_eq!(api.code, "http_502");
        assert_eq!(api.hint, Hint::None);
        assert_eq!(api.message, "");
    }

    #[test]
    fn a_code_written_as_text_is_still_a_number() {
        let api = read(400, r#"{"error":{"message":"m","code":"190"}}"#);
        assert_eq!(api.code, "meta_190");
    }
}
