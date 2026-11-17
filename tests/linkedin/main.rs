//! The LinkedIn client against local fakes, in one binary: the modules are the plan's rows
//! (`q_n1` .. `q_n12`). Nothing here reaches LinkedIn.

#[path = "../support/mod.rs"]
mod support;

mod api;
mod carousel;
mod common;
mod depth;
mod errors;
mod identity;
mod metrics;
mod oauth;
mod publish;
mod read;
mod rules;
mod text;
mod upload;
