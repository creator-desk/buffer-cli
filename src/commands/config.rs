//! `bfr config path|show|set|unset`.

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
            let v = to_json(&cfg)?;
            output::emit(ctx.json(), "config", v, |v| output::kv(v, 0));
        }
        ConfigCmd::Set { key, value } => {
            let mut cfg = ctx.config()?;
            cfg.set(key, value)?;
            ctx.save_config(&cfg)?;
            output::emit(ctx.json(), "config", to_json(&cfg)?, |_| {
                ctx.note(format!("{key} set"))
            });
        }
        ConfigCmd::Unset { key } => {
            let mut cfg = ctx.config()?;
            cfg.unset(key)?;
            ctx.save_config(&cfg)?;
            output::emit(ctx.json(), "config", to_json(&cfg)?, |_| {
                ctx.note(format!("{key} removed"))
            });
        }
    }
    Ok(())
}
