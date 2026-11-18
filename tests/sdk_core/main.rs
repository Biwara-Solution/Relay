//! The core of the SDK in one test binary: errors, redaction, rules, chunk reading and the HTTP
//! layer. One binary keeps the runner's disk use low; the module names are the plan's file names.

#[path = "../support/mod.rs"]
mod support;

mod chunk_reader;
mod error_classification;
mod http_core;
mod oauth_core;
mod pkce;
mod redaction;
mod rules_core;
mod secret;
mod text_fixtures;
mod token_faults;
mod token_manager;
mod upload_url;
