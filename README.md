# Relay

Reusable platform clients for **YouTube, TikTok, LinkedIn and Bluesky**, extracted from the
Social-Network service so any application can post, read results and manage connections the same way.

Relay is a leaf crate: it knows nothing of a database, a queue or a web framework. The caller supplies

- a `reqwest` client, through `relay::http::Http`,
- a `relay::media::MediaSource` (where the bytes of a video or image come from), and
- a `relay::token::TokenStore` (where the member's tokens are kept),

and Relay returns typed results and `relay::SdkError`s that say what a failure proves about the post
(did it go out, did it not, or can nobody tell).

## What is inside

| Module | What it does |
|---|---|
| `youtube`, `tiktok`, `linkedin`, `bluesky` | one client per platform: OAuth/session, upload, publish, comments or replies, post metrics, platform rules |
| `oauth`, `token` | PKCE sign-in, token refresh with a store you provide |
| `http` | one HTTP core: retries, redaction of secrets, a stable user agent (`relay/<version>`) |
| `error` | error classes with a `Phase` and a `Hint`, so a retry never double-posts |
| `rules` | caption, image and video rules per platform, checked before anything is sent |
| `imaging` | bounded PNG/JPEG decode and the JPEG conversion some platforms need |
| `media`, `metrics`, `secret`, `clock` | the small shared types |

## Use it

```toml
[dependencies]
relay = { git = "https://github.com/Biwara-Solution/Relay.git" }
```

## Develop

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

Every test talks to a local fake of the platform; nothing reaches a real service. All external crates
are pinned to exact versions (`Cargo.toml`), and `tests/boundary.rs` fails if the manifest ever names a
service, database, Redis, web-framework or cloud crate as a normal dependency.

The Rust toolchain is pinned in `rust-toolchain.toml`.

## Notes

- The image converter id stays `social-img/1`: it is stamped into converted output and pinned by a
  test, so changing it is a deliberate, versioned decision.
- The crate is `publish = false` and `UNLICENSED` for now; set a license before making it public.
