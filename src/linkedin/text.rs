//! LinkedIn: text formatting.
//!
//! The `commentary` of a post is "little text"
//! (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/little-text-format>).
//! Its grammar reserves `| { } @ [ ] ( ) < > # \ * _ ~`, and the page says all reserved
//! characters must be escaped with a backslash "even if those characters are not used in one of
//! the supported elements or templates". A `#` followed by a word is a hashtag element, and the
//! Posts page shows plain `#coding` coming back as a hashtag
//! (<https://learn.microsoft.com/en-us/linkedin/marketing/community-management/shares/posts-api#mentions-and-hashtags-using-posts-commentary>).
//! A mention needs the URN of the entity, which a plain caption does not have, so `@` is always
//! escaped.

/// The characters little text reserves.
const RESERVED: [char; 15] = [
    '|', '{', '}', '@', '[', ']', '(', ')', '<', '>', '#', '\\', '*', '_', '~',
];

/// Escapes a plain caption for the `commentary` field: every reserved character gets a
/// backslash, except a `#` that starts a word (the start of the text or after whitespace) and is
/// followed by a letter or digit, which stays a live hashtag. A text without reserved characters
/// comes back unchanged.
pub fn escape_commentary(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '#' {
            let starts_word = previous.is_none_or(char::is_whitespace);
            let word_follows = chars.peek().is_some_and(|next| next.is_alphanumeric());
            if starts_word && word_follows {
                out.push('#');
                previous = Some(c);
                continue;
            }
        }
        if RESERVED.contains(&c) {
            out.push('\\');
        }
        out.push(c);
        previous = Some(c);
    }
    out
}
