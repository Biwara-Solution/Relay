//! The table that decides what a failed request proves about the post.

use relay::error::{ErrorClass, Hint, Phase, SdkError, Seen, classify, snake_case};

const PHASES: [Phase; 3] = [Phase::Read, Phase::Upload, Phase::Commit];
const HINTS: [Hint; 4] = [
    Hint::None,
    Hint::AuthExpired,
    Hint::RateLimited,
    Hint::Refused,
];

/// What a status without a hint means: `Some(class)` is fixed, `None` means "unsure": retryable
/// before Commit, outcome unknown in Commit.
fn expected_without_hint(status: u16) -> Option<ErrorClass> {
    match status {
        401 => Some(ErrorClass::AuthExpired),
        429 => Some(ErrorClass::RateLimited),
        400 | 402 | 403 | 404 | 405 | 410 | 413 | 415 | 416 | 422 => Some(ErrorClass::RuleRefused),
        _ => None,
    }
}

fn unsure(phase: Phase) -> ErrorClass {
    if phase == Phase::Commit {
        ErrorClass::OutcomeUnknown
    } else {
        ErrorClass::Retryable
    }
}

#[test]
fn a_connect_failure_is_retryable_in_every_phase() {
    for phase in PHASES {
        assert_eq!(classify(phase, Seen::ConnectFailed), ErrorClass::Retryable);
    }
}

#[test]
fn a_lost_transport_or_an_unreadable_success_is_unsure() {
    for phase in PHASES {
        for seen in [Seen::TransportLost, Seen::MalformedSuccess] {
            assert_eq!(classify(phase, seen), unsure(phase), "{phase} {seen:?}");
        }
    }
}

#[test]
fn every_status_in_every_phase_with_no_hint() {
    let statuses = [
        200u16, 301, 308, 400, 401, 402, 403, 404, 405, 408, 409, 410, 413, 415, 416, 422, 429,
        500, 501, 502, 503, 504,
    ];
    for phase in PHASES {
        for status in statuses {
            let seen = Seen::Status {
                status,
                hint: Hint::None,
            };
            let expected = expected_without_hint(status).unwrap_or_else(|| unsure(phase));
            assert_eq!(classify(phase, seen), expected, "{phase} {status}");
        }
    }
}

#[test]
fn a_hint_overrides_the_status() {
    let expected = [
        (Hint::AuthExpired, ErrorClass::AuthExpired),
        (Hint::RateLimited, ErrorClass::RateLimited),
        (Hint::Refused, ErrorClass::RuleRefused),
    ];
    for phase in PHASES {
        for status in [200u16, 400, 401, 403, 409, 429, 500, 503] {
            for (hint, class) in expected {
                // a server error while the post is made is the one status no hint can override
                let class = if phase == Phase::Commit && (500..=599).contains(&status) {
                    ErrorClass::OutcomeUnknown
                } else {
                    class
                };
                assert_eq!(
                    classify(phase, Seen::Status { status, hint }),
                    class,
                    "{phase} {status} {hint:?}"
                );
            }
        }
    }
}

#[test]
fn a_5xx_in_commit_stays_unknown_whatever_the_platform_hint_says() {
    for status in [500u16, 502, 503, 504, 599] {
        for hint in [
            Hint::None,
            Hint::Refused,
            Hint::AuthExpired,
            Hint::RateLimited,
        ] {
            let error = error_for(Phase::Commit, Seen::Status { status, hint });
            assert_eq!(error.class, ErrorClass::OutcomeUnknown, "{status} {hint:?}");
            assert!(!error.nothing_created(), "{status} {hint:?}");
        }
    }
    // 501: the server does not implement the call, nothing was done: a hint of "refused" holds
    assert_eq!(
        classify(
            Phase::Commit,
            Seen::Status {
                status: 501,
                hint: Hint::Refused
            }
        ),
        ErrorClass::RuleRefused
    );
    // outside Commit nothing is created, so the hint still decides
    for phase in [Phase::Read, Phase::Upload] {
        assert_eq!(
            classify(
                phase,
                Seen::Status {
                    status: 503,
                    hint: Hint::Refused
                }
            ),
            ErrorClass::RuleRefused,
            "{phase}"
        );
    }
}

#[test]
fn a_server_error_in_commit_is_never_a_refusal() {
    for status in [500u16, 501, 502, 503, 504, 409, 408, 301] {
        for hint in HINTS.into_iter().filter(|h| *h == Hint::None) {
            let class = classify(Phase::Commit, Seen::Status { status, hint });
            assert_eq!(class, ErrorClass::OutcomeUnknown, "{status}");
        }
    }
}

fn error_for(phase: Phase, seen: Seen) -> SdkError {
    match seen {
        Seen::Status { status, hint } => {
            SdkError::from_answer("youtube", phase, status, hint, "code", "message", &[])
        }
        other => SdkError::from_seen("youtube", phase, other, "code", "message"),
    }
}

#[test]
fn nothing_created_is_true_exactly_when_the_platform_provably_holds_no_post() {
    let mut seen_list = vec![
        Seen::ConnectFailed,
        Seen::TransportLost,
        Seen::MalformedSuccess,
    ];
    for status in [200u16, 301, 400, 401, 403, 409, 429, 500, 503] {
        for hint in HINTS {
            seen_list.push(Seen::Status { status, hint });
        }
    }
    for phase in PHASES {
        for seen in &seen_list {
            let error = error_for(phase, *seen);
            let expected = match error.class {
                ErrorClass::RuleRefused | ErrorClass::AuthExpired | ErrorClass::RateLimited => true,
                ErrorClass::Retryable => phase != Phase::Commit || *seen == Seen::ConnectFailed,
                ErrorClass::OutcomeUnknown => false,
                // The enum may grow: a new class needs an expectation here.
                other => panic!("a class this test has no expectation for: {other:?}"),
            };
            assert_eq!(error.nothing_created(), expected, "{phase} {seen:?}");
        }
    }
}

#[test]
fn a_connect_failure_in_commit_proves_nothing_was_sent() {
    let error = error_for(Phase::Commit, Seen::ConnectFailed);
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.connect_failed);
    assert!(error.nothing_created());
}

#[test]
fn a_transport_loss_in_commit_may_have_created_the_post() {
    let error = error_for(Phase::Commit, Seen::TransportLost);
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created());
}

#[test]
fn an_error_records_the_status_the_code_and_the_pause() {
    let error = SdkError::from_answer(
        "tiktok",
        Phase::Commit,
        429,
        Hint::None,
        "rate_limit_exceeded",
        "slow down",
        &[],
    )
    .with_retry_after(Some(std::time::Duration::from_secs(7)));
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.status, Some(429));
    assert_eq!(error.code, "rate_limit_exceeded");
    assert_eq!(error.retry_after, Some(std::time::Duration::from_secs(7)));
    assert_eq!(error.platform, "tiktok");
    let text = error.to_string();
    assert!(
        text.contains("tiktok") && text.contains("429") && text.contains("rate_limit_exceeded")
    );
}

#[test]
fn codes_are_snake_case() {
    let table = [
        ("quotaExceeded", "quota_exceeded"),
        ("forbiddenPrivacySetting", "forbidden_privacy_setting"),
        ("ACCESS_DENIED", "access_denied"),
        ("ExpiredToken", "expired_token"),
        ("HTTPError", "http_error"),
        ("invalid_grant", "invalid_grant"),
        ("access_token_invalid", "access_token_invalid"),
        (
            "unaudited_client_can_only_post_to_private_accounts",
            "unaudited_client_can_only_post_to_private_accounts",
        ),
        ("HTTP 503", "http_503"),
        ("  ", "unknown"),
        ("a--b", "a_b"),
    ];
    for (raw, expected) in table {
        assert_eq!(snake_case(raw), expected, "{raw}");
    }
    assert_eq!(snake_case(&"a".repeat(200)).len(), 64);
}

#[test]
fn a_media_error_is_a_refusal_before_commit_and_unknown_after() {
    use relay::media::{LengthKind, MediaError};
    let mismatch = MediaError::LengthMismatch {
        declared: 10,
        kind: LengthKind::Longer,
    };
    let refused = SdkError::from_media("tiktok", Phase::Commit, &mismatch);
    assert_eq!(refused.class, ErrorClass::RuleRefused);
    assert!(refused.nothing_created());
    let io = MediaError::Io(std::io::Error::other("disk"));
    assert_eq!(
        SdkError::from_media("tiktok", Phase::Upload, &io).class,
        ErrorClass::Retryable
    );
    let after_commit = SdkError::from_media("tiktok", Phase::Commit, &io);
    assert_eq!(after_commit.class, ErrorClass::OutcomeUnknown);
    assert!(!after_commit.nothing_created());
}
