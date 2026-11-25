//! What a Telegram message may hold (`bots/api`, read 21 Nov 2026).

/// A text message, in characters after entity parsing.
pub const TEXT_MAX_CHARS: usize = 4096;
/// A media caption, in characters after entity parsing.
pub const CAPTION_MAX_CHARS: usize = 1024;
/// The items of an album.
pub const ALBUM_MIN_ITEMS: usize = 2;
pub const ALBUM_MAX_ITEMS: usize = 10;
/// The payload of a callback button, in bytes.
pub const CALLBACK_DATA_MAX_BYTES: usize = 64;
/// The text of a callback answer.
pub const CALLBACK_ANSWER_MAX_CHARS: usize = 200;
/// A photo upload (10 MB); by URL it is 5 MB.
pub const PHOTO_UPLOAD_MAX_BYTES: u64 = 10 * 1024 * 1024;
/// Any other upload (50 MB); by URL it is 20 MB.
pub const FILE_UPLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// The files a bot can download (20 MB).
pub const DOWNLOAD_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Updates in one `getUpdates` call.
pub const UPDATES_MAX_LIMIT: u32 = 100;
/// The secret token of a webhook, in characters.
pub const SECRET_TOKEN_MAX_CHARS: usize = 256;
