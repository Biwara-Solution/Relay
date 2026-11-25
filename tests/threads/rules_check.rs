//! What a Threads post may hold, through the shared rule checker.

use relay::rules::{MediaFacts, check};
use relay::threads::{
    LINK_LIMIT, MAX_CAROUSEL_ITEMS, TEXT_MAX_CHARS, TOPIC_TAG_MAX_CHARS, rules, topic_tag_problem,
};

fn image(mime: &str, size: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms: None,
    }
}

fn video(mime: &str, size: u64, ms: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms: Some(ms),
    }
}

#[test]
fn the_documented_limits() {
    assert_eq!(TEXT_MAX_CHARS, 500);
    assert_eq!(MAX_CAROUSEL_ITEMS, 20);
    assert_eq!(LINK_LIMIT, 5);
    assert_eq!(TOPIC_TAG_MAX_CHARS, 50);
}

#[test]
fn text_is_checked_at_five_hundred_characters() {
    let rules = rules();
    assert!(check(&rules, &"x".repeat(500), &[]).is_ok());
    let violation = check(&rules, &"x".repeat(501), &[]).unwrap_err();
    assert_eq!(violation.name, "tooLong");
    assert_eq!(violation.param("limit"), Some("500"));
    assert_eq!(check(&rules, " ", &[]).unwrap_err().name, "empty");
}

#[test]
fn images_are_jpeg_or_png_up_to_eight_megabytes() {
    let rules = rules();
    assert!(check(&rules, "x", &[image("image/jpeg", 8 * 1024 * 1024)]).is_ok());
    assert!(check(&rules, "x", &[image("image/png", 1000)]).is_ok());
    assert_eq!(
        check(&rules, "x", &[image("image/gif", 1000)])
            .unwrap_err()
            .name,
        "fileType"
    );
    assert_eq!(
        check(&rules, "x", &[image("image/jpeg", 8 * 1024 * 1024 + 1)])
            .unwrap_err()
            .name,
        "imageTooBig"
    );
}

#[test]
fn videos_are_mp4_or_mov_up_to_three_hundred_seconds() {
    let rules = rules();
    assert!(check(&rules, "x", &[video("video/mp4", 5_000_000, 300_000)]).is_ok());
    assert!(check(&rules, "x", &[video("video/quicktime", 5_000_000, 10_000)]).is_ok());
    assert_eq!(
        check(&rules, "x", &[video("video/webm", 5_000_000, 10_000)])
            .unwrap_err()
            .name,
        "fileType"
    );
    assert_eq!(
        check(&rules, "x", &[video("video/mp4", 5_000_000, 300_001)])
            .unwrap_err()
            .name,
        "videoTooLong"
    );
}

#[test]
fn a_carousel_mixes_images_and_videos_up_to_twenty() {
    let rules = rules();
    let mixed = vec![image("image/jpeg", 1000), video("video/mp4", 1000, 1000)];
    assert!(check(&rules, "x", &mixed).is_ok());
    let twenty: Vec<MediaFacts> = (0..20).map(|_| image("image/jpeg", 1000)).collect();
    assert!(check(&rules, "x", &twenty).is_ok());
    let twenty_one: Vec<MediaFacts> = (0..21).map(|_| image("image/jpeg", 1000)).collect();
    assert_eq!(
        check(&rules, "x", &twenty_one).unwrap_err().name,
        "maxImages"
    );
}

#[test]
fn a_topic_tag_is_one_to_fifty_characters_without_a_period_or_an_ampersand() {
    assert_eq!(topic_tag_problem("relay"), None);
    assert_eq!(topic_tag_problem(&"a".repeat(50)), None);
    assert!(topic_tag_problem("").is_some());
    assert!(topic_tag_problem(&"a".repeat(51)).is_some());
    assert!(topic_tag_problem("a.b").is_some());
    assert!(topic_tag_problem("a&b").is_some());
}
