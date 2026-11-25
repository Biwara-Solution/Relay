//! What an X post may hold (`posts/creation-of-a-post` and `media/introduction`, read 21 Nov 2026).

/// The length of a post, in characters, unless the account has X Premium (the Premium limit is not
/// stated on the pages read).
pub const POST_MAX_CHARS: usize = 280;
/// A link counts as 23 characters in the posting rules X has long used; the pages read do not say,
/// so this is an estimate used only to avoid refusing a post that is long only because of a URL.
pub const LINK_ESTIMATED_CHARS: usize = 23;
/// Photos per post (the prose says "up to 4 photos, 1 animated GIF, or 1 video").
pub const MEDIA_PER_POST_MAX: usize = 4;
/// The options of a poll.
pub const POLL_OPTIONS_MIN: usize = 2;
pub const POLL_OPTIONS_MAX: usize = 4;
/// The length of a poll option.
pub const POLL_OPTION_MAX_CHARS: usize = 25;
/// How long a poll runs, in minutes (5 minutes to 7 days).
pub const POLL_DURATION_MIN_MINUTES: u32 = 5;
pub const POLL_DURATION_MAX_MINUTES: u32 = 10_080;
/// An image of a post (JPG, PNG, GIF, WEBP).
pub const IMAGE_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// An animated GIF of a post.
pub const GIF_MAX_BYTES: u64 = 15 * 1024 * 1024;
/// A video of a post (8 GB by default, 16 GB for Premium or verified accounts).
pub const VIDEO_MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// One chunk of a chunked upload: the server accepts up to 8 MB and the guide advises 4 MB.
pub const UPLOAD_CHUNK_BYTES: usize = 4 * 1024 * 1024;
