//! The YouTube client against local fake servers, one binary: OAuth, discovery, the resumable
//! upload (session first, chunk arithmetic, resume, expiry), the error table, reading a video
//! back, the numbers and the options. Quirk ids (`q_y1` ...) are the plan's.

#[path = "../support/mod.rs"]
mod support;

mod data;
mod discover;
mod errors_table;
mod fake;
mod metrics;
mod oauth_flow;
mod quota_and_scope;
mod rules_options;
mod status;
mod upload;
