//! Y9: the error table, class by class, in the phase before the post can exist and in the phase
//! after.

use relay::error::{ErrorClass, Phase, Seen, classify};
use relay::youtube::errors::read_error;

use crate::data::fixture_json;

fn body(status: u64, reason: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "error": {
            "code": status,
            "message": "m",
            "errors": [ { "domain": "global", "reason": reason, "message": "m" } ]
        }
    }))
    .expect("json")
}

fn class_name(class: ErrorClass) -> &'static str {
    class.as_str()
}

#[test]
fn q_y9_error_table() {
    let table = fixture_json("y9_error_table.json");
    let rows = table.as_array().expect("rows");
    assert!(rows.len() >= 25);
    for row in rows {
        let status = row["status"].as_u64().expect("status") as u16;
        let reason = row["reason"].as_str().expect("reason");
        let api = read_error(status, &body(u64::from(status), reason));
        assert_eq!(api.code, reason, "the reason is the code");
        for (phase, key) in [(Phase::Upload, "upload"), (Phase::Commit, "commit")] {
            let class = classify(
                phase,
                Seen::Status {
                    status,
                    hint: api.hint,
                },
            );
            assert_eq!(
                class_name(class),
                row[key].as_str().expect("expected class"),
                "{status} {reason} in {phase}"
            );
        }
    }
}

#[test]
fn q_y9_a_body_that_is_not_json_falls_back_to_the_status() {
    let api = read_error(429, b"<html>slow down</html>");
    assert_eq!(api.code, "http_429");
    assert_eq!(
        classify(
            Phase::Upload,
            Seen::Status {
                status: 429,
                hint: api.hint
            }
        ),
        ErrorClass::RateLimited
    );
    let api = read_error(503, b"");
    assert_eq!(api.code, "http_503");
}
