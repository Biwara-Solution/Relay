//! What a WhatsApp message may hold (`messages/*` pages, read 21 Nov 2026).

/// A text message body (`text-messages`: "Maximum 4096 characters").
pub const TEXT_MAX_CHARS: usize = 4096;
/// A caption of an image, a document or a video.
pub const CAPTION_MAX_CHARS: usize = 1024;
/// The body of an interactive reply-button message.
pub const INTERACTIVE_BODY_MAX_CHARS: usize = 1024;
/// The body of an interactive list message.
pub const LIST_BODY_MAX_CHARS: usize = 4096;
/// The footer of an interactive message, and a text header.
pub const FOOTER_MAX_CHARS: usize = 60;
/// Reply buttons in one message.
pub const INTERACTIVE_BUTTONS_MAX: usize = 3;
/// The title of a reply button (titles must be unique).
pub const BUTTON_TITLE_MAX: usize = 20;
/// The id of a reply button.
pub const BUTTON_ID_MAX: usize = 256;
/// Rows across all sections of a list.
pub const LIST_ROWS_MAX: usize = 10;
/// Sections of a list.
pub const LIST_SECTIONS_MAX: usize = 10;
/// The text of the button that opens a list.
pub const LIST_BUTTON_MAX: usize = 20;
/// The title of a list section.
pub const SECTION_TITLE_MAX: usize = 24;
/// The id of a list row.
pub const ROW_ID_MAX: usize = 200;
/// The title of a list row.
pub const ROW_TITLE_MAX: usize = 24;
/// The description of a list row.
pub const ROW_DESCRIPTION_MAX: usize = 72;
