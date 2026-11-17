//! TikTok: the rules of the platform.
//!
//! Pages (read 15 Nov 2026):
//! - `https://developers.tiktok.com/doc/content-posting-api-reference-direct-post`: `title` is at
//!   most 2200 UTF-16 units; `privacy_level` must be one of the creator's options; unaudited
//!   clients can only post privately ("All content posted by unaudited clients will be
//!   restricted to private viewing mode"); videos are MP4, MOV (QuickTime) or WebM, at most 4 GB.
//! - `https://developers.tiktok.com/doc/content-posting-api-media-transfer-guide`: the size and
//!   container limits.
//! - `https://developers.tiktok.com/doc/content-sharing-guidelines` (not readable on 15 Nov 2026,
//!   HTTP 403; the requirements below are the ones the previous implementation recorded from it on
//!   13 Nov 2026): the person chooses the privacy from the creator's options with no default; an
//!   interaction the creator switched off stays off; branded content cannot be private; the post
//!   is sent only after the person agreed to TikTok's terms. The page says these are UX
//!   requirements and not which side enforces them, so the server enforces them too.
//!
//! - `https://developers.tiktok.com/doc/content-sharing-guidelines`, which could not be read on
//!   the first day and was read in full on 15 Nov 2026: K12 is confirmed. The privacy has no
//!   default and is chosen from the creator's options; no interaction is checked by default, and
//!   an interaction the creator turned off is greyed out; for photos only "Allow Comment" shows
//!   (duet and stitch do not apply); commercial disclosure is off by default and, once on, at
//!   least one of "Your brand" and "Branded content" must be chosen; branded content must be
//!   public or friends-only ("Branded content visibility cannot be set to private."); the
//!   consent declaration names the Music Usage Confirmation, and the Branded Content Policy
//!   when branded content is chosen; sending starts only after the person expressly consented.
//!   The page has no AI label requirement (`is_aigc` comes from the Direct Post page).
//! - `https://developers.tiktok.com/doc/content-posting-api-reference-photo-post`: photo posts
//!   exist only for `PULL_FROM_URL` from a verified domain or URL prefix; the title is at most 90
//!   and the description at most 4000 UTF-16 runes; at most 35 pictures.
//! - Pictures (media transfer guide): WebP or JPEG, at most 20 MB each, "Maximum 1080p". The
//!   page gives no width or height for images (the 360 to 4096 pixel range is for videos), so
//!   the pixel meaning of "1080p" is UNCONFIRMED and only the type and the bytes are enforced.
//!
//! [`check_post`] is the check of a **video** post in `direct` mode. Photos and the inbox flow
//! have their own functions ([`check_photos`], [`check_inbox_video`]) because they carry other
//! limits and none of the Direct Post's video fields.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::rules::{
    CaptionRule, CaptionUnit, ImageRule, MediaFacts, PlatformRules, RuleViolation, VideoRule, check,
};

use super::creator::CreatorInfo;

/// The longest title, in UTF-16 units.
pub const CAPTION_MAX_UTF16: usize = 2200;

/// The containers TikTok takes.
pub const VIDEO_MIMES: &[&str] = &["video/mp4", "video/quicktime", "video/webm"];

/// The largest video, in bytes.
pub const MAX_VIDEO_BYTES: u64 = 4_000_000_000;

/// The largest photo TikTok takes, in bytes (K17).
pub const MAX_PHOTO_BYTES: u64 = 20 * 1024 * 1024;

/// The most photos in one post (K16).
pub const MAX_PHOTOS: usize = 35;

/// The photo types TikTok takes: JPEG and WebP, never PNG (K17).
pub const PHOTO_MIMES: &[&str] = &["image/jpeg", "image/webp"];

/// The longest title of a photo post, in UTF-16 units (K16).
pub const PHOTO_TITLE_MAX_UTF16: usize = 90;

/// The longest description of a photo post, in UTF-16 units (K16). The caption of a photo post
/// is its description.
pub const PHOTO_DESCRIPTION_MAX_UTF16: usize = 4000;

/// The rules the shared checker evaluates (caption length, one video or up to 35 photos, never
/// mixed, size). A PNG or an oversized JPEG is acceptable here because the service converts it
/// at publish time. The TikTok-specific rules are in [`check_post`].
pub fn rules() -> PlatformRules {
    PlatformRules {
        platform: "tiktok",
        caption: CaptionRule::new(CaptionUnit::Utf16Units, CAPTION_MAX_UTF16),
        requires_media: true,
        requires_video: false,
        image: Some(ImageRule {
            mimes: PHOTO_MIMES,
            max_bytes: MAX_PHOTO_BYTES,
            max_pixels: None,
            convert_from: &["image/png", "image/jpeg"],
        }),
        video: Some(VideoRule {
            mimes: VIDEO_MIMES,
            min_bytes: None,
            max_bytes: MAX_VIDEO_BYTES,
            min_duration_ms: None,
            max_duration_ms: None,
            needs_dimensions: false,
        }),
        max_images: MAX_PHOTOS,
        min_images: 0,
        max_videos: 1,
        mixed: false,
    }
}

/// The rules of a photo post: [`rules`] with the description's limit.
pub fn photo_rules() -> PlatformRules {
    PlatformRules {
        caption: CaptionRule::new(CaptionUnit::Utf16Units, PHOTO_DESCRIPTION_MAX_UTF16),
        ..rules()
    }
}

/// Checks the files and the description of a photo post: 1 to 35 pictures, never with a video,
/// each a type TikTok takes or one the service converts (a PNG), within the byte limits. A type
/// that cannot be converted (a GIF, an AVIF) is `tiktokPhotoFormat`.
pub fn check_photos(caption: &str, media: &[MediaFacts]) -> Result<(), RuleViolation> {
    let table = photo_rules();
    let convertible = table.image.map(|rule| rule.convert_from).unwrap_or(&[]);
    let videos = media.iter().any(|m| m.mime.starts_with("video/"));
    let images = media.iter().any(|m| m.mime.starts_with("image/"));
    if videos && images {
        return Err(violation("imagesOrVideo"));
    }
    if media
        .iter()
        .any(|m| !PHOTO_MIMES.contains(&m.mime.as_str()) && !convertible.contains(&m.mime.as_str()))
    {
        return Err(violation("tiktokPhotoFormat"));
    }
    check(&table, caption, media)
}

/// The one video of a post: exactly one file, a container TikTok takes, with its length known.
fn video_file(media: &[MediaFacts]) -> Result<&MediaFacts, RuleViolation> {
    let Some(file) = media.first() else {
        return Err(violation("needsVideo"));
    };
    if media.len() > 1 {
        return Err(RuleViolation {
            name: "oneVideo",
            params: vec![("limit", "1".to_string())],
        });
    }
    if !VIDEO_MIMES.contains(&file.mime.as_str()) {
        return Err(violation("tiktokFormat"));
    }
    if file.duration_ms.is_none() {
        return Err(violation("lengthUnknown"));
    }
    Ok(file)
}

/// Checks the file of a video sent to the inbox (K19): one video of a known container and
/// length within the limits. The caption is not sent, so it is not judged.
pub fn check_inbox_video(media: &[MediaFacts]) -> Result<(), RuleViolation> {
    if media.iter().any(|m| m.mime.starts_with("image/")) {
        return Err(violation("imagesOrVideo"));
    }
    video_file(media)?;
    check(&rules(), "", media)
}

/// Who may see the video. TikTok's own names, as the options and the API carry them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Privacy {
    #[serde(rename = "PUBLIC_TO_EVERYONE")]
    PublicToEveryone,
    #[serde(rename = "MUTUAL_FOLLOW_FRIENDS")]
    MutualFollowFriends,
    #[serde(rename = "FOLLOWER_OF_CREATOR")]
    FollowerOfCreator,
    #[serde(rename = "SELF_ONLY")]
    SelfOnly,
}

impl Privacy {
    pub fn as_str(self) -> &'static str {
        match self {
            Privacy::PublicToEveryone => "PUBLIC_TO_EVERYONE",
            Privacy::MutualFollowFriends => "MUTUAL_FOLLOW_FRIENDS",
            Privacy::FollowerOfCreator => "FOLLOWER_OF_CREATOR",
            Privacy::SelfOnly => "SELF_ONLY",
        }
    }
}

/// What the person chose for one TikTok post. Every field is required: there is no default
/// privacy and no pre-set answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TikTokOptions {
    pub privacy: Privacy,
    pub disable_comments: bool,
    pub disable_duet: bool,
    pub disable_stitch: bool,
    /// Paid partnership promoting a third party (`brand_content_toggle`).
    pub branded_content: bool,
    /// The creator's own business (`brand_organic_toggle`).
    pub own_brand: bool,
    /// Generated by AI (`is_aigc`).
    pub ai_generated: bool,
    /// The person previewed the post and agreed to TikTok's terms for posting.
    pub consent_given: bool,
}

fn violation(name: &'static str) -> RuleViolation {
    RuleViolation {
        name,
        params: Vec::new(),
    }
}

impl TikTokOptions {
    /// Reads and validates the options of a target. An incomplete or malformed object is
    /// `tiktokChoose`; consent not given is `tiktokConsent`; branded content set to private is
    /// `tiktokBranded` (in that order).
    pub fn parse(value: &Value) -> Result<TikTokOptions, RuleViolation> {
        let options: TikTokOptions =
            serde_json::from_value(value.clone()).map_err(|_| violation("tiktokChoose"))?;
        if !options.consent_given {
            return Err(violation("tiktokConsent"));
        }
        if options.branded_content && options.privacy == Privacy::SelfOnly {
            return Err(violation("tiktokBranded"));
        }
        Ok(options)
    }
}

/// Checks a post before anything is asked of TikTok: the shared rules plus TikTok's own. Returns
/// the validated options. `audited` is whether TikTok audited the app; until it did, only
/// `SELF_ONLY` is allowed (`tiktokUnaudited`). The violation names are the keys under
/// `today.platformRules`; the caller adds `platform` to their parameters.
pub fn check_post(
    caption: &str,
    media: &[MediaFacts],
    options: &Value,
    audited: bool,
) -> Result<TikTokOptions, RuleViolation> {
    if media.iter().any(|m| m.mime.starts_with("image/")) {
        return Err(violation("tiktokPhoto"));
    }
    let file = video_file(media)?;
    let Some(duration_ms) = file.duration_ms else {
        return Err(violation("lengthUnknown"));
    };
    check(&rules(), caption, media)?;
    if let Some(max) = options
        .get("maxVideoDurationSeconds")
        .and_then(Value::as_u64)
        && duration_ms > max.saturating_mul(1000)
    {
        return Err(RuleViolation {
            name: "tiktokTooLong",
            params: vec![("max", max.to_string())],
        });
    }
    let parsed = TikTokOptions::parse(options)?;
    if !audited && parsed.privacy != Privacy::SelfOnly {
        return Err(violation("tiktokUnaudited"));
    }
    Ok(parsed)
}

/// The code a rule violation gets when it ends a publish before anything is sent. The codes are
/// stored with the target, so they are fixed words.
pub fn refusal_code(violation_name: &str) -> &'static str {
    match violation_name {
        "tiktokConsent" => "consent_required",
        "tiktokBranded" => "branded_content_private",
        "tiktokUnaudited" => "unaudited_client",
        "tiktokPhoto" | "tiktokPhotoFormat" | "needsVideo" | "oneVideo" | "tiktokFormat"
        | "lengthUnknown" | "videoTooBig" | "videoTooSmall" | "fileType" | "imagesOrVideo"
        | "maxImages" | "needsMedia" | "imageTooBig" | "imageTooManyPixels" => "invalid_media",
        "tiktokPhotoNotReady" => "photo_not_ready",
        "tiktokInboxScope" => "scope_missing",
        "tiktokTooLong" => "video_too_long",
        "tooLong" | "captionBytes" => "caption_too_long",
        _ => "invalid_options",
    }
}

/// What the creator's fresh information forbids, checked right before the post is created: the
/// privacy must still be offered, an interaction the creator switched off stays off, and the video
/// may not be longer than the creator may post. Returns the code of the refusal.
pub fn check_against_creator(
    options: &TikTokOptions,
    creator: &CreatorInfo,
    duration_ms: u64,
    audited: bool,
) -> Result<(), &'static str> {
    if !creator.offers(options.privacy.as_str()) {
        // An unaudited app cannot post publicly, whatever the creator is offered.
        if !audited && options.privacy != Privacy::SelfOnly {
            return Err("unaudited_client");
        }
        return Err("privacy_unavailable");
    }
    if (creator.comment_disabled && !options.disable_comments)
        || (creator.duet_disabled && !options.disable_duet)
        || (creator.stitch_disabled && !options.disable_stitch)
    {
        return Err("interaction_disabled");
    }
    if let Some(max) = creator.max_video_post_duration_sec
        && max >= 0
        && duration_ms > (max as u64).saturating_mul(1000)
    {
        return Err("video_too_long");
    }
    Ok(())
}
