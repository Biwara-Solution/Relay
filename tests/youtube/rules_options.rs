//! Y12 and the options: what is refused before anything is sent.

use relay::rules::{MediaFacts, RuleViolation};
use relay::youtube::rules::{
    DESCRIPTION_MAX_BYTES, MAX_VIDEO_BYTES, TITLE_MAX_CHARS, check, upload_request,
};
use relay::youtube::{Privacy, YouTubeOptions, rules};
use serde_json::{Value, json};

fn video() -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: 10,
        width: Some(1080),
        height: Some(1920),
        duration_ms: Some(15_000),
    }
}

fn options() -> Value {
    json!({ "title": "Hi", "privacy": "public", "madeForKids": false })
}

fn with(key: &str, value: Value) -> Value {
    let mut base = options();
    base[key] = value;
    base
}

fn refused(result: Result<(), RuleViolation>) -> String {
    result.unwrap_err().name.to_string()
}

#[test]
fn check_accepts_a_video_with_good_options() {
    assert!(check("x", &[video()], &options()).is_ok());
    // A caption of exactly 5000 bytes (2500 two-byte characters) is fine.
    assert!(check(&"é".repeat(2500), &[video()], &options()).is_ok());
}

#[test]
fn check_refuses_what_youtube_cannot_take() {
    let image = MediaFacts {
        mime: "image/png".to_string(),
        ..video()
    };
    assert_eq!(refused(check("x", &[], &options())), "needsVideo");
    assert_eq!(
        refused(check("x", &[video(), video()], &options())),
        "oneVideo"
    );
    assert_eq!(refused(check("x", &[image], &options())), "videoFile");
    assert_eq!(
        refused(check(&"é".repeat(2501), &[video()], &options())),
        "descriptionOverBytes"
    );
    let violation = check(&"é".repeat(2501), &[video()], &options()).unwrap_err();
    assert_eq!(violation.param("limit"), Some("5000"));
}

#[test]
fn a_long_caption_is_fine_when_a_description_option_replaces_it() {
    let long = "é".repeat(2501);
    let described = with("description", json!("A short description"));
    assert!(check(&long, &[video()], &described).is_ok());
    // The request sends the option, not the caption.
    let request = upload_request(&described, &long, "video/mp4").expect("request");
    assert_eq!(request.description, "A short description");
    // An empty option does not replace the caption, so the caption is what is checked.
    let empty = with("description", json!(""));
    assert_eq!(
        refused(check(&long, &[video()], &empty)),
        "descriptionOverBytes"
    );
    // The option itself is still limited.
    let huge = with("description", json!("é".repeat(2501)));
    assert_eq!(
        refused(check("x", &[video()], &huge)),
        "descriptionOverBytes"
    );
    assert_eq!(
        refused(check(&long, &[video()], &huge)),
        "descriptionOverBytes"
    );
}

#[test]
fn check_refuses_bad_options() {
    let cases = [
        (Value::Null, "youtubeTitleMissing"),
        (json!({}), "youtubeTitleMissing"),
        (with("title", json!("")), "youtubeTitleMissing"),
        (with("title", json!("   ")), "youtubeTitleMissing"),
        (with("title", json!("a<b")), "youtubeTitleInvalid"),
        (with("title", json!("a>b")), "youtubeTitleInvalid"),
        (with("title", json!("a".repeat(101))), "youtubeTitleTooLong"),
        (with("privacy", json!("friends")), "youtubeChoose"),
        (
            json!({ "title": "Hi", "madeForKids": false }),
            "youtubeChoose",
        ),
        (
            json!({ "title": "Hi", "privacy": "public" }),
            "youtubeChoose",
        ),
        (with("madeForKids", json!("no")), "youtubeChoose"),
        (with("description", json!(5)), "youtubeChoose"),
        (
            with("description", json!("é".repeat(2501))),
            "descriptionOverBytes",
        ),
    ];
    for (options, expected) in cases {
        assert_eq!(
            refused(check("x", &[video()], &options)),
            expected,
            "{options}"
        );
    }
    // A title of exactly 100 characters is allowed, counted in characters.
    assert!(
        check(
            "x",
            &[video()],
            &with("title", json!("é".repeat(TITLE_MAX_CHARS)))
        )
        .is_ok()
    );
    let too_long = check("x", &[video()], &with("title", json!("a".repeat(101)))).unwrap_err();
    assert_eq!(too_long.param("limit"), Some("100"));
}

#[test]
fn the_options_are_read_with_their_explicit_choices() {
    let parsed = YouTubeOptions::parse(&json!({
        "title": "T", "description": "D", "privacy": "unlisted", "madeForKids": true
    }))
    .expect("options");
    assert_eq!(parsed.title, "T");
    assert_eq!(parsed.description.as_deref(), Some("D"));
    assert_eq!(parsed.privacy, Privacy::Unlisted);
    assert!(parsed.made_for_kids);
    // On the wire they are camelCase.
    assert_eq!(
        serde_json::to_value(&parsed).expect("json"),
        json!({ "title": "T", "description": "D", "privacy": "unlisted", "madeForKids": true })
    );
}

#[test]
fn a_description_in_the_options_wins_over_the_caption() {
    let own = with("description", json!("Own words"));
    let request = upload_request(&own, "Caption", "video/mp4").expect("request");
    assert_eq!(request.description, "Own words");
    assert_eq!(request.title, "Hi");
    assert_eq!(request.privacy, Privacy::Public);
    assert!(!request.made_for_kids);
    assert_eq!(request.mime, "video/mp4");

    // None, null or an empty description use the caption.
    for options in [
        options(),
        with("description", Value::Null),
        with("description", json!("")),
    ] {
        let request = upload_request(&options, "Caption", "video/mp4").expect("request");
        assert_eq!(request.description, "Caption");
    }

    // The caption used as the description is bounded too.
    let long = "é".repeat(2501);
    assert_eq!(
        upload_request(&options(), &long, "video/mp4")
            .unwrap_err()
            .name,
        "descriptionOverBytes"
    );
    assert_eq!(
        upload_request(&Value::Null, "Caption", "video/mp4")
            .unwrap_err()
            .name,
        "youtubeTitleMissing"
    );
}

#[test]
fn the_platform_table_matches_the_limits() {
    let table = rules();
    assert_eq!(table.platform, "youtube");
    assert_eq!(table.caption.max, DESCRIPTION_MAX_BYTES);
    assert_eq!(table.caption.unit.as_str(), "bytes");
    assert!(table.requires_media);
    assert!(table.image.is_none());
    assert_eq!(table.max_videos, 1);
    assert_eq!(table.video.expect("video rule").max_bytes, MAX_VIDEO_BYTES);
    assert_eq!(TITLE_MAX_CHARS, 100);
    assert_eq!(DESCRIPTION_MAX_BYTES, 5000);
}

#[test]
fn privacy_spellings_are_youtubes() {
    for (text, privacy) in [
        ("public", Privacy::Public),
        ("unlisted", Privacy::Unlisted),
        ("private", Privacy::Private),
    ] {
        assert_eq!(Privacy::parse(text), Some(privacy));
        assert_eq!(privacy.as_str(), text);
    }
    assert_eq!(Privacy::parse("Public"), None);
}
