//! The rules of the platform: caption, images, video, the mix.

use relay::linkedin::rules::{
    IMAGE_MAX_BYTES, VIDEO_MAX_BYTES, check_post, rules as linkedin_rules,
};
use relay::rules::MediaFacts;

const MIB: u64 = 1024 * 1024;

fn png(size: u64) -> MediaFacts {
    MediaFacts {
        mime: "image/png".to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms: None,
    }
}

fn mp4(size: u64, duration_ms: Option<u64>) -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: size,
        width: None,
        height: None,
        duration_ms,
    }
}

fn many(count: usize) -> Vec<MediaFacts> {
    std::iter::repeat_n(png(1000), count).collect()
}

fn name(caption: &str, media: &[MediaFacts]) -> Option<&'static str> {
    check_post(caption, media).err().map(|v| v.name)
}

#[test]
fn rules_caption() {
    assert_eq!(name(&"a".repeat(3000), &[png(1000)]), None);
    assert_eq!(name(&"a".repeat(3001), &[png(1000)]), Some("tooLong"));
    assert_eq!(name("text only", &[]), None);
    assert_eq!(name("", &[]), Some("empty"));
    assert_eq!(name("   ", &[]), Some("empty"));
    // characters, not bytes: 3000 two-byte characters pass
    assert_eq!(name(&"é".repeat(3000), &[]), None);
    let violation = check_post(&"a".repeat(3001), &[]).expect_err("long");
    assert_eq!(violation.param("length"), Some("3001"));
    assert_eq!(violation.param("limit"), Some("3000"));
    assert_eq!(violation.param("unit"), Some("chars"));
}

#[test]
fn rules_caption_counts_the_escaped_text_that_is_sent() {
    // Each reserved character gets a backslash, so it counts twice: 2980 + 10 * 2 = 3000 fits;
    // 2985 + 10 * 2 = 3005 does not, though its raw length is only 2995.
    let fits = format!("{}{}", "a".repeat(2980), "_".repeat(10));
    assert_eq!(name(&fits, &[]), None);
    let over = format!("{}{}", "a".repeat(2985), "(".repeat(10));
    assert_eq!(name(&over, &[]), Some("tooLong"));
    let violation = check_post(&over, &[]).expect_err("over");
    assert_eq!(violation.param("length"), Some("3005"));
    assert_eq!(violation.param("limit"), Some("3000"));
    // A hashtag at the start of a word is not escaped and costs nothing.
    let tags = format!("{} #tag", "a".repeat(2990));
    assert_eq!(name(&tags, &[]), None);
}

#[test]
fn rules_images() {
    assert_eq!(name("x", &many(20)), None);
    assert_eq!(name("x", &many(21)), Some("maxImages"));
    assert_eq!(name("x", &[png(IMAGE_MAX_BYTES)]), None);
    // owner decision 1: a PNG or JPEG over 20 MiB is converted at publish time, so the static
    // check accepts it up to 40 MiB; past that no conversion is attempted
    assert_eq!(name("x", &[png(IMAGE_MAX_BYTES + 1)]), None);
    assert_eq!(name("x", &[png(40 * MIB)]), None);
    assert_eq!(name("x", &[png(40 * MIB + 1)]), Some("imageTooBig"));
    assert_eq!(IMAGE_MAX_BYTES, 20 * MIB);
    let jpeg = MediaFacts {
        mime: "image/jpeg".to_string(),
        ..png(10)
    };
    assert_eq!(name("x", &[jpeg]), None);
    for mime in ["image/gif", "image/webp", "application/pdf", "audio/mpeg"] {
        let file = MediaFacts {
            mime: mime.to_string(),
            ..png(10)
        };
        assert_eq!(name("x", &[file]), Some("fileType"), "{mime}");
    }
}

#[test]
fn rules_image_pixels() {
    let sized = |width: u32, height: u32| MediaFacts {
        width: Some(width),
        height: Some(height),
        ..png(1000)
    };
    // LinkedIn takes fewer than 36 152 320 pixels
    assert_eq!(name("x", &[sized(6000, 6025)]), None);
    assert_eq!(name("x", &[sized(36_152_319, 1)]), None);
    assert_eq!(
        name("x", &[sized(36_152_320, 1)]),
        Some("imageTooManyPixels")
    );
    assert_eq!(name("x", &[sized(6000, 6026)]), Some("imageTooManyPixels"));
    // a file nobody measured passes the pixel rule
    assert_eq!(name("x", &[png(1000)]), None);
}

#[test]
fn rules_video() {
    let ok = |size, duration| name("x", &[mp4(size, duration)]);
    assert_eq!(ok(5 * MIB, Some(10_000)), None);
    assert_eq!(ok(74_999, Some(10_000)), Some("videoTooSmall"));
    assert_eq!(ok(75_000, Some(10_000)), None);
    assert_eq!(ok(VIDEO_MAX_BYTES, Some(10_000)), None);
    assert_eq!(ok(VIDEO_MAX_BYTES + 1, Some(10_000)), Some("videoTooBig"));
    assert_eq!(VIDEO_MAX_BYTES, 500 * MIB);
    assert_eq!(ok(5 * MIB, Some(2_900)), Some("videoTooShort"));
    assert_eq!(ok(5 * MIB, Some(3_000)), None);
    assert_eq!(ok(5 * MIB, Some(1_800_000)), None);
    assert_eq!(ok(5 * MIB, Some(1_800_001)), Some("videoTooLong"));
    // a length nobody measured passes; LinkedIn refuses the wrong length when it processes
    assert_eq!(ok(5 * MIB, None), None);
    let mov = MediaFacts {
        mime: "video/quicktime".to_string(),
        ..mp4(5 * MIB, Some(10_000))
    };
    assert_eq!(name("x", &[mov]), Some("fileType"));
}

#[test]
fn rules_a_video_travels_alone() {
    let video = mp4(5 * MIB, Some(10_000));
    assert_eq!(name("x", &[video.clone(), video.clone()]), Some("oneVideo"));
    assert_eq!(name("x", &[video, png(1000)]), Some("imagesOrVideo"));
}

#[test]
fn the_rules_table_matches_the_pages() {
    let rules = linkedin_rules();
    assert_eq!(rules.platform, "linkedin");
    assert_eq!(rules.max_images, 20);
    assert_eq!(rules.max_videos, 1);
    assert!(!rules.requires_media);
    assert!(!rules.mixed);
    let image = rules.image.expect("images");
    assert_eq!(image.mimes, &["image/jpeg", "image/png"]);
    assert_eq!(image.max_pixels, Some(36_152_319));
    let video = rules.video.expect("video");
    assert_eq!(video.mimes, &["video/mp4"]);
    assert_eq!(video.min_bytes, Some(75_000));
    assert_eq!(video.min_duration_ms, Some(3_000));
    assert_eq!(video.max_duration_ms, Some(1_800_000));
}
