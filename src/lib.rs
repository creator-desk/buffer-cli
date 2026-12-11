//! bfr: Buffer's public GraphQL API from the command line. `main` parses the
//! command tree and dispatches; the modules hold the rest so the tests can
//! reach them.

pub mod buffer;
pub mod cli;
pub mod client;
pub mod commands;
pub mod config;
pub mod history;
pub mod store;
pub mod time;
pub mod upload;

pub const BIN: &str = "bfr";
pub const REPO: &str = "piekstra/buffer-cli";

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
