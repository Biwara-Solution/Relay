# Platform reference

One section per platform: how a member signs in, what the client can do, where the media comes
from, and how far the client has been checked against the real service. The API docs
(`cargo doc --open`) list every call; each module's own documentation names the platform pages it
was built from and the date they were read.

**How far each client is checked**

| Platform | Module | Tested against a local fake | Opt-in live test | Notes |
|---|---|---|---|---|
| YouTube | `youtube` | yes | yes | in use in the service Relay was extracted from |
| TikTok | `tiktok` | yes | yes | in use in the service Relay was extracted from |
| LinkedIn | `linkedin` | yes | yes | in use in the service Relay was extracted from |
| Bluesky | `bluesky` | yes | yes | in use in the service Relay was extracted from |
| Threads | `threads` | yes | yes | checked live on 2026-11-20 |
| Instagram | `instagram` | yes | yes | built from the documentation; the live test is the way to confirm it |
| Facebook Pages | `facebook` | yes | no | built from the documentation, not checked live |
| X | `x` | yes | no | built from the documentation, not checked live |
| WhatsApp | `whatsapp` | yes | no | built from the documentation, not checked live |
| Telegram | `telegram` | yes | no | built from the documentation, not checked live |

"Not checked live" means the request and answer shapes follow the platform's documentation and a
local fake, and nothing more. Where the documentation was silent or contradicted itself, the module
documentation says so, and [design/meta-platforms.md](design/meta-platforms.md) keeps the full notes.
Reports from real use are very welcome: [open an issue](https://github.com/Biwara-Solution/Relay/issues).

---

## YouTube

- **Sign-in:** OAuth 2.0 with PKCE (`YouTube::authorize_url`, `exchange_code`, `refresher`).
- **Publish:** the resumable video upload, streamed in chunks from a `MediaSource`, with privacy,
  tags and the made-for-kids flag. The upload session can be saved (`UploadSessionSink`) so an
  interrupted upload resumes instead of starting over.
- **After:** read the video back and its processing status, set a custom thumbnail, post a first
  comment, fetch the numbers of a video.
- **Mind:** every call costs quota units; uploads from unverified API projects are subject to
  Google's audit rules.
- Example: `cargo run --example youtube`

## TikTok

- **Sign-in:** OAuth 2.0 with PKCE (`tiktok::oauth`).
- **Publish:** creator information first (what the account may post), then a video by chunked upload
  or a photo post, either directly or to the member's inbox as a draft.
- **After:** the publish status, the numbers of a post.
- **Mind:** the upload address must be on a TikTok host, and TikTok has no delete call.
- Example: `cargo run --example tiktok`

## LinkedIn

- **Sign-in:** OAuth 2.0 (`linkedin::oauth`), and the member's or page's identity (`identity`).
- **Publish:** text posts, images, videos and documents (each uploaded first), and an image carousel
  sent as a PDF document built by Relay with deterministic bytes.
- **After:** comments, reading a post and its state, the numbers of a post.
- **Mind:** every call names the LinkedIn REST API version (`YYYYMM`).
- Example: `cargo run --example linkedin`

## Bluesky

- **Sign-in:** a handle and an **app password** open a session (`bluesky::session`); never use the
  account password.
- **Publish:** posts with rich-text facets (links, hashtags, mentions) worked out from the text,
  images (uploaded as blobs), video (with the upload limits checked first), replies and reposts. A
  repost that already exists is reported as `AlreadyReposted`, not created twice.
- **After:** read a record back, the numbers of a post from the public AppView.
- Example: `cargo run --example bluesky`

## Threads

- **Sign-in:** OAuth 2.0 with a two-step exchange (a one-hour token traded for a 60-day one) and a
  self-refreshing token (`Threads::refresher`).
- **Publish:** through a container (`create_container`, `wait_until_ready`, `publish_container`, or
  `publish` for all three): text, image, video, carousels of 2 to 20 items, chains of replies, polls,
  quotes, reposts, link cards, topic tags, reply control.
  `publish_saved` stores the container id through your `ContainerSink` **before** publishing, so a
  crash never leaves a post you cannot find.
- **After:** read a post, the newest posts, replies and conversations (with moderation: hide,
  approve), the daily publishing limits, post and account numbers, delete.
- **Media** is fetched by Threads from a **public URL** you host.
- Example: `cargo run --example threads`

## Instagram

- **Sign-in:** Instagram Login (`InstagramEndpoints::production()`) with a self-refreshing 60-day
  token, or the unified Facebook Login model (`InstagramEndpoints::unified()`, `connected_accounts`)
  that newer Meta apps must use.
- **Publish:** an image, a reel, a story or a carousel through a container, with the same save hook
  as Threads (`publish_saved`).
- **After:** read media, the newest media, the publishing limit (read from the platform, never
  assumed), the numbers of a post. The error table says whether to retry the same container, make a
  new one, or stop.
- **Media** is fetched by Instagram from a **public URL**. The account must be a professional
  (Business or Creator) account.
- Example: `cargo run --example instagram`

## Facebook Pages

- **Sign-in:** a user (or system-user) token with `pages_show_list`; `Facebook::pages` returns the
  Pages it manages with their **Page tokens**, which every publish needs.
- **Publish:** text and link posts, one photo, several photos, a video, scheduled posts, and Reels
  (`publish_reel`: start, hand Meta the URL, finish, wait until published).
- **After:** read a post, the newest posts, comments (list, write, hide, delete), the numbers of a
  post, delete a post.
- **Media** is fetched by Facebook from a **public URL**.

## X

- **Sign-in:** OAuth 2.0 with PKCE and a refresh token (`X::authorize_url`, `exchange_code`,
  `refresher`).
- **Publish:** posts with text, replies, media, a poll and reply settings; threads
  (`publish_thread`, which reports which posts were made if it stops halfway); delete.
- **Media:** the v2 chunked upload, from bytes you hold, with status polling.
- **After:** read a post and its public numbers.
- **Mind:** X's API is paid per use, and a post with a URL costs more. Quote posts need Enterprise
  access and are not offered.

## WhatsApp

**Messaging, not publishing:** nothing posts to a feed, and a successful send only means the message
was accepted. Delivery, read and failure arrive later by webhook.

- **Sign-in:** a system-user token from the Meta dashboard (no OAuth, nothing to refresh) and the
  sender's `phone-number-id` (an id, not the phone number).
- **Send:** text, templates (with body, header and button parameters), image, video, document,
  audio, voice note, sticker, location, reaction, reply buttons and lists, as a reply or not;
  `mark_read` with the typing indicator.
- **Also:** media upload, lookup, download (up to 1 MiB) and delete; template check, create, list and
  delete; the sending number's name and quality.
- **Webhooks:** `whatsapp::webhook` verifies the handshake and the signature and parses a
  notification into typed inbound messages and delivery statuses, each with a `dedupe_key`.

## Telegram

- **Sign-in:** the bot token from BotFather. Relay checks its shape before it goes into the URL path
  and redacts it from every error.
- **Send:** text, photo, video, animation, audio, voice and document (by file id, URL or upload),
  albums of 2 to 10 items, inline keyboards; edit, delete and copy messages; answer a button press.
- **Updates:** long polling (`get_updates`) or a webhook (`set_webhook`, `webhook::verify_secret_token`,
  `parse_update`).
- **Also:** `get_file` and `download_file` (up to 1 MiB), `escape_html` and `escape_markdown_v2`.
- **Mind:** a bot can write to a user only after the user started it, and to a channel only as an
  administrator. A `429` sets `retry_after`.

## Shared by the Meta platforms

`meta` holds what Threads, Instagram, Facebook and WhatsApp share: the Graph API error reader and its
codes, `PublishWait` (how long to wait for a container), and `meta::webhook` (the challenge
handshake and the HMAC-SHA256 signature check, in constant time).
