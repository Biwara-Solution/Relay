//! Threads live: a text post with a topic tag, its container status, the post read back, the
//! limits and the numbers; then the same container is published a second time (what Threads does is
//! undocumented, so this records it); then everything made is deleted.
//!
//! Needs `RELAY_LIVE_THREADS_ACCESS_TOKEN`: a Threads user access token of a throwaway **tester**
//! account with `threads_basic`, `threads_content_publish` and `threads_manage_insights` (and
//! `threads_delete` if the app may delete). A short-lived token (one hour) is enough.

use std::sync::Arc;

use relay::SystemClock;
use relay::error::Phase;
use relay::threads::{PublishWait, Threads, ThreadsEndpoints, ThreadsPost};
use reqwest::Method;

use crate::common;
use crate::{findings, recorder};

#[tokio::test]
#[ignore = "live: needs RELAY_LIVE=1 and a throwaway Threads tester account"]
async fn threads_text_post_container_limits_metrics_publish_twice_then_delete() {
    let Some(token) = common::require("RELAY_LIVE_THREADS_ACCESS_TOKEN") else {
        return;
    };
    let access = common::secret(token);
    let http = common::http();
    let threads = Threads::new(
        http.clone(),
        ThreadsEndpoints::production(),
        Arc::new(SystemClock),
    );

    let me = threads
        .discover(&access)
        .await
        .expect("the profile is read: is the token a Threads user token?");
    println!("posting as @{} ({})", me.username, me.id);

    let limit = threads.publishing_limit(&access, &me.id).await;
    println!("limit: {limit:?}");

    let post = ThreadsPost {
        text: "Relay live test, deleted right after.".to_string(),
        topic_tag: Some("relaytest".to_string()),
        ..ThreadsPost::default()
    };
    let made = threads
        .publish(&access, &me.id, &post, &PublishWait::default())
        .await
        .expect("the post is made");
    println!(
        "published {} from container {}",
        made.post_id.0, made.container_id.0
    );

    // Everything that can fail is read first: what was made is deleted whatever these say.
    let status = threads.container_status(&access, &made.container_id).await;
    let read = threads.get_post(&access, &made.post_id.0).await;
    let recent = threads.recent_posts(&access, &me.id, 5).await;
    let metrics = threads.fetch_post_metrics(&access, &made.post_id.0).await;
    println!("container after the publish: {status:?}");
    println!("post: {read:?}");
    println!("metrics: {metrics:?}");

    raw(
        &http,
        &access,
        "me",
        "/me",
        &[("fields", "id,username,name")],
    )
    .await;
    raw(
        &http,
        &access,
        "container_after_publish",
        &format!("/{}", made.container_id.0),
        &[("fields", "status,error_message")],
    )
    .await;
    raw(
        &http,
        &access,
        "post",
        &format!("/{}", made.post_id.0),
        &[("fields", "id,text,media_type,permalink,timestamp,topic_tag")],
    )
    .await;
    raw(
        &http,
        &access,
        "insights",
        &format!("/{}/insights", made.post_id.0),
        &[("metric", "views,likes,replies,reposts,quotes")],
    )
    .await;
    raw(
        &http,
        &access,
        "publishing_limit",
        &format!("/{}/threads_publishing_limit", me.id),
        &[(
            "fields",
            "quota_usage,config,reply_quota_usage,reply_config,delete_quota_usage,delete_config",
        )],
    )
    .await;
    // The same container again: the documentation does not say what happens. If it makes a second
    // post, that post is deleted below too.
    let again = threads
        .publish_container(&access, &me.id, &made.container_id)
        .await;
    findings::finding(
        "threads",
        "publish the same container a second time",
        "UNCONFIRMED",
        &format!("{again:?} (read by a person before it is relied on)"),
    );

    let mut created = vec![made.post_id.0.clone()];
    // A second publish of one container has answered the same post id: delete each id once.
    if let Ok(second) = &again
        && !created.contains(&second.0)
    {
        created.push(second.0.clone());
    }
    let mut not_deleted = Vec::new();
    for id in &created {
        let deleted = threads.delete_post(&access, id).await;
        findings::finding(
            "threads",
            "delete the test post",
            "UNCONFIRMED",
            &format!("{deleted:?} (read by a person before it is relied on)"),
        );
        if deleted.is_err() {
            not_deleted.push(id.clone());
        }
    }

    assert!(status.is_ok(), "{status:?}");
    assert!(read.is_ok(), "{read:?}");
    assert!(recent.is_ok(), "{recent:?}");
    assert!(metrics.is_ok(), "{metrics:?}");
    assert!(
        not_deleted.is_empty(),
        "a test post was not deleted: delete {not_deleted:?} by hand (a token without threads_delete cannot delete: generate one that has it)"
    );
}

/// One raw GET of the Threads API, saved (sanitized) under `target/live-fixtures/threads/`.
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
            "threads",
            Phase::Read,
            Method::GET,
            &format!("https://graph.threads.com/v1.0{path}"),
        )
        .secret(access.expose())
        .query(&pairs);
    let (status, text) = common::probe(call, relay::threads::errors::read_error).await;
    let _ = recorder::record("threads", name, status, &text);
    status
}
