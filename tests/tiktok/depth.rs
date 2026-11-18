//! Stage 5 depth: the post fields, the photo post, the inbox upload and the four connect scopes
//! (rows K14 to K21 of the plan). Everything talks to a local fake.

use relay::error::{ErrorClass, Phase};
use relay::rules::MediaFacts;
use relay::tiktok::creator::creator_info;
use relay::tiktok::inbox::{InboxVideoRequest, init_video as init_inbox_video};
use relay::tiktok::oauth::{SCOPES, TikTokEndpoints, UPLOAD_SCOPE, authorize_url};
use relay::tiktok::photo::{PhotoRequest, PostMode, init as init_photo};
use relay::tiktok::publish::{InitRequest, SourceInfo, init_video};
use relay::tiktok::rules::{
    Privacy, TikTokOptions, check_against_creator, check_inbox_video, check_photos, check_post,
    refusal_code,
};
use relay::tiktok::upload::{ChunkPlan, DEFAULT_CHUNK};
use serde_json::{Value, json};
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::support::fast_http;
use crate::{
    ACCESS, CLIENT_SECRET, REDIRECT, app, endpoints, fixture, header, json_response, token,
};

const PHOTO_PATH: &str = "/v2/post/publish/content/init/";
const INBOX_PATH: &str = "/v2/post/publish/inbox/video/init/";
const UPLOAD_URL: &str = "https://upload.tiktok-test.example/up/inbox?upload_id=SECRET-UP-9";

fn plan(size: u64) -> ChunkPlan {
    ChunkPlan::new(size, DEFAULT_CHUNK).expect("plan")
}

/// The upload address of a fake: on the fake's own origin, the only host a test can trust.
fn local_upload(server: &MockServer) -> String {
    format!("{}/up/inbox?upload_id=SECRET-UP-9", server.uri())
}

async fn serving(route: &str, status: u16, mut body: Value) -> MockServer {
    let server = MockServer::start().await;
    if body["data"]["upload_url"] == UPLOAD_URL {
        body["data"]["upload_url"] = Value::String(local_upload(&server));
    }
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(json_response(status, body))
        .mount(&server)
        .await;
    server
}

fn urls(count: usize) -> Vec<Url> {
    (0..count)
        .map(|i| Url::parse(&format!("https://app.example/api/pull/token-{i}")).expect("url"))
        .collect()
}

fn direct_photo(urls: &[Url]) -> PhotoRequest<'_> {
    PhotoRequest {
        mode: PostMode::Direct,
        title: Some("Title"),
        description: "Words",
        privacy: Some(Privacy::MutualFollowFriends),
        disable_comment: false,
        auto_add_music: true,
        brand_content_toggle: true,
        brand_organic_toggle: false,
        is_aigc: true,
        urls,
        cover_index: 0,
    }
}

fn inbox_photo(urls: &[Url]) -> PhotoRequest<'_> {
    PhotoRequest {
        mode: PostMode::Inbox,
        title: None,
        description: "",
        privacy: None,
        disable_comment: true,
        auto_add_music: false,
        brand_content_toggle: false,
        brand_organic_toggle: false,
        is_aigc: false,
        urls,
        cover_index: 0,
    }
}

async fn body_of(server: &MockServer, index: usize) -> Value {
    let seen = server.received_requests().await.expect("recorded");
    serde_json::from_slice(&seen[index].body).expect("json body")
}

// ---- K14: the fields of a video post ---------------------------------------------------------

#[tokio::test]
async fn q_k14_post_info_fields() {
    let server = serving(
        "/v2/post/publish/video/init/",
        200,
        crate::init_answer(UPLOAD_URL),
    )
    .await;
    let options = TikTokOptions {
        privacy: Privacy::PublicToEveryone,
        disable_comments: true,
        disable_duet: false,
        disable_stitch: true,
        branded_content: true,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    };
    init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "caption \u{1F600}",
            options: &options,
            plan: plan(8 * 1024 * 1024),
        },
    )
    .await
    .expect("init");
    assert_eq!(
        body_of(&server, 0).await["post_info"],
        json!({
            "title": "caption \u{1F600}",
            "privacy_level": "PUBLIC_TO_EVERYONE",
            "disable_duet": false,
            "disable_stitch": true,
            "disable_comment": true,
            "brand_content_toggle": true,
            "brand_organic_toggle": false,
            "is_aigc": false
        })
    );
}

#[tokio::test]
async fn q_k14_private_account_server_overrides_are_not_our_business() {
    // For a private account TikTok switches duet and stitch off on its own side (D, CI). The
    // creator's choices drive the form only: what was approved is sent as it is.
    let server = serving(
        "/v2/post/publish/video/init/",
        200,
        crate::init_answer(UPLOAD_URL),
    )
    .await;
    let options = TikTokOptions {
        privacy: Privacy::SelfOnly,
        disable_comments: false,
        disable_duet: false,
        disable_stitch: false,
        branded_content: false,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    };
    init_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InitRequest {
            title: "x",
            options: &options,
            plan: plan(8 * 1024 * 1024),
        },
    )
    .await
    .expect("init");
    let post_info = &body_of(&server, 0).await["post_info"];
    assert_eq!(post_info["privacy_level"], "SELF_ONLY");
    assert_eq!(post_info["disable_duet"], false);
    assert_eq!(post_info["disable_stitch"], false);
    assert_eq!(post_info["disable_comment"], false);
}

// ---- K15: the refusals, all before init -------------------------------------------------------

fn video_facts(duration_ms: u64) -> Vec<MediaFacts> {
    vec![MediaFacts {
        mime: "video/mp4".to_string(),
        byte_size: 6 * 1024 * 1024,
        width: None,
        height: None,
        duration_ms: Some(duration_ms),
    }]
}

fn good_options() -> Value {
    json!({
        "privacy": "SELF_ONLY",
        "disableComments": true,
        "disableDuet": true,
        "disableStitch": true,
        "brandedContent": false,
        "ownBrand": false,
        "aiGenerated": false,
        "consentGiven": true
    })
}

fn with(changes: &[(&str, Value)]) -> Value {
    let mut options = good_options();
    for (key, value) in changes {
        options[*key] = value.clone();
    }
    options
}

#[tokio::test]
async fn q_k15_refusals_before_init() {
    // The creator answers; no init route exists on the fake. Every refusal below must come
    // from our own rules, so the only request that ever reaches the fake is the creator query.
    let server = serving(
        "/v2/post/publish/creator_info/query/",
        200,
        fixture("k5_creator_info_ok.json"),
    )
    .await;
    let creator = creator_info(&fast_http(), &endpoints(&server), &token())
        .await
        .expect("creator info");

    let video = video_facts(30_000);
    // (what was refused, the options, audited): refused by the options themselves
    let option_cases = [
        (
            "no privacy chosen",
            json!({ "consentGiven": true }),
            true,
            "tiktokChoose",
        ),
        (
            "no consent",
            with(&[("consentGiven", json!(false))]),
            true,
            "tiktokConsent",
        ),
        (
            "branded content cannot be private",
            with(&[("brandedContent", json!(true))]),
            true,
            "tiktokBranded",
        ),
        (
            "an unaudited app cannot post publicly",
            with(&[("privacy", json!("PUBLIC_TO_EVERYONE"))]),
            false,
            "tiktokUnaudited",
        ),
    ];
    for (name, options, audited, rule) in option_cases {
        let violation = check_post("hi", &video, &options, audited).expect_err(name);
        assert_eq!(violation.name, rule, "{name}");
    }

    // refused by what the creator allows right now
    let chosen = |privacy: Privacy, duet: bool, stitch: bool| TikTokOptions {
        privacy,
        disable_comments: true,
        disable_duet: duet,
        disable_stitch: stitch,
        branded_content: false,
        own_brand: false,
        ai_generated: false,
        consent_given: true,
    };
    let creator_cases = [
        (
            "a privacy the creator does not offer",
            chosen(Privacy::FollowerOfCreator, true, true),
            30_000,
            "privacy_unavailable",
        ),
        (
            "an interaction the creator turned off stays off",
            chosen(Privacy::SelfOnly, true, false),
            30_000,
            "interaction_disabled",
        ),
        (
            "a video longer than the creator may post",
            chosen(Privacy::SelfOnly, true, true),
            301_000,
            "video_too_long",
        ),
    ];
    for (name, options, duration_ms, code) in creator_cases {
        let refused = check_against_creator(&options, &creator, duration_ms, true).expect_err(name);
        assert_eq!(refused, code, "{name}");
    }
    assert_eq!(
        check_against_creator(
            &chosen(Privacy::SelfOnly, true, true),
            &creator,
            30_000,
            true
        ),
        Ok(())
    );

    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1, "only the creator query was ever sent");
    assert!(seen[0].url.path().ends_with("/creator_info/query/"));
}

// ---- K16: photo posts -------------------------------------------------------------------------

#[tokio::test]
async fn q_k16_photo_init_body_exact() {
    let server = serving(PHOTO_PATH, 200, fixture("depth_photo_init_ok.json")).await;
    let list = urls(3);
    let mut request = direct_photo(&list);
    request.cover_index = 1;
    let id = init_photo(&fast_http(), &endpoints(&server), &token(), &request)
        .await
        .expect("photo init");
    assert_eq!(id.as_str(), "p_pub_url~v2.987654321");

    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        format!("Bearer {ACCESS}")
    );
    assert_eq!(
        body_of(&server, 0).await,
        json!({
            "media_type": "PHOTO",
            "post_mode": "DIRECT_POST",
            "post_info": {
                "title": "Title",
                "description": "Words",
                "privacy_level": "MUTUAL_FOLLOW_FRIENDS",
                "disable_comment": false,
                "auto_add_music": true,
                "brand_content_toggle": true,
                "brand_organic_toggle": false
            },
            "source_info": {
                "source": "PULL_FROM_URL",
                "photo_cover_index": 1,
                "photo_images": [
                    "https://app.example/api/pull/token-0",
                    "https://app.example/api/pull/token-1",
                    "https://app.example/api/pull/token-2"
                ]
            },
            "is_aigc": true
        })
    );
}

#[tokio::test]
async fn q_k16_auto_add_music_only_direct() {
    let server = serving(PHOTO_PATH, 200, fixture("depth_photo_init_ok.json")).await;
    let list = urls(1);
    // inbox: the field is refused here and never reaches TikTok
    let mut request = inbox_photo(&list);
    request.auto_add_music = true;
    let error = init_photo(&fast_http(), &endpoints(&server), &token(), &request)
        .await
        .expect_err("refused");
    assert_eq!(error.code, "inbox_direct_only_field");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.nothing_created());
    assert!(error.status.is_none());
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );

    // direct: sent
    let direct = direct_photo(&list);
    init_photo(&fast_http(), &endpoints(&server), &token(), &direct)
        .await
        .expect("direct");
    assert_eq!(
        body_of(&server, 0).await["post_info"]["auto_add_music"],
        true
    );
}

#[tokio::test]
async fn q_k16_inbox_photo_uses_video_upload_scope() {
    // The inbox flow is `MEDIA_UPLOAD` and carries none of the Direct Post fields; which scope
    // pays for it (`video.upload`) is asked at every connect (K21) and checked by the adapter.
    let server = serving(PHOTO_PATH, 200, fixture("depth_photo_init_ok.json")).await;
    let list = urls(2);
    let mut request = inbox_photo(&list);
    request.title = Some("Inbox title");
    init_photo(&fast_http(), &endpoints(&server), &token(), &request)
        .await
        .expect("inbox photo");
    assert_eq!(
        body_of(&server, 0).await,
        json!({
            "media_type": "PHOTO",
            "post_mode": "MEDIA_UPLOAD",
            "post_info": { "title": "Inbox title" },
            "source_info": {
                "source": "PULL_FROM_URL",
                "photo_cover_index": 0,
                "photo_images": [
                    "https://app.example/api/pull/token-0",
                    "https://app.example/api/pull/token-1"
                ]
            },
            "is_aigc": false
        })
    );
    assert_eq!(UPLOAD_SCOPE, "video.upload");
}

#[tokio::test]
async fn q_k16_photo_requests_are_refused_locally() {
    let server = serving(PHOTO_PATH, 200, fixture("depth_photo_init_ok.json")).await;
    let list = urls(2);
    let long_title = "t".repeat(91);
    let long_description = "d".repeat(4001);
    let emoji_title = "\u{1F600}".repeat(46); // 92 UTF-16 units
    let thirty_six = urls(36);
    let insecure = vec![Url::parse("http://app.example/api/pull/x").expect("url")];
    let by_address = vec![Url::parse("https://203.0.113.9/api/pull/x").expect("url")];
    let none: Vec<Url> = Vec::new();

    let mut cover = direct_photo(&list);
    cover.cover_index = 2;
    let mut title = direct_photo(&list);
    title.title = Some(&long_title);
    let mut emoji = direct_photo(&list);
    emoji.title = Some(&emoji_title);
    let mut description = direct_photo(&list);
    description.description = &long_description;
    let mut no_privacy = direct_photo(&list);
    no_privacy.privacy = None;
    let mut inbox_privacy = inbox_photo(&list);
    inbox_privacy.privacy = Some(Privacy::SelfOnly);
    let mut inbox_brand = inbox_photo(&list);
    inbox_brand.brand_organic_toggle = true;
    let cases = vec![
        ("none", direct_photo(&none), "invalid_photo_count"),
        ("36", direct_photo(&thirty_six), "invalid_photo_count"),
        ("http", direct_photo(&insecure), "invalid_photo_url"),
        ("an address", direct_photo(&by_address), "invalid_photo_url"),
        ("cover", cover, "invalid_cover_index"),
        ("title", title, "photo_title_too_long"),
        ("emoji title", emoji, "photo_title_too_long"),
        ("description", description, "photo_description_too_long"),
        ("privacy", no_privacy, "privacy_required"),
        ("inbox privacy", inbox_privacy, "inbox_direct_only_field"),
        ("inbox brand", inbox_brand, "inbox_direct_only_field"),
    ];

    for (name, request, code) in cases {
        let error = init_photo(&fast_http(), &endpoints(&server), &token(), &request)
            .await
            .expect_err(name);
        assert_eq!(error.code, code, "{name}");
        assert_eq!(error.class, ErrorClass::RuleRefused, "{name}");
        assert!(error.status.is_none(), "{name}");
        let text = format!("{error} | {error:?}");
        assert!(!text.contains("token-"), "{name}: an address in an error");
    }
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );

    // the limits themselves pass: 90 units and 35 pictures
    let ninety = "t".repeat(90);
    let thirty_five = urls(35);
    let mut limit = direct_photo(&thirty_five);
    limit.title = Some(&ninety);
    limit.cover_index = 34;
    init_photo(&fast_http(), &endpoints(&server), &token(), &limit)
        .await
        .expect("the limits are allowed");
}

#[tokio::test]
async fn q_k17_url_ownership_unverified_is_a_refusal_not_unknown() {
    let server = serving(
        PHOTO_PATH,
        403,
        fixture("depth_error_url_ownership_unverified.json"),
    )
    .await;
    let list = urls(1);
    let error = init_photo(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &direct_photo(&list),
    )
    .await
    .expect_err("refused");
    assert_eq!(error.code, "url_ownership_unverified");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert_eq!(error.status, Some(403));
    assert_eq!(error.phase, Phase::Commit);
    assert!(error.nothing_created(), "TikTok answered a refusal");
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1);
}

#[tokio::test]
async fn photo_init_5xx_is_one_request_and_unknown_with_no_id() {
    let server = serving(PHOTO_PATH, 500, fixture("depth_error_internal.json")).await;
    let list = urls(1);
    let error = init_photo(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &direct_photo(&list),
    )
    .await
    .expect_err("a server error");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
    assert!(!error.nothing_created(), "TikTok may already hold the post");
    assert_eq!(
        server.received_requests().await.expect("recorded").len(),
        1,
        "a photo init is never repeated"
    );
}

#[tokio::test]
async fn photo_init_errors_have_their_classes() {
    for (status, name, class, code) in [
        (
            403,
            "depth_error_pending_share.json",
            ErrorClass::RateLimited,
            "spam_risk_too_many_pending_share",
        ),
        (
            400,
            "depth_error_app_version.json",
            ErrorClass::RuleRefused,
            "app_version_check_failed",
        ),
        (
            401,
            "k5_error_401_access_token_invalid.json",
            ErrorClass::AuthExpired,
            "access_token_invalid",
        ),
        (
            403,
            "k6_init_error_unaudited.json",
            ErrorClass::RuleRefused,
            "unaudited_client_can_only_post_to_private_accounts",
        ),
    ] {
        let server = serving(PHOTO_PATH, status, fixture(name)).await;
        let list = urls(1);
        let error = init_photo(
            &fast_http(),
            &endpoints(&server),
            &token(),
            &direct_photo(&list),
        )
        .await
        .expect_err(name);
        assert_eq!(error.code, code, "{name}");
        assert_eq!(error.class, class, "{name}");
    }
}

#[tokio::test]
async fn an_answer_without_a_publish_id_is_malformed_and_unknown() {
    let server = serving(
        PHOTO_PATH,
        200,
        json!({ "data": {}, "error": { "code": "ok", "message": "", "log_id": "x" } }),
    )
    .await;
    let list = urls(1);
    let error = init_photo(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &direct_photo(&list),
    )
    .await
    .expect_err("malformed");
    assert_eq!(error.code, "init_answer_malformed");
    assert_eq!(error.class, ErrorClass::OutcomeUnknown);
}

// ---- K18: the files of a photo post -----------------------------------------------------------

fn image(mime: &str, bytes: u64) -> MediaFacts {
    MediaFacts {
        mime: mime.to_string(),
        byte_size: bytes,
        width: None,
        height: None,
        duration_ms: None,
    }
}

#[test]
fn q_k18_never_mixed_and_png_is_converted_not_refused() {
    // a PNG is accepted by the rules because the service converts it; a GIF cannot be
    assert!(check_photos("hi", &[image("image/png", 3_000_000)]).is_ok());
    assert!(check_photos("hi", &[image("image/jpeg", 3_000_000)]).is_ok());
    assert!(check_photos("hi", &[image("image/webp", 3_000_000)]).is_ok());
    assert!(check_photos("", &[image("image/png", 3_000_000)]).is_ok());
    let gif = check_photos("hi", &[image("image/gif", 1000)]).expect_err("gif");
    assert_eq!(gif.name, "tiktokPhotoFormat");
    let avif = check_photos("hi", &[image("image/avif", 1000)]).expect_err("avif");
    assert_eq!(avif.name, "tiktokPhotoFormat");

    let mixed = [image("image/jpeg", 1000), image("video/mp4", 1000)];
    assert_eq!(
        check_photos("hi", &mixed).expect_err("mixed").name,
        "imagesOrVideo"
    );
    let thirty_six: Vec<MediaFacts> = (0..36).map(|_| image("image/jpeg", 1000)).collect();
    let too_many = check_photos("hi", &thirty_six).expect_err("36");
    assert_eq!(too_many.name, "maxImages");
    assert_eq!(too_many.param("limit"), Some("35"));
    let thirty_five: Vec<MediaFacts> = (0..35).map(|_| image("image/jpeg", 1000)).collect();
    assert!(check_photos("hi", &thirty_five).is_ok());

    // a WebP over 20 MiB cannot be converted and is too big; a PNG of that size can
    let webp = check_photos("hi", &[image("image/webp", 21 * 1024 * 1024)]).expect_err("webp");
    assert_eq!(webp.name, "imageTooBig");
    assert!(check_photos("hi", &[image("image/png", 21 * 1024 * 1024)]).is_ok());

    // the description of a photo post is 4000 units, not the video title's 2200
    assert!(check_photos(&"x".repeat(4000), &[image("image/jpeg", 1000)]).is_ok());
    let long = check_photos(&"x".repeat(4001), &[image("image/jpeg", 1000)]).expect_err("long");
    assert_eq!(long.name, "tooLong");
    assert_eq!(long.param("limit"), Some("4000"));

    // and a post of videos and photos is refused by the video check as well
    assert_eq!(
        check_post("hi", &[image("image/png", 1000)], &good_options(), true)
            .expect_err("a video post with a picture")
            .name,
        "tiktokPhoto"
    );
}

#[test]
fn the_refusal_codes_of_the_new_rules_are_fixed_words() {
    assert_eq!(refusal_code("tiktokPhotoFormat"), "invalid_media");
    assert_eq!(refusal_code("imagesOrVideo"), "invalid_media");
    assert_eq!(refusal_code("tiktokPhotoNotReady"), "photo_not_ready");
    assert_eq!(refusal_code("tiktokInboxScope"), "scope_missing");
}

// ---- K19: the inbox upload --------------------------------------------------------------------

#[tokio::test]
async fn q_k19_inbox_video_body_has_no_post_info() {
    let mut answer = fixture("depth_inbox_init_ok.json");
    answer["data"]["upload_url"] = Value::String(UPLOAD_URL.to_string());
    let server = serving(INBOX_PATH, 200, answer).await;
    let response = init_inbox_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InboxVideoRequest {
            source_info: SourceInfo::file_upload(&plan(25 * 1024 * 1024)),
        },
    )
    .await
    .expect("inbox init");
    assert_eq!(response.publish_id, "v_inbox_file~v2.555000111");
    assert_eq!(response.upload_url.expose(), &local_upload(&server));
    assert!(
        !format!("{response:?}").contains("SECRET-UP-9"),
        "the upload URL is a secret"
    );
    let seen = server.received_requests().await.expect("recorded");
    assert_eq!(seen.len(), 1);
    assert_eq!(
        header(&seen[0], "authorization"),
        format!("Bearer {ACCESS}")
    );
    assert_eq!(
        body_of(&server, 0).await,
        json!({
            "source_info": {
                "source": "FILE_UPLOAD",
                "video_size": 26_214_400,
                "chunk_size": 10_485_760,
                "total_chunk_count": 2
            }
        }),
        "the inbox flow has no post_info at all"
    );
}

#[tokio::test]
async fn q_k19_pending_share_cap_is_rate_limited() {
    let server = serving(INBOX_PATH, 403, fixture("depth_error_pending_share.json")).await;
    let error = init_inbox_video(
        &fast_http(),
        &endpoints(&server),
        &token(),
        &InboxVideoRequest {
            source_info: SourceInfo::file_upload(&plan(6 * 1024 * 1024)),
        },
    )
    .await
    .expect_err("capped");
    assert_eq!(error.code, "spam_risk_too_many_pending_share");
    assert_eq!(error.class, ErrorClass::RateLimited);
    assert_eq!(error.phase, Phase::Upload);
    assert!(error.nothing_created());
    assert_eq!(server.received_requests().await.expect("recorded").len(), 1);
}

#[tokio::test]
async fn the_inbox_init_has_the_classes_of_the_direct_init() {
    for (status, name, class) in [
        (
            401,
            "k5_error_401_access_token_invalid.json",
            ErrorClass::AuthExpired,
        ),
        (429, "k5_error_429_rate_limit.json", ErrorClass::RateLimited),
        (
            400,
            "k6_init_error_invalid_param.json",
            ErrorClass::RuleRefused,
        ),
    ] {
        let server = serving(INBOX_PATH, status, fixture(name)).await;
        let error = init_inbox_video(
            &fast_http(),
            &endpoints(&server),
            &token(),
            &InboxVideoRequest {
                source_info: SourceInfo::file_upload(&plan(6 * 1024 * 1024)),
            },
        )
        .await
        .expect_err(name);
        assert_eq!(error.class, class, "{name}");
    }
}

#[test]
fn the_inbox_video_check_has_no_caption_and_no_post_fields() {
    let video = video_facts(30_000);
    assert!(check_inbox_video(&video).is_ok());
    assert_eq!(check_inbox_video(&[]).expect_err("none").name, "needsVideo");
    let mut two = video_facts(1000);
    two.push(video_facts(1000).remove(0));
    assert_eq!(check_inbox_video(&two).expect_err("two").name, "oneVideo");
    let mut unknown = video_facts(1000);
    unknown[0].duration_ms = None;
    assert_eq!(
        check_inbox_video(&unknown).expect_err("unknown").name,
        "lengthUnknown"
    );
    assert_eq!(
        check_inbox_video(&[image("image/jpeg", 1000)])
            .expect_err("picture")
            .name,
        "imagesOrVideo"
    );
}

// ---- K21: every connect asks for all four scopes ----------------------------------------------

#[test]
fn q_k21_every_connect_requests_all_four_scopes() {
    assert_eq!(
        SCOPES,
        [
            "user.info.basic",
            "video.publish",
            "video.list",
            "video.upload"
        ]
    );
    let url = authorize_url(&TikTokEndpoints::default(), &app(), REDIRECT, "st4te").expect("url");
    assert!(
        url.contains("&scope=user.info.basic%2Cvideo.publish%2Cvideo.list%2Cvideo.upload&"),
        "{url}"
    );
    assert!(!url.contains(CLIENT_SECRET));
}
