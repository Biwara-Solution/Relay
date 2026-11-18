//! S4: link facets by UTF-8 byte offsets, the record, `createdAt`, and the text rules.

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use relay::bluesky::facets::{Facet, FacetFeature, link_facets};
use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::rules::check_post;
use relay::http::{Http, HttpConfig};
use serde_json::json;
use wiremock::MockServer;

use crate::common::{DID, answer, body_json, credential, header, mount, requests_to};
use crate::support::store::ManualClock;

fn uris(facets: &[Facet]) -> Vec<(usize, usize, String)> {
    facets
        .iter()
        .map(|facet| {
            let FacetFeature::Link { uri } = &facet.features[0];
            (facet.index.byte_start, facet.index.byte_end, uri.clone())
        })
        .collect()
}

/// The facet's range, read back out of the text as bytes.
fn slice(text: &str, start: usize, end: usize) -> &str {
    &text[start..end]
}

#[test]
fn q_s4_facets_use_byte_offsets() {
    // an emoji is 4 bytes but one character
    let text = "😀 see https://example.com/x now";
    let found = uris(&link_facets(text));
    assert_eq!(found.len(), 1);
    let (start, end, uri) = &found[0];
    assert_eq!(*start, 4 + 1 + 4);
    assert_ne!(*start, text.chars().take_while(|c| *c != 'h').count());
    assert_eq!(slice(text, *start, *end), "https://example.com/x");
    assert_eq!(uri, "https://example.com/x");

    // CJK characters are 3 bytes each, with and without a space before the link
    let spaced = "日本語 https://example.com/a";
    let found = uris(&link_facets(spaced));
    assert_eq!(found[0].0, 9 + 1);
    assert_eq!(
        slice(spaced, found[0].0, found[0].1),
        "https://example.com/a"
    );
    let glued = "日本語https://example.com/a";
    let found = uris(&link_facets(glued));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, 9);

    // combining marks: e + two accents is 5 bytes and one grapheme
    let marks = "e\u{301}\u{301} https://x.co/a";
    let found = uris(&link_facets(marks));
    assert_eq!(found[0].0, 5 + 1);
    assert_eq!(slice(marks, found[0].0, found[0].1), "https://x.co/a");

    // several links, in order, after multi-byte text
    let many = "ü https://a.example/1 ö http://b.example/2?x=1&y=2#top";
    let found = uris(&link_facets(many));
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].2, "https://a.example/1");
    assert_eq!(found[1].2, "http://b.example/2?x=1&y=2#top");
    for (start, end, uri) in &found {
        assert_eq!(slice(many, *start, *end), uri);
    }
}

#[test]
fn q_s4_punctuation_around_a_link_is_not_part_of_it() {
    let cases = [
        ("read https://example.com.", "https://example.com"),
        ("read https://example.com, then", "https://example.com"),
        ("is it https://example.com/a?", "https://example.com/a"),
        ("(see https://example.com/a)", "https://example.com/a"),
        ("[https://example.com/a]", "https://example.com/a"),
        ("\"https://example.com/a\"", "https://example.com/a"),
        (
            "https://en.wikipedia.org/wiki/Foo_(bar)",
            "https://en.wikipedia.org/wiki/Foo_(bar)",
        ),
        ("https://example.com:8080/x", "https://example.com:8080/x"),
        ("https://example.com/path/", "https://example.com/path/"),
    ];
    for (text, expected) in cases {
        let found = uris(&link_facets(text));
        assert_eq!(found.len(), 1, "{text}");
        assert_eq!(found[0].2, expected, "{text}");
    }
}

#[test]
fn q_s4_what_is_not_a_link_gets_no_facet() {
    for text in [
        "",
        "plain text",
        "ahttps://example.com",
        "http://",
        "https://",
        "https://localhost/x",
        "www.example.com",
        "ftp://example.com/x",
        "mailto:a@example.com",
        "https://.example.com",
        "https://example..com",
        "#hashtag and @alice.bsky.social stay plain",
    ] {
        assert!(link_facets(text).is_empty(), "{text}");
    }
}

#[test]
fn q_s4_a_facet_is_written_as_the_lexicon_has_it() {
    let facets = link_facets("hi https://example.com/a");
    assert_eq!(
        serde_json::to_value(&facets).expect("json"),
        json!([{
            "index": { "byteStart": 3, "byteEnd": 24 },
            "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": "https://example.com/a" }]
        }])
    );
}

fn clock_http() -> Http {
    let at = Utc
        .with_ymd_and_hms(2026, 11, 15, 10, 30, 15)
        .single()
        .expect("a date");
    Http::new(HttpConfig::default(), Arc::new(ManualClock::new(at))).expect("client")
}

#[tokio::test]
async fn q_s4_the_record_has_created_at_with_z_and_the_facets() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "com.atproto.repo.createRecord",
        answer(200, fixture!("s5_create_record.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    let text = "😀 https://example.com/a";
    let created = create_post(&clock_http(), &session, &PostRecord::new(text))
        .await
        .expect("created");
    assert_eq!(
        created.uri,
        "at://did:plc:alice123/app.bsky.feed.post/3kpost1"
    );
    assert_eq!(created.cid, "bafyreicidcidcidcid");

    let seen = requests_to(&server, "com.atproto.repo.createRecord").await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        Some(format!("Bearer {}", session.access_jwt.expose()))
    );
    assert_eq!(
        body_json(&seen[0]),
        json!({
            "repo": DID,
            "collection": "app.bsky.feed.post",
            "record": {
                "$type": "app.bsky.feed.post",
                "text": text,
                "createdAt": "2026-11-15T10:30:15.000Z",
                "facets": [{
                    "index": { "byteStart": 5, "byteEnd": 26 },
                    "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": "https://example.com/a" }]
                }]
            }
        })
    );
}

#[tokio::test]
async fn q_s4_a_post_without_links_has_no_facets_field() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "com.atproto.repo.createRecord",
        answer(200, fixture!("s5_create_record.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    create_post(&clock_http(), &session, &PostRecord::new("just words #tag"))
        .await
        .expect("created");
    let seen = requests_to(&server, "com.atproto.repo.createRecord").await;
    let record = &body_json(&seen[0])["record"];
    assert!(record.get("facets").is_none());
    assert!(record.get("embed").is_none());
    assert!(record.get("langs").is_none());
}

#[test]
fn q_s4_graphemes_and_bytes() {
    // 300 letters with a combining mark are 300 graphemes (600 bytes)
    let letter = "e\u{301}";
    assert!(check_post(&letter.repeat(300), &[]).is_ok());
    let violation = check_post(&letter.repeat(301), &[]).expect_err("301");
    assert_eq!(violation.name, "tooLong");
    assert_eq!(violation.param("length"), Some("301"));
    assert_eq!(violation.param("limit"), Some("300"));
    assert_eq!(violation.param("unit"), Some("graphemes"));

    // 300 emoji pass, 301 do not
    assert!(check_post(&"😀".repeat(300), &[]).is_ok());
    assert_eq!(
        check_post(&"😀".repeat(301), &[]).expect_err("301").name,
        "tooLong"
    );

    // a joined family emoji is one grapheme, but its 25 bytes count: 120 fit in 3000 bytes
    let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}";
    assert_eq!(family.len(), 25);
    assert!(check_post(family, &[]).is_ok());
    assert!(check_post(&family.repeat(120), &[]).is_ok());
    let violation = check_post(&family.repeat(121), &[]).expect_err("3025 bytes");
    assert_eq!(violation.name, "captionBytes");
    assert_eq!(violation.param("length"), Some("3025"));
    assert_eq!(violation.param("limit"), Some("3000"));

    // an empty post is refused
    assert_eq!(check_post("  ", &[]).expect_err("empty").name, "empty");
}

#[test]
fn q_s4_an_emoji_or_cjk_glued_to_a_link_is_not_part_of_it() {
    // A URI is ASCII (RFC 3986) and the lexicon's `uri` format refuses anything else, so a link
    // ends at the first character that is not ASCII. The offsets stay in bytes.
    let cases = [
        (
            "see https://example.com/x\u{1F389} done",
            "https://example.com/x",
        ),
        (
            "\u{6587}\u{7AE0}https://example.com/a\u{65E5}\u{672C}\u{8A9E}\u{3067}\u{3059}",
            "https://example.com/a",
        ),
        (
            "\u{30EA}\u{30F3}\u{30AF}\u{FF1A}https://example.com/p\u{3002}\u{6B21}",
            "https://example.com/p",
        ),
        (
            "https://example.com/q?a=1&b=2\u{FF01}",
            "https://example.com/q?a=1&b=2",
        ),
        (
            "\u{1F389}\u{1F389}https://example.com/\u{1F389}",
            "https://example.com/",
        ),
        (
            "https://example.com\u{65E5}\u{672C}\u{8A9E}",
            "https://example.com",
        ),
    ];
    for (text, want) in cases {
        let found = uris(&link_facets(text));
        assert_eq!(found.len(), 1, "{text}");
        let (start, end, uri) = &found[0];
        assert_eq!(uri, want, "{text}");
        assert!(uri.is_ascii(), "{text}");
        assert_eq!(slice(text, *start, *end), want, "{text}");
    }
}

#[test]
fn q_s4_cjk_before_a_link_shifts_the_offsets_by_three_bytes_each() {
    let text = "\u{65E5}\u{672C}\u{8A9E} https://example.com/x";
    let found = uris(&link_facets(text));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, 3 * 3 + 1);
    assert_eq!(slice(text, found[0].0, found[0].1), "https://example.com/x");
}
