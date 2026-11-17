//! The Bluesky client against local fake servers, in one binary. The module names follow the
//! rows of the plan (S1 to S9); fixtures are in `tests/fixtures/bluesky`. The memory test is its
//! own binary (`bluesky_memory`) because it reads the whole process's high-water mark.

#[path = "../support/mod.rs"]
mod support;

/// The text of a fixture file.
macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bluesky/",
            $name
        ))
    };
}

mod common;
mod errors;
mod facets;
mod images;
mod read_metrics;
mod session;
mod video;
