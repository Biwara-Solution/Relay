# Relay

Reusable platform clients for **YouTube, TikTok, LinkedIn, Bluesky, Threads, Instagram, Facebook, X, Telegram and
WhatsApp**, extracted from the Social-Network service so any application can post, read results and manage
connections the same way. Relay is only a library: it has no program, server or deploy of its own.

Relay is a leaf crate: it knows nothing of a database, a queue or a web framework. The caller supplies

- a `reqwest` client, through `relay::http::Http`,
- a `relay::media::MediaSource` (where the bytes of a video or image come from), and
- a `relay::token::TokenStore` (where the member's tokens are kept),

and Relay returns typed results and `relay::SdkError`s that say what a failure proves about the post
(did it go out, did it not, or can nobody tell).

## What is inside

| Module | What it does |
|---|---|
| `youtube`, `tiktok`, `linkedin`, `bluesky`, `threads`, `instagram`, `whatsapp`, `facebook`, `x`, `telegram` | one client per platform: OAuth/session, upload, publish, comments or replies, post metrics, platform rules (Threads, Instagram and Facebook take media by public URL; WhatsApp is messaging: send, mark read, webhook parse; Facebook, X, Telegram and WhatsApp have no live tests yet: they are built from the platforms' documentation and tested against local fakes, see `docs/design/meta-platforms.md`) |
| `oauth`, `token` | PKCE sign-in, token refresh with a store you provide |
| `http` | one HTTP core: retries, redaction of secrets, a stable user agent (`relay/<version>`) |
| `error` | error classes with a `Phase` and a `Hint`, so a retry never double-posts |
| `rules` | caption, image and video rules per platform, checked before anything is sent |
| `imaging` | bounded PNG/JPEG decode and the JPEG conversion some platforms need |
| `meta` | what the Meta platforms share (the Graph API error answer and its codes) |
| `media`, `metrics`, `secret`, `clock` | the small shared types |

## Use it

Pin Relay to a commit (or to a tag, once one exists), never to a branch:

```toml
[dependencies]
relay = { git = "https://github.com/Biwara-Solution/Relay.git", rev = "<commit sha>" }
# once a release is tagged:
# relay = { git = "https://github.com/Biwara-Solution/Relay.git", tag = "v0.1.0" }
```

Relay needs the same `chrono` version as its public API (`DateTime<Utc>` in `Clock`, the token
records and the upload sessions), and a Tokio runtime (it uses `tokio::time`).

**TLS root certificates.** Relay uses `reqwest` with `rustls` and the platform certificate verifier,
so it trusts the certificates of the operating system. On a minimal Linux image or container install
the CA bundle (`ca-certificates` on Debian and Ubuntu); without it every HTTPS call fails with a
transport error that looks like a lost connection.

Examples are in `examples/` for `youtube`, `tiktok`, `linkedin`, `bluesky`, `threads` and `instagram`
(`cargo run --example youtube`, and so on); Facebook, X, Telegram and WhatsApp have none yet. They build the
requests offline by default; their online path needs a real token and `RELAY_EXAMPLE_ONLINE=1`.

## Develop

```bash
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
cargo build --locked --release
```

CI (`.github/workflows/ci.yml`) runs the first three (format, clippy, tests) on every pull request; the
documentation and release-build commands are for your own PC. `cargo audit` and `cargo deny` (`deny.toml`)
run weekly and when the dependencies change (`.github/workflows/supply-chain.yml`). Run
`cargo semver-checks --baseline-rev origin/main` by hand when you prepare a release. CI never runs the live
tests or the fuzz targets.

Every test talks to a local fake of the platform; nothing reaches a real service. All external crates
are pinned to exact versions (`Cargo.toml`), and `tests/boundary.rs` fails if the manifest ever names a
service, database, Redis, web-framework or cloud crate as a normal dependency. The tests that read the
process memory (`*_memory.rs`, `imaging_caps.rs`) use `/proc` and run on Linux only.

The Rust toolchain is pinned in `rust-toolchain.toml`.

### Live tests (opt-in)

The live tests run the clients against the real services with a throwaway account on each. They are
behind the feature `live`, ignored by default, and need `RELAY_LIVE=1` and credentials in the
environment:

```bash
RELAY_LIVE=1 RELAY_LIVE_BLUESKY_HANDLE=... RELAY_LIVE_BLUESKY_APP_PASSWORD=... \
  cargo test --features live --test live bluesky -- --ignored --nocapture --test-threads=1
```

See [docs/live-tests.md](docs/live-tests.md) for every variable, what each test posts and deletes,
and the fixture recorder.

### Fuzzing and API checks

`fuzz/` holds five bounded `cargo-fuzz` targets for a developer PC ([fuzz/README.md](fuzz/README.md)).
`docs/api/` holds the public API snapshot and the last `cargo semver-checks` result.

## Notes

- The image converter id stays `social-img/1`: it is stamped into converted output and pinned by a
  test, so changing it is a deliberate, versioned decision.
- The crate is `publish = false` and `UNLICENSED` for now; set a license before making it public.
