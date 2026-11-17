//! What a platform accepts in a post, as data, and the one function that checks a post against it.
//!
//! Each platform module builds its [`PlatformRules`]; [`check`] evaluates them in a fixed order and
//! returns the first violation as a name plus parameters. The names are the keys under
//! `today.platformRules` that the service already translates (`tooLong`, `captionBytes`,
//! `needsMedia`, `fileType`, `imageTooBig`, `videoTooBig`, `videoTooLong`, `maxImages`,
//! `imagesOrVideo`, `oneVideo`, `lengthUnknown`) plus `needsVideo` and `minImages`; a platform adds
//! its own on top where it needs one.

use unicode_segmentation::UnicodeSegmentation;

use crate::imaging::{MAX_PIXELS as CONVERT_MAX_PIXELS, MAX_SOURCE_BYTES as CONVERT_MAX_BYTES};

/// What a caption limit counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionUnit {
    /// Unicode code points (`str::chars`).
    Chars,
    /// UTF-16 code units (what JavaScript calls `length`).
    Utf16Units,
    /// UTF-8 bytes.
    Bytes,
    /// Extended grapheme clusters, what a person sees as one character.
    Graphemes,
}

impl CaptionUnit {
    /// The name used in the platform listing of the API (`captionUnit`).
    pub fn as_str(self) -> &'static str {
        match self {
            CaptionUnit::Chars => "chars",
            CaptionUnit::Utf16Units => "utf16",
            CaptionUnit::Bytes => "bytes",
            CaptionUnit::Graphemes => "graphemes",
        }
    }
}

/// How long `text` is in `unit`.
pub fn count(unit: CaptionUnit, text: &str) -> usize {
    match unit {
        CaptionUnit::Chars => text.chars().count(),
        CaptionUnit::Utf16Units => text.encode_utf16().count(),
        CaptionUnit::Bytes => text.len(),
        CaptionUnit::Graphemes => text.graphemes(true).count(),
    }
}

/// The caption limit of a platform: one counted limit, and optionally a second one in another unit
/// (Bluesky: 300 graphemes and 3000 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptionRule {
    pub unit: CaptionUnit,
    pub max: usize,
    pub also: Option<(CaptionUnit, usize)>,
}

impl CaptionRule {
    /// A single limit.
    pub fn new(unit: CaptionUnit, max: usize) -> CaptionRule {
        CaptionRule {
            unit,
            max,
            also: None,
        }
    }

    /// Adds a second limit in another unit.
    pub fn and(mut self, unit: CaptionUnit, max: usize) -> CaptionRule {
        self.also = Some((unit, max));
        self
    }
}

/// What a platform takes as an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageRule {
    pub mimes: &'static [&'static str],
    pub max_bytes: u64,
    /// Width times height, when the platform limits it.
    pub max_pixels: Option<u64>,
    /// The types the service converts to JPEG at publish time when they are not accepted as
    /// they are or are over `max_bytes` (owner decision: the PNG render stays the archive copy).
    /// Empty: never converted. A source over 40 MiB or over 16 000 000 pixels is not converted.
    pub convert_from: &'static [&'static str],
}

/// What a platform takes as a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoRule {
    pub mimes: &'static [&'static str],
    pub min_bytes: Option<u64>,
    pub max_bytes: u64,
    pub min_duration_ms: Option<u64>,
    pub max_duration_ms: Option<u64>,
    /// The platform needs the pixel size (Bluesky's aspect ratio).
    pub needs_dimensions: bool,
}

/// Everything a platform allows in a post.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlatformRules {
    pub platform: &'static str,
    pub caption: CaptionRule,
    pub requires_media: bool,
    /// The post must carry a video (YouTube).
    pub requires_video: bool,
    /// `None`: images are not accepted.
    pub image: Option<ImageRule>,
    /// `None`: videos are not accepted.
    pub video: Option<VideoRule>,
    pub max_images: usize,
    /// When images are present there must be at least this many (a LinkedIn carousel: 2).
    pub min_images: usize,
    pub max_videos: usize,
    /// Whether images and a video may be in one post.
    pub mixed: bool,
}

/// One file of a post, as far as the rules care. The pixel size and the length are known only for
/// files the service has probed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFacts {
    pub mime: String,
    pub byte_size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub duration_ms: Option<u64>,
}

/// The first rule a post breaks: a name (see the module text) and the values for its sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleViolation {
    pub name: &'static str,
    pub params: Vec<(&'static str, String)>,
}

impl RuleViolation {
    fn new(name: &'static str, params: Vec<(&'static str, String)>) -> RuleViolation {
        RuleViolation { name, params }
    }

    /// The value of a parameter.
    pub fn param(&self, key: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.as_str())
    }
}

fn caption_violation(unit: CaptionUnit, max: usize, caption: &str) -> Option<RuleViolation> {
    let length = count(unit, caption);
    if length <= max {
        return None;
    }
    let name = match unit {
        CaptionUnit::Bytes => "captionBytes",
        _ => "tooLong",
    };
    Some(RuleViolation::new(
        name,
        vec![
            ("length", length.to_string()),
            ("limit", max.to_string()),
            ("unit", unit.as_str().to_string()),
        ],
    ))
}

/// Checks a post against a platform's rules and returns the first violation.
///
/// The order is part of the contract: `empty` (no caption text and no media), the caption in the
/// main unit, the caption in the second unit, `needsMedia`, `needsVideo`, `minImages`, the counts
/// (`oneVideo`, `maxImages`, `imagesOrVideo`), then every file in the order given: `fileType`, `imageTooBig` or
/// `videoTooBig`, `videoTooSmall`, `imageTooManyPixels`, `videoDimensions`, `lengthUnknown`,
/// `videoTooLong`, `videoTooShort`.
pub fn check(
    rules: &PlatformRules,
    caption: &str,
    media: &[MediaFacts],
) -> Result<(), RuleViolation> {
    if caption.trim().is_empty() && media.is_empty() {
        return Err(RuleViolation::new("empty", Vec::new()));
    }
    if let Some(violation) = caption_violation(rules.caption.unit, rules.caption.max, caption) {
        return Err(violation);
    }
    if let Some((unit, max)) = rules.caption.also
        && let Some(violation) = caption_violation(unit, max, caption)
    {
        return Err(violation);
    }
    if rules.requires_media && media.is_empty() {
        return Err(RuleViolation::new("needsMedia", Vec::new()));
    }
    let videos = media
        .iter()
        .filter(|m| m.mime.starts_with("video/"))
        .count();
    let images = media
        .iter()
        .filter(|m| m.mime.starts_with("image/"))
        .count();
    if rules.requires_video && videos == 0 {
        return Err(RuleViolation::new("needsVideo", Vec::new()));
    }
    if images > 0 && images < rules.min_images {
        return Err(RuleViolation::new(
            "minImages",
            vec![("limit", rules.min_images.to_string())],
        ));
    }
    if videos > rules.max_videos && rules.video.is_some() {
        return Err(RuleViolation::new(
            "oneVideo",
            vec![("limit", rules.max_videos.to_string())],
        ));
    }
    if images > rules.max_images && rules.image.is_some() {
        return Err(RuleViolation::new(
            "maxImages",
            vec![("limit", rules.max_images.to_string())],
        ));
    }
    if videos > 0 && images > 0 && !rules.mixed {
        return Err(RuleViolation::new("imagesOrVideo", Vec::new()));
    }
    for file in media {
        check_file(rules, file)?;
    }
    Ok(())
}

fn file_type(file: &MediaFacts) -> RuleViolation {
    RuleViolation::new("fileType", vec![("mime", file.mime.clone())])
}

fn check_file(rules: &PlatformRules, file: &MediaFacts) -> Result<(), RuleViolation> {
    if file.mime.starts_with("video/") {
        let Some(rule) = rules.video else {
            return Err(file_type(file));
        };
        check_video(&rule, file)
    } else if file.mime.starts_with("image/") {
        let Some(rule) = rules.image else {
            return Err(file_type(file));
        };
        check_image(&rule, file)
    } else {
        Err(file_type(file))
    }
}

fn size_params(file: &MediaFacts, limit: u64) -> Vec<(&'static str, String)> {
    vec![
        ("size", file.byte_size.to_string()),
        ("limit", limit.to_string()),
    ]
}

fn check_image(rule: &ImageRule, file: &MediaFacts) -> Result<(), RuleViolation> {
    let accepted_type = rule.mimes.contains(&file.mime.as_str());
    let convertible_type = rule.convert_from.contains(&file.mime.as_str());
    if !accepted_type && !convertible_type {
        return Err(file_type(file));
    }
    // The static check cannot know whether quality 50 reaches a byte limit: an image is
    // acceptable when it is accepted as it is, or when the service can convert it (its type,
    // at most 40 MiB, and pixels, when known, within the conversion cap). The dry run at
    // approval and the real conversion at dispatch raise `imageTooBig` as the final fallback.
    let pixels = match (file.width, file.height) {
        (Some(width), Some(height)) => Some(u64::from(width) * u64::from(height)),
        _ => None,
    };
    let can_convert = convertible_type
        && file.byte_size <= CONVERT_MAX_BYTES
        && pixels.is_none_or(|count| count <= CONVERT_MAX_PIXELS);
    let fits_as_is = accepted_type && file.byte_size <= rule.max_bytes;
    if !fits_as_is && !can_convert {
        return Err(RuleViolation::new(
            "imageTooBig",
            size_params(file, rule.max_bytes),
        ));
    }
    if let (Some(max), Some(count)) = (rule.max_pixels, pixels)
        && count > max
    {
        return Err(RuleViolation::new(
            "imageTooManyPixels",
            vec![("pixels", count.to_string()), ("limit", max.to_string())],
        ));
    }
    Ok(())
}

fn check_video(rule: &VideoRule, file: &MediaFacts) -> Result<(), RuleViolation> {
    if !rule.mimes.contains(&file.mime.as_str()) {
        return Err(file_type(file));
    }
    if file.byte_size > rule.max_bytes {
        return Err(RuleViolation::new(
            "videoTooBig",
            size_params(file, rule.max_bytes),
        ));
    }
    if let Some(min) = rule.min_bytes
        && file.byte_size < min
    {
        return Err(RuleViolation::new("videoTooSmall", size_params(file, min)));
    }
    if rule.needs_dimensions && (file.width.is_none() || file.height.is_none()) {
        return Err(RuleViolation::new("videoDimensions", Vec::new()));
    }
    if rule.min_duration_ms.is_some() || rule.max_duration_ms.is_some() {
        let Some(duration) = file.duration_ms else {
            return Err(RuleViolation::new("lengthUnknown", Vec::new()));
        };
        if let Some(max) = rule.max_duration_ms
            && duration > max
        {
            return Err(RuleViolation::new(
                "videoTooLong",
                vec![
                    ("length_ms", duration.to_string()),
                    ("limit_ms", max.to_string()),
                ],
            ));
        }
        if let Some(min) = rule.min_duration_ms
            && duration < min
        {
            return Err(RuleViolation::new(
                "videoTooShort",
                vec![
                    ("length_ms", duration.to_string()),
                    ("limit_ms", min.to_string()),
                ],
            ));
        }
    }
    Ok(())
}
