//! LinkedIn: the rules of the platform.
//!
//! - caption: 3000 characters (LEGACY; the Posts page names no limit but answers
//!   `FIELD_LENGTH_TOO_LONG`), counted on the text as sent (reserved characters escaped).
//! - images: JPG and PNG, fewer than 36 152 320 pixels, one image or two to twenty
//!   (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/images-api>,
//!   <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/multiimage-post-api>).
//!   GIF is accepted by LinkedIn; the service's MIME list has none. Our own cap is 20 MiB.
//! - carousel (a PDF document of the approved images): two to twenty JPEG or PNG pages of at most
//!   20 MiB and 16 000 000 pixels, 40 MiB of files in all, no video; the title of the document is
//!   at most 100 characters. All our own limits, inside those of the Documents page (100 MB and
//!   300 pages; <https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/documents-api>,
//!   read 15 Nov 2026).
//! - video: MP4, three seconds to 30 minutes, between 75 KB and 500 MB
//!   (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/videos-api>,
//!   "Video File Size Specifications"). The same page's schema table says the largest video is
//!   5 GB; the stricter figure is taken. A video travels alone.

use super::text::escape_commentary;
use crate::rules::{
    self, CaptionRule, CaptionUnit, ImageRule, MediaFacts, PlatformRules, RuleViolation, VideoRule,
};

const MIB: u64 = 1024 * 1024;

pub const MAX_CAPTION_CHARS: usize = 3000;
pub const MAX_IMAGES: usize = 20;
pub const IMAGE_MAX_BYTES: u64 = 20 * MIB;
/// LinkedIn takes images of fewer than 36 152 320 pixels.
pub const IMAGE_MAX_PIXELS: u64 = 36_152_319;
pub const VIDEO_MIN_BYTES: u64 = 75_000;
pub const VIDEO_MAX_BYTES: u64 = 500 * MIB;
pub const VIDEO_MIN_DURATION_MS: u64 = 3_000;
pub const VIDEO_MAX_DURATION_MS: u64 = 30 * 60 * 1000;

/// The most pixels a carousel page may have (N14).
pub const CAROUSEL_MAX_PIXELS: u64 = 16_000_000;
/// The fewest and the most images of a carousel (N14).
pub const CAROUSEL_MIN_IMAGES: usize = 2;
pub const CAROUSEL_MAX_IMAGES: usize = 20;
/// The sum of the image files of a carousel (N14): 40 MiB.
pub const CAROUSEL_MAX_TOTAL_BYTES: u64 = 40 * MIB;
/// The longest document title, in characters (ours: the Documents page names no limit).
pub const DOCUMENT_TITLE_MAX_CHARS: usize = 100;

/// What a LinkedIn post allows.
pub fn rules() -> PlatformRules {
    PlatformRules {
        platform: "linkedin",
        caption: CaptionRule::new(CaptionUnit::Chars, MAX_CAPTION_CHARS),
        requires_media: false,
        requires_video: false,
        image: Some(ImageRule {
            mimes: &["image/jpeg", "image/png"],
            max_bytes: IMAGE_MAX_BYTES,
            max_pixels: Some(IMAGE_MAX_PIXELS),
            convert_from: &["image/png", "image/jpeg"],
        }),
        video: Some(VideoRule {
            mimes: &["video/mp4"],
            min_bytes: Some(VIDEO_MIN_BYTES),
            max_bytes: VIDEO_MAX_BYTES,
            min_duration_ms: Some(VIDEO_MIN_DURATION_MS),
            max_duration_ms: Some(VIDEO_MAX_DURATION_MS),
            needs_dimensions: false,
        }),
        max_images: MAX_IMAGES,
        min_images: 0,
        max_videos: 1,
        mixed: false,
    }
}

/// What a LinkedIn image carousel allows: two to twenty JPEG or PNG pages, each at most 20 MiB
/// and 16 000 000 pixels, no video. The pages go into a PDF as they are, so they are never
/// converted (N14).
pub fn carousel_rules() -> PlatformRules {
    PlatformRules {
        platform: "linkedin",
        caption: CaptionRule::new(CaptionUnit::Chars, MAX_CAPTION_CHARS),
        requires_media: true,
        requires_video: false,
        image: Some(ImageRule {
            mimes: &["image/jpeg", "image/png"],
            max_bytes: IMAGE_MAX_BYTES,
            max_pixels: Some(CAROUSEL_MAX_PIXELS),
            convert_from: &[],
        }),
        video: None,
        max_images: CAROUSEL_MAX_IMAGES,
        min_images: CAROUSEL_MIN_IMAGES,
        max_videos: 0,
        mixed: false,
    }
}

/// Checks a post against [`rules()`]. A video whose length is not known passes: the service does not
/// always probe it, and LinkedIn itself refuses a video of the wrong length when it processes it
/// (`PROCESSING_FAILED`), before anything is posted.
pub fn check_post(caption: &str, media: &[MediaFacts]) -> Result<(), RuleViolation> {
    let facts: Vec<MediaFacts> = media
        .iter()
        .map(|file| {
            let mut file = file.clone();
            if file.mime.starts_with("video/") && file.duration_ms.is_none() {
                file.duration_ms = Some(VIDEO_MIN_DURATION_MS);
            }
            file
        })
        .collect();
    // The limit counts what is sent: the commentary is the caption with its reserved characters
    // escaped, one backslash each, so a caption of 2990 characters with 20 `_` is 3010 on the wire.
    rules::check(&rules(), &escape_commentary(caption), &facts)
}

/// Checks an image carousel against [`carousel_rules`] and the 40 MiB the pages may total. The
/// names are those of the shared table (`minImages`, `maxImages`, `fileType`, `imagesOrVideo`,
/// `imageTooBig`, `imageTooManyPixels`) and `linkedinCarouselTotal` for the sum. The caption is
/// counted like a post's: as it is sent.
pub fn check_carousel(caption: &str, media: &[MediaFacts]) -> Result<(), RuleViolation> {
    rules::check(&carousel_rules(), &escape_commentary(caption), media)?;
    let total: u64 = media.iter().map(|file| file.byte_size).sum();
    if total > CAROUSEL_MAX_TOTAL_BYTES {
        return Err(RuleViolation {
            name: "linkedinCarouselTotal",
            params: vec![
                ("size", total.to_string()),
                ("limit", CAROUSEL_MAX_TOTAL_BYTES.to_string()),
            ],
        });
    }
    Ok(())
}
