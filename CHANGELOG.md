# Changelog

Relay follows [semantic versioning](https://semver.org) from its first release. While it is 0.x, a
minor release may break the API; every break is listed under **Breaking changes**.

## 0.1.1 (2026-12-23)

A security release. No API changes.

### Security

- `serde_json` 1.0.157 (from 1.0.154): RUSTSEC-2026-0649, RUSTSEC-2026-0650 (a crafted JSON document could overflow the stack) and RUSTSEC-2026-0659. `serde` 1.0.230 and `pin-project-lite` 0.2.19 replace yanked releases. Relay pins exact versions, so a service that uses it can only take these fixes by moving to this release.

## 0.1.0 (2026-11-30)

The first public release, under the MIT License. It lists everything since the crate was extracted
from the Social-Network service (commit cbb48cd).

### Added since the first live round (2026-11-20)

- Relay is open source under the MIT License (`LICENSE`), with public documentation (`README.md`, `docs/guide.md`, `docs/platforms.md`), the API reference on GitHub Pages, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`, issue and pull request templates, the Relay mark and the Biwara Solution brand assets (`assets/brand/`).

- `Prepared::measured`, `with_conversion` and `with_metadata`: build the as-is and the converted result outside Relay (the struct is `#[non_exhaustive]`).

- `telegram`: a Telegram Bot API client (no OAuth: the bot token, checked before it goes into the URL path and redacted from every error). `Telegram::send_message`, `send_media` (photo, video, animation, audio, voice, document; by file id, URL or upload), `send_album` (2 to 10 items, uploads with `attach://`), `edit_message_text`, `edit_message_caption`, `delete_message`, `copy_message`, inline keyboards, `answer_callback_query`, `get_me`, `get_updates` (long polling), `set_webhook` / `delete_webhook` / `webhook_info`, `get_file` and `download_file` (up to 1 MiB), `webhook::verify_secret_token` and `parse_update`, `escape_html` and `escape_markdown_v2`, and the error reader (a 429 sets the error's `retry_after`, a migrated group names its new id). Not verified live; the error descriptions of the 400, 401, 403 and 409 answers are not on the pages read, so errors are classified by status.

- Review fixes (all Meta clients, X): `Hint::Unknown` (a temporary or unknown Graph error is an unknown outcome while committing, so nothing is posted twice); every id is checked before it goes into a path (`id_invalid`); `credential_from_grant` and `REFRESH_SKEW` for Threads and Instagram Login; a failed code exchange is not retryable; `Facebook::publish_reel` returns `ReelFailure` (with the video id) and `Facebook::get_video` reads a Reel; carousel video items are awaited; `ChainFailure::outcome_unknown`; X reads a gone post as unavailable, weighs characters like X and treats a dead refresh token as a reconnect.

- `x`: an X (Twitter) API v2 client. OAuth 2.0 with PKCE and Basic client authentication (`X::authorize_url`, `exchange_code`, `refresh_token`, `refresher` for the `TokenManager`, `discover`); `create_post` (text, reply, media, poll, reply settings; checked by `check_post`, sent once), `publish_thread` (a chain of replies that reports which posts were made), `delete_post`; `upload_media` (the v2 chunked flow with status polling); `get_post` and `fetch_post_metrics` (public metrics); the error reader for X's two error shapes. Not verified live; quote posts are Enterprise-only and not offered; the refresh-token rotation, the exact token lifetime and how links count against 280 characters were not in the documentation read.

- `facebook`: a Facebook Pages client. `Facebook::pages` (the Pages of a token with their Page tokens and tasks), `publish` (text, link, one photo, several photos, video by URL, scheduled; checked by `check_post` first, sent once), `publish_reel` (start, hand Meta the URL, finish, wait until published; the upload URL must be on a Meta host), `delete_post`, `get_post`, `recent_posts` (paged), comments (`list_comments`, `create_comment`, `hide_comment`, `delete_comment`), `fetch_post_metrics` (views, reach, reactions, comments, shares), and the Pages error table. Not verified live; the insights metric list after Meta's 2026 deprecations and the maximum photos per post were not found in the documentation.

- `whatsapp`: a WhatsApp Business Platform (Cloud API) client, messaging rather than publishing. `WhatsApp::send` (text, template with body, header and button parameters, image, video, document, audio or voice note, sticker, location, reaction, reply buttons, list; a media link or an id; a reply context), checked against the documented limits before any request (`check_message`) and never repeated; `mark_read` with the typing indicator; media (`upload_media` as multipart, `media_info`, `download_media` up to 1 MiB, `delete_media`); templates (`check_template`, `create_template`, `list_templates`, `get_template`, `delete_template`); `phone_number` (name and quality);  `whatsapp::webhook` (the handshake and signature of `meta::webhook`, and `parse` of a notification into inbound messages and delivery statuses with `dedupe_key`, typed image, video, audio, document, sticker, template reply, reaction and location messages, and template status and quality notifications); the Cloud API error table (`whatsapp::errors`). Not verified live; the inbound contacts payload and the send shapes of currency, date_time and media-header template parameters are not in the documentation read and are passed through as raw JSON.

- `instagram`: Unified login (the only model a newer Meta app can use): `InstagramEndpoints::unified()` (graph.facebook.com), `UNIFIED_SCOPES`, `discover_account` (profile by Instagram user id) and `connected_accounts` (accounts reached through the Pages of the token). Publishing, reading and the numbers are the same calls. Not verified live.

- `threads`: a Threads client. OAuth with the two-step code exchange (a one-hour token traded for a
  60-day one) and a self-refreshing token (`Threads::refresher`, for the `TokenManager`); publishing
  through a container (`publish`, `create_container`, `container_status`, `publish_container`,
  `wait_until_ready`; a carousel of 2 to 20 items; reply control, topic tag, link card, quote); media
  is passed as a public URL; reading a post, the newest posts, the daily limits
  (`publishing_limit`), the numbers of a post, deleting a post; local checks (`check_post`, `rules`).
  An unknown outcome of the publish carries the container (`PublishFailure::container_id`).
- `threads::SCOPE_DELETE` is asked at connect (`threads_delete`, needed to delete a post);
  `publishing_limit` answers the post figures alone when the token may not read the reply or delete figures;
  the module text records that publishing a container twice answered the same post id.
- `threads`, library gaps closed after comparing with other social SDKs: a crash-safe save hook
  (`ContainerSink`, `publish_saved`: the container id is kept before the publish); thread chains
  (`publish_chain`, with the posts made so far returned on a failure); `repost`; polls, text
  attachments (up to 10,000 characters), GIFs, ghost posts, reply approvals, location, spoiler and AI
  flags on `ThreadsPost`; reading replies and conversations with cursors (`list_replies`,
  `list_conversation`, `list_pending_replies`), `hide_reply`, `approve_reply`; account insights
  (`fetch_account_metrics`: views, likes, replies, reposts, quotes, link clicks, followers).
- `meta::webhook`: the Meta webhook handshake (`verify_challenge`) and signature check
  (`verify_signature`, HMAC-SHA256 of the raw body under the app secret, constant time).- `instagram`: an Instagram client (Instagram API with Instagram Login), tested against a local fake
  only. OAuth with the two-step code exchange and a self-refreshing 60-day token (`refresher`);
  publishing an image, a reel, a story or a carousel through a container (`publish`, `publish_saved`
  with the same save hook as Threads, `create_container`, `container_status`, `publish_container`,
  `wait_until_ready`); reading a media and the newest media, the publishing limit
  (`publishing_limit`, read and never assumed) and the numbers of a post; the error table of the
  publishing subcodes (retry the same container, make a new one, or stop). `meta::PublishWait` is
  shared with Threads (`threads::PublishWait` is the same type).- `meta`: the Graph API error reader shared by the Meta platforms.
- `docs/design/meta-platforms.md`: findings and the design for Instagram and WhatsApp.
- A live test for Threads (`RELAY_LIVE_THREADS_ACCESS_TOKEN`).
### Breaking changes

- `TokenStore::require_reauth(account, code, expected_revision)` takes the revision the refusal was
  seen on; a store must ignore the flag when its stored revision is newer.
- `bluesky::repost::create` returns `RepostOutcome` (`Created` or `AlreadyReposted`) instead of
  `CreatedPost`, and lists the account's reposts before it writes.
- `#[non_exhaustive]` on the error, status and outcome enums (`ErrorClass`, `Phase`, `Hint`, `Seen`,
  `TokenError`, `StoreError`, `Claim`, `MediaError`, `LengthKind`, `UploadOutcome`, `UploadProgress`,
  `VideoStatus`, `VideoReady`, `PostState`, `RecordReading`, `PublishStatus`, `PlanError`,
  `ConvertError`, `PdfError`, `MetricsReading`, `FacetFeature`) and on the result structs
  `CreatedPost`, `SessionInfo`, `GrantedScopes`, `InitResponse`, `Person`, `Prepared`: a `match` needs a
  wildcard arm and a struct cannot be built with a struct expression outside the crate.
- `FacetFeature` gains `Tag` and `Mention`.
- `Prepared` gains `carries_metadata`.
- A video that is still processing (LinkedIn, Bluesky) is `Retryable` (it was a refusal), and the
  default wait is 60 polls, 5 seconds apart (it was 12).
- `scope_not_authorized` (TikTok) is a refusal (it was `AuthExpired`).
- A server error (5xx other than 501) in the Commit phase is always `OutcomeUnknown`, whatever the
  platform hint says.
- A bare `401` from a token endpoint is `RuleRefused` (it was `AuthExpired`).
- A code exchange or a refresh is no longer repeated by the HTTP layer.
- `ManagerConfig::default().refresh_timeout` is 45 s (it was 15 s).
- An S256 code exchange without the PKCE verifier is refused.
- TikTok's `init` refuses an upload address that is not on a TikTok host, and `upload_chunks`
  refuses an address that is not https (or loopback http).
- A passthrough image is held to the policy's `max_pixels`.
- The `tokio` features of the library are only `time`: a consumer that relied on Relay to enable the
  runtime, macros, net, fs or sync features of Tokio must enable them itself.

### Added

- `TokenManager::force_refresh`, `oauth::generate_state`, `oauth::verify_state`.
- A float or text `expires_in` is read; a missing one is 3600 s when a refresh token is held.
- `tiktok::upload::upload_video` with `UploadTaskSink`, `UploadTask`, `UploadFailure`: the
  `publish_id` is saved before the first byte and carried by every failure.
- `youtube::YouTube::resume_upload`; `exchange_code` checks the upload scope (`scope_missing`);
  quota errors carry `retry_after` until midnight Pacific Time (`youtube::errors::quota_resets_in`).
- `imaging::convert_clean` and `imaging::carries_metadata`.
- `bluesky::facets::{tag_facets, mention_candidates, mention_facets, text_facets}` and
  `PostRecord::with_mentions`; a link ends at the first non-ASCII character.
- `redact` replaces all secrets in one pass (it could grow the text without bound).
- One example per platform, `docs/api/` (public API snapshot, semver result), the cargo feature
  `live` with the opt-in live tests and the fixture recorder, `fuzz/` with five fuzz targets,
  `deny.toml` and the CI workflow.
