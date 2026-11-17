//! N1 to N3: the authorize URL, the code exchange and the refresh.

use chrono::{Duration, TimeZone, Utc};
use relay::error::ErrorClass;
use relay::linkedin::errors::LinkedInEndpoints;
use relay::linkedin::oauth as linkedin;
use relay::oauth::OAuthApp;
use relay::secret::Secret;
use relay::token::{Credential, OAuthTokens, Refresher};
use wiremock::{MockServer, Request};

use crate::common::{error_answer, fake, fixture, json_answer, seen};
use crate::support::fast_http;

const REDIRECT: &str = "https://app.example/cb";

fn app() -> OAuthApp {
    OAuthApp {
        client_id: "cid-1".to_string(),
        client_secret: Secret::new("APP-SECRET-xyz".to_string()),
    }
}

fn is_token_call(request: &Request) -> bool {
    request.url.path() == "/oauth/v2/accessToken"
}

fn form_of(request: &Request) -> std::collections::BTreeMap<String, String> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

#[test]
fn q_n1_the_authorize_url_uses_space_scopes_and_page_scopes_only_when_asked() {
    let endpoints = LinkedInEndpoints::production();
    let member =
        linkedin::authorize_url(&endpoints, &app(), REDIRECT, false, "st4te").expect("url");
    assert_eq!(
        member,
        "https://www.linkedin.com/oauth/v2/authorization?response_type=code&client_id=cid-1\
         &redirect_uri=https%3A%2F%2Fapp.example%2Fcb\
         &scope=openid+profile+w_member_social+w_member_social_feed&state=st4te"
    );
    let pages = linkedin::authorize_url(&endpoints, &app(), REDIRECT, true, "st4te").expect("url");
    assert!(
        pages.contains(
            "&scope=openid+profile+w_member_social+w_member_social_feed\
             +r_organization_admin+w_organization_social+w_organization_social_feed&"
        ),
        "{pages}"
    );
    // PKCE is not documented for LinkedIn, so no challenge is sent.
    assert!(!member.contains("code_challenge"));
    assert!(!pages.contains("code_challenge"));
    assert_eq!(
        linkedin::scopes(false),
        vec![
            "openid",
            "profile",
            "w_member_social",
            "w_member_social_feed"
        ]
    );
}

#[tokio::test]
async fn q_n2_no_refresh_token_is_not_refreshable() {
    let server =
        fake(|r| is_token_call(r).then(|| json_answer(fixture("n2_token_no_refresh.json")))).await;
    let endpoints = LinkedInEndpoints::at(&server.uri());
    let grant = linkedin::exchange_code(&fast_http(), &endpoints, &app(), REDIRECT, "code-1")
        .await
        .expect("grant");
    assert!(grant.refresh_token.is_none());
    assert_eq!(grant.expires_in, Some(5_184_000));
    assert_eq!(grant.scope, vec!["openid", "profile", "w_member_social"]);

    let now = Utc.with_ymd_and_hms(2026, 11, 15, 10, 0, 0).unwrap();
    let (tokens, meta) = grant.into_tokens(now, None);
    assert!(!meta.refreshable);
    assert!(tokens.refresh_token.is_none());
    assert_eq!(
        meta.access_expires_at,
        Some(now + Duration::seconds(5_184_000))
    );
    assert_eq!(meta.refresh_expires_at, None);

    let seen = seen(&server).await;
    assert_eq!(seen.len(), 1);
    let form = form_of(&seen[0]);
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "code-1");
    assert_eq!(form["client_id"], "cid-1");
    assert_eq!(form["client_secret"], "APP-SECRET-xyz");
    assert_eq!(form["redirect_uri"], REDIRECT);
    assert!(!form.contains_key("code_verifier"));
}

#[tokio::test]
async fn q_n2_a_refresh_token_in_the_answer_makes_the_credential_refreshable() {
    let server =
        fake(|r| is_token_call(r).then(|| json_answer(fixture("n2_token_with_refresh.json"))))
            .await;
    let endpoints = LinkedInEndpoints::at(&server.uri());
    let grant = linkedin::exchange_code(&fast_http(), &endpoints, &app(), REDIRECT, "code-2")
        .await
        .expect("grant");
    let now = Utc.with_ymd_and_hms(2026, 11, 15, 10, 0, 0).unwrap();
    let (tokens, meta) = grant.into_tokens(now, None);
    assert!(meta.refreshable);
    assert_eq!(
        tokens.refresh_token.expect("held").expose(),
        "AQW-fixture-refresh-2"
    );
    assert_eq!(
        meta.refresh_expires_at,
        Some(now + Duration::seconds(31_536_000))
    );
}

#[tokio::test]
async fn q_n3_refresh_keeps_the_refresh_lifetime_and_sends_the_documented_form() {
    let server =
        fake(|r| is_token_call(r).then(|| json_answer(fixture("n3_refresh_ok.json")))).await;
    let endpoints = LinkedInEndpoints::at(&server.uri());
    let current = Credential::OAuth(OAuthTokens {
        access_token: Secret::new("old-access".to_string()),
        refresh_token: Some(Secret::new("AQW-fixture-refresh-2".to_string())),
        open_id: None,
    });
    let refresher = linkedin::refresher(fast_http(), &endpoints, app());
    let (next, meta) = refresher.refresh(&current).await.expect("refreshed");
    let Credential::OAuth(next) = next else {
        panic!("an OAuth credential");
    };
    assert_eq!(next.access_token.expose(), "AQV-fixture-access-3");
    assert_eq!(
        next.refresh_token.expect("kept").expose(),
        "AQW-fixture-refresh-2"
    );
    assert!(meta.refreshable);
    let now = fast_http().clock().now();
    // The refresh token's lifetime is the shortened one the answer states (30 000 000 s here),
    // not a fresh year.
    let expires = meta.refresh_expires_at.expect("refresh expiry");
    assert!((expires - now).num_seconds().abs_diff(30_000_000) < 30);
    let access = meta.access_expires_at.expect("access expiry");
    assert!((access - now).num_seconds().abs_diff(5_184_000) < 30);

    let seen = seen(&server).await;
    let form = form_of(&seen[0]);
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "AQW-fixture-refresh-2");
    assert_eq!(form["client_id"], "cid-1");
    assert_eq!(form["client_secret"], "APP-SECRET-xyz");
}

#[tokio::test]
async fn q_n3_a_400_on_refresh_is_auth_expired_and_leaks_nothing() {
    let server =
        fake(|r| is_token_call(r).then(|| error_answer(400, fixture("n3_refresh_invalid.json"))))
            .await;
    let endpoints = LinkedInEndpoints::at(&server.uri());
    let token = Secret::new("AQW-secret-refresh-token".to_string());
    let error = linkedin::refresh(&fast_http(), &endpoints, &app(), &token)
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::AuthExpired);
    assert_eq!(error.code, "invalid_request");
    assert_eq!(error.status, Some(400));
    let text = format!("{error} {error:?}");
    assert!(!text.contains("AQW-secret-refresh-token"));
    assert!(!text.contains("APP-SECRET-xyz"));
    assert_eq!(seen(&server).await.len(), 1);
}

#[tokio::test]
async fn q_n3_a_refused_app_is_not_a_refused_member() {
    let server =
        fake(|r| is_token_call(r).then(|| error_answer(401, fixture("n3_invalid_client.json"))))
            .await;
    let endpoints = LinkedInEndpoints::at(&server.uri());
    let token = Secret::new("AQW-x".to_string());
    let error = linkedin::refresh(&fast_http(), &endpoints, &app(), &token)
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "app_credentials_rejected");
}

#[tokio::test]
async fn q_n3_a_refresh_without_a_refresh_token_is_refused_locally() {
    let server = MockServer::start().await;
    let endpoints = LinkedInEndpoints::at(&server.uri());
    let current = Credential::OAuth(OAuthTokens {
        access_token: Secret::new("a".to_string()),
        refresh_token: None,
        open_id: None,
    });
    let error = linkedin::refresher(fast_http(), &endpoints, app())
        .refresh(&current)
        .await
        .expect_err("refused");
    assert_eq!(error.code, "not_refreshable");
    assert!(seen(&server).await.is_empty());
}
