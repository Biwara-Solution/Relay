//! The authorize URL, the code exchange and the refresh against a fake token endpoint.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use relay::error::{ErrorClass, Hint};
use relay::oauth::{
    ASSUMED_ACCESS_LIFETIME_SECONDS, OAuthApp, OAuthSpec, Pkce, PkceMode, TokenGrant,
    authorize_url, exchange_code, generate_state, refresh, verify_state,
};
use relay::secret::Secret;
use relay::token::{OAuthTokens, TokenMeta};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::support::fast_http;

const REDIRECT: &str = "https://app.example/cb";

fn app() -> OAuthApp {
    OAuthApp {
        client_id: "cid-1".to_string(),
        client_secret: Secret::new("APP-SECRET-xyz".to_string()),
    }
}

fn google(token_url: &str) -> OAuthSpec {
    OAuthSpec {
        platform: "youtube",
        authorize_url: "https://accounts.example/o/oauth2/v2/auth".to_string(),
        token_url: token_url.to_string(),
        scope_separator: " ",
        client_id_param: "client_id",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: true,
        extra_authorize_params: vec![("access_type", "offline"), ("prompt", "consent")],
        error_hint: |_, _| Hint::None,
    }
}

fn tiktok(token_url: &str) -> OAuthSpec {
    OAuthSpec {
        platform: "tiktok",
        authorize_url: "https://www.tiktok.example/v2/auth/authorize/".to_string(),
        token_url: token_url.to_string(),
        scope_separator: ",",
        client_id_param: "client_key",
        pkce: PkceMode::Off,
        code_param: "code",
        refresh_keeps_old_token: false,
        extra_authorize_params: Vec::new(),
        error_hint: |status, body| {
            if status == 403 && String::from_utf8_lossy(body).contains("daily_cap") {
                Hint::RateLimited
            } else {
                Hint::None
            }
        },
    }
}

#[test]
fn the_authorize_url_of_a_space_separated_platform() {
    let url = authorize_url(
        &google("https://t.example/token"),
        &app(),
        REDIRECT,
        &["a", "b"],
        "st4te",
        None,
    )
    .expect("url");
    assert_eq!(
        url,
        "https://accounts.example/o/oauth2/v2/auth?response_type=code&client_id=cid-1\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fcb&scope=a+b&state=st4te\
         &access_type=offline&prompt=consent"
    );
}

#[test]
fn the_authorize_url_of_a_comma_separated_platform_uses_client_key() {
    let url = authorize_url(
        &tiktok("https://t.example/token"),
        &app(),
        REDIRECT,
        &["user.info.basic", "video.publish", "video.list"],
        "s",
        None,
    )
    .expect("url");
    assert_eq!(
        url,
        "https://www.tiktok.example/v2/auth/authorize/?response_type=code&client_key=cid-1\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fcb\
         &scope=user.info.basic%2Cvideo.publish%2Cvideo.list&state=s"
    );
    assert!(!url.contains("client_id"));
}

#[test]
fn pkce_parameters_appear_only_when_the_spec_says_so() {
    let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    let off = authorize_url(
        &google("https://t.example/t"),
        &app(),
        REDIRECT,
        &["a"],
        "s",
        Some(&pkce),
    )
    .expect("url");
    assert!(!off.contains("code_challenge"), "{off}");
    let mut spec = google("https://t.example/t");
    spec.pkce = PkceMode::S256;
    let on = authorize_url(&spec, &app(), REDIRECT, &["a"], "s", Some(&pkce)).expect("url");
    assert!(
        on.contains("code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"),
        "{on}"
    );
    assert!(on.contains("code_challenge_method=S256"), "{on}");
    assert!(
        !on.contains("dBjftJeZ4CVP"),
        "the verifier never travels in the URL: {on}"
    );
    let missing = authorize_url(&spec, &app(), REDIRECT, &["a"], "s", None).unwrap_err();
    assert_eq!(missing.code, "pkce_required");
    assert_eq!(missing.class, ErrorClass::RuleRefused);
}

#[test]
fn the_state_is_in_the_url() {
    let url = authorize_url(
        &google("https://t.example/t"),
        &app(),
        REDIRECT,
        &["a"],
        "state with space&x",
        None,
    )
    .expect("url");
    assert!(url.contains("state=state+with+space%26x"), "{url}");
}

fn form_of(body: &[u8]) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

#[tokio::test]
async fn the_code_exchange_sends_the_documented_form() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "a1", "refresh_token": "r1", "expires_in": 3599,
            "scope": "a b", "token_type": "Bearer"
        })))
        .mount(&server)
        .await;
    let spec = google(&format!("{}/token", server.uri()));
    let grant = exchange_code(&fast_http(), &spec, &app(), REDIRECT, "auth-code-1", None)
        .await
        .expect("grant");
    assert_eq!(grant.access_token.expose(), "a1");
    assert_eq!(
        grant.refresh_token.as_ref().map(|t| t.expose().as_str()),
        Some("r1")
    );
    assert_eq!(grant.expires_in, Some(3599));
    assert_eq!(grant.scope, vec!["a", "b"]);
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method.as_str(), "POST");
    assert_eq!(
        seen[0]
            .headers
            .get("accept")
            .expect("accept")
            .to_str()
            .expect("text"),
        "application/json"
    );
    assert_eq!(
        seen[0]
            .headers
            .get("content-type")
            .expect("type")
            .to_str()
            .expect("text"),
        "application/x-www-form-urlencoded"
    );
    let form = form_of(&seen[0].body);
    let expected: BTreeMap<String, String> = [
        ("grant_type", "authorization_code"),
        ("code", "auth-code-1"),
        ("redirect_uri", REDIRECT),
        ("client_id", "cid-1"),
        ("client_secret", "APP-SECRET-xyz"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(form, expected);
}

#[tokio::test]
async fn the_exchange_adds_the_verifier_only_when_pkce_is_on_and_uses_the_platform_names() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "a"})),
        )
        .mount(&server)
        .await;
    let mut spec = tiktok(&format!("{}/token", server.uri()));
    spec.pkce = PkceMode::S256;
    let pkce = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
    exchange_code(&fast_http(), &spec, &app(), REDIRECT, "c", Some(&pkce))
        .await
        .expect("grant");
    let mut off = tiktok(&format!("{}/token", server.uri()));
    off.pkce = PkceMode::Off;
    exchange_code(&fast_http(), &off, &app(), REDIRECT, "c", Some(&pkce))
        .await
        .expect("grant");
    let seen = server.received_requests().await.expect("recorded");
    let with = form_of(&seen[0].body);
    assert_eq!(
        with.get("code_verifier").map(String::as_str),
        Some("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk")
    );
    assert_eq!(with.get("client_key").map(String::as_str), Some("cid-1"));
    assert!(!with.contains_key("client_id"));
    assert!(!form_of(&seen[1].body).contains_key("code_verifier"));
}

#[tokio::test]
async fn the_refresh_sends_the_refresh_grant() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "a2", "expires_in": "3600"
        })))
        .mount(&server)
        .await;
    let spec = google(&format!("{}/token", server.uri()));
    let grant = refresh(
        &fast_http(),
        &spec,
        &app(),
        &Secret::new("r-old".to_string()),
    )
    .await
    .expect("grant");
    assert_eq!(
        grant.expires_in,
        Some(3600),
        "a lifetime sent as text is read"
    );
    assert!(grant.refresh_token.is_none());
    let form = form_of(&server.received_requests().await.expect("recorded")[0].body);
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(form.get("refresh_token").map(String::as_str), Some("r-old"));
    assert_eq!(
        form.get("client_secret").map(String::as_str),
        Some("APP-SECRET-xyz")
    );
}

async fn failing(
    status: u16,
    body: serde_json::Value,
    headers: &[(&str, &str)],
) -> (relay::SdkError, usize) {
    let server = MockServer::start().await;
    let mut response = ResponseTemplate::new(status).set_body_json(body);
    for (key, value) in headers {
        response = response.insert_header(*key, *value);
    }
    Mock::given(any())
        .respond_with(response)
        .mount(&server)
        .await;
    let spec = tiktok(&format!("{}/token", server.uri()));
    let error = exchange_code(&fast_http(), &spec, &app(), REDIRECT, "CODE-SECRET-1", None)
        .await
        .expect_err("the exchange fails");
    let count = server.received_requests().await.expect("recorded").len();
    (error, count)
}

#[tokio::test]
async fn invalid_grant_is_auth_expired() {
    let (error, count) = failing(
        400,
        serde_json::json!({"error": "invalid_grant", "error_description": "bad code"}),
        &[],
    )
    .await;
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "invalid_grant");
    assert_eq!(error.status, Some(400));
    assert_eq!(count, 1);
}

#[tokio::test]
async fn invalid_client_means_the_app_credentials_were_rejected() {
    for status in [400u16, 401] {
        let (error, _) = failing(status, serde_json::json!({"error": "invalid_client"}), &[]).await;
        assert_eq!(error.class, ErrorClass::RuleRefused, "{status}");
        assert_eq!(error.code, "app_credentials_rejected");
        assert!(error.nothing_created());
    }
    let (error, _) = failing(
        401,
        serde_json::json!({"error": "unauthorized_client"}),
        &[],
    )
    .await;
    assert_eq!(error.code, "app_credentials_rejected");
}

#[tokio::test]
async fn a_server_error_in_an_exchange_is_retryable() {
    let (error, count) = failing(
        503,
        serde_json::json!({"error": "temporarily_unavailable"}),
        &[],
    )
    .await;
    assert_eq!(error.class, ErrorClass::Retryable);
    assert!(error.nothing_created());
    assert_eq!(
        count, 1,
        "a token request is never repeated: a code or a rotating refresh token is spent by it"
    );
}

#[tokio::test]
async fn too_many_requests_is_rate_limited_with_the_pause() {
    let (error, count) = failing(
        429,
        serde_json::json!({"error": "rate_limit_exceeded"}),
        &[("retry-after", "9")],
    )
    .await;
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.retry_after, Some(Duration::from_secs(9)));
    assert_eq!(count, 1);
}

#[tokio::test]
async fn the_platform_hint_is_consulted_after_the_standard_codes() {
    let (error, _) = failing(403, serde_json::json!({"error": "daily_cap"}), &[]).await;
    assert_eq!(error.class, ErrorClass::RateLimited);
}

#[tokio::test]
async fn an_error_inside_a_200_answer_is_an_error() {
    let (error, _) = failing(
        200,
        serde_json::json!({"error": "invalid_grant", "error_description": "x"}),
        &[],
    )
    .await;
    assert_eq!(error.class, ErrorClass::AuthExpired);
    let (error, _) = failing(
        200,
        serde_json::json!({"error": {"code": "access_token_invalid", "message": "m"}}),
        &[],
    )
    .await;
    assert_ne!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "access_token_invalid");
    assert_eq!(error.status, Some(200));
}

#[tokio::test]
async fn an_ok_error_object_and_a_missing_token_are_told_apart() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "error": {"code": "ok", "message": ""}, "access_token": "a", "refresh_token": "r",
            "expires_in": 7200, "refresh_expires_in": 100, "open_id": "o"
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let spec = tiktok(&format!("{}/token", server.uri()));
    let grant = exchange_code(&fast_http(), &spec, &app(), REDIRECT, "c", None)
        .await
        .expect("ok");
    assert_eq!(grant.open_id.as_deref(), Some("o"));
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"expires_in": 5})),
        )
        .mount(&server)
        .await;
    let missing = exchange_code(&fast_http(), &spec, &app(), REDIRECT, "c", None)
        .await
        .unwrap_err();
    assert_eq!(missing.code, "token_answer_malformed");
}

#[tokio::test]
async fn neither_the_code_nor_the_app_secret_reaches_the_error() {
    let (error, _) = failing(
        400,
        serde_json::json!({"error": "weird", "error_description": "bad code CODE-SECRET-1 with secret APP-SECRET-xyz"}),
        &[],
    )
    .await;
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains("CODE-SECRET-1"), "{text}");
        assert!(!text.contains("APP-SECRET-xyz"), "{text}");
    }
}

fn grant(
    expires_in: Option<u64>,
    refresh: Option<&str>,
    refresh_expires_in: Option<u64>,
) -> TokenGrant {
    TokenGrant {
        access_token: Secret::new("a-new".to_string()),
        refresh_token: refresh.map(|r| Secret::new(r.to_string())),
        expires_in,
        refresh_expires_in,
        scope: vec!["s".to_string()],
        open_id: None,
    }
}

#[test]
fn expiry_is_now_plus_the_seconds_the_platform_gave() {
    let now = Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap();
    let (tokens, meta) = grant(Some(3600), Some("r"), Some(86_400)).into_tokens(now, None);
    assert_eq!(tokens.access_token.expose(), "a-new");
    assert_eq!(
        meta.access_expires_at,
        Some(now + chrono::Duration::seconds(3600))
    );
    assert_eq!(
        meta.refresh_expires_at,
        Some(now + chrono::Duration::seconds(86_400))
    );
    assert_eq!(meta.scopes, vec!["s"]);
    assert!(meta.refreshable);
    let (_, none) = grant(None, None, None).into_tokens(now, None);
    assert_eq!(none.access_expires_at, None);
    assert_eq!(none.refresh_expires_at, None);
    assert!(
        !none.refreshable,
        "without a refresh token the credential is not refreshable"
    );
}

#[test]
fn a_silly_lifetime_is_capped_instead_of_overflowing() {
    let now = Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap();
    let (_, meta) = grant(Some(u64::MAX), None, None).into_tokens(now, None);
    assert!(meta.access_expires_at.expect("some") > now);
}

#[test]
fn a_missing_refresh_token_keeps_the_stored_one_and_the_open_id() {
    let now = Utc.with_ymd_and_hms(2026, 11, 16, 2, 0, 0).unwrap();
    let previous = OAuthTokens {
        access_token: Secret::new("a-old".to_string()),
        refresh_token: Some(Secret::new("r-old".to_string())),
        open_id: Some("open-1".to_string()),
    };
    let (tokens, meta): (OAuthTokens, TokenMeta) =
        grant(Some(10), None, None).into_tokens(now, Some(&previous));
    assert_eq!(
        tokens.refresh_token.as_ref().map(|t| t.expose().as_str()),
        Some("r-old")
    );
    assert_eq!(tokens.open_id.as_deref(), Some("open-1"));
    assert!(meta.refreshable);
    let (rotated, _) = grant(Some(10), Some("r-new"), None).into_tokens(now, Some(&previous));
    assert_eq!(
        rotated.refresh_token.as_ref().map(|t| t.expose().as_str()),
        Some("r-new")
    );
}

#[tokio::test]
async fn a_refresh_is_sent_once_whatever_the_answer() {
    for status in [500u16, 503] {
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(status)
                    .set_body_json(serde_json::json!({"error": "server_error"})),
            )
            .mount(&server)
            .await;
        let spec = tiktok(&format!("{}/token", server.uri()));
        let error = refresh(
            &fast_http(),
            &spec,
            &app(),
            &Secret::new("r-old".to_string()),
        )
        .await
        .expect_err("the refresh fails");
        assert_eq!(error.class, ErrorClass::Retryable, "{status}");
        assert_eq!(
            server.received_requests().await.expect("recorded").len(),
            1,
            "{status}: a rotating refresh token is spent by the first request"
        );
    }
}

#[tokio::test]
async fn a_bare_401_from_a_token_endpoint_is_not_a_dead_grant() {
    // No OAuth error code: the endpoint refused the client's authentication, which says nothing
    // about the member's grant, so it must not flag the account for reconnecting.
    for body in [
        serde_json::json!({}),
        serde_json::json!({"message": "Unauthorized"}),
    ] {
        let (error, count) = failing(401, body, &[]).await;
        assert_ne!(error.class, ErrorClass::AuthExpired, "{error}");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{error}");
        assert_eq!(error.status, Some(401));
        assert_eq!(count, 1);
    }
    // invalid_grant stays what it was
    let (error, _) = failing(400, serde_json::json!({"error": "invalid_grant"}), &[]).await;
    assert_eq!(error.class, ErrorClass::AuthExpired);
}

#[tokio::test]
async fn a_lifetime_sent_as_a_float_or_text_is_read() {
    for (raw, want) in [
        ("3600.0", Some(3600)),
        ("3599.9", Some(3599)),
        ("\"7200\"", Some(7200)),
        ("\"7200.5\"", Some(7200)),
        ("-5", None),
        ("null", None),
    ] {
        let server = MockServer::start().await;
        let body = format!(r#"{{"access_token":"a","expires_in":{raw}}}"#);
        Mock::given(any())
            .respond_with(ResponseTemplate::new(200).set_body_raw(body, "application/json"))
            .mount(&server)
            .await;
        let spec = google(&format!("{}/token", server.uri()));
        let grant = refresh(&fast_http(), &spec, &app(), &Secret::new("r".to_string()))
            .await
            .expect("a grant");
        assert_eq!(grant.expires_in, want, "{raw}");
    }
}

#[test]
fn a_grant_with_no_lifetime_is_not_valid_for_ever() {
    let now = Utc.with_ymd_and_hms(2026, 11, 18, 0, 0, 0).unwrap();
    let grant = |refresh_token: Option<&str>| TokenGrant {
        access_token: Secret::new("a".to_string()),
        refresh_token: refresh_token.map(|t| Secret::new(t.to_string())),
        expires_in: None,
        refresh_expires_in: None,
        scope: vec![],
        open_id: None,
    };
    // A refresh token is held: assume a short life so the token is renewed, never trusted for ever.
    let (_, meta) = grant(Some("r")).into_tokens(now, None);
    assert_eq!(
        meta.access_expires_at,
        Some(now + chrono::Duration::seconds(ASSUMED_ACCESS_LIFETIME_SECONDS as i64))
    );
    // Nothing to renew with: the platform never said, so the expiry stays unknown.
    let (_, meta) = grant(None).into_tokens(now, None);
    assert_eq!(meta.access_expires_at, None);
    // A stated lifetime is used as it is.
    let mut stated = grant(Some("r"));
    stated.expires_in = Some(120);
    let (_, meta) = stated.into_tokens(now, None);
    assert_eq!(
        meta.access_expires_at,
        Some(now + chrono::Duration::seconds(120))
    );
}

#[test]
fn the_state_is_random_and_verified_without_an_early_exit() {
    let a = generate_state();
    let b = generate_state();
    assert_eq!(a.len(), 32);
    assert_ne!(a, b, "two states are never the same");
    assert!(
        a.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._~".contains(&c)),
        "{a}"
    );
    assert!(verify_state(&a, &a));
    assert!(!verify_state(&a, &b));
    assert!(!verify_state(&a, &a[..31]), "a shorter state never matches");
    assert!(
        !verify_state(&a, &format!("{a}x")),
        "a longer state never matches"
    );
    assert!(!verify_state("", ""), "an empty state never matches");
}

#[tokio::test]
async fn a_pkce_exchange_without_the_verifier_is_refused_before_any_request() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"access_token": "a"})),
        )
        .mount(&server)
        .await;
    let mut spec = google(&format!("{}/token", server.uri()));
    spec.pkce = PkceMode::S256;
    let error = exchange_code(&fast_http(), &spec, &app(), REDIRECT, "CODE-1", None)
        .await
        .expect_err("no verifier");
    assert_eq!(error.code, "pkce_required");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.nothing_created());
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
    // with the verifier the code is traded and the verifier travels in the form
    let pkce = Pkce::generate();
    exchange_code(&fast_http(), &spec, &app(), REDIRECT, "CODE-1", Some(&pkce))
        .await
        .expect("traded");
    let form = form_of(&server.received_requests().await.expect("recorded")[0].body);
    assert_eq!(
        form.get("code_verifier").map(String::as_str),
        Some(pkce.verifier.expose().as_str())
    );
}
