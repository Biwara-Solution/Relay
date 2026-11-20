# Live tests

The live tests run the platform clients against the real services. They are **opt-in** and are
never run in CI: they sit behind the cargo feature `live`, every test is `#[ignore]`d, and every test
also needs `RELAY_LIVE=1` and the credentials of its platform in the environment. Without them a
forced run prints `skipped: ...` and passes, and touches no network.

Use a **throwaway account** on each platform. Credentials come from the environment only; nothing is
read from the repository and nothing is written to it except under `target/`.

## What each test does

| Platform | Test | Posts | Cleans up |
|---|---|---|---|
| YouTube | `youtube_private_upload_status_metrics_then_delete` | a small MP4, `private` | deletes the video |
| TikTok | `tiktok_self_only_upload_then_status` | a small MP4, `SELF_ONLY` | TikTok has no delete call: delete the post by hand |
| LinkedIn | `linkedin_text_post_state_metrics_then_delete` | a short text, PUBLIC for a few seconds (LinkedIn has no private member post) | deletes the post |
| Bluesky | `bluesky_post_read_metrics_repost_twice_then_delete` | a short text with a hashtag, and a repost twice (the second must find the first) | deletes the post and the repost |
| Instagram | `instagram_story_container_limit_metrics_publish_twice` | a **story** from a public JPEG URL (this client has no delete call; a story expires after 24 hours), then the same container published a second time | nothing to delete: the story expires by itself |
| Threads | `threads_text_post_container_limits_metrics_publish_twice_then_delete` | a short text with a topic tag, then the same container published a second time (the documentation does not say what happens: the run records it) | deletes every post it made (needs `threads_delete`; delete by hand if the call is refused) |

## Environment

| Variable | Used by | Holds |
|---|---|---|
| `RELAY_LIVE` | all | `1` to allow a live run |
| `RELAY_LIVE_YOUTUBE_ACCESS_TOKEN` | YouTube | an access token with `youtube.upload`, `youtube.readonly`, `youtube.force-ssl` |
| `RELAY_LIVE_YOUTUBE_VIDEO` | YouTube | the path of a small MP4 |
| `RELAY_LIVE_TIKTOK_ACCESS_TOKEN` | TikTok | an access token with `video.publish`, `video.upload`, `video.list` |
| `RELAY_LIVE_TIKTOK_VIDEO` | TikTok | the path of a small MP4 |
| `RELAY_LIVE_LINKEDIN_ACCESS_TOKEN` | LinkedIn | an access token with `openid profile w_member_social` |
| `RELAY_LIVE_LINKEDIN_AUTHOR` | LinkedIn | the member's `urn:li:person:...` |
| `RELAY_LIVE_LINKEDIN_VERSION` | LinkedIn | the REST API version, `YYYYMM` |
| `RELAY_LIVE_BLUESKY_HANDLE` | Bluesky | the handle |
| `RELAY_LIVE_BLUESKY_APP_PASSWORD` | Bluesky | an app password (never the account password) |
| `RELAY_LIVE_BLUESKY_SERVICE` | Bluesky | optional, default `https://bsky.social` |
| `RELAY_LIVE_INSTAGRAM_ACCESS_TOKEN` | Instagram | an Instagram Login user token of a throwaway **professional** account (Business or Creator, public) that is a tester of the app, with `instagram_business_basic`, `instagram_business_content_publish`, `instagram_business_manage_insights` |
| `RELAY_LIVE_INSTAGRAM_IMAGE` | Instagram | the **public https URL** of a small JPEG |
| `RELAY_LIVE_THREADS_ACCESS_TOKEN` | Threads | a Threads user access token of a throwaway **tester** account with `threads_basic`, `threads_content_publish`, `threads_manage_insights` (and `threads_delete`); a one-hour token is enough |

## Run one platform

```bash
RELAY_LIVE=1 RELAY_LIVE_BLUESKY_HANDLE=throwaway.bsky.social RELAY_LIVE_BLUESKY_APP_PASSWORD=... \
  cargo test --features live --test live bluesky -- --ignored --nocapture --test-threads=1
```

Type secrets into your own shell. Never put them in a file, a commit or a message.

## What comes out

- `target/live-fixtures/<platform>/<name>.json`: raw answers with every credential stripped
  (`sanitize` in `tests/live/recorder.rs`, tested in every normal `cargo test`). Read a file, then
  copy it to `tests/fixtures/<platform>/` if a test should use it.
- `target/live-findings.txt`: what the probes learned. Every finding is **UNCONFIRMED** until a
  person has read the run that produced it.

## Open questions the LinkedIn test probes

1. Are the comment scopes `w_member_social_feed` and `w_organization_social_feed` open to the app,
   or do they need LinkedIn's approval? The probe comments on a post that does not exist: `403`
   means the permission is missing, `404` or `422` means it is accepted.
2. Does reading a document answer `403` for the app? The probe reads a document that does not
   exist: `404` means the read is allowed.

Until a run answers them, the library keeps both behind opt-in or fallback and treats the answers as
unknown.
