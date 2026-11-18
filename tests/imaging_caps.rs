//! Memory stays bounded while pictures are converted: a decompression bomb costs nothing, and a
//! 1080 x 1350 and a 4000 x 4000 PNG convert inside a fixed budget. This binary holds a single
//! test so that nothing else moves the process high-water mark.
#![cfg(target_os = "linux")]

#[path = "imaging_support/png.rs"]
mod pics;
mod support;

use relay::imaging::policy::TIKTOK_PHOTO_PULL;
use relay::imaging::{ConvertError, convert};

use support::vm_hwm_kb;

/// A PNG whose pixels are compressed, so that the file is small and building it does not hold
/// copies of the raw picture.
fn compressed_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let image = pics::rgb(width, height, pixel);
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&image.scanlines, 1);
    let mut out = pics::SIGNATURE.to_vec();
    out.extend_from_slice(&pics::chunk(b"IHDR", &image.ihdr_data()));
    out.extend_from_slice(&pics::chunk(b"IDAT", &packed));
    out.extend_from_slice(&pics::chunk(b"IEND", &[]));
    out
}

#[test]
fn bombs_cost_nothing_and_big_pictures_stay_in_budget() {
    let before = vm_hwm_kb();

    // a PNG and a JPEG that declare a hundred thousand pixels a side, and are a few bytes long
    let bomb = pics::Png {
        width: 100_000,
        height: 100_000,
        color_type: 2,
        depth: 8,
        interlaced: false,
        before_idat: Vec::new(),
        scanlines: vec![0; 16],
    }
    .bytes();
    assert_eq!(
        convert(&bomb, None, &TIKTOK_PHOTO_PULL, true),
        Err(ConvertError::Pixels)
    );
    let mut jpeg_bomb = vec![
        0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 8, 0xFF, 0xFF, 0xFF, 0xFF, 3,
    ];
    jpeg_bomb.extend_from_slice(&[1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1, 0xFF, 0xD9]);
    let png_only = relay::imaging::ImagePolicy {
        accepted: &["image/png"],
        max_bytes: None,
        max_pixels: None,
    };
    assert_eq!(
        convert(&jpeg_bomb, None, &png_only, true),
        Err(ConvertError::Pixels)
    );
    let after_bombs = vm_hwm_kb();
    let grown_kb = after_bombs.saturating_sub(before);
    assert!(
        grown_kb < 32 * 1024,
        "refusing the bombs raised the high-water mark by {grown_kb} kB"
    );

    // the two sizes that matter
    let slide = compressed_png(1080, 1350, pics::slide_pixel(1080, 1350));
    let converted = convert(&slide, None, &TIKTOK_PHOTO_PULL, true).expect("1080 x 1350");
    assert_eq!((converted.width, converted.height), (1080, 1350));
    drop(converted);

    let large = compressed_png(4000, 4000, pics::slide_pixel(4000, 4000));
    let converted = convert(&large, None, &TIKTOK_PHOTO_PULL, true).expect("4000 x 4000");
    assert_eq!((converted.width, converted.height), (4000, 4000));
    assert!(converted.converted);

    let grown_kb = vm_hwm_kb().saturating_sub(before);
    assert!(
        grown_kb < 350 * 1024,
        "converting raised the high-water mark by {grown_kb} kB"
    );
}
