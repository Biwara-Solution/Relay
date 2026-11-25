//! The error-body reader of every platform on arbitrary bytes and any status: none may panic, the
//! code is never empty, and the text that becomes an error stays within its limit and holds no
//! secret that was passed in.
#![no_main]

use libfuzzer_sys::fuzz_target;
use relay::error::{Hint, MESSAGE_LIMIT, Phase, SdkError};
use relay::http::{ApiError, generic_error};
use relay::{bluesky, linkedin, tiktok, youtube};

fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let status = 100 + u16::from_be_bytes([data[0], data[1]]) % 500;
    let body = &data[2..];
    let readers: [fn(u16, &[u8]) -> ApiError; 8] = [
        generic_error,
        bluesky::errors::error_reader,
        bluesky::errors::service_error_reader,
        linkedin::errors::api_error,
        linkedin::errors::part_error,
        tiktok::errors::read_error,
        youtube::errors::read_error,
        youtube::errors::thumbnail_error,
    ];
    let secret = "S3CRET-fuzz-value";
    for reader in readers {
        let api = reader(status, body);
        assert!(!api.code.is_empty(), "the code is never empty");
        let error = SdkError::from_answer(
            "fuzz",
            Phase::Commit,
            status,
            api.hint,
            &api.code,
            &api.message,
            &[secret],
        );
        assert!(error.message.chars().count() <= MESSAGE_LIMIT);
        assert!(!error.to_string().contains(secret));
        let _ = matches!(api.hint, Hint::None);
    }
    let _ = tiktok::errors::token_hint(status, body);
});
