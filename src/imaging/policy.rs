//! The accepted types and limits of every platform and use of an image, as data.
//!
//! One source with the rules tables (`rules.rs` and each platform's `rules()`): a test pins that
//! the two agree. `None` means the image is never converted (the Zernio platforms, carousel
//! pages).

use crate::bluesky::rules::MAX_IMAGE_BYTES as BLUESKY_MAX_BYTES;
use crate::linkedin::rules::{IMAGE_MAX_BYTES as LINKEDIN_MAX_BYTES, IMAGE_MAX_PIXELS};

/// What an image is sent for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageUse {
    /// An image of a post (Bluesky, LinkedIn).
    PostImage,
    /// A YouTube custom thumbnail.
    Thumbnail,
    /// A TikTok photo that the platform pulls from the service.
    PhotoPull,
}

/// The types a platform takes for a use, and its limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImagePolicy {
    pub accepted: &'static [&'static str],
    pub max_bytes: Option<u64>,
    pub max_pixels: Option<u64>,
}

const MIB: u64 = 1024 * 1024;

/// TikTok photo posts take JPEG or WebP, at most 20 MB each (K17).
pub const TIKTOK_PHOTO_PULL: ImagePolicy = ImagePolicy {
    accepted: &["image/jpeg", "image/webp"],
    max_bytes: Some(20 * MIB),
    max_pixels: None,
};

/// Bluesky takes 1 000 000 bytes per image (S13).
pub const BLUESKY_POST_IMAGE: ImagePolicy = ImagePolicy {
    accepted: &["image/jpeg", "image/png", "image/webp"],
    max_bytes: Some(BLUESKY_MAX_BYTES),
    max_pixels: None,
};

/// A YouTube thumbnail is JPEG or PNG of at most 10 MiB (Y15, our own cap).
pub const YOUTUBE_THUMBNAIL: ImagePolicy = ImagePolicy {
    accepted: &["image/jpeg", "image/png"],
    max_bytes: Some(10 * MIB),
    max_pixels: None,
};

/// LinkedIn takes JPEG or PNG of at most 20 MiB and fewer than 36 152 320 pixels (N6).
pub const LINKEDIN_POST_IMAGE: ImagePolicy = ImagePolicy {
    accepted: &["image/jpeg", "image/png"],
    max_bytes: Some(LINKEDIN_MAX_BYTES),
    max_pixels: Some(IMAGE_MAX_PIXELS),
};

/// The policy of a platform and use, or `None` when such an image is never converted.
pub fn policy_for(platform: &str, usage: ImageUse) -> Option<ImagePolicy> {
    match (platform, usage) {
        ("tiktok", ImageUse::PhotoPull) => Some(TIKTOK_PHOTO_PULL),
        ("bluesky", ImageUse::PostImage) => Some(BLUESKY_POST_IMAGE),
        ("youtube", ImageUse::Thumbnail) => Some(YOUTUBE_THUMBNAIL),
        ("linkedin", ImageUse::PostImage) => Some(LINKEDIN_POST_IMAGE),
        _ => None,
    }
}
