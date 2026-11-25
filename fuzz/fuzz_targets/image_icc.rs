//! Malformed ICC profiles: the fuzzer's bytes become the ICC profile of a small valid JPEG, so the
//! colour-profile path of the decoder gets input it would otherwise rarely reach. It must never
//! panic; a profile it cannot use is an error or is ignored, never a crash.
#![no_main]

use libfuzzer_sys::fuzz_target;
use relay::imaging::decode::decode_rgb;
use relay::imaging::encode::encode_jpeg;
use relay::imaging::SourceKind;

/// A JPEG segment with an ICC profile (`APP2`, `ICC_PROFILE\0`, sequence 1 of 1).
fn icc_segment(profile: &[u8]) -> Vec<u8> {
    let mut body = b"ICC_PROFILE\0\x01\x01".to_vec();
    body.extend_from_slice(profile);
    let length = (body.len() + 2).min(usize::from(u16::MAX));
    body.truncate(length - 2);
    let mut segment = vec![0xFF, 0xE2];
    segment.extend_from_slice(&(length as u16).to_be_bytes());
    segment.extend_from_slice(&body);
    segment
}

fuzz_target!(|data: &[u8]| {
    let picture = image::RgbImage::from_fn(8, 8, |x, y| image::Rgb([(x * 30) as u8, (y * 30) as u8, 128]));
    let Ok(jpeg) = encode_jpeg(&picture, 90) else {
        return;
    };
    // after SOI (2 bytes): the profile segment, then the rest of the file
    let mut file = jpeg[..2].to_vec();
    file.extend_from_slice(&icc_segment(data));
    file.extend_from_slice(&jpeg[2..]);
    let _ = decode_rgb(&file, SourceKind::Jpeg);
});
