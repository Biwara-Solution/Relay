//! TikTok's error codes and how the body is read.

use relay::error::Hint;
use relay::tiktok::errors::{hint_for, read_error, token_hint};

#[test]
fn every_documented_code_has_its_hint() {
    for (code, hint) in [
        ("access_token_invalid", Hint::AuthExpired),
        // the member did not grant the scope: a refusal, not an expired token
        ("scope_not_authorized", Hint::Refused),
        ("rate_limit_exceeded", Hint::RateLimited),
        ("spam_risk_too_many_posts", Hint::RateLimited),
        ("spam_risk_user_banned_from_posting", Hint::Refused),
        ("reached_active_user_cap", Hint::Refused),
        (
            "unaudited_client_can_only_post_to_private_accounts",
            Hint::Refused,
        ),
        ("url_ownership_unverified", Hint::Refused),
        ("privacy_level_option_mismatch", Hint::Refused),
        ("invalid_param", Hint::Refused),
        ("invalid_publish_id", Hint::Refused),
        (
            "token_not_authorized_for_specified_publish_id",
            Hint::Refused,
        ),
        ("internal_error", Hint::None),
        ("something_new", Hint::None),
    ] {
        assert_eq!(hint_for(code), hint, "{code}");
    }
}

#[test]
fn both_body_shapes_are_read() {
    let api = read_error(
        403,
        br#"{"data":{},"error":{"code":"spam_risk_too_many_posts","message":"cap","log_id":"x"}}"#,
    );
    assert_eq!(api.code, "spam_risk_too_many_posts");
    assert_eq!(api.message, "cap");
    assert_eq!(api.hint, Hint::RateLimited);

    let oauth = read_error(
        400,
        br#"{"error":"invalid_request","error_description":"bad","log_id":"x"}"#,
    );
    assert_eq!(oauth.code, "invalid_request");
    assert_eq!(oauth.message, "bad");
    assert_eq!(oauth.hint, Hint::None);

    let empty = read_error(502, b"<html>bad gateway</html>");
    assert_eq!(empty.code, "http_502");
    assert_eq!(empty.hint, Hint::None);
}

#[test]
fn the_token_hint_reads_the_oauth_code() {
    assert_eq!(
        token_hint(400, br#"{"error":"invalid_request"}"#),
        Hint::None
    );
    assert_eq!(
        token_hint(401, br#"{"error":{"code":"access_token_invalid"}}"#),
        Hint::AuthExpired
    );
    assert_eq!(token_hint(500, b"not json"), Hint::None);
}
