//! Bluesky: link facets.
//!
//! A facet annotates a range of the text. **The offsets are UTF-8 byte offsets, not characters**
//! (`byteStart` inclusive, `byteEnd` exclusive), so an emoji or a CJK character before a link
//! shifts them. The create-post guide documents two features, `app.bsky.richtext.facet#link`
//! (`uri`) and `app.bsky.richtext.facet#mention` (`did`)
//! (<https://atproto.com/blog/create-post>, read 15 Nov 2026). Only links are created here: a
//! mention needs its handle resolved to a DID (a second request the pages read do not specify),
//! and the guide says an unresolvable mention stays plain text; the page documents no hashtag
//! feature, so hashtags stay plain text too.

use serde::Serialize;

/// The range of a facet in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ByteSlice {
    #[serde(rename = "byteStart")]
    pub byte_start: usize,
    #[serde(rename = "byteEnd")]
    pub byte_end: usize,
}

/// What a facet stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "$type")]
pub enum FacetFeature {
    #[serde(rename = "app.bsky.richtext.facet#link")]
    Link { uri: String },
}

/// One annotated range of a post's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Facet {
    pub index: ByteSlice,
    pub features: Vec<FacetFeature>,
}

fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let end = rest.find(['/', '?', '#', ':']).unwrap_or(rest.len());
    &rest[..end]
}

fn host_is_plausible(host: &str) -> bool {
    host.contains('.') && !host.starts_with('.') && !host.ends_with('.') && !host.contains("..")
}

/// Where the link that starts at `start` ends: a host, an optional port, and, when a `/`, `?` or
/// `#` follows, everything up to the next white space or the first character that is not ASCII.
/// A URI is ASCII (RFC 3986) and the lexicon's `uri` format refuses anything else, so an emoji or a
/// CJK character glued to the end of a link is text, not part of it.
fn scan_end(text: &str, start: usize, scheme_len: usize) -> usize {
    let host_start = start + scheme_len;
    let host_len = text[host_start..]
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'.')
        .count();
    let mut end = host_start + host_len;
    if text[end..].starts_with(':') {
        let digits = text[end + 1..]
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits > 0 {
            end += 1 + digits;
        }
    }
    if text[end..].starts_with(['/', '?', '#']) {
        end += text[end..]
            .find(|c: char| c.is_whitespace() || !c.is_ascii())
            .unwrap_or(text.len() - end);
    }
    end
}

/// Cuts punctuation that belongs to the sentence, not to the link.
fn trim_end(text: &str, start: usize, mut end: usize) -> usize {
    loop {
        let url = &text[start..end];
        let Some(last) = url.chars().next_back() else {
            return end;
        };
        let cut = match last {
            '.' | ',' | ';' | '!' | '?' | ':' | '\'' | '"' | '*' => true,
            ')' => !url.contains('('),
            ']' => !url.contains('['),
            '}' => !url.contains('{'),
            _ => false,
        };
        if !cut {
            return end;
        }
        end -= last.len_utf8();
    }
}

/// Link facets for the `http://` and `https://` addresses in `text`, in order. An address must
/// not directly follow an ASCII letter, digit or underscore.
pub fn link_facets(text: &str) -> Vec<Facet> {
    let mut facets = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if !text.is_char_boundary(at) {
            at += 1;
            continue;
        }
        let rest = &text[at..];
        let scheme_len = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            at += 1;
            continue;
        };
        let after_word = text[..at].chars().next_back().is_some_and(is_ascii_word);
        if after_word {
            at += scheme_len;
            continue;
        }
        let end = trim_end(text, at, scan_end(text, at, scheme_len));
        let url = &text[at..end];
        if end > at + scheme_len && host_is_plausible(host_of(url)) {
            facets.push(Facet {
                index: ByteSlice {
                    byte_start: at,
                    byte_end: end,
                },
                features: vec![FacetFeature::Link {
                    uri: url.to_string(),
                }],
            });
            at = end;
        } else {
            at += scheme_len;
        }
    }
    facets
}
