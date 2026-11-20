//! Threads: what a post may hold.
//!
//! T5 (<https://developers.facebook.com/documentation/threads/posts>, read 20 Nov 2026):
//!
//! - text: at most 500 characters ("emojis count as UTF-8 bytes" is how the page puts it; it does
//!   not say whether the 500 counts them that way too, so the rule here counts characters, the
//!   lenient reading, and the platform's answer is the authority when a post is refused);
//! - images: JPEG or PNG, up to 8 MB, at least 320 px wide, aspect ratio up to 10:1;
//! - videos: MOV or MP4, up to 1 GB and 300 seconds, H264 or HEVC, 23 to 60 fps;
//! - a carousel holds 2 to 20 images and videos, in any mix;
//! - a post holds at most 5 links; since 22 Dec 2025 a post with more fails at the container step
//!   with `THREADS_API__LINK_LIMIT_EXCEEDED`;
//! - `topic_tag`: 1 to 50 characters, no period and no ampersand.
//!
//! The media must be on a public server when Threads fetches it. That cannot be checked here.

use crate::rules::{CaptionRule, CaptionUnit, ImageRule, PlatformRules, VideoRule};

/// The longest post text, in characters.
pub const TEXT_MAX_CHARS: usize = 500;
/// The most items in a carousel.
pub const MAX_CAROUSEL_ITEMS: usize = 20;
/// The most links in a post.
pub const LINK_LIMIT: usize = 5;
/// The longest topic tag, in characters.
pub const TOPIC_TAG_MAX_CHARS: usize = 50;

/// What Threads accepts, in the shape every platform module uses.
pub fn rules() -> PlatformRules {
    PlatformRules {
        platform: super::PLATFORM,
        caption: CaptionRule::new(CaptionUnit::Chars, TEXT_MAX_CHARS),
        requires_media: false,
        requires_video: false,
        image: Some(ImageRule {
            mimes: &["image/jpeg", "image/png"],
            max_bytes: 8 * 1024 * 1024,
            max_pixels: None,
            convert_from: &[],
        }),
        video: Some(VideoRule {
            mimes: &["video/mp4", "video/quicktime"],
            min_bytes: None,
            max_bytes: 1024 * 1024 * 1024,
            min_duration_ms: None,
            max_duration_ms: Some(300_000),
            needs_dimensions: false,
        }),
        max_images: MAX_CAROUSEL_ITEMS,
        min_images: 0,
        max_videos: MAX_CAROUSEL_ITEMS,
        mixed: true,
    }
}

/// Why `tag` cannot be a topic tag: `None` when it can.
pub fn topic_tag_problem(tag: &str) -> Option<&'static str> {
    let length = tag.chars().count();
    if length == 0 {
        Some("the topic tag is empty")
    } else if length > TOPIC_TAG_MAX_CHARS {
        Some("the topic tag is longer than 50 characters")
    } else if tag.contains('.') || tag.contains('&') {
        Some("a topic tag cannot hold a period or an ampersand")
    } else {
        None
    }
}
