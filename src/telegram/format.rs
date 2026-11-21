//! Escaping text for the two formatted modes of Telegram (`bots/api`, "Formatting options").
//!
//! - **HTML**: outside tags, `<`, `>` and `&` are replaced by `&lt;`, `&gt;` and `&amp;`. (`&quot;` is
//!   also understood, but is not needed outside an attribute.)
//! - **MarkdownV2**: every one of ``_ * [ ] ( ) ~ ` > # + - = | { } . !`` must be escaped with a
//!   backslash outside an entity, and the backslash itself too.
//!
//! Escape every piece of text that comes from a user or from data before it is put into a formatted
//! message: an unescaped `.` or `-` in MarkdownV2 makes Telegram refuse the whole message
//! (`can't parse entities`).

/// Escapes `text` for `parse_mode` HTML.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            other => out.push(other),
        }
    }
    out
}

/// Escapes `text` for `parse_mode` MarkdownV2.
pub fn escape_markdown_v2(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if matches!(
            c,
            '_' | '*'
                | '['
                | ']'
                | '('
                | ')'
                | '~'
                | '`'
                | '>'
                | '#'
                | '+'
                | '-'
                | '='
                | '|'
                | '{'
                | '}'
                | '.'
                | '!'
                | '\\'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escapes_the_three_characters() {
        assert_eq!(
            escape_html("a < b && c > d"),
            "a &lt; b &amp;&amp; c &gt; d"
        );
        assert_eq!(escape_html("plain"), "plain");
    }

    #[test]
    fn markdown_v2_escapes_every_reserved_character_and_the_backslash() {
        assert_eq!(
            escape_markdown_v2("1.5 - a_b (c)! #x \\ ~|{}[]>+=`*"),
            "1\\.5 \\- a\\_b \\(c\\)\\! \\#x \\\\ \\~\\|\\{\\}\\[\\]\\>\\+\\=\\`\\*"
        );
        assert_eq!(escape_markdown_v2("héllo wörld"), "héllo wörld");
    }
}
