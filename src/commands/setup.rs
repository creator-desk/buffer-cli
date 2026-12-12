//! `info`.

use pk_cli_core::info::{AuthInfo, CliInfo};
use pk_cli_core::{output, CliError};

use super::{to_json, Ctx};
use crate::{BIN, REPO};

pub fn info(_ctx: &Ctx) -> Result<(), CliError> {
    let info = CliInfo::new(
        BIN,
        env!("CARGO_PKG_VERSION"),
        &format!("https://github.com/{REPO}"),
        AuthInfo {
            required: true,
            method: "password".into(),
            login_hint: Some(format!(
                "{BIN} profiles add <NAME>; pbpaste | {BIN} --profile <NAME> auth login --stdin"
            )),
        },
        &[
            "profiles", "auth", "account", "channels", "media", "posts", "limits", "api", "config",
        ],
    )
    .with_build(pk_cli_core::build_info!());
    output::json(&to_json(&info)?);
    Ok(())
}
