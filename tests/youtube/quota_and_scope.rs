//! The daily quota says when to come back (midnight Pacific Time), and a grant that lacks the
//! upload permission is refused at sign-in.

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use relay::clock::Clock;
use relay::error::ErrorClass;
use relay::oauth::OAuthApp;
use relay::secret::Secret;
use relay::youtube::errors::quota_resets_in;
use relay::youtube::{YouTube, YouTubeEndpoints};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::data::{fixture, token};
use crate::support::fast_http_with;
use crate::support::store::ManualClock;

fn at(year: i32, month: u32, day: u32, hour: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, 0, 0).unwrap()
}

fn hours(h: u64) -> Duration {
    Duration::from_secs(h * 3600)
}

#[test]
fn the_quota_resets_at_midnight_pacific_time_in_winter_and_in_summer() {
    // 2026-11-17 22:00 UTC is 14:00 PST; midnight PST is 08:00 UTC the next day: 10 hours.
    assert_eq!(quota_resets_in(at(2026, 11, 17, 22)), hours(10));
    // 2026-07-01 12:00 UTC is 05:00 PDT; midnight PDT is 07:00 UTC the next day: 19 hours.
    assert_eq!(quota_resets_in(at(2026, 7, 1, 12)), hours(19));
    // Just before midnight Pacific, a short wait: 2026-11-18 07:30 UTC is 23:30 PST.
    assert_eq!(
        quota_resets_in(Utc.with_ymd_and_hms(2026, 11, 18, 7, 30, 0).unwrap()),
        Duration::from_secs(30 * 60)
    );
}

#[test]
fn the_switches_to_and_from_daylight_saving_time_move_the_reset_by_an_hour() {
    // 2026: DST starts Sunday 8 March at 2:00 PST (10:00 UTC), ends Sunday 1 November at 2:00 PDT
    // (09:00 UTC).
    // Saturday 7 March 04:00 PST: midnight is still PST (08:00 UTC on the 8th): 20 hours.
    assert_eq!(quota_resets_in(at(2026, 3, 7, 12)), hours(20));
    // Sunday 8 March 01:00 PST (09:00 UTC), an hour before the switch: the next midnight is PDT
    // (07:00 UTC on the 9th), 22 hours away.
    assert_eq!(quota_resets_in(at(2026, 3, 8, 9)), hours(22));
    // Sunday 1 November 01:00 PDT (08:00 UTC), before the switch back: the next midnight is PST
    // (08:00 UTC on the 2nd), 24 hours away.
    assert_eq!(quota_resets_in(at(2026, 11, 1, 8)), hours(24));
}

#[tokio::test]
async fn a_quota_answer_carries_the_time_until_the_reset_and_is_not_repeated() {
    let clock = Arc::new(ManualClock::new(at(2026, 11, 17, 22)));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/youtube/v3/videos"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_raw(fixture("error_quota.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    let yt = YouTube::new(
        fast_http_with(dyn_clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        dyn_clock,
    );
    let error = yt
        .video_status(&token(), "vid-1")
        .await
        .expect_err("the quota is spent");
    assert_eq!(error.class, ErrorClass::RateLimited, "{error}");
    assert_eq!(error.retry_after, Some(hours(10)), "{error}");
    assert_eq!(
        server.received_requests().await.expect("recorded").len(),
        1,
        "a pause of hours is not waited out inside the call"
    );
}

#[tokio::test]
async fn a_retry_after_header_still_wins_over_the_implied_reset() {
    let clock = Arc::new(ManualClock::new(at(2026, 11, 17, 22)));
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/youtube/v3/videos"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("retry-after", "120")
                .set_body_raw(fixture("error_quota.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let dyn_clock: Arc<dyn Clock> = clock.clone();
    let yt = YouTube::new(
        fast_http_with(dyn_clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        dyn_clock,
    );
    let error = yt.video_status(&token(), "vid-1").await.unwrap_err();
    assert_eq!(error.retry_after, Some(Duration::from_secs(120)));
}

fn app() -> OAuthApp {
    OAuthApp {
        client_id: "cid-1".to_string(),
        client_secret: Secret::new("APP-SECRET-xyz".to_string()),
    }
}

async fn exchange_with_scope(scope: Option<&str>) -> Result<(), relay::SdkError> {
    let server = MockServer::start().await;
    let mut body = serde_json::json!({
        "access_token": "ya29.a", "refresh_token": "1//r", "expires_in": 3599,
        "token_type": "Bearer"
    });
    if let Some(scope) = scope {
        body["scope"] = serde_json::Value::String(scope.to_string());
    }
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let clock: Arc<dyn Clock> = Arc::new(relay::clock::SystemClock);
    let yt = YouTube::new(
        fast_http_with(clock.clone()),
        YouTubeEndpoints::at(&server.uri()),
        clock,
    );
    yt.exchange_code(&app(), "https://app.example/cb", "code-1")
        .await
        .map(|_| ())
}

#[tokio::test]
async fn a_grant_without_the_upload_permission_is_refused_at_sign_in() {
    let upload = "https://www.googleapis.com/auth/youtube.upload";
    let readonly = "https://www.googleapis.com/auth/youtube.readonly";
    let force_ssl = "https://www.googleapis.com/auth/youtube.force-ssl";
    // the member unticked the upload box on Google's consent screen
    let error = exchange_with_scope(Some(readonly)).await.unwrap_err();
    assert_eq!(error.code, "scope_missing");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.nothing_created());
    // the upload scope, the broader force-ssl scope, or a list that holds either is accepted
    exchange_with_scope(Some(upload)).await.expect("upload");
    exchange_with_scope(Some(force_ssl))
        .await
        .expect("force-ssl");
    exchange_with_scope(Some(&format!("{readonly} {upload}")))
        .await
        .expect("a list with upload");
    // a grant that names no scope at all: the platform did not say, so it is not refused
    exchange_with_scope(None).await.expect("no scope listed");
}
