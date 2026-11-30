<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/relay-banner-dark.svg">
    <img alt="Relay by Biwara Solution: one Rust crate for ten social platforms" src="assets/brand/relay-banner-light.svg" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/Biwara-Solution/Relay/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/Biwara-Solution/Relay/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/Biwara-Solution/Relay/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/Biwara-Solution/Relay?color=217AFF"></a>
  <a href="https://biwara-solution.github.io/Relay/relay/"><img alt="API docs" src="https://img.shields.io/badge/docs-API%20reference-217AFF.svg"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-217AFF.svg"></a>
  <img alt="Rust 1.99.1" src="https://img.shields.io/badge/rust-1.99.1-217AFF.svg">
  <img alt="unsafe forbidden" src="https://img.shields.io/badge/unsafe-forbidden-217AFF.svg">
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#platforms">Platforms</a> ·
  <a href="docs/guide.md">Guide</a> ·
  <a href="docs/platforms.md">Platform reference</a> ·
  <a href="https://biwara-solution.github.io/Relay/relay/">API reference</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

---

**Relay** is a Rust library for posting to social platforms and reading the results back: YouTube,
TikTok, LinkedIn, Bluesky, Threads, Instagram, Facebook Pages, X, WhatsApp and Telegram, behind one
HTTP core and one error model.

It is built for the part that usually goes wrong: **a failed request that may or may not have
published the post.** Every Relay error says what it proves (the post did not go out, it can be
retried, the member must reconnect, or nobody can tell), so your retry logic never posts twice.

Relay is made and maintained by [Biwara Solution](https://biwarasolution.com), a software house that
builds custom software, workflow automation and AI agents. We extracted it from our own social
publishing service, where it does the posting today.

## Why Relay

- **Errors you can act on.** Every failure is an `SdkError` with a class (`Retryable`, `AuthExpired`,
  `RateLimited`, `RuleRefused`, `OutcomeUnknown`), the phase it happened in (`Read`, `Upload`,
  `Commit`), the platform's own code and a redacted message.
- **No double posts.** A request that commits a post is sent once. A failure after the bytes left the
  machine is `OutcomeUnknown`, not `Retryable`, and the publish calls hand back the container or video
  id so you can look the post up instead of publishing it again.
- **Rules checked before sending.** Caption length, image and video limits are checked locally per
  platform (`rules`), so a post that would be refused never uses a request or a quota unit.
- **Secrets stay secret.** Tokens are wrapped in `Secret`, and every error message is redacted before
  it reaches your logs.
- **A leaf crate.** No database, queue or web framework. You bring a `reqwest`-based `Http`, a
  `MediaSource` for the bytes and a `TokenStore` for the tokens; Relay brings the platform knowledge.
- **Careful by default.** `unsafe` is forbidden, every dependency is pinned to an exact version,
  images are decoded under hard limits, and every test runs against a local fake of the platform.

## Platforms

| Platform | Module | Sign-in | What you can do |
|---|---|---|---|
| YouTube | `youtube` | OAuth 2.0 + PKCE | resumable upload, thumbnails, comments, video status, metrics |
| TikTok | `tiktok` | OAuth 2.0 + PKCE | creator info, chunked video upload, photo posts, inbox drafts, publish status, metrics |
| LinkedIn | `linkedin` | OAuth 2.0 | text, image, video and document posts, image carousels (as PDF), comments, metrics |
| Bluesky | `bluesky` | app password | posts with facets (links, tags, mentions), images, video, replies, reposts, metrics |
| Threads | `threads` | OAuth 2.0 | text, image, video, carousels, chains, polls, replies and moderation, account metrics |
| Instagram | `instagram` | Instagram Login or Facebook Login | images, reels, stories, carousels, publishing limit, metrics |
| Facebook Pages | `facebook` | Page tokens | text, links, photos, video, Reels, scheduled posts, comments, metrics |
| X | `x` | OAuth 2.0 + PKCE | posts, threads, replies, polls, chunked media upload, metrics |
| WhatsApp | `whatsapp` | Cloud API token | text, templates, media, interactive messages, read receipts, webhooks |
| Telegram | `telegram` | bot token | messages, media, albums, edits, inline keyboards, updates, webhooks, files |

YouTube, TikTok, LinkedIn, Bluesky, Threads and Instagram have opt-in live tests against the real
services ([docs/live-tests.md](docs/live-tests.md)). Facebook, X, WhatsApp and Telegram are tested
against local fakes built from the platform documentation; see [docs/platforms.md](docs/platforms.md)
for what is and is not verified on each.

## Quick start

Relay is not on crates.io yet. Add it from Git and pin it to a release tag (or a commit), never to a
branch:

```toml
[dependencies]
relay = { git = "https://github.com/Biwara-Solution/Relay.git", tag = "v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

Post to Bluesky and read the numbers back:

```rust
use relay::bluesky::metrics::{PUBLIC_APPVIEW, fetch_post_metrics};
use relay::bluesky::publish::{PostRecord, create_post};
use relay::bluesky::session::{DEFAULT_SERVICE, create_session};
use relay::{ErrorClass, Http, SdkError, Secret};

#[tokio::main]
async fn main() -> Result<(), SdkError> {
    let http = Http::production().expect("HTTP client");

    let handle = "you.bsky.social";
    let app_password = Secret::new(std::env::var("BLUESKY_APP_PASSWORD").unwrap());
    let session = create_session(&http, DEFAULT_SERVICE, handle, &app_password).await?;
    let credential = session.into_credential(DEFAULT_SERVICE, handle, app_password);

    match create_post(&http, &credential, &PostRecord::new("Hello from Relay!")).await {
        Ok(post) => {
            let metrics = fetch_post_metrics(&http, PUBLIC_APPVIEW, &post.uri).await?;
            println!("posted {} {metrics:?}", post.uri);
        }
        // The request may have published the post: look it up, do not send it again.
        Err(error) if error.class == ErrorClass::OutcomeUnknown => {
            eprintln!("unknown outcome, check before retrying: {error}");
        }
        Err(error) => return Err(error),
    }
    Ok(())
}
```

Runnable examples are in [`examples/`](examples) for YouTube, TikTok, LinkedIn, Bluesky, Threads and
Instagram (Facebook, X, WhatsApp and Telegram have none yet). They run offline by default (build the
authorize URL, check the rules, print the request body) and only call the real service when
`RELAY_EXAMPLE_ONLINE=1` and a token are set:

```bash
cargo run --example bluesky
cargo run --example youtube
```

Then read the [guide](docs/guide.md) for the HTTP core, token refresh, media sources and the error
model.

### Requirements

- Rust **1.99.1** or newer (pinned in `rust-toolchain.toml`), and a Tokio runtime.
- The same `chrono` version as Relay: `DateTime<Utc>` appears in the public API.
- The operating system's CA certificates. Relay uses `rustls` with the platform verifier; on a minimal
  Linux image install `ca-certificates`, or every HTTPS call fails like a lost connection.

## Documentation

| Document | What it covers |
|---|---|
| [Guide](docs/guide.md) | the building blocks: `Http`, errors, tokens, media, rules, imaging |
| [Platform reference](docs/platforms.md) | each platform: sign-in, calls, limits, what is verified |
| [Live tests](docs/live-tests.md) | running the clients against real accounts |
| [Meta platforms design](docs/design/meta-platforms.md) | Instagram, Threads, Facebook and WhatsApp findings |
| [Changelog](CHANGELOG.md) | every change, breaking ones first |
| [API reference](https://biwara-solution.github.io/Relay/relay/) | every public type and call (or `cargo doc --open` locally) |

## Develop

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
```

CI runs the first three (format, clippy, tests) on every pull request; the documentation build is for
your own PC. `cargo audit` and `cargo deny` (`deny.toml`) run weekly and when the dependencies change,
and `cargo semver-checks --baseline-rev origin/main` is run by hand before a release. CI never runs the
live tests or the fuzz targets. Every test talks to a local fake of the platform, nothing reaches a
real service, and `tests/boundary.rs` fails if a database, queue, web-framework or cloud crate ever
becomes a normal dependency. Five bounded fuzz targets live in [`fuzz/`](fuzz/README.md).

See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, [SECURITY.md](SECURITY.md) to
report a vulnerability, and the [code of conduct](CODE_OF_CONDUCT.md) for how we work together.

## Status

Relay is **0.1**: the API is used by one of our own services and still changes; every breaking
change is listed in the [changelog](CHANGELOG.md). Platforms change their APIs without notice; if a
call stops working, please [open an issue](https://github.com/Biwara-Solution/Relay/issues).

Relay is an independent project. It is not affiliated with or endorsed by Google, TikTok, LinkedIn,
Bluesky, Meta, X or Telegram; their names are used only to say which service a module talks to.

## License

Relay is released under the [MIT License](LICENSE). Copyright © 2026 Biwara Solution.

<p align="center">
  <br>
  <a href="https://biwarasolution.com"><img alt="Biwara Solution" src="assets/brand/biwara-mark.svg" height="40"></a>
  <br>
  <sub>Built by <a href="https://biwarasolution.com">Biwara Solution</a>: custom software, workflow automation and AI agents.</sub>
</p>
