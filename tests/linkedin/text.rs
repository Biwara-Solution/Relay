//! N9: escaping for little text.

use relay::linkedin::text::escape_commentary;

#[test]
fn q_n9_escape_table() {
    // every reserved character except `#` (handled below) gets a backslash
    for c in [
        '|', '{', '}', '@', '[', ']', '(', ')', '<', '>', '\\', '*', '_', '~',
    ] {
        let plain = format!("a{c}b");
        assert_eq!(escape_commentary(&plain), format!("a\\{c}b"), "{c}");
        assert_eq!(escape_commentary(&c.to_string()), format!("\\{c}"), "{c}");
    }
}

#[test]
fn q_n9_a_hash_that_starts_a_word_stays_a_live_hashtag() {
    assert_eq!(escape_commentary("#tag"), "#tag");
    assert_eq!(escape_commentary("Hello #tag world"), "Hello #tag world");
    assert_eq!(escape_commentary("a\n#tag"), "a\n#tag");
    assert_eq!(escape_commentary("a\t#tag"), "a\t#tag");
    assert_eq!(escape_commentary("#tag1 #tag2"), "#tag1 #tag2");
    assert_eq!(escape_commentary("#çay"), "#çay");
    assert_eq!(escape_commentary("#2026"), "#2026");
}

#[test]
fn q_n9_a_hash_that_does_not_start_a_hashtag_is_escaped() {
    assert_eq!(escape_commentary("#"), "\\#");
    assert_eq!(escape_commentary("# tag"), "\\# tag");
    assert_eq!(escape_commentary("a#b"), "a\\#b");
    assert_eq!(escape_commentary("issue#12"), "issue\\#12");
    assert_eq!(escape_commentary("(#tag)"), "\\(\\#tag\\)");
    assert_eq!(escape_commentary("##tag"), "\\#\\#tag");
    assert_eq!(escape_commentary("#-"), "\\#-");
}

#[test]
fn q_n9_at_is_always_escaped() {
    assert_eq!(escape_commentary("@jane"), "\\@jane");
    assert_eq!(escape_commentary("mail me @ noon"), "mail me \\@ noon");
    assert_eq!(
        escape_commentary("@[Jane](urn:li:person:1)"),
        "\\@\\[Jane\\]\\(urn:li:person:1\\)"
    );
}

#[test]
fn q_n9_plain_text_is_unchanged() {
    for plain in [
        "",
        "Hello, world!",
        "100% sure: 2 + 2 = 4; \"quoted\" and 'single' & more?",
        "line one\nline two\n\nline four",
        "emoji 🙂 and 日本語 and Bahasa: selamat pagi",
        "path/to/file, a-b, c.d",
    ] {
        assert_eq!(escape_commentary(plain), plain);
        assert_eq!(escape_commentary(&escape_commentary(plain)), plain);
    }
}

#[test]
fn q_n9_a_mixed_caption() {
    assert_eq!(
        escape_commentary("Use *bold* and _italic_ ~strike~ in {braces} | pipes <tags> \\ #ok"),
        "Use \\*bold\\* and \\_italic\\_ \\~strike\\~ in \\{braces\\} \\| pipes \\<tags\\> \\\\ #ok"
    );
}
