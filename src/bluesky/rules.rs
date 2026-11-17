//! Bluesky: the rules of the platform.
//!
//! - Text: 300 graphemes and 3000 bytes. Neither number is stated on the pages read
//!   (<https://atproto.com/blog/create-post> says only that the text has a limit it does not name);
//!   both come from the `app.bsky.feed.post` lexicon as LEGACY read it, which could not be
//!   re-read from an official page (the API reference is script-rendered).
//! - Images: at most 4 per post, each at most 1 000 000 bytes
//!   (<https://atproto.com/blog/create-post>, read 15 Nov 2026). LEGACY allowed 2 000 000; the
//!   stricter official number wins. The type and the size of a blob are checked when the record
//!   is created, not when the blob is uploaded (<https://atproto.com/specs/blob>).
//! - Video: one `video/mp4` per post, and no number is published on the pages read
//!   (<https://bsky.network/docs/about-bluesky-content/video/>). The limits here are ours,
//!   carried from LEGACY: 100 MiB and 180 seconds (a longer video is refused only when its length
//!   is known).
//! - `aspectRatio` is required in the video embed, so a video whose width and height are not
//!   known is refused (`videoDimensions`).

use crate::rules::{
    CaptionRule, CaptionUnit, ImageRule, MediaFacts, PlatformRules, RuleViolation, VideoRule,
};

pub const MAX_GRAPHEMES: usize = 300;
pub const MAX_TEXT_BYTES: usize = 3000;
pub const MAX_IMAGES: usize = 4;
pub const MAX_IMAGE_BYTES: u64 = 1_000_000;
pub const MAX_VIDEO_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_VIDEO_MS: u64 = 180_000;
/// The longest alt text of one image, in characters (LEGACY's own limit).
pub const MAX_ALT_CHARS: usize = 2000;

const IMAGE_MIMES: [&str; 3] = ["image/jpeg", "image/png", "image/webp"];
const VIDEO_MIMES: [&str; 1] = ["video/mp4"];

/// The rules as data for [`crate::rules::check`]. The video length is checked by [`check_post`]
/// because an unknown length is allowed.
pub fn rules() -> PlatformRules {
    PlatformRules {
        platform: "bluesky",
        caption: CaptionRule::new(CaptionUnit::Graphemes, MAX_GRAPHEMES)
            .and(CaptionUnit::Bytes, MAX_TEXT_BYTES),
        requires_media: false,
        requires_video: false,
        image: Some(ImageRule {
            mimes: &IMAGE_MIMES,
            max_bytes: MAX_IMAGE_BYTES,
            max_pixels: None,
            convert_from: &["image/png", "image/jpeg"],
        }),
        video: Some(VideoRule {
            mimes: &VIDEO_MIMES,
            min_bytes: None,
            max_bytes: MAX_VIDEO_BYTES,
            min_duration_ms: None,
            max_duration_ms: None,
            needs_dimensions: true,
        }),
        max_images: MAX_IMAGES,
        min_images: 0,
        max_videos: 1,
        mixed: false,
    }
}

/// Checks a post against the rules and returns the first violation (see
/// [`crate::rules::check`] for the order).
pub fn check_post(caption: &str, media: &[MediaFacts]) -> Result<(), RuleViolation> {
    crate::rules::check(&rules(), caption, media)?;
    for file in media {
        if let Some(duration) = file.duration_ms
            && file.mime.starts_with("video/")
            && duration > MAX_VIDEO_MS
        {
            return Err(RuleViolation {
                name: "videoTooLong",
                params: vec![
                    ("length_ms", duration.to_string()),
                    ("limit_ms", MAX_VIDEO_MS.to_string()),
                ],
            });
        }
    }
    Ok(())
}
