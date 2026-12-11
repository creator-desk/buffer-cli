//! `bfr media upload|get`.

use pk_cli_core::{output, CliError};
use serde_json::{json, Value};

use super::Ctx;
use crate::cli::MediaCmd;
use crate::upload::{self, Uploader};
use crate::{buffer, config};

pub fn run(ctx: &Ctx, cmd: &MediaCmd) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    ctx.chosen_org(&cfg)?;
    match cmd {
        MediaCmd::Upload { file } => {
            upload::check_video(file)?;
            let transport = ctx.transport()?;
            let client = ctx.client(&transport)?;
            let org = ctx.organization(&client)?;
            let up = Uploader {
                client: &client,
                root: ctx.upload_root(),
            };
            ctx.note(format!("Uploading {} to Buffer…", file.display()));
            let asset = up.upload(file, &org)?;
            output::emit(ctx.json(), "asset", upload::asset_json(&asset), |v| {
                println!("{}", v["id"].as_str().unwrap_or(""));
            });
        }
        MediaCmd::Get { ids } => {
            let ids = ids
                .iter()
                .map(|i| config::check_id(i, "asset id"))
                .collect::<Result<Vec<_>, _>>()?;
            let transport = ctx.transport()?;
            let client = ctx.client(&transport)?;
            let org = ctx.organization(&client)?;
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            let found = buffer::assets(&client, &org, &refs)?;
            let items: Vec<Value> = found.iter().map(upload::asset_json).collect();
            let missing: Vec<&String> = ids
                .iter()
                .filter(|id| !found.iter().any(|a| a["id"] == id.as_str()))
                .collect();
            output::emit(
                ctx.json(),
                "asset-list",
                json!({"items": items, "missing": missing}),
                |v| {
                    let rows = v["items"].as_array().cloned().unwrap_or_default();
                    output::table(&output::table_view(
                        &rows,
                        &["id", "type", "status", "mime_type"],
                    ));
                    for m in v["missing"].as_array().into_iter().flatten() {
                        println!("Not found: {}", m.as_str().unwrap_or(""));
                    }
                },
            );
            if !missing.is_empty() && found.is_empty() {
                // The list above is the one document.
                std::process::exit(4);
            }
        }
    }
    Ok(())
}
