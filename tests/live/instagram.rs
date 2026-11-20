//! Instagram live: a **story** (it disappears by itself after 24 hours: this client has no call to
//! delete a published media, so a feed post could not be cleaned up), its container status, the media
//! read back, the limit and the numbers; then the same container is published a second time (the
//! documentation does not say what happens, so this records it; a second story is harmless).
//!
//! Needs `RELAY_LIVE_INSTAGRAM_ACCESS_TOKEN`: an Instagram user access token (Instagram Login) of a
//! throwaway **professional** account (Business or Creator, public) that is a tester of the app,
//! with `instagram_business_basic`, `instagram_business_content_publish` and
//! `instagram_business_manage_insights`. And `RELAY_LIVE_INSTAGRAM_IMAGE`: the **public https URL** of
//! a small JPEG (Instagram fetches it itself).

use std::sync::Arc;

use relay::SystemClock;
use relay::error::Phase;
use relay::instagram::{Instagram, InstagramEndpoints, InstagramPost, PublishWait, StoryMedia};
use reqwest::Method;

use crate::common;
use crate::{findings, recorder};

/// One raw GET of the Instagram API, saved (sanitized) under `target/live-fixtures/instagram/`.
async fn raw(
    http: &relay::Http,
    access: &relay::Secret<String>,
    name: &str,
    path: &str,
    fields: &[(&str, &str)],
) -> u16 {
    let mut pairs: Vec<(&str, &str)> = fields.to_vec();
    pairs.push(("access_token", access.expose().as_str()));
    let call = http
        .request(
            "instagram",
            Phase::Read,
            Method::GET,
            &format!("https://graph.instagram.com/v27.0{path}"),
        )
        .secret(access.expose())
        .query(&pairs);
    let (status, text) = common::probe(call, relay::instagram::errors::read_error).await;
    let _ = recorder::record("instagram", name, status, &text);
    status
}

#[tokio::test]
#[ignore = "live: needs RELAY_LIVE=1 and a throwaway Instagram professional account"]
async fn instagram_story_container_limit_metrics_publish_twice() {
    let Some(token) = common::require("RELAY_LIVE_INSTAGRAM_ACCESS_TOKEN") else {
        return;
    };
    let Some(image) = common::require("RELAY_LIVE_INSTAGRAM_IMAGE") else {
        return;
    };
    let access = common::secret(token);
    let http = common::http();
    let instagram = Instagram::new(
        http.clone(),
        InstagramEndpoints::production(),
        Arc::new(SystemClock),
    );

    let me = instagram
        .discover(&access)
        .await
        .expect("the profile is read: is the token an Instagram Login user token?");
    println!(
        "posting as @{} ({}, {})",
        me.username, me.id, me.account_type
    );

    let limit = instagram.publishing_limit(&access, &me.id).await;
    println!("limit: {limit:?}");

    let post = InstagramPost::story(StoryMedia::Image { url: image });
    let made = instagram
        .publish(&access, &me.id, &post, &PublishWait::default())
        .await
        .expect("the story is made");
    println!(
        "published {} from container {}",
        made.media_id.0, made.container_id.0
    );

    // Everything that can fail is read first.
    let status = instagram
        .container_status(&access, &made.container_id)
        .await;
    let read = instagram.get_media(&access, &made.media_id.0).await;
    let recent = instagram.recent_media(&access, &me.id, 5).await;
    let metrics = instagram
        .fetch_post_metrics(&access, &made.media_id.0)
        .await;
    println!("container after the publish: {status:?}");
    println!("media: {read:?}");
    println!("metrics: {metrics:?}");

    raw(
        &http,
        &access,
        "me",
        "/me",
        &[("fields", "user_id,username,name,account_type")],
    )
    .await;
    raw(
        &http,
        &access,
        "container_after_publish",
        &format!("/{}", made.container_id.0),
        &[("fields", "status_code,status")],
    )
    .await;
    raw(
        &http,
        &access,
        "media",
        &format!("/{}", made.media_id.0),
        &[(
            "fields",
            "id,caption,media_type,media_product_type,permalink,timestamp,like_count,comments_count",
        )],
    )
    .await;
    raw(
        &http,
        &access,
        "insights",
        &format!("/{}/insights", made.media_id.0),
        &[("metric", "reach,shares,total_interactions,views")],
    )
    .await;
    raw(
        &http,
        &access,
        "content_publishing_limit",
        &format!("/{}/content_publishing_limit", me.id),
        &[("fields", "quota_usage,config")],
    )
    .await;

    // The same container again: not documented. A second story expires by itself.
    let again = instagram
        .publish_container(&access, &me.id, &made.container_id)
        .await;
    findings::finding(
        "instagram",
        "publish the same container a second time",
        "UNCONFIRMED",
        &format!("{again:?} (read by a person before it is relied on)"),
    );

    assert!(status.is_ok(), "{status:?}");
    assert!(read.is_ok(), "{read:?}");
    assert!(recent.is_ok(), "{recent:?}");
    assert!(metrics.is_ok(), "{metrics:?}");
    println!("the story expires by itself after 24 hours");
}
