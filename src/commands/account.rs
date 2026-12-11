//! `bfr account` and `bfr limits`.

use pk_cli_core::{output, CliError};
use serde_json::json;

use super::Ctx;
use crate::buffer;

pub fn show(ctx: &Ctx) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    let chosen = ctx.chosen_org(&cfg)?;
    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    let account = buffer::account(&client)?;
    let orgs = buffer::organizations(&account);
    output::emit(
        ctx.json(),
        "account",
        json!({
            "id": account["id"],
            "name": account["name"],
            "organization": chosen,
            "organizations": orgs,
        }),
        |v| {
            println!("Account: {}", v["id"].as_str().unwrap_or(""));
            if let Some(n) = v["name"].as_str() {
                println!("Name:    {}", super::one_line(n, 80));
            }
            println!();
            let rows: Vec<serde_json::Value> = v["organizations"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|o| {
                    let chosen = if o["id"] == v["organization"] { "yes" } else { "" };
                    json!({"chosen": chosen, "id": o["id"], "name": o["name"], "channels": o["channel_count"]})
                })
                .collect();
            output::table(&output::table_view(
                &rows,
                &["id", "name", "channels", "chosen"],
            ));
        },
    );
    Ok(())
}

/// One cheap request, for the `RateLimit` headers Buffer sends with every
/// answer.
pub fn limits(ctx: &Ctx) -> Result<(), CliError> {
    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    client.query("query Limits { account { id } }", json!({}))?;
    let limits = client.limits.borrow().clone().ok_or_else(|| {
        CliError::Upstream("Buffer answered without its RateLimit headers".into())
    })?;
    output::emit(ctx.json(), "rate-limits", limits.to_json(), |v| {
        let rows: Vec<serde_json::Value> = v["windows"].as_array().cloned().unwrap_or_default();
        output::table(&output::table_view(
            &rows,
            &["window", "remaining", "quota", "resets_in_secs"],
        ));
        if let Some(c) = v["credits"].as_i64() {
            println!("API credits: {c}");
        }
    });
    Ok(())
}
