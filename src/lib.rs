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

static PROFILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Record the profile this run acts on, so the commands a message names
/// carry it. Set once, after `--profile` is checked.
pub fn set_profile(name: &str) {
    let _ = PROFILE.set(name.to_string());
}

/// `bfr --profile <NAME>`, the start of a command a message names: the
/// run's profile when it has one, else the placeholder.
pub fn bfr() -> String {
    format!(
        "{BIN} --profile {}",
        PROFILE.get().map_or("<NAME>", String::as_str)
    )
}

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
