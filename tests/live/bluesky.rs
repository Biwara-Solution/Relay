//! Bluesky live: a text post with a hashtag, the record read back, the metrics, a repost twice (the
//! second must find the first), then both records are deleted.
//!
//! Needs `RELAY_LIVE_BLUESKY_HANDLE` and `RELAY_LIVE_BLUESKY_APP_PASSWORD` of a throwaway account.
//! `RELAY_LIVE_BLUESKY_SERVICE` overrides the server (default `https://bsky.social`).

use relay::bluesky::metrics::{PUBLIC_APPVIEW, fetch_post_metrics};
use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::read::{get_record, parse_at_uri};
use relay::bluesky::repost::{self, RepostOutcome};
use relay::bluesky::session::{DEFAULT_SERVICE, create_session};
use relay::error::Phase;
use relay::token::BlueskyCredential;
use reqwest::Method;

use crate::common;
use crate::{findings, recorder};

async fn delete(
    http: &relay::Http,
    session: &BlueskyCredential,
    service: &str,
    uri: &str,
) -> (u16, String) {
    let Some(parsed) = parse_at_uri(uri) else {
        return (0, format!("not an AT-URI: {uri}"));
    };
    common::probe(
        http.request(
            "bluesky",
            Phase::Commit,
            Method::POST,
            &format!("{service}/xrpc/com.atproto.repo.deleteRecord"),
        )
        .bearer(&session.access_jwt)
        .json(&serde_json::json!({
            "repo": parsed.repo, "collection": parsed.collection, "rkey": parsed.rkey
        })),
        relay::bluesky::errors::error_reader,
    )
    .await
}

#[tokio::test]
#[ignore = "live: needs RELAY_LIVE=1 and a throwaway Bluesky account"]
async fn bluesky_post_read_metrics_repost_twice_then_delete() {
    let (Some(handle), Some(password)) = (
        common::require("RELAY_LIVE_BLUESKY_HANDLE"),
        common::require("RELAY_LIVE_BLUESKY_APP_PASSWORD"),
    ) else {
        return;
    };
    let service =
        std::env::var("RELAY_LIVE_BLUESKY_SERVICE").unwrap_or_else(|_| DEFAULT_SERVICE.to_string());
    let app_password = common::secret(password);
    let http = common::http();

    let session = create_session(&http, &service, &handle, &app_password)
        .await
        .expect("the session opens");
    let credential = session.into_credential(&service, &handle, app_password);

    let created = create_post(
        &http,
        &credential,
        &PostRecord::new("Relay live test #relaytest, deleted right after."),
    )
    .await
    .expect("the post is created");
    println!("created {}", created.uri);

    let reading = get_record(&http, &service, &created.uri).await;
    let metrics = fetch_post_metrics(&http, PUBLIC_APPVIEW, &created.uri).await;
    let (raw, text) = common::probe(
        http.request(
            "bluesky",
            Phase::Read,
            Method::GET,
            &format!("{service}/xrpc/com.atproto.repo.getRecord"),
        )
        .query(&[
            ("repo", credential.did.as_str()),
            ("collection", "app.bsky.feed.post"),
            (
                "rkey",
                parse_at_uri(&created.uri)
                    .map(|p| p.rkey)
                    .unwrap_or_default()
                    .as_str(),
            ),
        ]),
        relay::bluesky::errors::error_reader,
    )
    .await;
    let _ = recorder::record("bluesky", "get_record", raw, &text);

    let first = repost::create(&http, &credential, &created.uri).await;
    let second = repost::create(&http, &credential, &created.uri).await;

    // cleanup first, asserts after
    let mut cleanup = Vec::new();
    if let Ok(outcome) = &first {
        cleanup.push(outcome.record().uri.clone());
    }
    cleanup.push(created.uri.clone());
    let mut failed = Vec::new();
    for uri in &cleanup {
        let (status, body) = delete(&http, &credential, &service, uri).await;
        findings::from_status("bluesky", &format!("delete {uri}"), status, &body);
        if status != 200 {
            failed.push(uri.clone());
        }
    }

    println!("record: {reading:?}");
    println!("metrics: {metrics:?}");
    assert!(reading.is_ok(), "{reading:?}");
    assert!(metrics.is_ok(), "{metrics:?}");
    assert!(matches!(first, Ok(RepostOutcome::Created(_))), "{first:?}");
    assert!(
        matches!(second, Ok(RepostOutcome::AlreadyReposted(_))),
        "a second repost must find the first: {second:?}"
    );
    assert!(failed.is_empty(), "delete by hand: {failed:?}");
}
