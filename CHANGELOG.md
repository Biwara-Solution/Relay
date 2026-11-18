# Changelog

Changes since `main` (commit cbb48cd). Relay is 0.1.0 with one consumer, so breaking changes are made
in place; each one is listed here. Nothing is released or tagged yet.

## Breaking changes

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

## Added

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
