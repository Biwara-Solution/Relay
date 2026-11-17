//! N5: the member behind the token and the pages they administer.

use relay::error::ErrorClass;
use relay::linkedin::identity::{OrgUrn, encode_component, is_urn};

use crate::common::{
    PERSON, api_at, error_answer, fake, fixture, happy, header, json_answer, matching, seen,
};

#[tokio::test]
async fn q_n5_userinfo_urn() {
    let server = happy().await;
    let person = api_at(&server.uri()).identity().await.expect("person");
    assert_eq!(person.sub, "782bbtaQ");
    assert_eq!(person.urn, "urn:li:person:782bbtaQ");
    assert_eq!(person.name.as_deref(), Some("John Doe"));
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].url.path(), "/v2/userinfo");
    assert_eq!(seen[0].method.as_str(), "GET");
}

#[tokio::test]
async fn q_n5_a_userinfo_without_sub_is_malformed() {
    let server = fake(|r| {
        (r.url.path() == "/v2/userinfo")
            .then(|| json_answer(fixture("n5_userinfo_without_sub.json")))
    })
    .await;
    let error = api_at(&server.uri()).identity().await.expect_err("no sub");
    assert_eq!(error.code, "userinfo_malformed");
}

#[tokio::test]
async fn q_n5_a_sub_that_is_not_an_id_is_malformed() {
    let server = fake(|r| {
        (r.url.path() == "/v2/userinfo").then(|| json_answer(r#"{"sub":"a:b/../c"}"#.to_string()))
    })
    .await;
    let error = api_at(&server.uri()).identity().await.expect_err("bad sub");
    assert_eq!(error.code, "userinfo_malformed");
}

#[tokio::test]
async fn q_n5_both_acl_field_names_are_read() {
    let first = fake(|r| {
        (r.url.path() == "/rest/organizationAcls")
            .then(|| json_answer(fixture("n5_acl_organization.json")))
    })
    .await;
    let orgs = api_at(&first.uri())
        .administered_organizations()
        .await
        .expect("orgs");
    assert_eq!(
        orgs,
        vec![
            OrgUrn("urn:li:organization:1234123".to_string()),
            OrgUrn("urn:li:organization:5555".to_string()),
        ]
    );
    let seen_first = seen(&first).await;
    assert_eq!(
        seen_first[0].url.query(),
        Some("q=roleAssignee&role=ADMINISTRATOR&state=APPROVED&count=50&start=0")
    );

    let second = fake(|r| {
        (r.url.path() == "/rest/organizationAcls")
            .then(|| json_answer(fixture("n5_acl_organization_target.json")))
    })
    .await;
    let orgs = api_at(&second.uri())
        .administered_organizations()
        .await
        .expect("orgs");
    assert_eq!(
        orgs,
        vec![OrgUrn("urn:li:organization:2414183".to_string())]
    );
    assert_eq!(orgs[0].id(), "2414183");
}

#[tokio::test]
async fn q_n5_acl_pages_are_followed_and_duplicates_and_brands_dropped() {
    let server = fake(|r| {
        if r.url.path() != "/rest/organizationAcls" {
            return None;
        }
        let page = if r.url.query().unwrap_or("").ends_with("start=0") {
            "n5_acl_page_one.json"
        } else {
            "n5_acl_page_two.json"
        };
        Some(json_answer(fixture(page)))
    })
    .await;
    let orgs = api_at(&server.uri())
        .administered_organizations()
        .await
        .expect("orgs");
    let ids: Vec<&str> = orgs.iter().map(OrgUrn::id).collect();
    assert_eq!(ids, vec!["111", "222", "444"]);
    let seen = seen(&server).await;
    assert_eq!(seen.len(), 2);
    assert!(
        seen[1]
            .url
            .query()
            .expect("query")
            .ends_with("count=50&start=50")
    );
}

#[tokio::test]
async fn q_n5_a_missing_scope_on_the_acl_is_access_denied_and_flags_nothing() {
    let server = fake(|r| {
        (r.url.path() == "/rest/organizationAcls")
            .then(|| error_answer(403, fixture("n11_403.json")))
    })
    .await;
    let error = api_at(&server.uri())
        .administered_organizations()
        .await
        .expect_err("refused");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.code, "access_denied");
    assert_eq!(error.status, Some(403));
}

#[tokio::test]
async fn q_n5_a_page_name_comes_from_the_lookup_and_a_403_is_no_name() {
    let server = happy().await;
    let org = OrgUrn("urn:li:organization:1234123".to_string());
    let name = api_at(&server.uri())
        .organization_name(&org)
        .await
        .expect("name");
    assert_eq!(name.as_deref(), Some("Devtestco"));
    let seen = seen(&server).await;
    assert_eq!(seen[0].url.path(), "/rest/organizationsLookup");
    assert_eq!(seen[0].url.query(), Some("ids=List(1234123)"));

    let denied = fake(|r| {
        (r.url.path() == "/rest/organizationsLookup")
            .then(|| error_answer(403, fixture("n11_403_bare.json")))
    })
    .await;
    let name = api_at(&denied.uri())
        .organization_name(&org)
        .await
        .expect("name");
    assert_eq!(name, None);
}

#[test]
fn urn_helpers() {
    assert!(is_urn(PERSON, "person"));
    assert!(!is_urn(PERSON, "organization"));
    assert!(!is_urn("urn:li:person:", "person"));
    assert!(!is_urn("urn:li:person:a b", "person"));
    assert!(!is_urn("urn:li:personx:ab", "person"));
    assert!(!is_urn("urn:li:person:ab/../c", "person"));
    assert_eq!(
        encode_component("urn:li:share:7000"),
        "urn%3Ali%3Ashare%3A7000"
    );
    assert_eq!(encode_component("a b/c?d=e&f"), "a%20b%2Fc%3Fd%3De%26f");
}

#[tokio::test]
async fn q_n5_requests_carry_no_stray_state() {
    let server = happy().await;
    let api = api_at(&server.uri());
    api.identity().await.expect("person");
    api.identity().await.expect("person");
    let seen = seen(&server).await;
    assert_eq!(matching(&seen, "GET", "/v2/userinfo").len(), 2);
    assert_eq!(header(&seen[0], "content-type"), None);
}
