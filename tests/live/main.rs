//! Live tests: the four platform clients against the real services.
//!
//! **Opt-in and never run in CI.** Everything here is behind the cargo feature `live`, every test is
//! `#[ignore]`d, and every test also checks `RELAY_LIVE=1` and the credentials of its platform in
//! the environment. Nothing is read from a file in the repository and nothing is written into it
//! except under `target/`.
//!
//! ```bash
//! RELAY_LIVE=1 \
//! RELAY_LIVE_BLUESKY_HANDLE=throwaway.bsky.social RELAY_LIVE_BLUESKY_APP_PASSWORD=... \
//! cargo test --features live --test live bluesky -- --ignored --nocapture --test-threads=1
//! ```
//!
//! What they post is test content on a throwaway account: YouTube `private`, TikTok `SELF_ONLY`,
//! LinkedIn and Bluesky a short text that says it is a test. Each test deletes what it made when the
//! platform allows it (TikTok has no delete call: delete the post by hand). Raw answers are saved,
//! with credentials stripped, under `target/live-fixtures/`, and what the probes learn is appended
//! to `target/live-findings.txt`.
#![cfg(feature = "live")]

mod bluesky;
mod common;
mod findings;
mod instagram;
mod linkedin;
#[path = "recorder.rs"]
mod recorder;
mod threads;
mod tiktok;
mod youtube;
