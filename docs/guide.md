# Relay guide

This guide explains the building blocks every platform client shares. Read it once; after that each
platform module (see the [platform reference](platforms.md)) is the same pattern with its own calls.

- [The shape of a call](#the-shape-of-a-call)
- [The HTTP core](#the-http-core)
- [Errors: what a failure proves](#errors-what-a-failure-proves)
- [Tokens and refresh](#tokens-and-refresh)
- [Media sources](#media-sources)
- [Rules: check before you send](#rules-check-before-you-send)
- [Images](#images)
- [Secrets and redaction](#secrets-and-redaction)
- [Testing your integration](#testing-your-integration)

## The shape of a call

Relay is a **leaf crate**. It holds no state of its own beyond an HTTP client and never stores a
token, a file or a post. Your application supplies three things:

| You supply | Through | Why |
|---|---|---|
| an HTTP client | `relay::Http` | one place for timeouts, retries, the user agent and redaction |
| the bytes of a video or image | `relay::MediaSource` | stream from disk, S3 or memory without Relay knowing which |
| the member's tokens | `relay::token::TokenStore` | keep them in your own database, with your own encryption |

and every call returns a typed result or a `relay::SdkError`.

Most platforms have a small client struct that holds the `Http`, the platform's endpoints
(`production()` by default; tests point them at a local fake) and a clock. Every call takes the
member's access token as an argument, so one client serves every account:

```rust
use std::sync::Arc;

use relay::youtube::{YouTube, YouTubeEndpoints};
use relay::{Http, SystemClock};

let http = Http::production()?;
let youtube = YouTube::new(http.clone(), YouTubeEndpoints::production(), Arc::new(SystemClock));
```

YouTube, Threads, Instagram, Facebook, X, WhatsApp and Telegram follow this pattern. TikTok,
LinkedIn and Bluesky expose free functions that take the `Http` (and, for TikTok and LinkedIn, their
endpoints) directly, as in the README's quick start.

## The HTTP core

`Http` wraps one `reqwest::Client` built with `rustls` and the operating system's certificates.

- **It never follows a redirect.** An `Authorization` header must not travel to another host; where a
  platform answers with a `Location`, the client reads it itself.
- **Answers are bounded.** A response body is read up to 1 MiB (`http::MAX_BODY_BYTES`).
- **Retries are limited to safe phases.** A request in the `Read` or `Upload` phase whose body can be
  replayed is repeated at most 3 times in all, 500 ms doubling, honouring `Retry-After` up to 30
  seconds. A `Commit` request (the one that creates a post) is **never** repeated by Relay.
- **Nothing secret is logged.** No URL, header value or request body is written to a log or an error
  (a resumable upload URL is itself a secret).
- **A stable user agent**: `relay/<version>`.

`Http::production()` uses the defaults and the system clock. To change timeouts or the retry policy,
build it with `Http::new(HttpConfig { .. }, clock)`, or wrap a `reqwest::Client` you built with
`Http::from_client` (it must not follow redirects).

## Errors: what a failure proves

Every request is made in one of three **phases**:

| Phase | Meaning |
|---|---|
| `Read` | reads something; repeating it is harmless |
| `Upload` | moves bytes to the platform; nothing is public yet |
| `Commit` | creates the post (or sends the message); repeating it may publish twice |

What a failure means depends on the phase. Relay turns it into an `ErrorClass`:

| Class | Meaning | What to do |
|---|---|---|
| `Retryable` | nothing is known to be wrong with the request | try again later |
| `AuthExpired` | the platform no longer accepts the credential | refresh, or ask the member to reconnect |
| `RateLimited` | a quota or rate limit was hit | wait (`retry_after` when the platform said how long) |
| `RuleRefused` | the platform, or a local rule, refused the request for good | fix the post; do not retry |
| `OutcomeUnknown` | a `Commit` failed in a way that does not say whether the post exists | **look it up before doing anything else** |

The key rule: a lost connection or a server error while committing is `OutcomeUnknown`, never
`Retryable`. A connection that failed before one byte left the machine is always `Retryable`
(`connect_failed` is `true`). `SdkError::nothing_created()` answers the question "can I safely send
this again?".

An `SdkError` carries:

```rust
pub struct SdkError {
    pub platform: &'static str,      // "youtube", "bluesky", ...
    pub phase: Phase,
    pub class: ErrorClass,
    pub status: Option<u16>,         // the HTTP status, when there was one
    pub code: String,                // the platform's own code in snake_case, or one of Relay's
    pub message: String,             // redacted, at most 300 characters
    pub retry_after: Option<Duration>,
    pub connect_failed: bool,        // true when not one request byte left the machine
}
```

Where a publish takes several steps (a container, then a publish), the failure type also carries the
id made so far: `threads::PublishFailure::container_id`, `facebook::ReelFailure::video_id`, the posts
of a partly published chain. Use them to find the post instead of creating it again.

The error, status and outcome enums are `#[non_exhaustive]`: a `match` needs a wildcard arm, because
a later version may add a variant.

## Tokens and refresh

The `token` module keeps credentials fresh **without** knowing where they live.

- You implement `TokenStore` over your own storage. It keeps each credential with a **revision**
  number (compare-and-swap) and a **refresh claim** (one holder per revision, with a lease).
- Each OAuth platform provides a `Refresher`: `YouTube::refresher(app)`, `X::refresher(app)`,
  `Threads::refresher()`, `Instagram::refresher()`, and `tiktok::oauth::refresher(..)` and
  `linkedin::oauth::refresher(..)`.
- `TokenManager::fresh(account, refresher)` returns a credential valid for at least the skew (5
  minutes by default). When it must refresh, exactly one caller wins the claim and refreshes; the
  others wait for the new revision. A rotated refresh token is never lost to a race.
- `TokenManager::force_refresh(account, refresher, rejected_revision)` is for the case where the
  platform just answered `401` to a token that looked valid.
- When the platform refuses the grant for good, the store's `require_reauth` is called and
  `TokenError::ReauthRequired` tells you to ask the member to reconnect.

Sign-in itself goes through the `oauth` module: `Pkce::generate()`, `generate_state()` /
`verify_state()`, and per platform an `authorize_url` and `exchange_code`. An S256 code exchange
without its PKCE verifier is refused.

## Media sources

Uploads read from a `MediaSource`:

```rust
#[async_trait::async_trait]
pub trait MediaSource: Send + Sync {
    /// The exact number of bytes the stream will deliver.
    fn size(&self) -> u64;
    /// The MIME type of the file.
    fn mime(&self) -> &str;
    /// A new, independent stream from the first byte.
    async fn open(&self) -> Result<ByteStream, std::io::Error>;
}
```

Relay reads it in chunks (`ChunkReader`) and never holds more than one chunk in memory, so a 4 GB
video costs one chunk of RAM. A stream that is shorter or longer than its declared `size` is an
error, not a silently truncated upload. `open` may be called again to restart an upload.

Threads, Instagram and Facebook do not take uploads: the platform fetches the file from a **public
URL** you host, and Relay passes the URL.

## Rules: check before you send

Each platform publishes its limits as data (`PlatformRules`: caption rules, image rules, video
rules) and `rules::check` returns the first `RuleViolation`, a stable name plus parameters you can
translate (`tooLong`, `needsMedia`, `fileType`, `imageTooBig`, `videoTooLong`, `maxImages`, ...).
Most platforms also have a `check_post` that checks a whole post. Call it when the member writes
the post, long before it is scheduled, so a post that would be refused costs no request and no
quota. Many publish calls (X, Facebook, WhatsApp, Telegram, Threads) also run it themselves before
sending.

## Images

Some platforms refuse PNG, or limit the size of an image. `imaging::convert` turns an approved image
into what the platform accepts:

- the real type is sniffed from the bytes; the stored MIME type is never trusted;
- a file is converted only when its type is not accepted or it is over the limit, and the output is
  always a JPEG with no metadata, never resized;
- decoding runs under hard limits (40 MiB source, 16 megapixels, 16,000 px per side), so a
  decompression bomb is refused before a pixel is decoded;
- a file that passes through unchanged may still carry EXIF (a GPS position): `Prepared::carries_metadata`
  says so, and `convert_clean` converts it instead.

`convert` is a pure, blocking function. Run it on a blocking pool (`tokio::task::spawn_blocking`)
with your own timeout and concurrency limit.

## Secrets and redaction

Tokens, passwords and upload URLs are passed as `Secret<String>`. Its `Debug` prints
`Secret([redacted])`, and `expose()` is the only way to read it. Every error message goes through
`redact`, which removes the secrets of the call, anything after `Bearer ` or `Basic `, the values of
`access_token`, `client_secret`, `password` and their kin, and every URL path and query, then cuts
the text to 300 characters, so an `SdkError` is safe to log or store.

## Testing your integration

Every client takes its endpoints as data, so your tests can point it at a local fake (Relay's own
tests use [`wiremock`](https://crates.io/crates/wiremock)) and never touch a real platform. Implement
`Clock` to control time in token tests. The examples in [`examples/`](../examples) run offline by
default and show the call order of the six platforms that have one.
