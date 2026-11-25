//! The error table of Threads: what each answer says about the credential, the limits and the post.

use relay::error::{ErrorClass, Hint, Phase, SdkError};
use relay::threads::errors::read_error;

fn class_of(phase: Phase, status: u16, body: &str) -> (ErrorClass, String) {
    let api = read_error(status, body.as_bytes());
    let error = SdkError::from_answer(
        "threads",
        phase,
        status,
        api.hint,
        &api.code,
        &api.message,
        &[],
    );
    (error.class, error.code)
}

#[test]
fn the_table_of_codes_and_classes() {
    let body = |code: &str| {
        format!(r#"{{"error":{{"message":"m","type":"OAuthException","code":{code}}}}}"#)
    };
    for (status, code, class) in [
        (400, "190", ErrorClass::AuthExpired),
        (401, "190", ErrorClass::AuthExpired),
        (400, "102", ErrorClass::AuthExpired),
        (400, "4", ErrorClass::RateLimited),
        (400, "17", ErrorClass::RateLimited),
        (400, "32", ErrorClass::RateLimited),
        (400, "613", ErrorClass::RateLimited),
        (400, "80002", ErrorClass::RateLimited),
        (403, "10", ErrorClass::RuleRefused),
        (403, "200", ErrorClass::RuleRefused),
        (400, "100", ErrorClass::RuleRefused),
        (400, "368", ErrorClass::RuleRefused),
    ] {
        let (got, _) = class_of(Phase::Read, status, &body(code));
        assert_eq!(got, class, "{status} code {code}");
    }
}

#[test]
fn a_hint_of_the_platform_never_turns_a_server_error_into_a_refusal_in_the_commit_phase() {
    for code in ["10", "100", "190", "4"] {
        let body = format!(r#"{{"error":{{"message":"m","code":{code}}}}}"#);
        let (class, _) = class_of(Phase::Commit, 500, &body);
        assert_eq!(class, ErrorClass::OutcomeUnknown, "code {code}");
    }
}

#[test]
fn unknown_and_temporary_errors_follow_the_status_and_the_phase() {
    let body = r#"{"error":{"message":"m","code":2}}"#;
    assert_eq!(class_of(Phase::Read, 500, body).0, ErrorClass::Retryable);
    assert_eq!(class_of(Phase::Upload, 503, body).0, ErrorClass::Retryable);
    assert_eq!(
        class_of(Phase::Commit, 503, body).0,
        ErrorClass::OutcomeUnknown
    );
    assert_eq!(class_of(Phase::Read, 429, "{}").0, ErrorClass::RateLimited);
}

#[test]
fn every_threads_string_code_is_a_refusal() {
    let (class, code) = class_of(
        Phase::Upload,
        400,
        r#"{"error":{"message":"m","code":"THREADS_API__LINK_LIMIT_EXCEEDED"}}"#,
    );
    assert_eq!(class, ErrorClass::RuleRefused);
    assert_eq!(code, "threads_api_link_limit_exceeded");
    let api = read_error(
        200,
        br#"{"error":{"message":"m","code":"THREADS_API__SOMETHING_NEW"}}"#,
    );
    assert_eq!(api.hint, Hint::Refused);
}

#[test]
fn the_flat_oauth_body_and_an_unreadable_body_are_read() {
    let (class, code) = class_of(
        Phase::Read,
        400,
        r#"{"error_type":"OAuthException","code":400,"error_message":"Matching code was not found or was already used"}"#,
    );
    assert_eq!(class, ErrorClass::RuleRefused);
    assert_eq!(code, "meta_400");
    let (class, code) = class_of(Phase::Read, 502, "<html>");
    assert_eq!(class, ErrorClass::Retryable);
    assert_eq!(code, "http_502");
}
