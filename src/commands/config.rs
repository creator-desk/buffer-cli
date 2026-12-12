//! `bfr config path|show|set|unset`. `set` and `unset` change one profile's
//! settings and need `--profile`; `show` prints the whole file, or with
//! `--profile` that profile's settings; `path` needs none.

use pk_cli_core::{output, CliError};
use serde_json::json;

use super::{to_json, Ctx};
use crate::cli::ConfigCmd;
use crate::config::Settings;

/// `config show --profile`, `config set` and `config unset`: one profile's
/// settings, `{"profile", "settings": {"organization"}}`.
pub const SETTINGS_SCHEMA: &str = "profile-settings";

/// `config show` without `--profile`: the whole file as stored, the
/// `profiles` and, until it moves under the adopted profile, the top-level
/// `organization` from before profiles.
pub const FILE_SCHEMA: &str = "config-file";

fn settings_json(profile: &str, settings: &Settings) -> Result<serde_json::Value, CliError> {
    Ok(json!({"profile": profile, "settings": to_json(settings)?}))
}

pub fn run(ctx: &Ctx, cmd: &ConfigCmd) -> Result<(), CliError> {
    match cmd {
        ConfigCmd::Path => {
            let p = ctx.store_cfg.path()?;
            output::emit(
                ctx.json(),
                "config-path",
                json!({"path": p.display().to_string()}),
                |v| println!("{}", v["path"].as_str().unwrap_or("")),
            );
        }
        ConfigCmd::Show => {
            let cfg = ctx.config()?;
            match &ctx.profile {
                Some(_) => {
                    let name = ctx.still_here(&cfg)?;
                    let v = settings_json(name.as_str(), &cfg.settings(&name)?)?;
                    output::emit(ctx.json(), SETTINGS_SCHEMA, v, |v| output::kv(v, 0));
                }
                None => {
                    output::emit(ctx.json(), FILE_SCHEMA, to_json(&cfg)?, |v| {
                        output::kv(v, 0)
                    });
                }
            }
        }
        ConfigCmd::Set { key, value } => {
            let (name, settings) = ctx.update_settings(|s| s.set(key, value))?;
            let v = settings_json(name.as_str(), &settings)?;
            output::emit(ctx.json(), SETTINGS_SCHEMA, v, |_| {
                ctx.note(format!("{key} set"))
            });
        }
        ConfigCmd::Unset { key } => {
            let (name, settings) = ctx.update_settings(|s| s.unset(key))?;
            let v = settings_json(name.as_str(), &settings)?;
            output::emit(ctx.json(), SETTINGS_SCHEMA, v, |_| {
                ctx.note(format!("{key} removed"))
            });
        }
    }
    Ok(())
}
