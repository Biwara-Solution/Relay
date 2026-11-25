//! Bluesky: link facets.
//!
//! A facet annotates a range of the text. **The offsets are UTF-8 byte offsets, not characters**
//! (`byteStart` inclusive, `byteEnd` exclusive), so an emoji or a CJK character before a link
//! shifts them. The create-post guide documents two features, `app.bsky.richtext.facet#link`
//! (`uri`) and `app.bsky.richtext.facet#mention` (`did`)
//! (<https://atproto.com/blog/create-post>, read 15 Nov 2026), and the lexicon has a third,
//! `app.bsky.richtext.facet#tag` (`tag`, without the `#`). Links and hashtags are found in the
//! text ([`link_facets`], [`tag_facets`]). A mention needs its handle resolved to a DID with
//! `com.atproto.identity.resolveHandle`, so [`mention_candidates`] finds the `@handle` ranges and
//! [`mention_facets`] resolves them; a handle that does not resolve stays plain text, as the guide
//! says.

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;

use super::errors::{PLATFORM, error_reader};
use super::session::{validate_service, xrpc};
use crate::error::{Phase, SdkError};
use crate::http::Http;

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
#[non_exhaustive]
pub enum FacetFeature {
    #[serde(rename = "app.bsky.richtext.facet#link")]
    Link { uri: String },
    /// A hashtag; `tag` is written without the `#`.
    #[serde(rename = "app.bsky.richtext.facet#tag")]
    Tag { tag: String },
    /// A mention of an account, by its DID.
    #[serde(rename = "app.bsky.richtext.facet#mention")]
    Mention { did: String },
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

/// The characters that end a hashtag: soft hyphen, word joiner, thin and zero-width spaces,
/// the combining enclosing keycap.
fn ends_tag(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}' | '\u{2060}' | '\u{200A}'..='\u{200D}' | '\u{20E2}'
    )
}

/// An approximation of Unicode punctuation (`\p{P}`) without a table: ASCII punctuation, the general
/// punctuation block, the CJK symbols block and the full-width punctuation.
fn is_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c as u32,
            0x00A1 | 0x00A7 | 0x00AB | 0x00B6 | 0x00B7 | 0x00BB | 0x00BF
                | 0x2000..=0x206F
                | 0x3000..=0x303F
                | 0xFF01..=0xFF0F
                | 0xFF1A..=0xFF20
                | 0xFF3B..=0xFF40
                | 0xFF5B..=0xFF65
        )
}

/// The longest hashtag, in characters.
const TAG_MAX_CHARS: usize = 64;

/// Hashtag facets for the `#tags` in `text`, in order. A tag starts at the beginning of the text
/// or after white space (so the `#fragment` of a URL is not one), ends at the next white space,
/// loses the punctuation at its end, must hold something that is not a digit or punctuation (`#2026`
/// is not a tag) and is at most 64 characters. The offsets are UTF-8 byte offsets, and the facet
/// covers the `#` too.
pub fn tag_facets(text: &str) -> Vec<Facet> {
    let mut facets = Vec::new();
    let mut previous: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if (c == '#' || c == '\u{FF03}') && previous.is_none_or(char::is_whitespace) {
            let start = at + c.len_utf8();
            let token_end = text[start..]
                .find(char::is_whitespace)
                .map_or(text.len(), |n| start + n);
            let token = &text[start..token_end];
            let cut = token.find(ends_tag).unwrap_or(token.len());
            let tag = token[..cut].trim_end_matches(is_punctuation);
            let usable = !tag.is_empty()
                && !tag.starts_with('\u{FE0F}')
                && tag.chars().count() <= TAG_MAX_CHARS
                && tag
                    .chars()
                    .any(|c| !c.is_ascii_digit() && !is_punctuation(c));
            if usable {
                facets.push(Facet {
                    index: ByteSlice {
                        byte_start: at,
                        byte_end: start + tag.len(),
                    },
                    features: vec![FacetFeature::Tag {
                        tag: tag.to_string(),
                    }],
                });
            }
            while chars.peek().is_some_and(|(next, _)| *next < token_end) {
                chars.next();
            }
            previous = token.chars().last().or(Some(c));
        } else {
            previous = Some(c);
        }
    }
    facets
}

/// A `@handle` in a text, not yet resolved to a DID.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MentionCandidate {
    /// The range of the `@handle`, `@` included.
    pub index: ByteSlice,
    /// The handle without the `@`.
    pub handle: String,
}

fn is_handle_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The `@handle`s in `text`: an `@` at the start, after white space or after `(`, then a domain
/// name of two or more labels whose last label starts with a letter (`@alice.bsky.social`). The
/// punctuation at the end is not part of the handle.
pub fn mention_candidates(text: &str) -> Vec<MentionCandidate> {
    let mut found = Vec::new();
    let mut previous: Option<char> = None;
    for (at, c) in text.char_indices() {
        if c == '@' && previous.is_none_or(|p| p.is_whitespace() || p == '(') {
            let start = at + 1;
            let length = text[start..]
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'.')
                .count();
            let handle = text[start..start + length].trim_end_matches(['.', '-']);
            let labels: Vec<&str> = handle.split('.').collect();
            let valid = labels.len() >= 2
                && labels.iter().all(|label| is_handle_label(label))
                && labels
                    .last()
                    .is_some_and(|tld| tld.starts_with(|c: char| c.is_ascii_alphabetic()));
            if valid {
                found.push(MentionCandidate {
                    index: ByteSlice {
                        byte_start: at,
                        byte_end: start + handle.len(),
                    },
                    handle: handle.to_ascii_lowercase(),
                });
            }
        }
        previous = Some(c);
    }
    found
}

/// Mention facets for the `@handle`s in `text`: each handle is resolved to a DID with
/// `com.atproto.identity.resolveHandle` on `service`. A handle that does not resolve (unknown,
/// or the lookup failed) gets no facet and stays plain text; a post is never held back by a
/// mention. Only an invalid `service` is an error.
pub async fn mention_facets(
    http: &Http,
    service: &str,
    text: &str,
) -> Result<Vec<Facet>, SdkError> {
    let candidates = mention_candidates(text);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let base = validate_service(service)?;
    let url = xrpc(base.as_str(), "com.atproto.identity.resolveHandle");
    let mut facets = Vec::new();
    for candidate in candidates {
        let answer = http
            .request(PLATFORM, Phase::Read, Method::GET, &url)
            .query(&[("handle", candidate.handle.as_str())])
            .send(error_reader)
            .await;
        let did = answer
            .ok()
            .and_then(|answer| answer.json::<Value>().ok())
            .and_then(|value| value.get("did").and_then(Value::as_str).map(str::to_string))
            .filter(|did| did.starts_with("did:"));
        if let Some(did) = did {
            facets.push(Facet {
                index: candidate.index,
                features: vec![FacetFeature::Mention { did }],
            });
        }
    }
    Ok(facets)
}

/// The facets that need no request: links and hashtags, in text order. A hashtag that overlaps a
/// link is dropped.
pub fn text_facets(text: &str) -> Vec<Facet> {
    let links = link_facets(text);
    let overlaps = |tag: &Facet| {
        links.iter().any(|link| {
            tag.index.byte_start < link.index.byte_end && link.index.byte_start < tag.index.byte_end
        })
    };
    let mut facets: Vec<Facet> = links.clone();
    facets.extend(tag_facets(text).into_iter().filter(|tag| !overlaps(tag)));
    facets.sort_by_key(|facet| facet.index.byte_start);
    facets
}
