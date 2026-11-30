#![forbid(unsafe_code)]
#![doc(
    html_logo_url = "https://raw.githubusercontent.com/Biwara-Solution/Relay/main/assets/brand/biwara-mark.svg",
    html_favicon_url = "https://raw.githubusercontent.com/Biwara-Solution/Relay/main/assets/brand/biwara-mark.svg"
)]
//! Social platform clients for YouTube, TikTok, LinkedIn, Bluesky, Threads, Instagram, Facebook
//! Pages, X, WhatsApp and Telegram, made by [Biwara Solution](https://biwarasolution.com) and
//! released under the MIT License.
//!
//! Start with the [guide](https://github.com/Biwara-Solution/Relay/blob/main/docs/guide.md) and the
//! [platform reference](https://github.com/Biwara-Solution/Relay/blob/main/docs/platforms.md).
//!
//! This crate is a leaf: it knows nothing of the service, its database or its queues. A caller
//! supplies a `reqwest` client (through [`http::Http`]), a [`media::MediaSource`] and a
//! [`token::TokenStore`]; the crate returns typed results and [`error::SdkError`]s that say what a
//! failure proves about the post.
//!
//! # The public surface
//!
//! Every module below is public API and follows semver once the crate is released.
//!
//! - **Entry points**: [`youtube`], [`tiktok`], [`linkedin`], [`bluesky`], [`threads`],
//!   [`instagram`], [`facebook`], [`x`], [`whatsapp`] and [`telegram`], one module per platform.
//!   Their sub-modules (`oauth`, `upload`, `publish`, `read`, `metrics`, `rules`, ...) are public
//!   so that each call can be reached by its own path.
//! - **Shared building blocks**: [`http`], [`oauth`], [`token`], [`media`], [`rules`], [`metrics`],
//!   [`meta`] (what the Meta platforms share), [`imaging`], [`clock`], [`secret`] and [`error`].
//!   The most used names are re-exported at the crate root.
//!
//! The enums that report an error, a status or an outcome, and the structs Relay builds as results,
//! are `#[non_exhaustive]`: a later release may add a variant or a field, so a `match` over them
//! needs a wildcard arm. Structs the caller builds as input (requests, options, configuration) stay
//! open so they can be written as plain struct expressions.
//!
//! The `chrono` types in signatures (`DateTime<Utc>` in [`clock::Clock`] and the token and upload
//! records) are part of this surface: a caller needs the same `chrono` version.

pub mod bluesky;
pub mod clock;
pub mod error;
pub mod facebook;
pub mod http;
pub mod imaging;
pub mod instagram;
pub mod linkedin;
pub mod media;
pub mod meta;
pub mod metrics;
pub mod oauth;
pub mod rules;
pub mod secret;
pub mod telegram;
pub mod threads;
pub mod tiktok;
pub mod token;
pub mod whatsapp;
pub mod x;
pub mod youtube;

pub use clock::{Clock, SystemClock};
pub use error::{ErrorClass, Hint, Phase, SdkError, Seen, classify, redact};
pub use http::{Answer, ApiError, Call, ErrorReader, Http, HttpConfig, RetryPolicy};
pub use media::{ByteStream, ChunkReader, LengthKind, MediaError, MediaSource};
pub use metrics::{MetricsReading, PostMetrics};
pub use rules::{
    CaptionRule, CaptionUnit, ImageRule, MediaFacts, PlatformRules, RuleViolation, VideoRule,
};
pub use secret::Secret;
