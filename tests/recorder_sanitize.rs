//! The fixture recorder of the live tests must never keep a credential. Its `sanitize` is tested
//! here, in every normal `cargo test`, with no network and no feature.

#[path = "live/recorder.rs"]
mod recorder;

use recorder::sanitize;

const JWT: &str = "eyJhbGciOiJFUzI1NksifQ.eyJzdWIiOiJkaWQ6cGxjOmFiYyJ9.c2lnbmF0dXJlLXNpZ25hdHVyZQ";
const OPAQUE: &str = "ya29.a0AfH6SMBx7Qm3Yk0pTzN2cVw8Lr5Ds1Ee4Uj9HbGf6XoPq";

#[test]
fn keys_that_name_a_credential_lose_their_value_whatever_it_is() {
    let body = serde_json::json!({
        "access_token": "short",
        "refresh_token": "r",
        "client_secret": "s",
        "accessJwt": "x",
        "upload_url": "https://open-upload.tiktokapis.com/video/?upload_id=1&upload_token=abc",
        "Authorization": "Bearer abc",
        "data": { "publish_id": "v_pub_file~v2.123", "uploadUrl": "https://u.example/p?sig=1" },
        "ok": "kept",
    })
    .to_string();
    let out = sanitize(&body);
    for leaked in [
        "short",
        "upload_token",
        "sig=1",
        "Bearer abc",
        "\"r\"",
        "\"s\"",
    ] {
        assert!(!out.contains(leaked), "{leaked} leaked: {out}");
    }
    assert!(
        out.contains("v_pub_file~v2.123"),
        "ids stay, they are what a fixture is for: {out}"
    );
    assert!(out.contains("kept"), "{out}");
    assert_eq!(out.matches("[redacted]").count(), 7, "{out}");
}

#[test]
fn a_jwt_or_an_opaque_token_is_removed_wherever_it_appears() {
    let body = serde_json::json!({
        "session": { "note": JWT, "list": [OPAQUE, "fine"] },
        "message": format!("the token {OPAQUE} was refused"),
    })
    .to_string();
    let out = sanitize(&body);
    assert!(!out.contains("eyJ"), "{out}");
    assert!(!out.contains("ya29"), "{out}");
    assert!(out.contains("fine"));
}

#[test]
fn urls_are_reduced_to_their_host_and_plain_text_is_cleaned_too() {
    let out = sanitize(r#"{"next":"https://api.example.com/v2/items?cursor=SECRETCURSOR&x=1"}"#);
    assert!(out.contains("api.example.com"), "{out}");
    assert!(!out.contains("SECRETCURSOR"), "{out}");
    let text = sanitize("HTTP 401 Bearer abcdef0123456789 at https://x.example/a?b=c");
    assert!(!text.contains("abcdef0123456789"), "{text}");
    assert!(!text.contains("b=c"), "{text}");
}

#[test]
fn the_shape_of_the_json_is_kept() {
    let out = sanitize(r#"{"a":[1,2,{"b":null,"c":true}],"d":"x"}"#);
    let value: serde_json::Value = serde_json::from_str(&out).expect("still JSON");
    assert_eq!(value["a"][2]["c"], true);
    assert!(value["a"][2]["b"].is_null());
    assert_eq!(value["a"][0], 1);
}
