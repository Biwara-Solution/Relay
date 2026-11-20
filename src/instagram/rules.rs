//! Instagram: what a post may hold.
//!
//! I5 (<https://developers.facebook.com/documentation/instagram-platform/instagram-graph-api/reference/ig-user/media>,
//! read 20 Nov 2026):
//!
//! - caption: at most 2 200 characters, 30 hashtags and 20 `@` tags;
//! - images: JPEG only, up to 8 MB, aspect ratio 4:5 to 1.91:1, width 320 to 1 440 px;
//! - reels: MOV or MP4, H264 or HEVC, 3 seconds to 15 minutes, up to 300 MB, 23 to 60 fps;
//! - story videos: 3 to 60 seconds, up to 100 MB;
//! - a carousel holds 2 to **10** items here: the error-code page says 2 to 10, and the publishing
//!   page says up to 20. The smaller number is used, so nothing is refused by the platform that this
//!   client allowed; the live test is the way to learn which is true;
//! - `alt_text` is at most 1 000 characters, on images only; up to 3 collaborators.
//!
//! The media must be on a public server when Instagram fetches it. That cannot be checked here.

use crate::rules::{CaptionRule, CaptionUnit, ImageRule, PlatformRules, VideoRule};

/// The longest caption, in characters.
pub const CAPTION_MAX_CHARS: usize = 2_200;
/// The most hashtags in a caption.
pub const HASHTAG_LIMIT: usize = 30;
/// The most `@` tags in a caption.
pub const MENTION_LIMIT: usize = 20;
/// The most items in a carousel (see the module text).
pub const CAROUSEL_MAX_ITEMS: usize = 10;

/// What Instagram accepts, in the shape every platform module uses (the feed rules: an image, a reel
/// or a carousel; stories have shorter videos).
pub fn rules() -> PlatformRules {
    PlatformRules {
        platform: super::PLATFORM,
        caption: CaptionRule::new(CaptionUnit::Chars, CAPTION_MAX_CHARS),
        requires_media: true,
        requires_video: false,
        image: Some(ImageRule {
            mimes: &["image/jpeg"],
            max_bytes: 8 * 1024 * 1024,
            max_pixels: None,
            convert_from: &["image/png"],
        }),
        video: Some(VideoRule {
            mimes: &["video/mp4", "video/quicktime"],
            min_bytes: None,
            max_bytes: 300 * 1024 * 1024,
            min_duration_ms: Some(3_000),
            max_duration_ms: Some(15 * 60 * 1000),
            needs_dimensions: false,
        }),
        max_images: CAROUSEL_MAX_ITEMS,
        min_images: 0,
        max_videos: CAROUSEL_MAX_ITEMS,
        mixed: true,
    }
}
