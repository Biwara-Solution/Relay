//! The typed result of reading a post's numbers back from a platform.

/// The numbers a platform reports for one post. A number the platform does not report is `None`;
/// it is never `0`, because "not reported" and "zero" are different facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PostMetrics {
    pub views: Option<i64>,
    pub likes: Option<i64>,
    pub comments: Option<i64>,
    pub shares: Option<i64>,
    pub saves: Option<i64>,
    pub reach: Option<i64>,
}

/// What `fetch_post_metrics` found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MetricsReading {
    /// The platform answered with numbers (some may be `None`).
    Metrics(PostMetrics),
    /// The platform has no numbers yet; ask again later.
    Pending,
    /// This account can never be read for this post; the code says why (for example
    /// `scope_missing`).
    Unavailable(String),
}
