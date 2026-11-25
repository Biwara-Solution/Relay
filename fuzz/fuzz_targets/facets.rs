//! Bluesky facets on arbitrary UTF-8: every range must lie on character boundaries inside the text,
//! the facets must be in order and must not overlap, and the record must always serialise.
#![no_main]

use libfuzzer_sys::fuzz_target;
use relay::bluesky::facets::{FacetFeature, mention_candidates, tag_facets, text_facets};
use relay::bluesky::publish::PostRecord;
use relay::{Clock, SystemClock};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let facets = text_facets(text);
    let mut end_of_previous = 0usize;
    for facet in &facets {
        let (start, end) = (facet.index.byte_start, facet.index.byte_end);
        assert!(start < end && end <= text.len(), "range {start}..{end} of {} bytes", text.len());
        assert!(text.is_char_boundary(start) && text.is_char_boundary(end), "not on a boundary");
        assert!(start >= end_of_previous, "facets overlap or are out of order");
        end_of_previous = end;
        match &facet.features[0] {
            FacetFeature::Link { uri } => {
                assert!(uri.is_ascii(), "a link URI is ASCII");
                assert_eq!(&text[start..end], uri.as_str());
            }
            FacetFeature::Tag { tag } => {
                assert!(!tag.is_empty() && tag.chars().count() <= 64, "tag length");
                assert!(text[start..end].ends_with(tag.as_str()));
            }
            _ => {}
        }
    }
    for tag in tag_facets(text) {
        assert!(text.is_char_boundary(tag.index.byte_start) && text.is_char_boundary(tag.index.byte_end));
    }
    for mention in mention_candidates(text) {
        let shown = &text[mention.index.byte_start..mention.index.byte_end];
        assert!(shown.starts_with('@'));
        assert!(shown[1..].eq_ignore_ascii_case(&mention.handle));
    }
    let json = PostRecord::new(text).to_json(SystemClock.now());
    assert!(json.get("text").is_some());
});
