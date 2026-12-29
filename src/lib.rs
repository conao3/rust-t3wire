//! `t3wire` streams T3 Code state as NDJSON and dispatches commands from headless frontends.

pub mod auth;
pub mod cli;
pub mod client;
pub mod envelope;
pub mod error;
pub mod follow;
pub mod input;
pub mod output;
pub mod policy;
pub mod resume;
pub mod server;
pub mod shorthand;
pub mod socket;
