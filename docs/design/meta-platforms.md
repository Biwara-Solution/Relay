# Instagram, Threads and WhatsApp in Relay: findings and design

Status: research and proposal, nothing implemented. Facts were read from Meta's and Zernio's public
documentation on 2026-11-20. Each fact names its source; anything that was not read is listed in
"Not verified" and must be confirmed before code depends on it.

## 1. How the aggregators do it

Zernio (zernio.com) is a hosted service in front of the **official** Meta APIs. It does not use any
private endpoint.

- Account connection is the platform's own OAuth: `GET /v1/connect/{platform}` returns an `authUrl`
  (for WhatsApp, the Meta Embedded Signup dialog `facebook.com/v21.0/dialog/oauth`), the user
  approves, Zernio stores the token. WhatsApp runs as a Meta Tech Provider on the official WhatsApp
  Business Platform. Meta errors are passed through in `platformError`.
  (https://zernio.com/llms.txt, https://docs.zernio.com/platforms/whatsapp)
- Almost everything else Zernio sells is **service logic around** the API, not API access:
  scheduling and queues, an `Idempotency-Key` plus content-hash duplicate check (409
  `duplicate_content` within 24 h), media hosting (`/v1/media/presign` returns a public URL),
  per-account daily and hourly publish caps of its own, signed and retried webhooks, a unified inbox,
  analytics sync, billing. (https://docs.zernio.com/posts/create-post, https://docs.zernio.com/webhooks)
- Its public shapes are small: a post is `platforms[{platform, accountId, platformSpecificData}]`
  with `mediaItems[{type,url}]`; Threads uses `threadItems` (each item a reply in the thread);
  Instagram uses `contentType` (documented: `story`); WhatsApp starts a conversation with a template
  (`POST /v1/inbox/conversations`).

**What this means for Relay.** Relay is a stateless leaf crate (no database, no queue, no scheduler).
So Relay copies Zernio's *API knowledge* (flows, limits, error handling, the idempotency lesson) and
leaves the *service parts* to the caller. Reverse engineering here means reading Meta's official
documentation. The private Instagram and WhatsApp Web endpoints that some libraries use are out:
WhatsApp's own platform page says "Using unauthorized third-party tools is prohibited", and they get
accounts banned.

## 2. Instagram (official Instagram Platform)

Sources: https://developers.facebook.com/documentation/instagram-platform/overview and the
content-publishing and reference pages beneath it.

Three setups exist. The docs call **Unified Login** recommended for new integrations; Instagram Login
and Facebook Login are for existing integrations.

| Setup | Host | Token | Scopes |
|---|---|---|---|
| Instagram Login | `graph.instagram.com` | Instagram user token | `instagram_business_*` |
| Unified Login | `graph.facebook.com` | Business Integration System User token | `instagram_*` |
| Facebook Login | `graph.facebook.com` | Page or user token (the pages disagree) | `instagram_*` + `pages_read_engagement` |

**Auth (Instagram Login)**: authorize at `https://www.instagram.com/oauth/authorize`
(`client_id`, `redirect_uri`, `response_type=code`, `scope`, `state`); code valid 1 h, single use.
`POST https://api.instagram.com/oauth/access_token` gives a 1 h token. `GET
graph.instagram.com/access_token?grant_type=ig_exchange_token` gives a 60-day token. Refresh with
`grant_type=ig_refresh_token` once the token is at least 24 h old and not expired; each refresh adds
60 days; an expired token cannot be refreshed. There is no separate refresh token: the access token
refreshes itself.

**Publish**: `POST /{ig-id}/media` creates a container (`image_url`, or `media_type=VIDEO|REELS|STORIES`
with `video_url`, `caption` up to 2200 chars, `alt_text`, `share_to_feed`, `collaborators`,
`cover_url`, `user_tags`), `GET /{container}?fields=status_code` polls
(`IN_PROGRESS`, `FINISHED`, `ERROR`, `EXPIRED`, `PUBLISHED`; once a minute for at most 5 minutes),
`POST /{ig-id}/media_publish?creation_id=` publishes and returns the media id. A carousel is children
containers (`is_carousel_item=true`) plus a parent (`media_type=CAROUSEL`, `children=`); reels cannot
be children. Containers expire after 24 h.

**Media must be at a public URL** that Meta fetches. JPEG only for images (8 MB, aspect 4:5 to
1.91:1). Reels: MOV/MP4, H264/HEVC, 3 s to 15 min, 300 MB. Resumable upload exists but the page says
"Only for apps that have implemented Facebook Login for Business".

**Limits**: the daily publishing cap is documented as 50 on three pages and the live
`content_publishing_limit` field (`quota_total`), and as 100 on one page. Read the quota at runtime
(`GET /{ig-id}/content_publishing_limit`); do not hard-code it. 400 containers per 24 h. Calls per
24 h = 4800 x impressions.

**Errors** (https://developers.facebook.com/documentation/instagram-platform/instagram-graph-api/reference/error-codes):
retry: `2207003`, `2207001`, `2207032`, `2207008`, `2207027` (media not ready, wait for FINISHED);
new container: `2207020` (expired), `2207005`, `2207053`; refuse: `2207042` (daily limit),
`2207050` (account restricted), `2207051` (spam), `2207009`, `2207004`, `2207010`, `2207026`,
`2207052`, `2207040`, `2207028`. Auth: a reused or bad code gives OAuthException 400; Unified Login
says "stop retrying and ask your client to connect again". Partial success on publish
(`config_issue`, `caption_add_on_attachment_status`) means the media **is** published.

**Metrics**: `GET /{media-id}/insights?metric=...&period=...` (`views`, `reach`, `likes`, `comments`,
`saved`, `shares`, `total_interactions`, `reposts`; story metrics only for 24 h; stories under 5
viewers return error 10).

**Access**: Standard Access works for accounts with a role on the app. Everything else needs App
Review plus Business Verification. Test accounts must be public. Reviewers need a screen recording
per permission.

## 3. Threads

Sources: https://developers.facebook.com/documentation/threads/overview, `.../posts`,
`.../get-started/long-lived-tokens`, `.../insights`, the changelog.

- Host `graph.threads.com` (the docs also allow `graph.threads.net`), version `v1.0`.
  Authorize at `https://threads.com/oauth/authorize` with the **Threads** app id (not the Meta app id).
  Scope `threads_basic` is required; publishing needs `threads_content_publish`.
- Tokens: `POST graph.threads.com/oauth/access_token` (1 h), `GET /access_token?grant_type=th_exchange_token`
  (60 days), `GET /refresh_access_token?grant_type=th_refresh_token` (at least 24 h old, not expired;
  +60 days). Permission grants last 90 days; for private profiles the user must re-grant.
- Publish: `POST /{user}/threads` (`media_type` TEXT, IMAGE, VIDEO or CAROUSEL; `text` up to 500
  characters, counted in UTF-8 bytes for emoji; `image_url`, `video_url`) then `POST
  /{user}/threads_publish` with `creation_id`. The docs advise about 30 s between the two. Status:
  `GET /{container}?fields=status,error_message` (`IN_PROGRESS`, `FINISHED`, `PUBLISHED`, `ERROR`,
  `EXPIRED`). Carousel 2 to 20 children. Also `reply_to_id`, `reply_control`, `quote_post_id`,
  `link_attachment`, `topic_tag`, `poll_attachment`, `alt_text`, `auto_publish_text` (text posts skip
  the publish step), `is_ghost_post`, text attachments up to 10,000 characters. More than 5 links
  fails at container creation (`THREADS_API__LINK_LIMIT_EXCEEDED`, since 2025-12-22).
  `POST /{id}/repost`, `DELETE /{id}`.
- Limits: 250 published posts, 1,000 replies, 100 deletions per rolling 24 h; read them with
  `GET /{user}/threads_publishing_limit`.
- Insights: `GET /{media}/insights` (`views`, `likes`, `replies`, `reposts`, `quotes`, `shares`) and
  `GET /{user}/threads_insights`; needs `threads_manage_insights`.
- Access: testers (Roles > Threads Tester) can use any permission. Everyone else needs App Review
  and a published app. Before Advanced Access, posting works only for testers.
- Media: JPEG or PNG 8 MB; video MOV/MP4 up to 300 s and 1 GB. Media must be at a public URL.

## 4. WhatsApp (Business Platform, Cloud API)

This is **messaging, not publishing**, so it does not fit the post-and-read shape of the other
clients. Sources: https://developers.facebook.com/documentation/business-messaging/whatsapp/ pages
`access-tokens`, `messages/send-messages`, `webhooks/overview`, `support/error-codes`, `pricing`.

- Send: `POST https://graph.facebook.com/v27.0/{phone-number-id}/messages` with
  `{messaging_product:"whatsapp", recipient_type, to, type, <type>:{...}}`. Response gives the
  `wamid`. A 200 only means accepted; delivery arrives later by webhook. Message TTL 30 days.
- Auth: a System User token (long-lived, scopes `business_management`,
  `whatsapp_business_management`, `whatsapp_business_messaging`) for your own number, or a Business
  Integration System User token from Embedded Signup for onboarded customers. The system user needs
  access to both the WhatsApp account and the Messaging account or calls return error 200.
- 24-hour service window: free-form messages only inside it; outside it only approved templates.
  Opt-in is required. Pricing is per delivered message (since 2025-07-01).
- Webhooks: `messages` field carries inbound messages and delivery statuses; retried with
  decreasing frequency for up to 7 days, so **duplicates happen** and the consumer must dedupe
  (key suggestion: wamid plus status).
- Limits: 80 messages/s per number by default, pair limit 1 message per 6 s to one user (error
  131056), 250 templates per account. Back-off advice: retry after 4^X seconds.
- Errors: re-auth `190`, `0`, `200`, `3`, `10`; retry `130429`, `131056`, `80007`, `4`, `2`, `131016`,
  `133004`, `131000`, `2494100`, `131057`; refuse `131047` (window closed, send a template),
  `131049`, `131050`, `130403`, `131026`, `131048`, `131064`, `132007`, `132015`, `132016`, `368`,
  `130497`, `131031`, `131051`; fix the request `100`, `131008`, `131009`, `132000`, `132001`,
  `132012`, `131052`, `131053`, `133010`. Meta's page says to key handling on `code`, not titles.

## 5. What is different from the four existing clients

1. **Media is fetched by Meta from a public URL** (Instagram, Threads). Relay's `MediaSource` streams
   bytes to the platform. Needed: a caller-supplied hosting step, for example a trait
   `PublicMediaUrl { fn url_for(&self, media) -> Result<Url, MediaError> }`, with no hosting in
   Relay. The container is created with that URL and Meta's fetch failures (`2207052`,
   `FAILED_DOWNLOADING_VIDEO`) are refusals that depend on the file or the URL.
2. **Container, poll, publish** is a three-call flow. Container creation is `Prepare` (nothing
   posted). `media_publish` and `threads_publish` are the `Commit` phase: a timeout there is
   `OutcomeUnknown`. Reconciliation is possible because the container's status becomes `PUBLISHED`;
   ask Meta before re-publishing the same container.
3. **Self-refreshing tokens**: Instagram and Threads refresh the access token with itself, no refresh
   token. `TokenManager` already has a refresher hook and a revision compare-and-swap; the refresher
   for these two sends the current access token. Refresh must not run before the token is 24 h old.
4. **Quotas are readable**: `content_publishing_limit` and `threads_publishing_limit`. Relay should
   expose them as a read call and map the daily-limit errors to `RuleRefused` with a `retry_after`
   (like YouTube's midnight-Pacific rule, but a rolling 24 h window).
5. **WhatsApp has a webhook and a window**: needs a webhook verifier (the challenge handshake and
   the signature check), an event parser, and a pure `service_window_open(last_user_message, now)`
   helper. Relay stays stateless, so the caller stores the last inbound time.
6. **Error envelope**: Meta's `{error:{message,type,code,error_subcode,fbtrace_id}}`; Instagram
   publishing codes live in `error_subcode`. One shared reader for all three.

## 6. Proposed layout (follows the existing modules)

```
src/threads/    mod.rs oauth.rs publish.rs status.rs metrics.rs errors.rs rules.rs
src/instagram/  mod.rs oauth.rs publish.rs status.rs metrics.rs errors.rs rules.rs
src/whatsapp/   mod.rs send.rs template.rs webhook.rs errors.rs rules.rs
src/meta.rs     shared: Graph error reader, container-status reading, publishing-limit read
```

Each gets: typed requests and results, `#[non_exhaustive]` outcome enums, error classification into
`ErrorClass` with `Phase`, wiremock fakes (a strict fake of the container state machine, as done for
TikTok's upload host), fixtures, an example, entries in `docs/api/`, and an opt-in live test in
`tests/live/`.

**Suggested order**: Threads first (text posts need no media hosting; it exercises tokens, containers,
limits and the commit-phase handling). Then Instagram (adds the public-URL trait, reels, carousels).
Then WhatsApp (different shape: send, template send, webhook verify and parse).

## 7. Decisions needed from the owner

1. **Instagram login model.** Recommendation: **Instagram Login** (`graph.instagram.com`, no
   Facebook Page, self-refreshing 60-day token, matches Threads). Unified Login is the docs' stated
   recommendation for new work but needs system-user token management that was not read.
2. **Media hosting.** Recommendation: Relay takes a public URL from the caller through a trait and
   hosts nothing.
3. **WhatsApp scope.** Recommendation: send (text, template, media), mark-as-read, webhook verify and
   parse, error classification. Leave Embedded Signup, template creation and number purchase to a
   later phase.
4. **Meta app and accounts for live tests.** A Meta developer app with Threads and Instagram use
   cases, Instagram and Threads tester accounts (Instagram test accounts must be public), and a
   WhatsApp test number. Posting before App Review works only for testers on the app. Live tests
   follow the existing rule: the owner types every secret.
5. **Graph version.** The docs show v27.0; make it a configurable field with that default.

## 8. Not verified

Do not code against these until read:

- WhatsApp: the webhook challenge handshake (`hub.verify_token`) and the signature header
  (`X-Hub-Signature-256`) algorithm, the status payload shape, template create and list endpoints and
  variable syntax, per-type send bodies (template, image, interactive, reaction, mark-as-read),
  media upload and size limits, messaging-limit tiers, Embedded Signup.
- Instagram: the Unified Login token refresh (Business Integration System User API), the comments
  edge, webhooks, the permissions reference. Conflicts to settle against the live quota field: daily
  cap 50 versus 100, carousel 10 versus 20 items, Facebook Login token type (Page versus user).
- Threads: an error-code table and the format of a rate-limit error were not found; polls, text
  attachments, reply-management and webhooks pages were not read; the scope list on the authorize
  page omits `threads_delete`, `threads_location_tagging` and `threads_share_to_instagram` that other
  pages use.
- Zernio: its Instagram, Threads, connecting-accounts (scopes), error-handling and Node SDK pages were
  not read, and whose Meta app it uses for Instagram and Threads is not stated.

## 9. Threads: what the live round showed (2026-11-20)

A throwaway tester account, a token from the app's token generator, the opt-in live test
(`tests/live/threads.rs`). Read by a person; one run.

- **Confirmed:** `discover` (`GET /me`), a text post with a topic tag (container, status, publish), the
  status of the container after the publish (`PUBLISHED`), reading the post back (`media_type`
  `TEXT_POST`, `topic_tag`, `permalink`, `timestamp`), and the post's numbers (`views`, `likes`,
  `replies`, `reposts`, `quotes`, all `0`; the `views` metric is described as "in development").
- **Meta's error envelope is confirmed for Threads:** a refused call answered HTTP 403 and
  `{"error":{...,"code":10}}`, read as `meta_10` ("Application does not have permission for this
  action").
- **Publishing the same container twice is safe.** `threads_publish` called a second time with one
  container answered `Ok` with the **same post id**. The SDK now documents that, after an unknown
  outcome, the caller publishes the container again and gets the id.
- **A token needs the permission for each field it asks.** The limit call that also asked for the
  delete figures was refused as a whole with `meta_10`; the token from the generator did not carry
  `threads_delete`. `publishing_limit` now falls back to the post figures when that happens. The same
  token could not delete the post (`meta_10`): a delete needs a token that carries `threads_delete`,
  which the dashboard offers as an app permission (added to the scopes asked at connect).
- **Not yet seen:** the real answer of `threads_publishing_limit` for the post figures, the error of
  a reached daily limit, the shape of an expired-token answer, a video and a carousel post, replies.

## 10. Scope decision and the library roadmap (2026-11-20)

The owner chose **library gaps only**: Relay stays a leaf crate. Scheduling, queues, media hosting,
the inbox, billing and the hosted OAuth callback stay in the Social-Network service that uses Relay.
What was added to close the gap with other social SDKs, Threads first:

- **Done (Threads):** the save hook and thread chains, repost, polls, text attachments, GIFs, ghost
  posts, reply approvals, location, spoiler and AI flags, reading replies and conversations, hiding
  and approving replies, account insights, and the shared Meta webhook handshake and signature check.
- **Not done (Threads):** mentions, keyword search and profile discovery (they need Meta review),
  Instagram Story sharing as its own call, token debugging (it needs the app secret in the call),
  webhook event parsing (the payload shapes were not read), oEmbed.
- **Next:** Instagram (Instagram Login, containers, reels, stories, carousels, insights), then
  WhatsApp (send, templates, webhook parse), then Facebook Pages and the other platforms in the
  order the service needs them.

## 11. Instagram: built, not yet checked live (2026-11-20)

`src/instagram/` follows Threads (Instagram Login, `graph.instagram.com`, v27.0): OAuth with the
two-step exchange and the self-refreshing token, containers for an image, a reel, a story and a
carousel, the wait, the save hook, the limit read, the numbers. 42 tests against a local fake.

Open points that only a live run settles, and the choices made meanwhile:
- the **carousel size** (the pages say 10 and 20): 10 is used;
- the **daily limit** (50 or 100): it is read from `content_publishing_limit`, never kept;
- **a second `media_publish` of one container**: not tried, so the client never does it and the notes
  tell the caller not to until the live test has answered;
- whether the retry subcodes arrive with an HTTP 4xx (the class is corrected after the call) or 5xx;
- the exact shape of `status` on an `ERROR` container (a subcode is searched for in the text);
- story and reel insights, which differ from feed insights (the full set falls back to the common one).

The live test publishes a **story** because this client has no delete call (the Instagram permission list names instagram_manage_contents, \
story expires by itself after 24 hours. It needs a public JPEG URL, a professional public account that
is a tester of the app, and an Instagram Login token.

### 11.1 What the Meta dashboard showed when the Instagram use case was added (2026-11-20)

Adding "Manage messaging & content on Instagram" to the test app (created with the Threads use case)
worked without a conflict. For a **new** app the dashboard offers only **"API setup with Unified login"**
and **"API setup with Facebook login"**. There is no "API setup with Instagram login" page, so the
Instagram Login model that `src/instagram/` is built on (`graph.instagram.com`, an Instagram app id,
the `instagram_business_*` scopes) has no visible setup here, although the use case's permission list
does contain those `instagram_business_*` permissions next to the `instagram_*` ones.

- **Unified login needs a business portfolio** ("Business portfolio selection is mandatory to use the
  Instagram API setup with Unified login").
- The overview page lists Unified Login as the model recommended for new integrations: host
  `graph.facebook.com`, a Business Integration System User token, `instagram_*` permission names.

So the client may need a Unified Login variant (another host, token and scope set), or the Instagram
Login page has to be found. Decide after a business portfolio exists and the Unified login setup page
has been read. `instagram_manage_contents` (delete posts) exists for the Facebook Login model.

### 11.2 Unified login variant (2026-11-20)

Meta states that the Instagram Login setup is not available for newer apps; the app can only use Unified login (Facebook Login for Business, a system-user token that never expires, `instagram_*` scopes, graph.facebook.com). The client gained `InstagramEndpoints::unified()`, `UNIFIED_SCOPES`, `discover_account` and `connected_accounts`; the container, status, publish, read and insights calls are unchanged. There is no code exchange or refresh for it: the system-user token is generated in the dashboard. Not verified live: whether the insights metrics, `content_publishing_limit` and the error subcodes answer the same on the Facebook host.

## 12. WhatsApp: built, not checked live (2026-11-21)

`src/whatsapp/` (`mod.rs`, `send.rs`, `webhook.rs`, `errors.rs`, `rules.rs`), 25 tests against a local fake. Scope as decided in section 7: send, template send, mark read, webhook handshake, signature and parse, error classes. Embedded Signup, template creation and listing, media upload and number management are left for later.

Read on 21 Nov 2026: the send pages for every message type, mark-as-read and typing indicator, contextual replies, the webhook overview, create-endpoint and the `messages`, `text`, `interactive`, `unsupported` and `status` references, the error-code table, the throughput and messaging-limit pages and the template overview and components.

Findings that changed the plan:

- The error table has no HTTP status column and says to build on `code`; `error_subcode` is no longer returned. Transient codes (`131016`, `131057`, `133004`) come as a plain `400`, so the class is corrected after the call (`errors::retag`). `131000` (unknown) while sending is an unknown outcome.
- The webhook may omit the phone number: a user with a username has only a business-scoped id (`from_user_id`, `recipient_user_id`), so both are carried.
- The first business-initiated tier is 250 unique users per 24 hours, then 2,000 (the page lists no 1K tier). Throughput is 80 messages per second per number, up to 1,000 on automatic upgrade; the pair limit figure was not found (code `131056`).
- A `marketing` template can be held back with `131049`; from February 2027 the page says `131066` replaces it for some cases (not classified yet).

Not verified, left as raw JSON or unclassified on purpose:

- Send-side shapes of `currency`, `date_time` and header media template parameters, and the payload of a quick-reply template button: `TemplateParam::Raw` carries them.
- Inbound `image`, `audio`, `video`, `document`, `sticker`, `button`, `reaction`, `location` and `contacts` shapes (`InboundKind::Other` keeps the raw message), and the `message_template_status_update` webhook.
- Whether the signature is over the raw bytes (assumed) and whether a send answers differently for a number not yet on WhatsApp.
- Error `131030` and the pair-limit rate.

Live check needs a WhatsApp Business Account with a test number from the Meta dashboard (the "API setup" page gives a free test number and a 24-hour token), a recipient number added to the allowed list, and the user types the token. It is not set up: the Meta account is currently restricted (section 11.2).

## 13. Facebook Pages: built, not checked live (2026-11-21)

`src/facebook/` (`mod.rs`, `pages.rs`, `publish.rs`, `read.rs`, `errors.rs`), 22 tests against a local fake. Needs a **Page access token** (`GET /me/accounts`), the member's Page tasks (`CREATE_CONTENT` to publish, `MODERATE` for comments, `ANALYZE` for insights) and the permissions `pages_show_list`, `pages_read_engagement`, `pages_manage_posts`, `pages_manage_engagement`, `read_insights`.

Findings that shaped the client:

- The impressions metrics were deprecated on 2025-06-15 and 2025-11-15; the client asks for `post_media_view`, `post_total_media_view_unique`, `post_reactions_by_type_total` and `post_clicks`. Meta announced one more batch for 2026-06-15 whose list was not found.
- The documentation disagrees about the scheduling window (10 minutes to 30 days, 75 days, 6 months, or 29 days for Reels), so only the 10-minute lower bound is checked.
- The Pages overview says Page tokens expire while the Login guide says a Page token made from a long-lived user token does not: the token is treated as expiring and an expired one is `AuthExpired`.
- A Reel has three steps and its post id is not in the answer; the client waits on the video status and returns the video id. The upload URL from the start step is only followed when it is on a `facebook.com` host.
- A `5xx` while publishing is an unknown outcome: read `recent_posts` before posting again (Meta also refuses a duplicate in a row, `506`).

Not verified: the maximum number of photos in one post, the message length limit, error `220`, the resumable-upload route for local video files (the client takes a public URL), whether `DELETE` of a post needs more than the Page token (one summary said "only select developers", not confirmed), and every live answer. Live check needs a Page you administer, a user token with the permissions above (the user types it) and, for the Unified-login Instagram route, the same Page linked to the Instagram account: not set up while the Meta account is restricted.

### 12.1 WhatsApp round two (2026-11-21)

Added `media.rs`, `templates.rs` and `number.rs`, and typed the inbound payloads and the template notifications in `webhook.rs` (40 tests in all). Read on 21 Nov 2026: the media pages and media API reference, the template API reference, `templates/components` and `template-management`, the `message_template_status_update`, `message_template_quality_update`, `phone_number_quality_update`, `account_update` and `account_alerts` webhook pages, and the inbound `image`, `audio`, `video`, `document`, `sticker`, `button`, `reaction`, `location` and `contacts` pages.

Decisions and findings:

- The shared HTTP layer reads at most 1 MiB of an answer, so `download_media` refuses a larger file with `media_too_large_for_inline_download`; `media_info` gives the URL (valid 5 minutes) and the size, and the caller downloads big files with the URL and the token. A streaming download in `Http` would lift this.
- Template list filters: only `status` (lower case) is documented; none by name, language or category is offered. Variables are positional only; editing a template and header media (`header_handle` of the Resumable Upload API) are not offered.
- The `phone_number_quality_update` webhook is about throughput and tier changes, not the quality rating; it is not typed. `account_update` and `account_alerts` are not typed either (their shapes were read, nothing consumes them yet).
- Inbound media ids expire after 7 days, uploaded ones after 30; the signature remains unverified over raw bytes.

Not verified: every live answer, the send shape of a quick-reply payload, `referral`, and the `contacts` message (kept raw).

## 14. X (Twitter): built, not checked live (2026-11-21)

`src/x/` (`mod.rs`, `oauth.rs`, `post.rs`, `media.rs`, `read.rs`, `errors.rs`, `rules.rs`), 23 tests against a local fake. This section sits in the Meta design note only because the three clients were built in one round.

Findings that shaped the client:

- **Cost and access.** The pages read describe pay-per-use credits and Enterprise; the Free, Basic and Pro tiers are not there. A post is $0.015 and **$0.20 when it carries a URL**; a post read is $0.005; an empty balance blocks requests. Rate limits per 15 minutes: 100 posts per user (10,000 per day per app), 50 deletes, 900 post reads per user, 500 media uploads per user.
- **Quote posts are Enterprise-only** (the create-post page), so `quote_tweet_id` is not offered. A thread is a chain of replies; there is no thread endpoint.
- **The create call answers 201** and the delete call 200 with `{"data":{"deleted":true}}`.
- **The shared OAuth core could not be used for the token calls:** it always puts the client secret in the form body, while a confidential X client authenticates with an HTTP Basic header. The X module makes its own token calls and uses the shared `Pkce`, `authorize_url` and `TokenGrant`.
- The authorization code lives **30 seconds**.
- The docs now call the field list `post.fields`; whether `tweet.fields` still works was not confirmed. Only public metrics are mapped (`impression_count` as views, `reply_count`, `repost_count`, `bookmark_count`); `non_public_metrics` and `organic_metrics` have no field list on the pages read.
- A `200` can carry an `errors` array for a partial failure; the calls read the `data` they need.

Not verified: the refresh-token rotation (the answer's token is stored, else the old one is kept), the exact `expires_in`, the token-exchange body and the Basic header format (standard assumed), a user-token revoke endpoint, error texts for a duplicate post, a post that is too long and an expired token (none is matched by text), how links and emoji count against the 280 characters (a link is estimated at 23), the Premium length limit (`long_text` leaves it to X), v1.1 media upload, and every live answer. Live check needs a developer app with OAuth 2.0 and the `offline.access` and `media.write` scopes, credits on the account, and the user types the token and the client secret.

### 12.2 Independent review of the WhatsApp client (2026-11-21)

A fresh reviewer (no access to the reasoning) read `src/whatsapp/` and found, and these are fixed:

- **A credential could be sent to a non-Meta host.** The media-URL check was a text prefix test on the API origin and a hand-made host split, so `https://graph.facebook.com.evil.example/` and a `\@` URL passed and `download_media` would have sent the bearer token there. The same flaw was in the Reel upload-URL check of the Facebook client. Both now use `meta::is_meta_url`, which parses the URL, rejects user info, requires https on 443 and a dot-boundary suffix, and trusts a local fake only by its exact origin.
- Meta serves WhatsApp media from `lookaside.fbsbx.com` (from memory, to be confirmed by one live `media_info` answer); `fbsbx.com` is now on the list.
- `download_media` accepted a `3xx` (redirects are never followed) as a file and ignored the `sha256` Meta gives. It now needs a `2xx` and checks the hash.
- Error `131064` (template-violation limit, do not retry) was classified as rate limited; it is a refusal.
- `TemplateCategory::Authentication` is removed: Meta generates an authentication template's body and needs a one-time-password button, which the client cannot build.
- Template webhook dedupe keys now include the notification time, so a template that goes `APPROVED`, `PAUSED`, `APPROVED` is not collapsed.
- Template variables must be exactly `{{1}}` (no spaces, signs or leading zeros), quick-reply buttons must be grouped, reply-button ids must be unique, and the multipart boundary is random and absent from the content.

Not changed: a URL button with an example but no variable is not refused (the reviewer's rule came from memory), `hub.challenge` must be answered as `text/plain` by the HTTP caller, and the BSUID field names (`from_user_id`, `user_id`, `recipient_user_id`) rest on the documentation pages read.

## 15. Independent review of Facebook, Instagram, Threads and X (2026-11-21)

Four fresh reviewers read the four clients without access to the reasoning and checked them against the official documentation. Fixed (each with a regression test):

**Shared**

- **A "maybe" is not "nothing created".** Graph answers a publish with code `1` (unknown), code `2` (temporary) or `is_transient: true` after the post may exist, and Instagram's retry subcodes (`2207001`, `2207003`, `2207008`, `2207027`, `2207032`, `2207020`, `2207053`) say the same. They fell through to a plain `400`, which the class table reads as a refusal, so a caller trusting `nothing_created()` would post twice. There is a new `Hint::Unknown`: retryable before the commit, **unknown outcome while committing**.
- **Ids in paths.** `page_id`, `post_id`, `object_id`, `comment_id`, `user_id`, container and media ids were put into the path as given, so `../v1.0/x`, `me/accounts?x` or `123#` retargeted the call the token was sent to. Every id of the Facebook, Instagram and Threads clients goes through `meta::check_graph_id` (letters, digits and `_`); a failing id is refused before any request.
- A self-refreshing token (Threads, Instagram Login) had no way to be stored as refreshable: `TokenGrant::into_tokens` says `refreshable: false` without a refresh token, so the token manager let the account die at day 60. `Threads::credential_from_grant` and `Instagram::credential_from_grant` store it right. The token manager refreshes only in the last five minutes by default, and Meta cannot refresh an expired token, so each module exports `REFRESH_SKEW` (7 days) to put in the manager's `skew`.
- A failed code exchange (a 5xx or timeout after the code was sent, or a failure on the second leg) was `Retryable`, which invites a retry with a spent code; it is now an unknown outcome. Unified-login Instagram refuses `exchange_code` and the refresher (`not_for_unified_login`).
- Token lifetimes are capped at ten years before they reach `chrono`.

**Facebook**

- After a Reel's finish call succeeds the Reel exists. A failing poll or a Reel still processing used to come out as `Retryable`, so a retry posted a second Reel and the video id was lost. `publish_reel` now returns a `ReelFailure` with the `video_id`, and everything after the finish is an unknown outcome (except a definite `reel_failed`). The upload step's answer is checked (a `3xx` or `success:false` stops before the finish), the undocumented `offset` header is gone, and a failed upload, processing or publishing phase ends the wait at once.
- A video node has none of a post's fields, so `get_post` cannot read a Reel; `get_video` reads one by id.
- The page-task error (code `1`, subcode `2853006`) and code `3` are `scope_missing` for numbers; `post_clicks`, which nothing read and which could fail the whole call, is dropped; metrics with empty values are `Pending`; the reaction sum saturates; lists no longer ask for the comment summary; the comment list no longer sends `order`.

**Instagram**

- A carousel parent is made only after each **video** item is `FINISHED` (`publish` and `publish_saved` wait; the bare `create_container` documents that it does not).
- Story insights: after the full and the common metric sets are refused, a story is asked for `views,reach,shares`.

**Threads**

- `ChainFailure::outcome_unknown()` says when the failed item may exist although `published` does not list it; the docs say to republish its container first.

**X**

- A deleted or unavailable post is a `200` with an `errors` list (`resource-not-found`, `resource-unavailable`), not a `404`: it is `Unavailable`, and only that or `not-authorized-for-resource` is; any other `403` (a forbidden app, a missing scope) is an error with its real code.
- A refresh answered `400 invalid_request` is a dead grant (`AuthExpired`); a `402` is a limit; a definite `deleted:false` is a refusal; an empty thread is refused; the token call asks for JSON.
- The 280-character check counts weighted characters (CJK, kana and emoji weigh 2) and finds a link anywhere in a word.
- An upload chunk has its own 180-second timeout and `check_after_secs` is honoured (never longer than the caller's interval).

**Not changed, on purpose**

- X: the field list is still `post.fields` (live check), `x-rate-limit-reset` is not read, the media rule of one GIF or video per post is not checked (the ids carry no type), and the Basic header is not form-encoded (harmless for X's credentials).
- Instagram and Threads: the hashtag, mention and link counting is word-based, text length counts characters while Meta may count bytes for emoji, and Threads allows a quote-only post; Meta enforces these and the failure is a refused container. `count_prefixed` and the 20-item carousel cap remain as documented.
- Facebook: tokens still travel in the query string or form body, which Graph accepts (the client never logs URLs).

## 16. Telegram: built, not checked live (2026-11-21)

`src/telegram/` (`mod.rs`, `send.rs`, `updates.rs`, `webhook.rs`, `files.rs`, `errors.rs`, `format.rs`, `rules.rs`), 26 tests against a local fake. Read on 21 Nov 2026: `bots/api` (Bot API 10.4 of 9 Nov 2026), `bots/faq` and `bots/webhooks`.

- **The token is the only secret and it sits in the URL path** (`/bot<token>/METHOD`). Every call registers it for redaction, a token that is not `digits:letters-digits-_-` is refused before it reaches a path, and a download URL (which also holds the token) is never returned: `download_file` fetches it.
- A `429` carries `parameters.retry_after`; the error reader writes it into the message and the client sets `SdkError::retry_after` from it. A group that became a supergroup answers `400` with `migrate_to_chat_id`; the code is `chat_migrated` and the new id is in the message.
- The pages read list no description strings for the `400`, `401`, `403` and `409` answers, so errors are classified by status and the description (without its `Bad Request: ` prefix) is the code.
- Text is 4096 characters and a caption 1024, counted **after entity parsing**: the length is checked only for plain text; with a parse mode Telegram decides. Entity offsets count UTF-16 units; entities are not read.
- Not enforced: the sending rate (about 1 message a second to one chat, 20 a minute to one group, 30 a second overall; paid broadcasts 1,000 a second, with the pages disagreeing on the Star balance needed: 10,000 or 100,000).
- The shared HTTP layer reads at most 1 MiB of an answer, so `download_file` refuses a larger file (bots can download up to 20 MB).
- Not verified: the encoding of non-string parameters in a multipart request (they are sent as JSON text), `InputMediaVoiceNote` and live photos (not offered), games, payments, Passport, inline mode, business connections, and every live answer. A live check needs a bot from BotFather (the user types the token), a channel or chat where the bot is an administrator or that started the bot, and nothing else.
