//! Caption counting by unit, and the order in which a post is checked against a platform.

use relay::bluesky::rules as bluesky_rules;
use relay::imaging::{self, ImageUse, policy_for};
use relay::linkedin::rules as linkedin_rules;
use relay::metrics::PostMetrics;
use relay::rules::{
    CaptionRule, CaptionUnit, ImageRule, MediaFacts, PlatformRules, VideoRule, check, count,
};
use relay::tiktok::rules as tiktok_rules;
use relay::youtube::rules as youtube_rules;

const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";

#[test]
fn counting_by_unit() {
    assert_eq!(count(CaptionUnit::Chars, "a\u{1F600}b"), 3);
    assert_eq!(count(CaptionUnit::Utf16Units, "a\u{1F600}b"), 4);
    assert_eq!(count(CaptionUnit::Bytes, "a\u{1F600}b"), 6);
    assert_eq!(count(CaptionUnit::Graphemes, "a\u{1F600}b"), 3);
    assert_eq!(count(CaptionUnit::Chars, "e\u{301}"), 2);
    assert_eq!(count(CaptionUnit::Graphemes, "e\u{301}"), 1);
}

#[test]
fn a_joined_family_emoji_is_one_grapheme_but_many_bytes() {
    assert_eq!(count(CaptionUnit::Graphemes, FAMILY), 1);
    assert_eq!(count(CaptionUnit::Chars, FAMILY), 7);
    assert_eq!(count(CaptionUnit::Utf16Units, FAMILY), 11);
    assert_eq!(count(CaptionUnit::Bytes, FAMILY), 25);
}

fn text_only(caption: CaptionRule) -> PlatformRules {
    PlatformRules {
        platform: "test",
        caption,
        requires_media: false,
        requires_video: false,
        image: None,
        video: None,
        max_images: 0,
        min_images: 0,
        max_videos: 0,
        mixed: false,
    }
}

#[test]
fn three_hundred_emoji_pass_and_three_hundred_and_one_are_refused() {
    let rules =
        text_only(CaptionRule::new(CaptionUnit::Graphemes, 300).and(CaptionUnit::Bytes, 3000));
    assert!(check(&rules, &"\u{1F600}".repeat(300), &[]).is_ok());
    let refused = check(&rules, &"\u{1F600}".repeat(301), &[]).unwrap_err();
    assert_eq!(refused.name, "tooLong");
    assert_eq!(refused.param("length"), Some("301"));
    assert_eq!(refused.param("limit"), Some("300"));
}

#[test]
fn three_hundred_combining_mark_letters_pass() {
    let rules =
        text_only(CaptionRule::new(CaptionUnit::Graphemes, 300).and(CaptionUnit::Bytes, 3000));
    assert!(check(&rules, &"e\u{301}".repeat(300), &[]).is_ok());
    assert!(check(&rules, &"e\u{301}".repeat(301), &[]).is_err());
}

#[test]
fn the_second_unit_refuses_what_the_first_lets_through() {
    let rules =
        text_only(CaptionRule::new(CaptionUnit::Graphemes, 300).and(CaptionUnit::Bytes, 3000));
    let refused = check(&rules, &FAMILY.repeat(300), &[]).unwrap_err();
    assert_eq!(refused.name, "captionBytes");
    assert_eq!(refused.param("length"), Some("7500"));
}

#[test]
fn a_blank_post_is_empty() {
    let rules = text_only(CaptionRule::new(CaptionUnit::Chars, 10));
    assert_eq!(check(&rules, "  \n", &[]).unwrap_err().name, "empty");
}

fn media_rules() -> PlatformRules {
    PlatformRules {
        platform: "test",
        caption: CaptionRule::new(CaptionUnit::Chars, 100),
        requires_media: true,
        requires_video: false,
        image: Some(ImageRule {
            mimes: &["image/jpeg", "image/png"],
            max_bytes: 1000,
            max_pixels: Some(10_000),
            convert_from: &[],
        }),
        video: Some(VideoRule {
            mimes: &["video/mp4"],
            min_bytes: Some(100),
            max_bytes: 10_000,
            min_duration_ms: Some(3_000),
            max_duration_ms: Some(60_000),
            needs_dimensions: true,
        }),
        max_images: 2,
        min_images: 0,
        max_videos: 1,
        mixed: false,
    }
}

fn image(mime: &str, size: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: size,
        width: Some(10),
        height: Some(10),
        duration_ms: None,
    }
}

fn video(size: u64, duration: Option<u64>) -> MediaFacts {
    MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: size,
        width: Some(1080),
        height: Some(1920),
        duration_ms: duration,
    }
}

fn name_of(rules: &PlatformRules, caption: &str, media: &[MediaFacts]) -> &'static str {
    check(rules, caption, media).unwrap_err().name
}

#[test]
fn media_is_required_when_the_platform_says_so() {
    assert_eq!(name_of(&media_rules(), "hello", &[]), "needsMedia");
    assert!(check(&media_rules(), "hello", &[image("image/png", 10)]).is_ok());
}

#[test]
fn the_caption_is_checked_before_the_media() {
    let long = "x".repeat(101);
    assert_eq!(name_of(&media_rules(), &long, &[]), "tooLong");
}

#[test]
fn counts_are_checked_before_files() {
    let rules = media_rules();
    let three = [
        image("image/png", 10),
        image("image/png", 10),
        image("image/png", 10),
    ];
    assert_eq!(name_of(&rules, "x", &three), "maxImages");
    let two_videos = [video(500, Some(5_000)), video(500, Some(5_000))];
    assert_eq!(name_of(&rules, "x", &two_videos), "oneVideo");
    let mixed = [image("image/png", 10), video(500, Some(5_000))];
    assert_eq!(name_of(&rules, "x", &mixed), "imagesOrVideo");
    // The count is refused even though the first file is also too big.
    let both = [
        image("image/png", 5_000),
        image("image/png", 10),
        image("image/png", 10),
    ];
    assert_eq!(name_of(&rules, "x", &both), "maxImages");
}

#[test]
fn files_are_checked_in_the_order_given() {
    let rules = media_rules();
    let files = [image("image/gif", 10), image("image/png", 5_000)];
    assert_eq!(name_of(&rules, "x", &files), "fileType");
    let files = [image("image/png", 5_000), image("image/gif", 10)];
    assert_eq!(name_of(&rules, "x", &files), "imageTooBig");
    assert_eq!(
        name_of(&rules, "x", &[image("application/pdf", 1)]),
        "fileType"
    );
}

#[test]
fn image_checks() {
    let rules = media_rules();
    let mut big = image("image/png", 10);
    big.width = Some(200);
    big.height = Some(200);
    assert_eq!(name_of(&rules, "x", &[big]), "imageTooManyPixels");
    let mut unknown = image("image/png", 10);
    unknown.width = None;
    assert!(check(&rules, "x", &[unknown]).is_ok());
    let refused = check(&rules, "x", &[image("image/png", 1001)]).unwrap_err();
    assert_eq!(refused.param("size"), Some("1001"));
    assert_eq!(refused.param("limit"), Some("1000"));
}

#[test]
fn video_checks() {
    let rules = media_rules();
    assert!(check(&rules, "x", &[video(500, Some(5_000))]).is_ok());
    assert_eq!(
        name_of(&rules, "x", &[video(20_000, Some(5_000))]),
        "videoTooBig"
    );
    assert_eq!(
        name_of(&rules, "x", &[video(50, Some(5_000))]),
        "videoTooSmall"
    );
    assert_eq!(name_of(&rules, "x", &[video(500, None)]), "lengthUnknown");
    assert_eq!(
        name_of(&rules, "x", &[video(500, Some(61_000))]),
        "videoTooLong"
    );
    assert_eq!(
        name_of(&rules, "x", &[video(500, Some(2_000))]),
        "videoTooShort"
    );
    let mut no_size = video(500, Some(5_000));
    no_size.width = None;
    assert_eq!(name_of(&rules, "x", &[no_size]), "videoDimensions");
}

#[test]
fn a_platform_without_video_refuses_a_video_file() {
    let mut rules = media_rules();
    rules.video = None;
    assert_eq!(name_of(&rules, "x", &[video(500, Some(5_000))]), "fileType");
}

#[test]
fn metrics_never_default_to_zero() {
    let metrics = PostMetrics::default();
    assert_eq!(metrics.views, None);
    assert_eq!(metrics.likes, None);
    assert_eq!(metrics.comments, None);
    assert_eq!(metrics.shares, None);
    assert_eq!(metrics.saves, None);
    assert_eq!(metrics.reach, None);
}

// ---- needsVideo, minImages and the conversion of images (stage 5) ---------------------------

const MIB: u64 = 1024 * 1024;

fn sized(mime: &str, size: u64, width: u32, height: u32) -> MediaFacts {
    MediaFacts {
        width: Some(width),
        height: Some(height),
        ..image(mime, size)
    }
}

fn names(rules: &PlatformRules, media: &[MediaFacts]) -> Option<&'static str> {
    check(rules, "x", media)
        .err()
        .map(|violation| violation.name)
}

#[test]
fn a_platform_without_the_new_fields_behaves_as_before() {
    let rules = media_rules();
    assert_eq!(rules.min_images, 0);
    assert!(!rules.requires_video);
    // images alone satisfy a platform that does not require a video
    assert!(check(&rules, "x", &[image("image/png", 10)]).is_ok());
    assert_eq!(names(&rules, &[]), Some("needsMedia"));
}

#[test]
fn need_video_fires_after_needs_media_and_before_the_counts() {
    let rules = PlatformRules {
        requires_video: true,
        ..media_rules()
    };
    assert_eq!(names(&rules, &[]), Some("needsMedia"));
    assert_eq!(names(&rules, &[image("image/png", 10)]), Some("needsVideo"));
    // before the counts: three images are `needsVideo`, not `maxImages`
    let three = [
        image("image/png", 10),
        image("image/png", 10),
        image("image/png", 10),
    ];
    assert_eq!(names(&rules, &three), Some("needsVideo"));
    assert_eq!(names(&rules, &[video(500, Some(5_000))]), None);
}

#[test]
fn min_images_counts_images_when_there_are_some_and_carries_the_limit() {
    let rules = PlatformRules {
        min_images: 2,
        max_images: 3,
        ..media_rules()
    };
    let violation = check(&rules, "x", &[image("image/png", 10)]).unwrap_err();
    assert_eq!(violation.name, "minImages");
    assert_eq!(violation.param("limit"), Some("2"));
    // no image at all is not `minImages`: a video alone is a different post
    assert_eq!(names(&rules, &[video(500, Some(5_000))]), None);
    let two = [image("image/png", 10), image("image/png", 10)];
    assert_eq!(names(&rules, &two), None);
    // `needsMedia` comes first
    assert_eq!(names(&rules, &[]), Some("needsMedia"));
}

#[test]
fn youtube_wants_exactly_one_video_and_no_image() {
    let rules = youtube_rules::rules();
    assert!(rules.requires_video);
    assert_eq!(rules.max_images, 0);
    assert_eq!(rules.max_videos, 1);
    assert_eq!(names(&rules, &[image("image/png", 10)]), Some("needsVideo"));
    let two = [video(500_000, None), video(500_000, None)];
    assert_eq!(names(&rules, &two), Some("oneVideo"));
    assert_eq!(names(&rules, &[video(500_000, None)]), None);
}

#[test]
fn tiktok_takes_one_video_or_up_to_35_photos_never_mixed() {
    let rules = tiktok_rules::rules();
    let photo = |mime: &str, size: u64| sized(mime, size, 1080, 1350);
    assert_eq!(rules.max_images, 35);
    assert_eq!(rules.max_videos, 1);
    assert!(!rules.mixed);
    let photos = |n: usize| vec![photo("image/jpeg", 1000); n];
    assert_eq!(names(&rules, &photos(35)), None);
    assert_eq!(names(&rules, &photos(36)), Some("maxImages"));
    let mixed = [video(500_000, Some(5_000)), photo("image/jpeg", 1000)];
    assert_eq!(names(&rules, &mixed), Some("imagesOrVideo"));
    assert_eq!(names(&rules, &[video(500_000, Some(5_000))]), None);
    // a type that is neither accepted nor converted
    assert_eq!(names(&rules, &[photo("image/gif", 1000)]), Some("fileType"));
    // PNG is not accepted by TikTok but is converted; a JPEG over 20 MiB is re-encoded
    assert_eq!(names(&rules, &[photo("image/png", 3 * MIB)]), None);
    assert_eq!(names(&rules, &[photo("image/jpeg", 20 * MIB)]), None);
    assert_eq!(names(&rules, &[photo("image/jpeg", 20 * MIB + 1)]), None);
    assert_eq!(names(&rules, &[photo("image/png", 40 * MIB)]), None);
    // too big to convert, and a WebP is never re-encoded
    assert_eq!(
        names(&rules, &[photo("image/jpeg", 41 * MIB)]),
        Some("imageTooBig")
    );
    assert_eq!(
        names(&rules, &[photo("image/webp", 20 * MIB + 1)]),
        Some("imageTooBig")
    );
    assert_eq!(names(&rules, &[photo("image/webp", 20 * MIB)]), None);
}

#[test]
fn a_linkedin_post_is_as_before_and_a_carousel_wants_two_to_twenty_images() {
    let post = linkedin_rules::rules();
    let page = |n: u32| sized("image/jpeg", 1000, 1000 + n, 1000);
    let nine: Vec<MediaFacts> = (0..9).map(page).collect();
    assert_eq!(names(&post, &nine), None);
    assert_eq!(names(&post, &[video(1_000_000, Some(10_000))]), None);
    // a PNG over 20 MiB is converted for a post
    assert_eq!(
        names(&post, &[sized("image/png", 21 * MIB, 4000, 4000)]),
        None
    );
    assert_eq!(
        names(&post, &[sized("image/png", 21 * MIB, 5000, 5000)]),
        Some("imageTooBig"),
        "25 000 000 pixels are over the conversion cap"
    );

    let carousel = linkedin_rules::carousel_rules();
    assert_eq!(carousel.min_images, 2);
    assert_eq!(carousel.max_images, 20);
    assert_eq!(names(&carousel, &[]), Some("needsMedia"));
    let violation = check(&carousel, "x", &[page(0)]).unwrap_err();
    assert_eq!(violation.name, "minImages");
    assert_eq!(violation.param("limit"), Some("2"));
    assert_eq!(names(&carousel, &[page(0), page(1)]), None);
    let twenty: Vec<MediaFacts> = (0..20).map(page).collect();
    assert_eq!(names(&carousel, &twenty), None);
    let twenty_one: Vec<MediaFacts> = (0..21).map(page).collect();
    assert_eq!(names(&carousel, &twenty_one), Some("maxImages"));
    // a video is not a carousel page
    assert_eq!(
        names(&carousel, &[video(1_000_000, Some(10_000))]),
        Some("fileType")
    );
    // 16 000 000 pixels pass, 16 000 001 do not, and a page is never converted
    let big = sized("image/jpeg", 1000, 4000, 4000);
    assert_eq!(names(&carousel, &[big.clone(), big]), None);
    let over = sized("image/jpeg", 1000, 16_000_001, 1);
    assert_eq!(
        names(&carousel, &[over.clone(), over]),
        Some("imageTooManyPixels")
    );
    assert_eq!(
        names(
            &carousel,
            &[page(0), sized("image/png", 21 * MIB, 100, 100)]
        ),
        Some("imageTooBig")
    );
}

#[test]
fn bluesky_images_are_converted_to_fit_one_million_bytes() {
    let rules = bluesky_rules::rules();
    let photo = |mime: &str, size: u64| sized(mime, size, 800, 600);
    assert_eq!(names(&rules, &[photo("image/png", 1_000_000)]), None);
    assert_eq!(names(&rules, &[photo("image/png", 1_000_001)]), None);
    assert_eq!(names(&rules, &[photo("image/png", 40 * MIB)]), None);
    assert_eq!(
        names(&rules, &[photo("image/png", 41 * MIB)]),
        Some("imageTooBig")
    );
    assert_eq!(names(&rules, &[photo("image/gif", 10)]), Some("fileType"));
    assert_eq!(
        names(&rules, &[photo("image/webp", 1_000_001)]),
        Some("imageTooBig")
    );
    let five = vec![photo("image/jpeg", 1000); 5];
    assert_eq!(names(&rules, &five), Some("maxImages"));
    let with_video = [photo("image/jpeg", 1000), video(5000, Some(5_000))];
    assert_eq!(names(&rules, &with_video), Some("imagesOrVideo"));
}

#[test]
fn the_rules_tables_and_the_image_policies_agree() {
    let pairs = [
        (tiktok_rules::rules(), "tiktok", ImageUse::PhotoPull),
        (bluesky_rules::rules(), "bluesky", ImageUse::PostImage),
        (linkedin_rules::rules(), "linkedin", ImageUse::PostImage),
    ];
    for (rules, platform, usage) in pairs {
        let rule = rules.image.expect("the table takes images");
        let policy = policy_for(platform, usage).expect("a policy exists");
        assert_eq!(rule.mimes, policy.accepted, "{platform}");
        assert_eq!(Some(rule.max_bytes), policy.max_bytes, "{platform}");
        assert_eq!(rule.max_pixels, policy.max_pixels, "{platform}");
        assert_eq!(rule.convert_from, ["image/png", "image/jpeg"], "{platform}");
    }
    let thumbnail = policy_for("youtube", ImageUse::Thumbnail).expect("a thumbnail policy");
    assert_eq!(thumbnail.accepted, ["image/jpeg", "image/png"]);
    assert_eq!(thumbnail.max_bytes, Some(10 * MIB));
    // Zernio platforms and carousel pages are never converted
    assert_eq!(policy_for("instagram", ImageUse::PostImage), None);
    assert_eq!(policy_for("facebook", ImageUse::PostImage), None);
    assert_eq!(policy_for("tiktok", ImageUse::PostImage), None);
    assert!(
        linkedin_rules::carousel_rules()
            .image
            .expect("pages are images")
            .convert_from
            .is_empty()
    );
    assert_eq!(imaging::CONVERTER_ID, "social-img/1");
}
