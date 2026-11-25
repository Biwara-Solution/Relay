//! S4: link facets by UTF-8 byte offsets, the record, `createdAt`, and the text rules.

use std::sync::Arc;

use chrono::{TimeZone, Utc};
use relay::bluesky::facets::{
    Facet, FacetFeature, link_facets, mention_candidates, mention_facets, tag_facets, text_facets,
};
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
            let FacetFeature::Link { uri } = &facet.features[0] else {
                panic!("a link facet was expected: {facet:?}");
            };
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
async fn q_s4_a_post_without_links_or_tags_has_no_facets_field() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        "com.atproto.repo.createRecord",
        answer(200, fixture!("s5_create_record.json")),
    )
    .await;
    let session = credential(&server.uri(), 3600, 86_400);
    create_post(
        &clock_http(),
        &session,
        &PostRecord::new("just words and nothing else"),
    )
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

fn tags(text: &str) -> Vec<(String, String)> {
    tag_facets(text)
        .iter()
        .map(|facet| {
            let FacetFeature::Tag { tag } = &facet.features[0] else {
                panic!("a tag facet was expected: {facet:?}");
            };
            (
                text[facet.index.byte_start..facet.index.byte_end].to_string(),
                tag.clone(),
            )
        })
        .collect()
}

fn pair(shown: &str, tag: &str) -> (String, String) {
    (shown.to_string(), tag.to_string())
}

#[test]
fn hashtags_become_tag_facets_with_byte_offsets() {
    assert_eq!(
        tags("hello #rust and #\u{65E5}\u{672C}\u{8A9E}! done"),
        vec![
            pair("#rust", "rust"),
            pair("#\u{65E5}\u{672C}\u{8A9E}", "\u{65E5}\u{672C}\u{8A9E}")
        ]
    );
    assert_eq!(
        tags("#first\n#second"),
        vec![pair("#first", "first"), pair("#second", "second")]
    );
    assert_eq!(
        tags("(#tag)"),
        vec![],
        "a tag starts the text or follows white space"
    );
    assert_eq!(tags("end of sentence #tag."), vec![pair("#tag", "tag")]);
    assert_eq!(
        tags("#_under_score_ ok"),
        vec![pair("#_under_score", "_under_score")]
    );
    assert_eq!(
        tags("#\u{1F389}party"),
        vec![pair("#\u{1F389}party", "\u{1F389}party")]
    );
    assert_eq!(
        tags("\u{FF03}fullwidth"),
        vec![pair("\u{FF03}fullwidth", "fullwidth")],
        "the full-width number sign starts a tag too"
    );
}

#[test]
fn what_is_not_a_hashtag_gets_no_facet() {
    for text in [
        "#",
        "# spaced",
        "#2026",
        "#123!",
        "a#b",
        "email#tag",
        "#!!!",
        "https://example.com/p#frag",
    ] {
        assert!(tag_facets(text).is_empty(), "{text}");
    }
    let sixty_four = format!("#{}", "a".repeat(64));
    let sixty_five = format!("#{}", "a".repeat(65));
    assert_eq!(tag_facets(&sixty_four).len(), 1);
    assert!(
        tag_facets(&sixty_five).is_empty(),
        "a tag is at most 64 characters"
    );
}

#[test]
fn a_hashtag_inside_a_link_is_dropped_and_the_facets_stay_in_order() {
    let text = "#first see https://example.com/a #second #https://x.example/y";
    let facets = text_facets(text);
    let kinds: Vec<&str> = facets
        .iter()
        .map(|facet| match &facet.features[0] {
            FacetFeature::Link { .. } => "link",
            FacetFeature::Tag { .. } => "tag",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["tag", "link", "tag", "link"], "{facets:?}");
    assert!(
        facets
            .windows(2)
            .all(|pair| pair[0].index.byte_end <= pair[1].index.byte_start)
    );
}

#[test]
fn mention_candidates_are_handles_with_a_dot_after_an_at_sign() {
    let text =
        "hi @Alice.Bsky.Social, and (@bob.example.com) but not me@example.com or @nodot or @a..b";
    let found = mention_candidates(text);
    let seen: Vec<(&str, &str)> = found
        .iter()
        .map(|m| {
            (
                m.handle.as_str(),
                &text[m.index.byte_start..m.index.byte_end],
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("alice.bsky.social", "@Alice.Bsky.Social"),
            ("bob.example.com", "@bob.example.com"),
        ]
    );
}

#[tokio::test]
async fn resolved_mentions_get_a_facet_and_the_rest_stay_plain_text() {
    let server = MockServer::start().await;
    mount(
        &server,
        "GET",
        "com.atproto.identity.resolveHandle",
        answer(200, r#"{"did":"did:plc:alice123"}"#),
    )
    .await;
    // bob does not resolve (a 400 for an unknown handle), carol's lookup fails (a 500)
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(
            "/xrpc/com.atproto.identity.resolveHandle",
        ))
        .and(wiremock::matchers::query_param("handle", "bob.example.com"))
        .respond_with(answer(
            400,
            r#"{"error":"InvalidRequest","message":"Unable to resolve handle"}"#,
        ))
        .with_priority(1)
        .mount(&server)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path(
            "/xrpc/com.atproto.identity.resolveHandle",
        ))
        .and(wiremock::matchers::query_param(
            "handle",
            "carol.example.com",
        ))
        .respond_with(answer(500, r#"{"error":"InternalServerError"}"#))
        .with_priority(1)
        .mount(&server)
        .await;
    let text = "cc @alice.bsky.social @bob.example.com @carol.example.com #news";
    let facets = mention_facets(&crate::support::fast_http(), &server.uri(), text)
        .await
        .expect("resolved what could be");
    assert_eq!(facets.len(), 1, "{facets:?}");
    assert_eq!(
        facets[0].features,
        vec![FacetFeature::Mention {
            did: "did:plc:alice123".to_string()
        }]
    );
    assert_eq!(
        &text[facets[0].index.byte_start..facets[0].index.byte_end],
        "@alice.bsky.social"
    );

    // in the record: the mention, the hashtag and the lexicon's type names
    let record = PostRecord::new(text).with_mentions(facets);
    let json = record.to_json(Utc.with_ymd_and_hms(2026, 11, 18, 3, 4, 5).unwrap());
    let types: Vec<&str> = json["facets"]
        .as_array()
        .expect("facets")
        .iter()
        .map(|facet| facet["features"][0]["$type"].as_str().expect("type"))
        .collect();
    assert_eq!(
        types,
        [
            "app.bsky.richtext.facet#mention",
            "app.bsky.richtext.facet#tag"
        ]
    );
    assert_eq!(json["facets"][0]["features"][0]["did"], "did:plc:alice123");
    assert_eq!(json["facets"][1]["features"][0]["tag"], "news");
}

#[tokio::test]
async fn a_text_without_mentions_makes_no_request() {
    let server = MockServer::start().await;
    let facets = mention_facets(
        &crate::support::fast_http(),
        &server.uri(),
        "no handles #here",
    )
    .await
    .expect("nothing to resolve");
    assert!(facets.is_empty());
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}
