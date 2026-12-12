//! `bfr config path|show|set|unset`. `set` and `unset` change one profile's
//! settings and need `--profile`; `show` prints the whole file, or with
//! `--profile` that profile's settings; `path` needs none.

use pk_cli_core::{output, CliError};
use serde_json::json;

use super::{to_json, Ctx};
use crate::cli::ConfigCmd;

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
            let v = match &ctx.profile {
                Some(_) => to_json(&ctx.settings(&cfg)?)?,
                None => to_json(&cfg)?,
            };
            output::emit(ctx.json(), "config", v, |v| output::kv(v, 0));
        }
        ConfigCmd::Set { key, value } => {
            let mut cfg = ctx.config()?;
            let mut settings = ctx.settings(&cfg)?;
            settings.set(key, value)?;
            cfg.set_settings(ctx.profile()?, &settings)?;
            ctx.save_config(&cfg)?;
            output::emit(ctx.json(), "config", to_json(&settings)?, |_| {
                ctx.note(format!("{key} set"))
            });
        }
        ConfigCmd::Unset { key } => {
            let mut cfg = ctx.config()?;
            let mut settings = ctx.settings(&cfg)?;
            settings.unset(key)?;
            cfg.set_settings(ctx.profile()?, &settings)?;
            ctx.save_config(&cfg)?;
            output::emit(ctx.json(), "config", to_json(&settings)?, |_| {
                ctx.note(format!("{key} removed"))
            });
        }
    }
    Ok(())
}
