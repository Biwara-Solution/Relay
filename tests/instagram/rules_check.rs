//! What an Instagram post may hold, through the shared rule checker.

use relay::instagram::{
    CAPTION_MAX_CHARS, CAROUSEL_MAX_ITEMS, HASHTAG_LIMIT, MENTION_LIMIT, rules,
};
use relay::rules::{MediaFacts, check};

fn image(mime: &str, size: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms: None,
    }
}

fn video(size: u64, ms: u64) -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms: Some(ms),
    }
}

#[test]
fn the_documented_limits() {
    assert_eq!(CAPTION_MAX_CHARS, 2200);
    assert_eq!(HASHTAG_LIMIT, 30);
    assert_eq!(MENTION_LIMIT, 20);
    assert_eq!(CAROUSEL_MAX_ITEMS, 10);
}

#[test]
fn a_post_needs_media_and_a_caption_of_at_most_2200_characters() {
    let rules = rules();
    assert_eq!(check(&rules, "x", &[]).unwrap_err().name, "needsMedia");
    assert!(check(&rules, &"x".repeat(2200), &[image("image/jpeg", 1000)]).is_ok());
    assert_eq!(
        check(&rules, &"x".repeat(2201), &[image("image/jpeg", 1000)])
            .unwrap_err()
            .name,
        "tooLong"
    );
}

#[test]
fn images_are_jpeg_up_to_eight_megabytes_and_a_png_is_converted() {
    let rules = rules();
    assert!(check(&rules, "x", &[image("image/jpeg", 8 * 1024 * 1024)]).is_ok());
    // a PNG is not accepted as it is but the service converts it to JPEG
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
fn reels_are_three_seconds_to_fifteen_minutes_up_to_300_megabytes() {
    let rules = rules();
    assert!(check(&rules, "x", &[video(5_000_000, 3_000)]).is_ok());
    assert!(check(&rules, "x", &[video(5_000_000, 15 * 60 * 1000)]).is_ok());
    assert_eq!(
        check(&rules, "x", &[video(5_000_000, 2_999)])
            .unwrap_err()
            .name,
        "videoTooShort"
    );
    assert_eq!(
        check(&rules, "x", &[video(5_000_000, 15 * 60 * 1000 + 1)])
            .unwrap_err()
            .name,
        "videoTooLong"
    );
    assert_eq!(
        check(&rules, "x", &[video(300 * 1024 * 1024 + 1, 10_000)])
            .unwrap_err()
            .name,
        "videoTooBig"
    );
}

#[test]
fn a_carousel_mixes_images_and_videos_up_to_ten() {
    let rules = rules();
    let mixed = vec![image("image/jpeg", 1000), video(1000, 5000)];
    assert!(check(&rules, "x", &mixed).is_ok());
    let ten: Vec<MediaFacts> = (0..10).map(|_| image("image/jpeg", 1000)).collect();
    assert!(check(&rules, "x", &ten).is_ok());
    let eleven: Vec<MediaFacts> = (0..11).map(|_| image("image/jpeg", 1000)).collect();
    assert_eq!(check(&rules, "x", &eleven).unwrap_err().name, "maxImages");
}
