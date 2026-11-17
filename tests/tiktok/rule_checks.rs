//! The rules of the platform: what is refused before anything is sent.

use relay::rules::MediaFacts;
use relay::tiktok::creator::CreatorInfo;
use relay::tiktok::rules::{
    Privacy, TikTokOptions, check_against_creator, check_post, refusal_code, rules,
};
use serde_json::{Value, json};

fn video(duration_ms: Option<u64>) -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: 6 * 1024 * 1024,
        width: None,
        height: None,
        duration_ms,
    }
}

fn good() -> Value {
    json!({
        "privacy": "SELF_ONLY",
        "disableComments": false,
        "disableDuet": false,
        "disableStitch": false,
        "brandedContent": false,
        "ownBrand": false,
        "aiGenerated": false,
        "consentGiven": true
    })
}

fn with(key: &str, value: Value) -> Value {
    let mut options = good();
    options[key] = value;
    options
}

fn name_of(result: Result<TikTokOptions, relay::rules::RuleViolation>) -> &'static str {
    result.expect_err("refused").name
}

#[test]
fn a_good_video_post_passes_and_returns_the_options() {
    let options = check_post("hello", &[video(Some(30_000))], &good(), false).expect("ok");
    assert_eq!(options.privacy, Privacy::SelfOnly);
    assert!(options.consent_given);
}

#[test]
fn photos_are_refused_as_tiktok_photo() {
    let image = MediaFacts {
        mime: "image/png".to_string(),
        ..video(None)
    };
    assert_eq!(
        name_of(check_post("x", &[image], &good(), true)),
        "tiktokPhoto"
    );
}

#[test]
fn the_media_rules_in_their_order() {
    let ok = video(Some(10_000));
    assert_eq!(name_of(check_post("x", &[], &good(), true)), "needsVideo");
    assert_eq!(
        name_of(check_post("x", &[ok.clone(), ok.clone()], &good(), true)),
        "oneVideo"
    );
    let mov = MediaFacts {
        mime: "video/x-msvideo".to_string(),
        ..ok.clone()
    };
    assert_eq!(
        name_of(check_post("x", &[mov], &good(), true)),
        "tiktokFormat"
    );
    assert_eq!(
        name_of(check_post("x", &[video(None)], &good(), true)),
        "lengthUnknown"
    );
    let huge = MediaFacts {
        byte_size: 4_000_000_001,
        ..ok.clone()
    };
    assert_eq!(
        name_of(check_post("x", &[huge], &good(), true)),
        "videoTooBig"
    );
    for mime in ["video/mp4", "video/quicktime", "video/webm"] {
        let file = MediaFacts {
            mime: mime.to_string(),
            ..ok.clone()
        };
        assert!(check_post("x", &[file], &good(), true).is_ok(), "{mime}");
    }
}

#[test]
fn the_caption_is_counted_in_utf16_units() {
    let ok = [video(Some(10_000))];
    assert!(check_post(&"a".repeat(2200), &ok, &good(), true).is_ok());
    let error = check_post(&"a".repeat(2201), &ok, &good(), true).expect_err("long");
    assert_eq!(error.name, "tooLong");
    assert_eq!(error.param("limit"), Some("2200"));
    assert_eq!(error.param("length"), Some("2201"));
    assert_eq!(error.param("unit"), Some("utf16"));
    // An emoji outside the basic plane is two UTF-16 units.
    let emoji = "\u{1F600}".repeat(1101);
    assert_eq!(name_of(check_post(&emoji, &ok, &good(), true)), "tooLong");
    assert!(check_post(&"\u{1F600}".repeat(1100), &ok, &good(), true).is_ok());
    // No caption at all is allowed with a video.
    assert!(check_post("", &ok, &good(), true).is_ok());
}

#[test]
fn q_k12_options_must_be_complete_consented_and_not_private_when_branded() {
    let ok = [video(Some(10_000))];
    assert_eq!(
        name_of(check_post("x", &ok, &json!({}), true)),
        "tiktokChoose"
    );
    assert_eq!(
        name_of(check_post(
            "x",
            &ok,
            &with("privacy", json!("EVERYONE")),
            true
        )),
        "tiktokChoose"
    );
    let mut missing = good();
    missing
        .as_object_mut()
        .expect("object")
        .remove("aiGenerated");
    assert_eq!(
        name_of(check_post("x", &ok, &missing, true)),
        "tiktokChoose"
    );
    assert_eq!(
        name_of(check_post(
            "x",
            &ok,
            &with("consentGiven", json!(false)),
            true
        )),
        "tiktokConsent"
    );
    assert_eq!(
        name_of(check_post(
            "x",
            &ok,
            &with("brandedContent", json!(true)),
            true
        )),
        "tiktokBranded"
    );
    let mut branded_public = with("brandedContent", json!(true));
    branded_public["privacy"] = json!("PUBLIC_TO_EVERYONE");
    assert!(check_post("x", &ok, &branded_public, true).is_ok());
}

#[test]
fn q_k11_while_the_app_is_unaudited_only_private_is_allowed() {
    let ok = [video(Some(10_000))];
    let mut public = good();
    public["privacy"] = json!("PUBLIC_TO_EVERYONE");
    assert_eq!(
        name_of(check_post("x", &ok, &public, false)),
        "tiktokUnaudited"
    );
    assert!(check_post("x", &ok, &public, true).is_ok());
    assert!(check_post("x", &ok, &good(), false).is_ok());
}

#[test]
fn a_longer_video_than_the_options_say_is_refused() {
    let ok = [video(Some(61_000))];
    let options = with("maxVideoDurationSeconds", json!(60));
    let error = check_post("x", &ok, &options, true).expect_err("too long");
    assert_eq!(error.name, "tiktokTooLong");
    assert_eq!(error.param("max"), Some("60"));
    assert!(check_post("x", &[video(Some(60_000))], &options, true).is_ok());
}

fn creator(levels: &[&str]) -> CreatorInfo {
    CreatorInfo {
        privacy_level_options: levels.iter().map(|l| l.to_string()).collect(),
        max_video_post_duration_sec: Some(300),
        ..CreatorInfo::default()
    }
}

fn options_of(value: Value) -> TikTokOptions {
    serde_json::from_value(value).expect("options")
}

#[test]
fn q_k12_the_creators_fresh_information_can_forbid_what_was_chosen() {
    let private = options_of(good());
    let mut public_value = good();
    public_value["privacy"] = json!("PUBLIC_TO_EVERYONE");
    let public = options_of(public_value);

    assert_eq!(
        check_against_creator(&private, &creator(&["SELF_ONLY"]), 10_000, false),
        Ok(())
    );
    // The creator no longer offers the chosen privacy.
    assert_eq!(
        check_against_creator(&public, &creator(&["SELF_ONLY"]), 10_000, true),
        Err("privacy_unavailable")
    );
    // An unaudited app cannot post publicly, whatever is offered.
    assert_eq!(
        check_against_creator(&public, &creator(&["SELF_ONLY"]), 10_000, false),
        Err("unaudited_client")
    );
    // An interaction the creator switched off stays off.
    let mut comments_off = creator(&["SELF_ONLY"]);
    comments_off.comment_disabled = true;
    assert_eq!(
        check_against_creator(&private, &comments_off, 10_000, true),
        Err("interaction_disabled")
    );
    let turned_off = options_of(with("disableComments", json!(true)));
    assert_eq!(
        check_against_creator(&turned_off, &comments_off, 10_000, true),
        Ok(())
    );
    for (duet, stitch, field) in [(true, false, "disableDuet"), (false, true, "disableStitch")] {
        let mut info = creator(&["SELF_ONLY"]);
        info.duet_disabled = duet;
        info.stitch_disabled = stitch;
        assert_eq!(
            check_against_creator(&private, &info, 1, true),
            Err("interaction_disabled"),
            "{field}"
        );
        assert_eq!(
            check_against_creator(&options_of(with(field, json!(true))), &info, 1, true),
            Ok(())
        );
    }
    // The video is longer than the creator may post.
    assert_eq!(
        check_against_creator(&private, &creator(&["SELF_ONLY"]), 300_001, true),
        Err("video_too_long")
    );
    assert_eq!(
        check_against_creator(&private, &creator(&["SELF_ONLY"]), 300_000, true),
        Ok(())
    );
}

#[test]
fn violations_become_fixed_codes() {
    assert_eq!(refusal_code("tiktokConsent"), "consent_required");
    assert_eq!(refusal_code("tiktokBranded"), "branded_content_private");
    assert_eq!(refusal_code("tiktokUnaudited"), "unaudited_client");
    assert_eq!(refusal_code("tiktokPhoto"), "invalid_media");
    assert_eq!(refusal_code("tiktokTooLong"), "video_too_long");
    assert_eq!(refusal_code("tooLong"), "caption_too_long");
    assert_eq!(refusal_code("tiktokChoose"), "invalid_options");
}

#[test]
fn the_platform_rules_table() {
    let table = rules();
    assert_eq!(table.platform, "tiktok");
    assert_eq!(table.caption.max, 2200);
    assert!(table.requires_media);
    // photo posts (stage 5): up to 35 JPEG or WebP photos, never with a video; a PNG is
    // converted by the service, so the table also names the types it converts from
    let photos = table.image.expect("photos are accepted");
    assert_eq!(photos.mimes, ["image/jpeg", "image/webp"]);
    assert_eq!(photos.max_bytes, 20 * 1024 * 1024);
    assert_eq!(photos.convert_from, ["image/png", "image/jpeg"]);
    assert_eq!(table.max_images, 35);
    assert!(!table.mixed);
    assert_eq!(table.max_videos, 1);
    assert_eq!(table.video.expect("video").max_bytes, 4_000_000_000);
}

#[test]
fn the_options_use_the_names_of_the_contract() {
    let options = options_of(good());
    let back = serde_json::to_value(&options).expect("json");
    assert_eq!(back, good());
}
