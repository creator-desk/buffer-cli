//! `bfr channels list|get`.

use pk_cli_core::{output, CliError};
use serde_json::Value;

use super::Ctx;
use crate::buffer;
use crate::cli::ChannelsCmd;

pub fn run(ctx: &Ctx, cmd: &ChannelsCmd) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    ctx.chosen_org(&cfg)?;
    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    match cmd {
        ChannelsCmd::List => {
            let org = ctx.organization(&client)?;
            let items: Vec<Value> = buffer::channels(&client, &org)?
                .iter()
                .map(buffer::channel_json)
                .collect();
            output::emit_list(
                ctx.json(),
                "channel",
                items,
                &[
                    "id",
                    "service",
                    "name",
                    "type",
                    "publishing",
                    "queue_paused",
                ],
            );
        }
        ChannelsCmd::Get { channel } => {
            let org = if buffer::SERVICES
                .iter()
                .any(|s| s.eq_ignore_ascii_case(channel))
            {
                Some(ctx.organization(&client)?)
            } else {
                None
            };
            let ch = buffer::resolve_channel(&client, org.as_deref(), channel)?;
            output::emit(ctx.json(), "channel", buffer::channel_json(&ch), |v| {
                output::kv(v, 0)
            });
        }
    }
    Ok(())
}
