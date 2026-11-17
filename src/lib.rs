#![forbid(unsafe_code)]
//! Reusable platform clients for YouTube, TikTok, LinkedIn and Bluesky.
//!
//! This crate is a leaf: it knows nothing of the service, its database or its queues. A caller
//! supplies a `reqwest` client (through [`http::Http`]), a [`media::MediaSource`] and a
//! [`token::TokenStore`]; the crate returns typed results and [`error::SdkError`]s that say what a
//! failure proves about the post.

pub mod bluesky;
pub mod clock;
pub mod error;
pub mod http;
pub mod imaging;
pub mod linkedin;
pub mod media;
pub mod metrics;
pub mod oauth;
pub mod rules;
pub mod secret;
pub mod tiktok;
pub mod token;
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
