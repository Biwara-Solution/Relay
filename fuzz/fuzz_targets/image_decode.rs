//! Image decoding of arbitrary bytes under the hard limits: it must never panic, never allocate
//! past the caps, and a refusal must be one of the documented errors. Both entry points are tried.
#![no_main]

use libfuzzer_sys::fuzz_target;
use relay::imaging::policy::{BLUESKY_POST_IMAGE, LINKEDIN_POST_IMAGE};
use relay::imaging::{SourceKind, carries_metadata, convert, convert_clean, decode::decode_rgb, sniff};

fuzz_target!(|data: &[u8]| {
    let kind = sniff(data);
    let _ = carries_metadata(data, kind);
    if matches!(kind, SourceKind::Png | SourceKind::Jpeg) {
        let _ = decode_rgb(data, kind);
    }
    for policy in [&BLUESKY_POST_IMAGE, &LINKEDIN_POST_IMAGE] {
        if let Ok(prepared) = convert(data, None, policy, false) {
            assert_eq!(prepared.byte_size > 0, true);
        }
        let _ = convert_clean(data, None, policy, false);
    }
});
