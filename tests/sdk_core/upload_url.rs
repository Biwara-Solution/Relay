//! Which upload addresses taken from a platform's answer may receive the access token.

use relay::error::{ErrorClass, Phase};
use relay::http::{UPLOAD_URL_UNTRUSTED, is_trusted_upload_url, untrusted_upload_url};

const YOUTUBE: &str = "https://www.googleapis.com";
const LINKEDIN: &str = "https://api.linkedin.com";

#[test]
fn the_platforms_own_hosts_are_trusted() {
    for url in [
        "https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&upload_id=X",
        "https://youtubeupload.googleapis.com/upload/youtube/v3/videos?upload_id=X",
        "https://googleapis.com/u",
    ] {
        assert!(is_trusted_upload_url(url, YOUTUBE), "{url}");
    }
    for url in [
        "https://www.linkedin.com/dms-uploads/D4E10AQ/uploaded-image?sau=X",
        "https://api.linkedin.com/mediaUpload/x",
    ] {
        assert!(is_trusted_upload_url(url, LINKEDIN), "{url}");
    }
}

#[test]
fn another_host_http_a_port_userinfo_or_an_ip_address_is_not() {
    for url in [
        "http://www.googleapis.com/u",
        "https://www.googleapis.com.evil.example/u",
        "https://evilgoogleapis.com/u",
        "https://evil.example/www.googleapis.com",
        "https://www.googleapis.com@evil.example/u",
        "https://user:pw@www.googleapis.com/u",
        "https://user@www.googleapis.com/u",
        "https://www.googleapis.com:8443/u",
        "https://127.0.0.1/u",
        "https://[::1]/u",
        "https://2130706433/u",
        "https://169.254.169.254/latest",
        "ftp://www.googleapis.com/u",
        "/session/only/a/path",
        "not a url",
        "",
    ] {
        assert!(!is_trusted_upload_url(url, YOUTUBE), "{url}");
    }
    let evil = "https://www.linkedin.com.evil.example/u";
    assert!(!is_trusted_upload_url(evil, LINKEDIN));
    let google = "https://www.googleapis.com/u";
    assert!(!is_trusted_upload_url(google, LINKEDIN));
}

#[test]
fn a_configured_origin_is_trusted_only_as_that_exact_origin() {
    let fake = "http://127.0.0.1:4000";
    assert!(is_trusted_upload_url(
        "http://127.0.0.1:4000/session/s1",
        fake
    ));
    for url in [
        "http://127.0.0.1:4001/session/s1",
        "https://127.0.0.1:4000/session/s1",
        "http://localhost:4000/session/s1",
        "http://user:pw@127.0.0.1:4000/session/s1",
        "https://www.googleapis.com/u",
    ] {
        assert!(!is_trusted_upload_url(url, fake), "{url}");
    }
}

#[test]
fn the_refusal_is_not_sent_and_carries_no_address() {
    let error = untrusted_upload_url("youtube", Phase::Upload);
    assert_eq!(error.code, UPLOAD_URL_UNTRUSTED);
    assert_eq!(error.code, "upload_url_untrusted");
    assert_eq!(error.class, ErrorClass::RuleRefused);
    assert!(error.nothing_created());
    assert!(!error.message.contains("http"));
}
