//! S1 and S2: sign-in, the shape of the request, session reuse, refresh and the fallback.

use std::sync::Arc;
use std::time::Duration;

use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::read::get_record;
use relay::bluesky::session::{
    BlueskyRefresher, create_session, looks_like_app_password, meta_of, refresh_session,
    session_expiry, validate_service,
};
use relay::clock::SystemClock;
use relay::error::ErrorClass;
use relay::secret::Secret;
use relay::token::{AccountKey, Credential, ManagerConfig, Refresher, TokenError, TokenManager};
use serde_json::json;
use wiremock::MockServer;

use crate::common::{
    DID, HANDLE, PASSWORD, POST_URI, answer, body_json, count, credential, header, jwt, mount,
    requests_to, session_body,
};
use crate::support::fast_http;
use crate::support::store::MemoryTokenStore;

const CREATE: &str = "com.atproto.server.createSession";
const REFRESH: &str = "com.atproto.server.refreshSession";

fn password() -> Secret<String> {
    Secret::new(PASSWORD.to_string())
}

struct Rig {
    server: MockServer,
    store: Arc<MemoryTokenStore>,
    manager: TokenManager,
    refresher: BlueskyRefresher,
    key: AccountKey,
}

/// A stored session whose access JWT expires in `access_in` seconds.
async fn rig(access_in: i64) -> Rig {
    let server = MockServer::start().await;
    let clock = Arc::new(SystemClock);
    let store = Arc::new(MemoryTokenStore::new(clock.clone()));
    let session = credential(&server.uri(), access_in, 86_400);
    let key = AccountKey("acct-1".to_string());
    store.insert(
        &key,
        Credential::Bluesky(session.clone()),
        meta_of(&session),
    );
    let manager = TokenManager::new(store.clone(), clock, ManagerConfig::default());
    Rig {
        refresher: BlueskyRefresher::new(fast_http()),
        server,
        store,
        manager,
        key,
    }
}

fn session_of(credential: Credential) -> relay::token::BlueskyCredential {
    match credential {
        Credential::Bluesky(session) => session,
        Credential::OAuth(_) => panic!("not a Bluesky session"),
    }
}

#[tokio::test]
async fn q_s1_request_shape() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE,
        answer(200, fixture!("s1_create_session.json")),
    )
    .await;
    let session = create_session(&fast_http(), &server.uri(), HANDLE, &password())
        .await
        .expect("sign in");
    assert_eq!(session.did, DID);
    assert_eq!(session.handle, HANDLE);
    assert_eq!(session.access_jwt.expose(), "access-token-one");
    assert_eq!(session.refresh_jwt.expose(), "refresh-token-one");
    assert_eq!(
        session.pds_endpoint.as_deref(),
        Some("https://pds.example.com")
    );
    assert_eq!(session.email_confirmed, Some(true));

    let seen = requests_to(&server, CREATE).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method.as_str(), "POST");
    assert_eq!(
        header(&seen[0], "content-type").as_deref(),
        Some("application/json")
    );
    assert!(header(&seen[0], "authorization").is_none());
    assert_eq!(
        body_json(&seen[0]),
        json!({ "identifier": HANDLE, "password": PASSWORD })
    );
}

#[tokio::test]
async fn q_s1_a_session_without_a_did_document_has_no_pds_endpoint() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE,
        answer(200, fixture!("s1_session_without_did_doc.json")),
    )
    .await;
    let session = create_session(&fast_http(), &server.uri(), HANDLE, &password())
        .await
        .expect("sign in");
    assert_eq!(session.pds_endpoint, None);
    assert_eq!(session.email_confirmed, None);
}

#[tokio::test]
async fn q_s1_an_answer_that_is_not_a_session_is_malformed_and_not_repeated() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE,
        answer(
            200,
            r#"{"did":"not-a-did","handle":"x","accessJwt":"a","refreshJwt":"b"}"#,
        ),
    )
    .await;
    let error = create_session(&fast_http(), &server.uri(), HANDLE, &password())
        .await
        .expect_err("malformed");
    assert_eq!(error.code, "session_malformed");
    assert_eq!(count(&server, CREATE).await, 1);
}

#[test]
fn q_s1_the_service_must_be_https_or_a_loopback_address() {
    for good in [
        "https://bsky.social",
        "https://bsky.social/",
        "http://127.0.0.1:8080",
        "http://localhost:3000",
        "http://[::1]:9",
    ] {
        assert!(validate_service(good).is_ok(), "{good}");
    }
    for bad in [
        "http://bsky.social",
        "http://example.com",
        "ftp://bsky.social",
        "https://user:secret@bsky.social",
        "https://bsky.social/?x=1",
        "https://bsky.social/#frag",
        "not a url",
        "",
    ] {
        let error = validate_service(bad).expect_err(bad);
        assert_eq!(error.code, "bad_service", "{bad}");
        assert!(!error.message.contains("secret"));
    }
}

#[test]
fn q_s1_app_password_shape() {
    for good in ["abcd-efgh-ijkl-mnop", "ABCD-1234-wxyz-0000"] {
        assert!(looks_like_app_password(good), "{good}");
    }
    for bad in [
        "",
        "abcdefghijklmnop",
        "abcd-efgh-ijkl",
        "abcd-efgh-ijkl-mnopq",
        "abc-efgh-ijkl-mnop",
        "abcd-efgh-ijkl-mno!",
        "my real password",
        "abcd-efgh-ijkl-mnop-qrst",
    ] {
        assert!(!looks_like_app_password(bad), "{bad}");
    }
}

#[test]
fn q_s2_the_expiry_is_read_from_the_exp_claim() {
    let now = chrono::Utc::now().timestamp();
    let expiry = session_expiry(&jwt(600)).expect("exp");
    assert!((expiry.timestamp() - (now + 600)).abs() <= 2);
    assert!(session_expiry("garbage").is_none());
    assert!(session_expiry("a.b.c").is_none());
    assert!(session_expiry("").is_none());
    // a payload without exp
    let no_exp = format!("h.{}.s", base64_of(r#"{"sub":"x"}"#));
    assert!(session_expiry(&no_exp).is_none());
}

fn base64_of(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(text.as_bytes())
}

#[tokio::test]
async fn q_s2_session_reused_not_recreated_on_every_call() {
    let rig = rig(7200).await;
    mount(
        &rig.server,
        "POST",
        "com.atproto.repo.createRecord",
        answer(200, fixture!("s5_create_record.json")),
    )
    .await;
    mount(
        &rig.server,
        "GET",
        "com.atproto.repo.getRecord",
        answer(200, fixture!("s9_get_record.json")),
    )
    .await;
    let http = fast_http();
    for round in 0..10 {
        let stored = rig
            .manager
            .fresh(&rig.key, &rig.refresher)
            .await
            .expect("a valid session");
        let session = session_of(stored.credential);
        if round % 2 == 0 {
            create_post(&http, &session, &PostRecord::new("hello"))
                .await
                .expect("publish");
        } else {
            get_record(&http, &session.service, POST_URI)
                .await
                .expect("read");
        }
    }
    assert_eq!(count(&rig.server, CREATE).await, 0);
    assert_eq!(count(&rig.server, REFRESH).await, 0);
    assert_eq!(rig.store.get(&rig.key).expect("row").revision, 1);
}

#[tokio::test]
async fn q_s2_a_session_with_more_than_a_minute_left_is_kept_without_a_request() {
    // 200 s is inside the manager's 300 s skew but outside the session's own 60 s margin
    let rig = rig(200).await;
    let before = rig.store.get(&rig.key).expect("row");
    let stored = rig
        .manager
        .fresh(&rig.key, &rig.refresher)
        .await
        .expect("fresh");
    assert_eq!(stored.credential, before.credential);
    assert_eq!(count(&rig.server, CREATE).await, 0);
    assert_eq!(count(&rig.server, REFRESH).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn q_s2_expiring_session_is_refreshed_once_across_two_tasks() {
    let rig = rig(30).await;
    let old = session_of(rig.store.get(&rig.key).expect("row").credential);
    let new_access = jwt(7200);
    let new_refresh = jwt(86_400);
    mount(
        &rig.server,
        "POST",
        REFRESH,
        answer(200, &session_body(DID, &new_access, &new_refresh))
            .set_delay(Duration::from_millis(150)),
    )
    .await;
    let (first, second) = tokio::join!(
        rig.manager.fresh(&rig.key, &rig.refresher),
        rig.manager.fresh(&rig.key, &rig.refresher)
    );
    let first = first.expect("first caller");
    let second = second.expect("second caller");
    assert_eq!(first.revision, 2);
    assert_eq!(second.revision, 2);
    assert_eq!(first.credential, second.credential);
    let renewed = session_of(first.credential);
    assert_eq!(renewed.access_jwt.expose(), &new_access);
    assert_eq!(renewed.refresh_jwt.expose(), &new_refresh);
    // the app password and identifier survive the refresh
    assert_eq!(renewed.app_password.expose(), PASSWORD);
    assert_eq!(renewed.identifier, HANDLE);

    let seen = requests_to(&rig.server, REFRESH).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        Some(format!("Bearer {}", old.refresh_jwt.expose()))
    );
    assert_eq!(count(&rig.server, CREATE).await, 0);
    // the expiry the store now holds is the new one
    let meta = rig.store.get(&rig.key).expect("row").meta;
    assert!(
        meta.access_expires_at.expect("expiry") > chrono::Utc::now() + chrono::Duration::hours(1)
    );
}

#[tokio::test]
async fn q_s2_refresh_rejected_falls_back_to_create_once() {
    let rig = rig(30).await;
    mount(
        &rig.server,
        "POST",
        REFRESH,
        answer(400, fixture!("s3_expired_token.json")),
    )
    .await;
    let created_access = jwt(7200);
    mount(
        &rig.server,
        "POST",
        CREATE,
        answer(200, &session_body(DID, &created_access, &jwt(86_400))),
    )
    .await;
    let stored = rig
        .manager
        .fresh(&rig.key, &rig.refresher)
        .await
        .expect("signed in again");
    assert_eq!(stored.revision, 2);
    assert_eq!(
        session_of(stored.credential).access_jwt.expose(),
        &created_access
    );
    assert_eq!(count(&rig.server, REFRESH).await, 1);
    let creates = requests_to(&rig.server, CREATE).await;
    assert_eq!(creates.len(), 1);
    assert_eq!(
        body_json(&creates[0]),
        json!({ "identifier": HANDLE, "password": PASSWORD })
    );
}

#[tokio::test]
async fn q_s2_create_rejected_is_auth_expired() {
    let rig = rig(30).await;
    mount(
        &rig.server,
        "POST",
        REFRESH,
        answer(401, fixture!("s3_expired_token.json")),
    )
    .await;
    mount(
        &rig.server,
        "POST",
        CREATE,
        answer(401, fixture!("s3_authentication_required.json")),
    )
    .await;
    let outcome = rig.manager.fresh(&rig.key, &rig.refresher).await;
    assert_eq!(outcome.err(), Some(TokenError::ReauthRequired));
    assert!(rig.store.reauth(&rig.key).is_some());
    assert_eq!(count(&rig.server, CREATE).await, 1);

    // and straight from the SDK call: AuthExpired with the status, and no password in the error
    let server = MockServer::start().await;
    let echo =
        format!(r#"{{"error":"AuthenticationRequired","message":"bad password {PASSWORD}"}}"#);
    mount(&server, "POST", CREATE, answer(401, &echo)).await;
    let error = create_session(&fast_http(), &server.uri(), HANDLE, &password())
        .await
        .expect_err("rejected");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.status, Some(401));
    assert_eq!(error.code, "authentication_required");
    assert!(!format!("{error} {error:?}").contains(PASSWORD));
    assert_eq!(
        count(&server, CREATE).await,
        1,
        "a rejected sign-in is not repeated"
    );
}

#[tokio::test]
async fn q_s2_create_with_a_400_or_403_is_also_a_rejected_sign_in() {
    for status in [400u16, 403] {
        let server = MockServer::start().await;
        mount(
            &server,
            "POST",
            CREATE,
            answer(status, fixture!("s3_invalid_request.json")),
        )
        .await;
        let error = create_session(&fast_http(), &server.uri(), HANDLE, &password())
            .await
            .expect_err("rejected");
        assert_eq!(error.class, ErrorClass::AuthExpired, "{status}");
    }
    // a takedown stays a refusal, a rate limit stays a rate limit
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE,
        answer(400, fixture!("s3_account_takedown.json")),
    )
    .await;
    let error = create_session(&fast_http(), &server.uri(), HANDLE, &password())
        .await
        .expect_err("takedown");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        CREATE,
        answer(429, fixture!("s3_rate_limit.json")),
    )
    .await;
    let error = create_session(&fast_http(), &server.uri(), HANDLE, &password())
        .await
        .expect_err("limit");
    assert_eq!(error.class, ErrorClass::RateLimited);
}

#[tokio::test]
async fn q_s2_a_refresh_that_fails_on_the_server_does_not_spend_the_login_budget() {
    let rig = rig(30).await;
    mount(
        &rig.server,
        "POST",
        REFRESH,
        answer(500, r#"{"error":"InternalServerError"}"#),
    )
    .await;
    mount(
        &rig.server,
        "POST",
        CREATE,
        answer(200, &session_body(DID, &jwt(7200), &jwt(86_400))),
    )
    .await;
    let before = rig.store.get(&rig.key).expect("row");
    // the session still has 30 s, so the manager hands it back
    let stored = rig
        .manager
        .fresh(&rig.key, &rig.refresher)
        .await
        .expect("still valid");
    assert_eq!(stored.credential, before.credential);
    assert_eq!(
        count(&rig.server, REFRESH).await,
        1,
        "the refresh is not repeated"
    );
    assert_eq!(
        count(&rig.server, CREATE).await,
        0,
        "no sign-in after a 500"
    );
    assert_eq!(rig.store.failures(&rig.key), 1);
}

#[tokio::test]
async fn q_s2_a_session_of_another_account_is_refused() {
    let server = MockServer::start().await;
    let session = credential(&server.uri(), 10, 86_400);
    mount(
        &server,
        "POST",
        REFRESH,
        answer(
            200,
            &session_body("did:plc:someoneelse", &jwt(7200), &jwt(86_400)),
        ),
    )
    .await;
    let refresher = BlueskyRefresher::new(fast_http());
    let error = refresher
        .refresh(&Credential::Bluesky(session))
        .await
        .expect_err("another account");
    assert_eq!(error.code, "account_mismatch");
    assert_eq!(error.class, ErrorClass::RuleRefused);
}

#[tokio::test]
async fn q_s2_refresh_session_uses_the_refresh_token_as_the_only_credential() {
    let server = MockServer::start().await;
    mount(
        &server,
        "POST",
        REFRESH,
        answer(200, &session_body(DID, &jwt(7200), &jwt(86_400))),
    )
    .await;
    let refresh = Secret::new(jwt(86_400));
    refresh_session(&fast_http(), &server.uri(), &refresh)
        .await
        .expect("refreshed");
    let seen = requests_to(&server, REFRESH).await;
    assert_eq!(
        header(&seen[0], "authorization"),
        Some(format!("Bearer {}", refresh.expose()))
    );
    assert!(seen[0].body.is_empty());
}

#[tokio::test]
async fn q_s2_a_credential_that_is_not_a_bluesky_session_is_refused() {
    let refresher = BlueskyRefresher::new(fast_http());
    let oauth = Credential::OAuth(relay::token::OAuthTokens {
        access_token: Secret::new("a".to_string()),
        refresh_token: None,
        open_id: None,
    });
    let error = refresher.refresh(&oauth).await.expect_err("wrong kind");
    assert_eq!(error.code, "wrong_credential");
}
