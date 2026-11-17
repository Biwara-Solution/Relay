//! YouTube: the rules of the platform and the per-post options.
//!
//! Y12: the title is at most 100 characters without `<` or `>`, the description at most 5000
//! UTF-8 bytes. `videos.insert` names only the errors `invalidTitle` and `invalidDescription`
//! (<https://developers.google.com/youtube/v3/docs/videos/insert>); the numbers are carried
//! from the previous implementation and are checked here so that nothing is sent that the
//! platform would refuse. An omitted `privacyStatus` makes the video public on the same page,
//! so the options always carry one and it is always sent. There is no API option for Shorts;
//! YouTube classifies a video itself.
//!
//! Y13 (<https://developers.google.com/youtube/v3/docs/videos>, read 15 Nov 2026): neither the
//! title nor the description may contain `<` or `>`. The tags together are at most 500
//! characters; commas between items count, and a tag is handled as if wrapped in quotation
//! marks, which count too, so `Foo-Baz` counts 7 and `Foo Baz` counts 9 (the quotes are added
//! only for a tag with a space, as the page's two examples show). No per-tag or tag-count
//! limit is documented, so none is invented. Y14 (videos.insert): `selfDeclaredMadeForKids` has
//! no documented default, so it is always sent and never defaulted.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::PLATFORM;
use super::upload::UploadRequest;
use crate::rules::{CaptionRule, CaptionUnit, MediaFacts, PlatformRules, RuleViolation, VideoRule};

/// The longest title, in characters.
pub const TITLE_MAX_CHARS: usize = 100;
/// The longest description, in UTF-8 bytes.
pub const DESCRIPTION_MAX_BYTES: usize = 5000;
/// The longest tag list, by [`tags_length`] (Y13).
pub const TAGS_MAX_LENGTH: usize = 500;
/// The largest video, in bytes.
pub const MAX_VIDEO_BYTES: u64 = 256_000_000_000;

/// The video types the table accepts (`check` accepts any `video/*`, as the platform sniffs the
/// container itself).
const VIDEO_MIMES: &[&str] = &[
    "video/mp4",
    "video/quicktime",
    "video/webm",
    "video/x-msvideo",
    "video/mpeg",
    "video/x-matroska",
    "video/x-flv",
    "video/3gpp",
    "video/ogg",
    "video/x-ms-wmv",
];

/// Who can watch the video (`status.privacyStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Privacy {
    Public,
    Unlisted,
    Private,
}

impl Privacy {
    /// The value YouTube uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Privacy::Public => "public",
            Privacy::Unlisted => "unlisted",
            Privacy::Private => "private",
        }
    }

    /// Reads YouTube's spelling.
    pub fn parse(value: &str) -> Option<Privacy> {
        match value {
            "public" => Some(Privacy::Public),
            "unlisted" => Some(Privacy::Unlisted),
            "private" => Some(Privacy::Private),
            _ => None,
        }
    }

    /// How restricted the setting is: public 0, unlisted 1, private 2.
    pub fn rank(self) -> u8 {
        match self {
            Privacy::Public => 0,
            Privacy::Unlisted => 1,
            Privacy::Private => 2,
        }
    }
}

/// The platform's rules as data, for the platform listing.
pub fn rules() -> PlatformRules {
    PlatformRules {
        platform: PLATFORM,
        caption: CaptionRule::new(CaptionUnit::Bytes, DESCRIPTION_MAX_BYTES),
        requires_media: true,
        requires_video: true,
        image: None,
        video: Some(VideoRule {
            mimes: VIDEO_MIMES,
            min_bytes: None,
            max_bytes: MAX_VIDEO_BYTES,
            min_duration_ms: None,
            max_duration_ms: None,
            needs_dimensions: false,
        }),
        max_images: 0,
        min_images: 0,
        max_videos: 1,
        mixed: false,
    }
}

/// What a person chooses for a YouTube post (the `options` of a target).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeOptions {
    pub title: String,
    /// Empty means "use the caption".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub privacy: Privacy,
    /// An explicit answer is required: YouTube makes the uploader declare it.
    pub made_for_kids: bool,
    /// Sent in this order. Not blank, no duplicates (case-insensitive), at most
    /// [`TAGS_MAX_LENGTH`] by [`tags_length`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// The length YouTube counts for a tag list (Y13): each tag's characters, two more for a tag
/// that contains a space (the quotation marks), and a comma between tags.
pub fn tags_length(tags: &[String]) -> usize {
    let sum: usize = tags
        .iter()
        .map(|tag| tag.chars().count() + if tag.contains(' ') { 2 } else { 0 })
        .sum();
    sum + tags.len().saturating_sub(1)
}

/// `youtubeTagsInvalid` for a blank or repeated tag, `youtubeTagsTooLong` for a list over the
/// limit.
fn check_tags(tags: &[String]) -> Result<(), RuleViolation> {
    let mut seen: Vec<String> = Vec::with_capacity(tags.len());
    for tag in tags {
        if tag.trim().is_empty() {
            return Err(violation("youtubeTagsInvalid", Vec::new()));
        }
        let key = tag.to_lowercase();
        if seen.contains(&key) {
            return Err(violation("youtubeTagsInvalid", Vec::new()));
        }
        seen.push(key);
    }
    let length = tags_length(tags);
    if length > TAGS_MAX_LENGTH {
        return Err(violation(
            "youtubeTagsTooLong",
            vec![
                ("length", length.to_string()),
                ("limit", TAGS_MAX_LENGTH.to_string()),
            ],
        ));
    }
    Ok(())
}

fn description_invalid() -> RuleViolation {
    violation("youtubeDescriptionInvalid", Vec::new())
}

fn violation(name: &'static str, params: Vec<(&'static str, String)>) -> RuleViolation {
    RuleViolation { name, params }
}

fn description_too_long() -> RuleViolation {
    violation(
        "descriptionOverBytes",
        vec![("limit", DESCRIPTION_MAX_BYTES.to_string())],
    )
}

impl YouTubeOptions {
    /// Reads and checks the options of a target. The first problem found is the violation:
    /// `youtubeTitleMissing`, `youtubeTitleTooLong`, `youtubeTitleInvalid`, `youtubeChoose`
    /// (privacy or the kids declaration missing or not understood), `descriptionOverBytes`,
    /// `youtubeDescriptionInvalid` (`<` or `>`), `youtubeTagsInvalid` or `youtubeTagsTooLong`.
    pub fn parse(options: &Value) -> Result<YouTubeOptions, RuleViolation> {
        let title = options.get("title").and_then(Value::as_str).unwrap_or("");
        if title.trim().is_empty() {
            return Err(violation("youtubeTitleMissing", Vec::new()));
        }
        if title.chars().count() > TITLE_MAX_CHARS {
            return Err(violation(
                "youtubeTitleTooLong",
                vec![("limit", TITLE_MAX_CHARS.to_string())],
            ));
        }
        if title.contains(['<', '>']) {
            return Err(violation("youtubeTitleInvalid", Vec::new()));
        }
        let choose = || violation("youtubeChoose", Vec::new());
        let privacy = options
            .get("privacy")
            .and_then(Value::as_str)
            .and_then(Privacy::parse)
            .ok_or_else(choose)?;
        let made_for_kids = options
            .get("madeForKids")
            .and_then(Value::as_bool)
            .ok_or_else(choose)?;
        let description = match options.get("description") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(_) => return Err(choose()),
        };
        if description
            .as_ref()
            .is_some_and(|text| text.len() > DESCRIPTION_MAX_BYTES)
        {
            return Err(description_too_long());
        }
        if description
            .as_ref()
            .is_some_and(|text| text.contains(['<', '>']))
        {
            return Err(description_invalid());
        }
        let tags = match options.get("tags") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(str::to_string))
                .collect::<Option<Vec<String>>>()
                .ok_or_else(choose)?,
            Some(_) => return Err(choose()),
        };
        check_tags(&tags)?;
        Ok(YouTubeOptions {
            title: title.to_string(),
            description,
            privacy,
            made_for_kids,
            tags,
        })
    }
}

/// The platform's checks of a post, in the order of the previous implementation: exactly one
/// file and it is a video (`needsVideo`, `oneVideo`, `videoFile`), the text that is sent as the
/// description (the description option, else the caption) within 5000 bytes
/// (`descriptionOverBytes`) and without `<` or `>` (`youtubeDescriptionInvalid`), then the
/// options. The caller adds the `platform` parameter.
pub fn check(caption: &str, media: &[MediaFacts], options: &Value) -> Result<(), RuleViolation> {
    match media {
        [] => return Err(violation("needsVideo", Vec::new())),
        [file] => {
            if !file.mime.starts_with("video/") {
                return Err(violation("videoFile", Vec::new()));
            }
        }
        _ => {
            return Err(violation("oneVideo", vec![("limit", "1".to_string())]));
        }
    }
    // The limit applies to the text that is sent: a description option replaces the caption (an
    // empty one does not, as in `upload_request`), and `parse` checks the option itself.
    let description_option = options
        .get("description")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty());
    if !description_option && caption.len() > DESCRIPTION_MAX_BYTES {
        return Err(description_too_long());
    }
    YouTubeOptions::parse(options)?;
    if !description_option && caption.contains(['<', '>']) {
        return Err(description_invalid());
    }
    Ok(())
}

/// The upload request for a post: the options win over the caption for the description (an empty
/// description option uses the caption).
pub fn upload_request(
    options: &Value,
    caption: &str,
    mime: &str,
) -> Result<UploadRequest, RuleViolation> {
    let options = YouTubeOptions::parse(options)?;
    let description = match options.description {
        Some(text) if !text.is_empty() => text,
        _ => caption.to_string(),
    };
    if description.len() > DESCRIPTION_MAX_BYTES {
        return Err(description_too_long());
    }
    if description.contains(['<', '>']) {
        return Err(description_invalid());
    }
    Ok(UploadRequest {
        title: options.title,
        description,
        privacy: options.privacy,
        made_for_kids: options.made_for_kids,
        tags: options.tags,
        mime: mime.to_string(),
    })
}
