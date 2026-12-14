//! bfr: Buffer's public GraphQL API from the command line. `main` parses the
//! command tree and dispatches; the modules hold the rest so the tests can
//! reach them.

use std::path::PathBuf;

use pk_cli_config::profile::StoredProfile;
use pk_cli_config::ConfigStore;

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
pub const REPO: &str = "creator-desk/buffer-cli";

/// The config this run uses and the profile it acts on.
static PROFILE: std::sync::OnceLock<(PathBuf, StoredProfile)> = std::sync::OnceLock::new();

/// Record the profile this run acts on, so the commands a message names
/// carry it. Set once, after `--profile` is checked.
pub fn set_profile(config: PathBuf, profile: &StoredProfile) {
    let _ = PROFILE.set((config, profile.clone()));
}

/// `bfr --profile <NAME>`, the start of a command a message names: the
/// run's profile when it has one, else the placeholder. It is the name the
/// profile has now, as another account can have its earlier one. With the
/// profile removed it is the placeholder too. Call it where the message is
/// made, after the work it is about.
pub fn bfr() -> String {
    let name = PROFILE.get().and_then(|(config, profile)| {
        match ConfigStore::new(BIN)
            .with_override(Some(config.clone()))
            .load::<config::Config>()
        {
            Ok(now) => now.profiles.holder(profile).ok(),
            Err(_) => Some(profile.name().clone()),
        }
    });
    let name = name.as_ref().map_or("<NAME>", |n| n.as_str());
    format!("{BIN} --profile {name}")
}

/// Unix seconds now.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
