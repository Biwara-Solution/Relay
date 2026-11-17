//! `rules::count` against `tests/fixtures/text-count.json`, a copy of the fixture the Social-Network
//! web counter is tested against too. The Rust count is the authoritative one.

use std::path::Path;

use relay::rules::{CaptionUnit, count};
use serde_json::Value;

fn cases() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/text-count.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{} is unreadable: {error}", path.display()));
    let root: Value = serde_json::from_str(&text).expect("the fixture is JSON");
    assert_eq!(root["version"], 1);
    root["cases"].as_array().expect("cases is a list").clone()
}

#[test]
fn every_case_of_the_fixture_counts_the_same_in_every_unit() {
    let cases = cases();
    assert!(cases.len() >= 12, "the fixture lost cases: {}", cases.len());
    for case in cases {
        let name = case["name"].as_str().expect("a case has a name");
        let text = case["text"].as_str().expect("a case has a text");
        let expected = |key: &str| case[key].as_u64().expect("a count") as usize;
        assert_eq!(
            count(CaptionUnit::Chars, text),
            expected("chars"),
            "{name}: chars"
        );
        assert_eq!(
            count(CaptionUnit::Utf16Units, text),
            expected("utf16"),
            "{name}: utf16"
        );
        assert_eq!(
            count(CaptionUnit::Bytes, text),
            expected("bytes"),
            "{name}: bytes"
        );
        assert_eq!(
            count(CaptionUnit::Graphemes, text),
            expected("graphemes"),
            "{name}: graphemes"
        );
    }
}

#[test]
fn the_fixture_names_are_unique_and_cover_the_hard_sequences() {
    let names: Vec<String> = cases()
        .iter()
        .map(|case| case["name"].as_str().unwrap_or_default().to_string())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), names.len(), "duplicate case names");
    for needed in ["family", "flag", "skin", "keycap", "crlf", "combining_300"] {
        assert!(names.iter().any(|n| n == needed), "missing {needed}");
    }
}
