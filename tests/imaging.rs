//! Image conversion at publish time, rules C1 to C7 of the plan, on the pure module
//! `relay::imaging`. Every picture is generated here (`imaging_support/png.rs` writes the
//! PNG files byte by byte; the JPEG files come from the pinned encoder with a few marker
//! segments added by hand): nothing is a binary file in the repository.
//!
//! The memory side of C5 (the bombs measured against the process high-water mark) is in
//! `imaging_caps.rs`, a binary of its own so that nothing else moves the mark; the gate and the
//! 64 MiB cap belong to the host application that calls it.

#[path = "imaging_support/png.rs"]
mod pics;

use moxcms::{ColorProfile, Layout, TransformOptions};
use relay::bluesky::rules as bluesky_rules;
use relay::imaging::decode::decode_rgb;
use relay::imaging::encode::encode_jpeg;
use relay::imaging::policy::{
    BLUESKY_POST_IMAGE, LINKEDIN_POST_IMAGE, TIKTOK_PHOTO_PULL, YOUTUBE_THUMBNAIL,
};
use relay::imaging::{
    CONVERTER_ID, ConvertError, ImagePolicy, ImageUse, MAX_SOURCE_BYTES, SourceKind,
    carries_metadata, convert, convert_clean, fit_quality, flatten_on_background, needs_conversion,
    policy_for, sniff,
};
use relay::linkedin::rules as linkedin_rules;
use relay::tiktok::rules as tiktok_rules;
use sha2::{Digest, Sha256};

const MIB: u64 = 1024 * 1024;

/// Takes only a PNG as it is, so every JPEG has to be decoded and written again.
const PNG_ONLY: ImagePolicy = ImagePolicy {
    accepted: &["image/png"],
    max_bytes: Some(20 * MIB),
    max_pixels: None,
};

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A policy that takes no type as it is, so every PNG and JPEG is decoded and written again,
/// and allows `limit` bytes.
fn limited(limit: u64) -> ImagePolicy {
    ImagePolicy {
        accepted: &[],
        max_bytes: Some(limit),
        max_pixels: None,
    }
}

fn picture(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> image::RgbImage {
    image::RgbImage::from_fn(width, height, |x, y| image::Rgb(pixel(x, y)))
}

fn decode_jpeg(bytes: &[u8]) -> image::RgbImage {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Jpeg)
        .expect("the output is a JPEG")
        .into_rgb8()
}

fn jpeg_bytes(
    width: u32,
    height: u32,
    pixel: impl Fn(u32, u32) -> [u8; 3],
    quality: u8,
) -> Vec<u8> {
    encode_jpeg(&picture(width, height, pixel), quality).expect("encodes")
}

/// A marker segment: the marker, the length (which counts its own two bytes), the body.
fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, marker];
    out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// An EXIF segment holding only the orientation tag (big-endian TIFF).
fn exif_orientation(value: u8) -> Vec<u8> {
    let mut body = b"Exif\0\0".to_vec();
    body.extend_from_slice(b"MM\0*");
    body.extend_from_slice(&8u32.to_be_bytes());
    body.extend_from_slice(&1u16.to_be_bytes());
    body.extend_from_slice(&0x0112u16.to_be_bytes());
    body.extend_from_slice(&3u16.to_be_bytes());
    body.extend_from_slice(&1u32.to_be_bytes());
    body.extend_from_slice(&[0, value, 0, 0]);
    body.extend_from_slice(&0u32.to_be_bytes());
    segment(0xE1, &body)
}

fn icc_segment(profile: &[u8]) -> Vec<u8> {
    let mut body = b"ICC_PROFILE\0".to_vec();
    body.extend_from_slice(&[1, 1]);
    body.extend_from_slice(profile);
    segment(0xE2, &body)
}

/// The JPEG with `extra` segments right after its JFIF header.
fn with_segments(jpeg: &[u8], extra: &[Vec<u8>]) -> Vec<u8> {
    assert_eq!(jpeg[..2], [0xFF, 0xD8]);
    let mut at = 2;
    if jpeg[2..4] == [0xFF, 0xE0] {
        at += 2 + usize::from(u16::from_be_bytes([jpeg[4], jpeg[5]]));
    }
    let mut out = jpeg[..at].to_vec();
    for part in extra {
        out.extend_from_slice(part);
    }
    out.extend_from_slice(&jpeg[at..]);
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

// ---------------------------------------------------------------------------------------------
// C1, C2

#[test]
fn q_c1_conversion_only_when_type_or_size_requires() {
    // a PNG always converts for TikTok
    let slide = pics::slide_png(64, 48);
    let converted = convert(&slide, None, &TIKTOK_PHOTO_PULL, true).expect("converts");
    assert!(converted.converted);
    assert_eq!(converted.mime, "image/jpeg");
    assert_eq!(converted.source_sha256, sha(&slide));
    let kept = converted.bytes.as_ref().expect("the bytes are kept");
    assert_eq!(converted.sent_sha256, sha(kept));
    assert_eq!(converted.byte_size, kept.len() as u64);
    assert_eq!((converted.width, converted.height), (64, 48));
    assert_eq!(converted.quality, Some(92));
    assert_eq!(sniff(kept), SourceKind::Jpeg);

    // a JPEG and a WebP under 20 MiB pass unchanged, with equal hashes and no buffer kept
    let jpeg = jpeg_bytes(64, 48, pics::slide_pixel(64, 48), 90);
    let passed = convert(&jpeg, None, &TIKTOK_PHOTO_PULL, true).expect("passes");
    assert!(!passed.converted);
    assert!(passed.bytes.is_none());
    assert_eq!(passed.mime, "image/jpeg");
    assert_eq!(passed.source_sha256, sha(&jpeg));
    assert_eq!(passed.sent_sha256, passed.source_sha256);
    assert_eq!(passed.quality, None);
    assert_eq!(passed.byte_size, jpeg.len() as u64);
    assert_eq!((passed.width, passed.height), (64, 48));
    let webp = pics::fake_webp(2000);
    let passed = convert(&webp, None, &TIKTOK_PHOTO_PULL, true).expect("passes");
    assert!(!passed.converted);
    assert_eq!(passed.mime, "image/webp");
    assert_eq!(passed.sent_sha256, sha(&webp));

    // Bluesky: a PNG of 1 000 000 bytes passes, one of 1 000 001 converts and fits
    let at_limit = pics::pad_to(&slide, 1_000_000);
    let passed = convert(&at_limit, None, &BLUESKY_POST_IMAGE, true).expect("passes");
    assert!(!passed.converted);
    assert_eq!(passed.mime, "image/png");
    assert_eq!(passed.sent_sha256, sha(&at_limit));
    let over = pics::pad_to(&slide, 1_000_001);
    let shrunk = convert(&over, None, &BLUESKY_POST_IMAGE, true).expect("converts");
    assert!(shrunk.converted);
    assert!(shrunk.byte_size <= 1_000_000);
    assert_eq!(shrunk.source_sha256, sha(&over));

    // a WebP over its limit, a GIF, and bytes that are nothing cannot be converted
    let big_webp = pics::fake_webp(1_000_001);
    assert_eq!(
        convert(&big_webp, None, &BLUESKY_POST_IMAGE, true),
        Err(ConvertError::NotConvertible)
    );
    let mut gif = b"GIF89a".to_vec();
    gif.resize(500, 0);
    for policy in [
        &BLUESKY_POST_IMAGE,
        &TIKTOK_PHOTO_PULL,
        &LINKEDIN_POST_IMAGE,
    ] {
        assert_eq!(
            convert(&gif, None, policy, true),
            Err(ConvertError::NotConvertible)
        );
    }
    assert_eq!(
        convert(&[1, 2, 3, 4], None, &TIKTOK_PHOTO_PULL, true),
        Err(ConvertError::NotConvertible)
    );
}

#[test]
fn q_c1_the_real_type_comes_from_the_bytes_and_the_decision_from_the_facts() {
    let slide = pics::slide_png(8, 8);
    assert_eq!(sniff(&slide), SourceKind::Png);
    assert_eq!(sniff(&pics::fake_jpeg(100, 1)), SourceKind::Jpeg);
    assert_eq!(sniff(&pics::fake_webp(100)), SourceKind::Webp);
    assert_eq!(sniff(b"GIF89a"), SourceKind::Other);
    assert_eq!(sniff(&[]), SourceKind::Other);

    let limit = |policy: ImagePolicy| policy.max_bytes.expect("a byte limit");
    let cases = [
        (SourceKind::Png, 10, TIKTOK_PHOTO_PULL, Ok(true)),
        (
            SourceKind::Jpeg,
            limit(TIKTOK_PHOTO_PULL),
            TIKTOK_PHOTO_PULL,
            Ok(false),
        ),
        (
            SourceKind::Jpeg,
            limit(TIKTOK_PHOTO_PULL) + 1,
            TIKTOK_PHOTO_PULL,
            Ok(true),
        ),
        (
            SourceKind::Webp,
            limit(TIKTOK_PHOTO_PULL),
            TIKTOK_PHOTO_PULL,
            Ok(false),
        ),
        (
            SourceKind::Webp,
            limit(TIKTOK_PHOTO_PULL) + 1,
            TIKTOK_PHOTO_PULL,
            Err(ConvertError::NotConvertible),
        ),
        (
            SourceKind::Other,
            10,
            TIKTOK_PHOTO_PULL,
            Err(ConvertError::NotConvertible),
        ),
        (
            SourceKind::Png,
            limit(BLUESKY_POST_IMAGE),
            BLUESKY_POST_IMAGE,
            Ok(false),
        ),
        (
            SourceKind::Png,
            limit(BLUESKY_POST_IMAGE) + 1,
            BLUESKY_POST_IMAGE,
            Ok(true),
        ),
        (
            SourceKind::Jpeg,
            limit(BLUESKY_POST_IMAGE) + 1,
            BLUESKY_POST_IMAGE,
            Ok(true),
        ),
        (
            SourceKind::Png,
            limit(YOUTUBE_THUMBNAIL),
            YOUTUBE_THUMBNAIL,
            Ok(false),
        ),
        (
            SourceKind::Png,
            limit(YOUTUBE_THUMBNAIL) + 1,
            YOUTUBE_THUMBNAIL,
            Ok(true),
        ),
        (
            SourceKind::Png,
            limit(LINKEDIN_POST_IMAGE),
            LINKEDIN_POST_IMAGE,
            Ok(false),
        ),
        (
            SourceKind::Png,
            limit(LINKEDIN_POST_IMAGE) + 1,
            LINKEDIN_POST_IMAGE,
            Ok(true),
        ),
        (
            SourceKind::Webp,
            100,
            LINKEDIN_POST_IMAGE,
            Err(ConvertError::NotConvertible),
        ),
    ];
    for (kind, size, policy, expected) in cases {
        assert_eq!(
            needs_conversion(kind, size, &policy),
            expected,
            "{kind:?} of {size} bytes"
        );
    }
}

#[test]
fn q_c2_policy_table_matches_the_rules_table() {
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
        assert!(
            rule.convert_from.contains(&"image/png"),
            "{platform} converts a PNG"
        );
    }
    assert_eq!(
        policy_for("youtube", ImageUse::Thumbnail),
        Some(YOUTUBE_THUMBNAIL)
    );
    assert_eq!(policy_for("instagram", ImageUse::PostImage), None);
    assert_eq!(policy_for("tiktok", ImageUse::PostImage), None);
}

// ---------------------------------------------------------------------------------------------
// C3

#[test]
fn q_c3_alpha_is_flattened_on_white_with_integer_math() {
    let channels = [0u8, 1, 77, 128, 200, 255];
    let mut rgba = image::RgbaImage::new(256, channels.len() as u32);
    for alpha in 0..=255u32 {
        for (row, value) in channels.iter().enumerate() {
            rgba.put_pixel(
                alpha,
                row as u32,
                image::Rgba([*value, *value, *value, alpha as u8]),
            );
        }
    }
    let flat = flatten_on_background(&rgba);
    for alpha in 0..=255u32 {
        for (row, value) in channels.iter().enumerate() {
            // a straight-line reference: round(c*a/255 + 255*(255-a)/255) in exact integers
            let exact = u32::from(*value) * alpha + 255 * (255 - alpha);
            let expected = ((2 * exact + 255) / 510) as u8;
            assert_eq!(
                flat.get_pixel(alpha, row as u32).0,
                [expected; 3],
                "alpha {alpha} over {value}"
            );
        }
    }
    for (row, value) in channels.iter().enumerate() {
        assert_eq!(flat.get_pixel(0, row as u32).0, [255; 3], "alpha 0");
        assert_eq!(flat.get_pixel(255, row as u32).0, [*value; 3], "alpha 255");
    }
    // black at half opacity over white: 127.5 rounds down by the stated formula
    assert_eq!(flat.get_pixel(128, 0).0, [127; 3]);
}

#[test]
fn q_c3_a_transparent_half_becomes_white_in_the_sent_picture() {
    let source = pics::rgba(64, 64, |x, _| {
        if x < 32 {
            [255, 0, 0, 0]
        } else {
            [0, 0, 255, 255]
        }
    })
    .bytes();
    let prepared = convert(&source, None, &TIKTOK_PHOTO_PULL, true).expect("converts");
    let out = decode_jpeg(prepared.bytes.as_ref().expect("kept"));
    let left = out.get_pixel(8, 32).0;
    let right = out.get_pixel(56, 32).0;
    assert!(left.iter().all(|c| *c >= 245), "left is white: {left:?}");
    assert!(
        right[0] <= 10 && right[1] <= 10 && right[2] >= 240,
        "right is blue: {right:?}"
    );
}

#[test]
fn q_c3_exif_orientation_is_applied_and_metadata_dropped() {
    // 40 x 20: red on the left half, blue on the right half
    let plain = jpeg_bytes(
        40,
        20,
        |x, _| if x < 20 { [255, 0, 0] } else { [0, 0, 255] },
        95,
    );
    let source = with_segments(
        &plain,
        &[
            exif_orientation(6),
            segment(0xFE, b"GPS 52.5200 N 13.4050 E"),
        ],
    );
    assert!(contains(&source, b"Exif"));
    assert!(contains(&source, b"GPS"));

    let prepared = convert(&source, None, &PNG_ONLY, true).expect("converts");
    let bytes = prepared.bytes.as_ref().expect("kept");
    // orientation 6 turns the picture a quarter clockwise: 20 wide, 40 tall, red now on top
    assert_eq!((prepared.width, prepared.height), (20, 40));
    let out = decode_jpeg(bytes);
    assert_eq!(out.dimensions(), (20, 40));
    let top = out.get_pixel(10, 5).0;
    let bottom = out.get_pixel(10, 35).0;
    assert!(top[0] >= 235 && top[2] <= 25, "top is red: {top:?}");
    assert!(
        bottom[2] >= 235 && bottom[0] <= 25,
        "bottom is blue: {bottom:?}"
    );
    // nothing of the source's metadata travels
    assert!(!contains(bytes, b"Exif"));
    assert!(!contains(bytes, b"ICC_PROFILE"));
    assert!(!contains(bytes, b"GPS"));

    // the same picture without the tag keeps its shape
    let untagged = convert(&plain, None, &PNG_ONLY, true).expect("converts");
    assert_eq!((untagged.width, untagged.height), (40, 20));
}

#[test]
fn q_c3_non_srgb_profile_is_transformed() {
    let p3 = ColorProfile::new_display_p3().encode().expect("encodes");
    let source = pics::rgb(16, 16, |_, _| [200, 100, 50])
        .with_chunk(pics::icc_chunk(&p3))
        .bytes();
    let out = decode_rgb(&source, SourceKind::Png).expect("decodes");

    let transform = ColorProfile::new_display_p3()
        .create_transform_8bit(
            Layout::Rgb,
            &ColorProfile::new_srgb(),
            Layout::Rgb,
            TransformOptions::default(),
        )
        .expect("a transform");
    let mut expected = [0u8; 3];
    transform
        .transform(&[200, 100, 50], &mut expected)
        .expect("transforms");
    let pixel = out.get_pixel(5, 5).0;
    for (got, want) in pixel.iter().zip(expected) {
        assert!(
            got.abs_diff(want) <= 1,
            "{pixel:?} against {expected:?} from the reference transform"
        );
    }
    // wider-gamut numbers are more saturated once written in sRGB
    assert!(
        pixel[0] > 200 && pixel[1] < 100 && pixel[2] < 50,
        "{pixel:?}"
    );

    // a JPEG with the profile in an APP2 segment is transformed too
    let plain = jpeg_bytes(16, 16, |_, _| [200, 100, 50], 98);
    let tagged = with_segments(&plain, &[icc_segment(&p3)]);
    let from_jpeg = decode_rgb(&tagged, SourceKind::Jpeg).expect("decodes");
    let untouched = decode_rgb(&plain, SourceKind::Jpeg).expect("decodes");
    assert_ne!(from_jpeg.get_pixel(5, 5), untouched.get_pixel(5, 5));
}

#[test]
fn q_c3_an_srgb_profile_and_no_profile_leave_the_values_alone() {
    let srgb = ColorProfile::new_srgb().encode().expect("encodes");
    let tagged = pics::rgb(16, 16, |_, _| [200, 100, 50])
        .with_chunk(pics::icc_chunk(&srgb))
        .bytes();
    let untagged = pics::rgb(16, 16, |_, _| [200, 100, 50]).bytes();
    for source in [tagged, untagged] {
        let out = decode_rgb(&source, SourceKind::Png).expect("decodes");
        assert_eq!(out.get_pixel(3, 3).0, [200, 100, 50]);
    }
    // a profile that cannot be parsed is a file that cannot be read
    let broken = pics::rgb(16, 16, |_, _| [1, 2, 3])
        .with_chunk(pics::icc_chunk(b"not a profile at all, just text"))
        .bytes();
    assert_eq!(
        decode_rgb(&broken, SourceKind::Png),
        Err(ConvertError::Decode)
    );
}

#[test]
fn q_c3_gray_palette_16bit_apng_convert() {
    // 16-bit gray is reduced to 8 bits and expanded to RGB
    let gray = pics::gray16(8, 8, |_, _| 0x8000).bytes();
    let out = decode_rgb(&gray, SourceKind::Png).expect("decodes");
    let pixel = out.get_pixel(2, 2).0;
    assert!((127..=128).contains(&pixel[0]), "{pixel:?}");
    assert_eq!(pixel[0], pixel[1]);
    assert_eq!(pixel[1], pixel[2]);

    // a palette with a transparent entry: opaque colour on the left, white on the right
    let palette = pics::palette(
        8,
        4,
        &[[10, 200, 30], [255, 0, 0]],
        Some(&[255, 0]),
        |x, _| u8::from(x >= 4),
    )
    .bytes();
    let out = decode_rgb(&palette, SourceKind::Png).expect("decodes");
    assert_eq!(out.get_pixel(1, 1).0, [10, 200, 30]);
    assert_eq!(out.get_pixel(6, 1).0, [255, 255, 255]);

    // an animated PNG converts its default image, not the next frame
    let animated = pics::apng_rgb(8, 8, [200, 10, 10], [10, 10, 200]);
    let out = decode_rgb(&animated, SourceKind::Png).expect("decodes");
    assert_eq!(out.get_pixel(4, 4).0, [200, 10, 10]);

    // an interlaced PNG gives the same pixels as the same picture in plain order
    let pixel = pics::slide_pixel(24, 19);
    let plain = decode_rgb(&pics::rgb(24, 19, &pixel).bytes(), SourceKind::Png).expect("decodes");
    let woven = decode_rgb(
        &pics::rgb_interlaced(24, 19, &pixel).bytes(),
        SourceKind::Png,
    )
    .expect("decodes");
    assert_eq!(plain, woven);
    assert_eq!(plain.get_pixel(5, 7).0, pixel(5, 7));

    // and every one of them goes through the whole conversion
    for source in [gray, palette, animated] {
        let prepared = convert(&source, None, &TIKTOK_PHOTO_PULL, true).expect("converts");
        assert!(prepared.converted);
    }
}

// ---------------------------------------------------------------------------------------------
// C4

#[test]
fn q_c4_quality_is_stepped_down_under_the_limit() {
    let (width, height) = (480, 360);
    let pixel = pics::noisy_pixel(width, height, 7, 31);
    let source = pics::rgb(width, height, &pixel).bytes();
    let image = picture(width, height, &pixel);
    let at_92 = encode_jpeg(&image, 92).expect("encodes").len() as u64;
    let at_50 = encode_jpeg(&image, 50).expect("encodes").len() as u64;
    assert!(at_92 > at_50, "{at_92} against {at_50}");

    let limit = (at_92 + at_50) / 2;
    let prepared = convert(&source, None, &limited(limit), true).expect("fits");
    let quality = prepared.quality.expect("a quality");
    assert!((50..92).contains(&quality), "quality {quality}");
    assert!(prepared.byte_size <= limit);
    // the highest quality whose measured size fits: the next one up is over
    let next = encode_jpeg(&image, quality + 1).expect("encodes").len() as u64;
    assert!(
        next > limit,
        "quality {} gives {next}, limit {limit}",
        quality + 1
    );
    // and the bytes sent are exactly that encoding
    let kept = prepared.bytes.as_ref().expect("kept");
    let expected = encode_jpeg(&image, quality).expect("encodes");
    assert_eq!(&kept[..], &expected[..]);
}

#[test]
fn q_c4_a_bluesky_sized_slide_fits_one_million_bytes() {
    let (width, height) = (1080, 1350);
    let pixel = pics::noisy_pixel(width, height, 11, 7);
    let source = pics::rgb(width, height, &pixel).bytes();
    let prepared = convert(&source, None, &BLUESKY_POST_IMAGE, true).expect("fits");
    assert!(prepared.byte_size <= 1_000_000);
    assert!(prepared.converted);
    let quality = prepared.quality.expect("a quality");
    if quality < 92 {
        let image = picture(width, height, &pixel);
        let next = encode_jpeg(&image, quality + 1).expect("encodes").len();
        assert!(
            next > 1_000_000,
            "quality {} gives {next} bytes",
            quality + 1
        );
    }
}

#[test]
fn fit_quality_is_exact_on_a_non_monotonic_curve() {
    // quality 80 is over the limit, 79 is under, 70 is over again, 55 and below are under
    let size = |quality: u8| match quality {
        80..=92 => 2000,
        79 => 900,
        56..=78 => 2000,
        _ => 500,
    };
    let (bytes, quality) = fit_quality(Some(1000), |q| Ok(vec![q; size(q)])).expect("fits");
    assert!(bytes.len() <= 1000, "never an over-limit candidate");
    assert_eq!(
        bytes[0], quality,
        "the bytes are the candidate that was measured"
    );
    assert_eq!(quality, 55, "the highest fitting quality the search found");
    // a candidate that is over the limit is never returned, whatever the curve
    for fits_at in 50..=91u8 {
        let (bytes, quality) = fit_quality(Some(1000), |q| {
            Ok(vec![
                q;
                if q % 7 == fits_at % 7 || q == 50 {
                    10
                } else {
                    5000
                }
            ])
        })
        .expect("the floor fits");
        assert!(bytes.len() <= 1000);
        assert_eq!(bytes[0], quality);
    }
}

#[test]
fn fit_quality_finds_the_highest_fitting_quality_on_a_monotone_curve() {
    for threshold in 50..=91u8 {
        let (bytes, quality) = fit_quality(Some(1000), |q| {
            Ok(vec![q; if q <= threshold { 500 } else { 2000 }])
        })
        .expect("fits");
        assert_eq!(quality, threshold);
        assert_eq!(bytes[0], threshold);
    }
    // everything fits at the first quality
    let (_, quality) = fit_quality(Some(10_000), |q| Ok(vec![q; 500])).expect("fits");
    assert_eq!(quality, 92);
    // no limit: one encode at the first quality
    let mut calls = 0;
    let (_, quality) = fit_quality(None, |q| {
        calls += 1;
        Ok(vec![q; 5000])
    })
    .expect("no limit");
    assert_eq!((quality, calls), (92, 1));
    // an encoder failure is passed on
    assert_eq!(
        fit_quality(Some(10), |_| Err(ConvertError::Encode)),
        Err(ConvertError::Encode)
    );
}

#[test]
fn fit_quality_encodes_at_most_8_times() {
    for threshold in 50..=91u8 {
        let mut calls = 0;
        fit_quality(Some(1000), |q| {
            calls += 1;
            Ok(vec![q; if q <= threshold { 500 } else { 2000 }])
        })
        .expect("fits");
        assert!(calls <= 8, "{calls} encodes for a threshold of {threshold}");
    }
    let mut calls = 0;
    let refused = fit_quality(Some(10), |q| {
        calls += 1;
        Ok(vec![q; 500])
    });
    assert_eq!(
        refused,
        Err(ConvertError::TooBigAtMinQuality {
            smallest: 500,
            limit: 10
        })
    );
    assert_eq!(calls, 2, "the first and the floor, nothing else");
}

#[test]
fn q_c4_min_quality_still_too_big_is_the_stage_2_refusal() {
    let (width, height) = (120, 120);
    let pixel = pics::random_pixel(3);
    let source = pics::rgb(width, height, &pixel).bytes();
    let at_50 = encode_jpeg(&picture(width, height, &pixel), 50)
        .expect("encodes")
        .len() as u64;
    assert_eq!(
        convert(&source, None, &limited(at_50 - 1), true),
        Err(ConvertError::TooBigAtMinQuality {
            smallest: at_50,
            limit: at_50 - 1
        })
    );
    // one byte more and the floor fits
    let fitted = convert(&source, None, &limited(at_50), true).expect("fits at the floor");
    assert_eq!(fitted.quality, Some(50));
}

#[test]
fn q_c4_never_resizes() {
    let source = pics::slide_png(61, 37);
    let prepared = convert(&source, None, &TIKTOK_PHOTO_PULL, true).expect("converts");
    assert_eq!((prepared.width, prepared.height), (61, 37));
    let out = decode_jpeg(prepared.bytes.as_ref().expect("kept"));
    assert_eq!(out.dimensions(), (61, 37));

    // a platform pixel limit refuses an image, it never shrinks it
    let few = ImagePolicy {
        accepted: &["image/jpeg"],
        max_bytes: Some(20 * MIB),
        max_pixels: Some(61 * 37 - 1),
    };
    assert_eq!(
        convert(&source, None, &few, true),
        Err(ConvertError::Pixels)
    );
}

// ---------------------------------------------------------------------------------------------
// C5

fn headed_png(width: u32, height: u32) -> Vec<u8> {
    // a header that declares a size and a body that is a few bytes
    pics::Png {
        width,
        height,
        color_type: 2,
        depth: 8,
        interlaced: false,
        before_idat: Vec::new(),
        scanlines: vec![0; 16],
    }
    .bytes()
}

#[test]
fn q_c5_decompression_bombs_are_refused_before_allocation() {
    for (width, height) in [(100_000, 100_000), (16_001, 1), (1, 16_001), (4_001, 4_001)] {
        assert_eq!(
            convert(&headed_png(width, height), None, &TIKTOK_PHOTO_PULL, true),
            Err(ConvertError::Pixels),
            "{width} x {height}"
        );
    }
    // just inside the caps the header is accepted and the body is what fails
    assert_eq!(
        convert(&headed_png(4_000, 4_000), None, &TIKTOK_PHOTO_PULL, true),
        Err(ConvertError::Decode)
    );

    // a JPEG that declares 65535 x 65535
    let mut bomb = vec![0xFF, 0xD8];
    bomb.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 8, 0xFF, 0xFF, 0xFF, 0xFF, 3]);
    bomb.extend_from_slice(&[1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
    bomb.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(
        convert(&bomb, None, &PNG_ONLY, true),
        Err(ConvertError::Pixels)
    );

    // a source over 40 MiB is not even hashed
    let huge = vec![0u8; (MAX_SOURCE_BYTES + 1) as usize];
    assert_eq!(
        convert(&huge, None, &TIKTOK_PHOTO_PULL, true),
        Err(ConvertError::SourceTooBig)
    );
}

#[test]
fn q_c5_files_that_cannot_be_read_are_decode_errors() {
    let slide = pics::slide_png(64, 64);
    let mut flipped = slide.clone();
    let middle = flipped.len() / 2;
    flipped[middle] ^= 0xFF;
    let mut no_header = pics::SIGNATURE.to_vec();
    no_header.extend_from_slice(&[7; 50]);
    for (what, source) in [
        ("a cut PNG", slide[..slide.len() / 2].to_vec()),
        ("a PNG with a damaged byte", flipped),
        ("a PNG with no header", no_header),
    ] {
        assert_eq!(
            convert(&source, None, &TIKTOK_PHOTO_PULL, true),
            Err(ConvertError::Decode),
            "{what}"
        );
    }

    let jpeg = jpeg_bytes(64, 64, pics::slide_pixel(64, 64), 90);
    let corrupt = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00, 0xFF, 0xD9];
    for (what, source) in [
        ("a cut JPEG", jpeg[..jpeg.len() / 2].to_vec()),
        ("a JPEG without a frame", corrupt.to_vec()),
    ] {
        assert_eq!(
            convert(&source, None, &PNG_ONLY, true),
            Err(ConvertError::Decode),
            "{what}"
        );
    }
    // zero padding after the end marker is fine
    let mut padded = jpeg.clone();
    padded.extend_from_slice(&[0; 16]);
    assert!(convert(&padded, None, &PNG_ONLY, true).is_ok());
}

// ---------------------------------------------------------------------------------------------
// C6

/// The SHA-256 of the JPEG for the RGB fixture and for the RGBA fixture, converted for TikTok.
/// They pin the output of the whole chain (decode, flatten, encode, the pinned `image` and
/// `moxcms`): a change of a pinned version or of any constant of the module changes them, and
/// `CONVERTER_ID` must be bumped in the same commit as the new values (the next test reads
/// `PINNED_FOR_CONVERTER` and fails until it is).
const EXPECTED_JPEG_SHA256_RGB: &str =
    "cd133c757e73dfcde169cbca3816145827ba9b56c28f90709cd43157ce0f7b80";
const EXPECTED_JPEG_SHA256_RGBA: &str =
    "31bbf1c40b8fdfd5adbef307852c334cd0ed26048886e0e7ff8786e3ed3fa49a";
const PINNED_FOR_CONVERTER: &str = "social-img/1";

fn rgb_fixture() -> Vec<u8> {
    pics::slide_png(1080, 1350)
}

fn rgba_fixture() -> Vec<u8> {
    let base = pics::slide_pixel(1080, 1350);
    pics::rgba(1080, 1350, move |x, y| {
        let [r, g, b] = base(x, y);
        [r, g, b, if y < 675 { 0 } else { 255 }]
    })
    .bytes()
}

fn tiktok_jpeg(source: &[u8]) -> Vec<u8> {
    convert(source, None, &TIKTOK_PHOTO_PULL, true)
        .expect("converts")
        .bytes
        .expect("kept")
        .to_vec()
}

#[test]
fn q_c6_output_is_deterministic_and_pinned() {
    let source = rgb_fixture();
    assert_eq!(
        source,
        rgb_fixture(),
        "the fixture is the same bytes every time"
    );
    let first = tiktok_jpeg(&source);
    // the same bytes on two threads at once
    let (second, third) = std::thread::scope(|scope| {
        let a = scope.spawn(|| tiktok_jpeg(&source));
        let b = scope.spawn(|| tiktok_jpeg(&source));
        (a.join().expect("thread"), b.join().expect("thread"))
    });
    assert_eq!(first, second);
    assert_eq!(first, third);
    // measuring without keeping the bytes gives the same hash
    let measured = convert(&source, None, &TIKTOK_PHOTO_PULL, false).expect("converts");
    assert!(measured.bytes.is_none());
    assert_eq!(measured.sent_sha256, sha(&first));

    let rgba = rgba_fixture();
    let rgba_first = tiktok_jpeg(&rgba);
    assert_eq!(rgba_first, tiktok_jpeg(&rgba));

    assert_eq!(
        sha(&first),
        EXPECTED_JPEG_SHA256_RGB,
        "pin the RGB output: EXPECTED_JPEG_SHA256_RGB = {}",
        sha(&first)
    );
    assert_eq!(
        sha(&rgba_first),
        EXPECTED_JPEG_SHA256_RGBA,
        "pin the RGBA output: EXPECTED_JPEG_SHA256_RGBA = {}",
        sha(&rgba_first)
    );
}

#[test]
fn q_c6_the_pinned_hashes_belong_to_this_converter_id() {
    assert_eq!(
        CONVERTER_ID, PINNED_FOR_CONVERTER,
        "CONVERTER_ID changed: pin the new output hashes and PINNED_FOR_CONVERTER together"
    );
}

// ---------------------------------------------------------------------------------------------
// C7

#[test]
fn q_c7_source_hash_must_match_the_approved_hash() {
    let source = pics::slide_png(32, 32);
    let approved = sha(&source);
    let ok = convert(&source, Some(&approved), &TIKTOK_PHOTO_PULL, true).expect("matches");
    assert_eq!(ok.source_sha256, approved);
    // the comparison ignores the case of the hex
    assert!(
        convert(
            &source,
            Some(&approved.to_uppercase()),
            &TIKTOK_PHOTO_PULL,
            true
        )
        .is_ok()
    );

    let other = pics::slide_png(32, 33);
    for policy in [TIKTOK_PHOTO_PULL, BLUESKY_POST_IMAGE] {
        assert_eq!(
            convert(&other, Some(&approved), &policy, true),
            Err(ConvertError::SourceChanged),
            "nothing is handed on for a file that is not the approved one"
        );
    }
    // a file that passes through is held to the same rule
    let jpeg = pics::fake_jpeg(300, 1);
    assert_eq!(
        convert(&jpeg, Some(&approved), &TIKTOK_PHOTO_PULL, true),
        Err(ConvertError::SourceChanged)
    );
}

// ---- a passthrough keeps the platform's pixel limit and says whether it carries metadata ----

#[test]
fn a_file_that_passes_through_is_held_to_the_pixel_limit_of_the_platform() {
    // LinkedIn takes fewer than 36 152 320 pixels. A PNG declaring 8000 x 5000 is within the byte
    // limit and of an accepted type, so it used to pass through unchecked.
    let too_many = headed_png(8000, 5000);
    assert_eq!(
        convert(&too_many, None, &LINKEDIN_POST_IMAGE, false).unwrap_err(),
        ConvertError::Pixels
    );
    // within the limit it passes through and reports the size its header declares
    let fine = headed_png(6000, 5000);
    let prepared = convert(&fine, None, &LINKEDIN_POST_IMAGE, false).expect("passthrough");
    assert!(!prepared.converted);
    assert_eq!((prepared.width, prepared.height), (6000, 5000));
    // a platform with no pixel limit does not care
    assert!(convert(&too_many, None, &BLUESKY_POST_IMAGE, false).is_ok());
}

fn plain_jpeg() -> Vec<u8> {
    jpeg_bytes(32, 24, |x, y| [(x * 7) as u8, (y * 9) as u8, 90], 90)
}

#[test]
fn metadata_in_a_jpeg_is_found_by_its_segments() {
    let plain = plain_jpeg();
    assert!(!carries_metadata(&plain, SourceKind::Jpeg));
    let exif = with_segments(&plain, &[exif_orientation(6)]);
    assert!(carries_metadata(&exif, SourceKind::Jpeg), "EXIF");
    let xmp = with_segments(
        &plain,
        &[segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x:xmpmeta/>")],
    );
    assert!(carries_metadata(&xmp, SourceKind::Jpeg), "XMP");
    let photoshop = with_segments(&plain, &[segment(0xED, b"Photoshop 3.0\0")]);
    assert!(
        carries_metadata(&photoshop, SourceKind::Jpeg),
        "Photoshop resources"
    );
    // a colour profile is not metadata: it changes how the picture looks
    let profile = with_segments(&plain, &[icc_segment(&[0u8; 16])]);
    assert!(!carries_metadata(&profile, SourceKind::Jpeg), "ICC");
}

#[test]
fn a_jpeg_with_exif_passes_through_flagged_and_convert_clean_rewrites_it_without_metadata() {
    let exif = with_segments(&plain_jpeg(), &[exif_orientation(1)]);
    // accepted as it is: the default keeps the file and says it carries metadata
    let kept = convert(&exif, None, &BLUESKY_POST_IMAGE, true).expect("passthrough");
    assert!(!kept.converted);
    assert!(kept.carries_metadata);
    assert_eq!(kept.sent_sha256, kept.source_sha256);
    // clean: decoded and written again, with no EXIF in the bytes
    let clean = convert_clean(&exif, None, &BLUESKY_POST_IMAGE, true).expect("clean");
    assert!(clean.converted);
    assert!(!clean.carries_metadata);
    let bytes = clean.bytes.expect("kept");
    assert!(!contains(&bytes, b"Exif"), "no EXIF in the output");
    assert!(!carries_metadata(&bytes, SourceKind::Jpeg));
    assert_ne!(clean.sent_sha256, clean.source_sha256);
    // a file with nothing to strip still passes through, byte for byte
    let plain = plain_jpeg();
    let same = convert_clean(&plain, None, &BLUESKY_POST_IMAGE, false).expect("passthrough");
    assert!(!same.converted);
    assert!(!same.carries_metadata);
}

#[test]
fn a_png_with_text_chunks_is_flagged_and_cleaned() {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 16, 16);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .add_text_chunk("Comment".to_string(), "taken at 52.5N 13.4E".to_string())
            .expect("a text chunk");
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&[120u8; 16 * 16 * 3])
            .expect("pixels");
    }
    assert!(carries_metadata(&out, SourceKind::Png));
    let kept = convert(&out, None, &LINKEDIN_POST_IMAGE, false).expect("passthrough");
    assert!(kept.carries_metadata && !kept.converted);
    let clean = convert_clean(&out, None, &LINKEDIN_POST_IMAGE, true).expect("clean");
    assert!(clean.converted);
    assert!(!contains(&clean.bytes.expect("kept"), b"52.5N"));
    // a PNG with no text passes through
    let mut plain = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut plain, 16, 16);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&[120u8; 16 * 16 * 3])
            .expect("pixels");
    }
    assert!(!carries_metadata(&plain, SourceKind::Png));
}

#[test]
fn a_webp_with_metadata_is_flagged_and_cannot_be_cleaned_here() {
    let chunk = |name: &[u8; 4], data: &[u8]| {
        let mut bytes = name.to_vec();
        bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(data);
        if data.len() % 2 == 1 {
            bytes.push(0);
        }
        bytes
    };
    let riff = |chunks: &[Vec<u8>]| {
        let body: Vec<u8> = chunks.concat();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WEBP");
        bytes.extend_from_slice(&body);
        bytes
    };
    let with_exif = riff(&[chunk(b"VP8 ", &[0; 10]), chunk(b"EXIF", &[1, 2, 3])]);
    let plain = riff(&[chunk(b"VP8 ", &[0; 10])]);
    assert!(carries_metadata(&with_exif, SourceKind::Webp));
    assert!(!carries_metadata(&plain, SourceKind::Webp));
    assert!(
        convert(&with_exif, None, &BLUESKY_POST_IMAGE, false)
            .expect("passthrough")
            .carries_metadata
    );
    assert_eq!(
        convert_clean(&with_exif, None, &BLUESKY_POST_IMAGE, false).unwrap_err(),
        ConvertError::NotConvertible
    );
    assert!(convert_clean(&plain, None, &BLUESKY_POST_IMAGE, false).is_ok());
}
