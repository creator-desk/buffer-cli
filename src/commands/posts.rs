//! `bfr posts create|get|list|delete`.

use std::path::Path;
use std::time::Duration;

use pk_cli_core::transport::Transport;
use pk_cli_core::{confirm, output, CliError};
use serde_json::{json, Value};

use super::{one_line, Ctx};
use crate::buffer::{self, NewPost};
use crate::cli::{CreateArgs, GetArgs, ListArgs, PostsCmd};
use crate::client::{Client, ALREADY_POSTED, OUTCOME_UNKNOWN};
use crate::config::Config;
use crate::history::{self, History, Record};
use crate::upload::{self, Uploader};
use crate::{config, time};

/// The longest caption TikTok takes with a video, in characters.
pub const TIKTOK_CAPTION_MAX: usize = 2200;

/// The statuses `posts list` shows unless told otherwise.
const DEFAULT_STATUSES: &[&str] = &["scheduled", "sending", "sent", "error"];

pub fn run(ctx: &Ctx, cmd: &PostsCmd) -> Result<(), CliError> {
    match cmd {
        PostsCmd::Create(a) => create(ctx, a),
        PostsCmd::Get(a) => get(ctx, a),
        PostsCmd::List(a) => list(ctx, a),
        PostsCmd::Recover { from } => recover(ctx, from),
        PostsCmd::Delete { id, force } => delete(ctx, id, *force),
    }
}

/// The history of this run's profile. Its file is the same whatever the
/// profile is called by now.
fn history(ctx: &Ctx) -> Result<History, CliError> {
    Ok(History::beside(
        &ctx.store_cfg.path()?,
        &history::file_name(ctx.profile()?),
    ))
}

/// Record a post about to be created. One step under the config's lock,
/// where `profiles remove` drops the history: the profile must still be the
/// one this run started with, or the record would go to a file no profile
/// reads and the video could be posted twice. The history is looked at again
/// too, since another run may have sent the video during the upload.
fn record_before_sending(ctx: &Ctx, record: &Record, a: &CreateArgs) -> Result<(), CliError> {
    config::update(&ctx.store_cfg, |cfg| {
        ctx.still_here(cfg).map_err(|e| {
            e.with_remedy(format!(
                "no post was made; `{} profiles list` names the profiles there are now",
                crate::BIN
            ))
        })?;
        if !a.again {
            // What this look could not read was said before the upload.
            refuse_repeat(ctx, cfg, &record.sha256, &record.channel_id, &a.video)?;
        }
        history(ctx)?.put(record)
    })
}

/// Change the post's record after Buffer answered. With the profile removed
/// meanwhile there is none, and no file is made for it. What Buffer did is
/// already decided, so a failure here is a note, never the command's result.
fn settle_record(ctx: &Ctx, change: impl FnOnce(&History) -> Result<(), CliError>) {
    let settled = config::update(&ctx.store_cfg, |cfg| match ctx.still_here(cfg) {
        Ok(_) => change(&history(ctx)?),
        Err(_) => Ok(()),
    });
    if let Err(e) = settled {
        ctx.note(format!("The post history was not updated: {e}"));
    }
}

/// The caption from --caption or --caption-file, trailing newlines dropped.
fn caption(a: &CreateArgs) -> Result<String, CliError> {
    let text = match (&a.caption, &a.caption_file) {
        (Some(t), _) => t.clone(),
        (None, Some(p)) => std::fs::read_to_string(p).map_err(|e| {
            CliError::Usage(format!("cannot read the caption file {}: {e}", p.display()))
        })?,
        (None, None) => {
            return Err(CliError::Usage(
                "give the caption with --caption-file or --caption".into(),
            ))
        }
    };
    Ok(text.trim_end_matches(['\n', '\r']).to_string())
}

/// `--at` as Buffer's `dueAt`, refused when it is not in the future.
fn due_at(at: Option<&str>, now: i64) -> Result<Option<String>, CliError> {
    let Some(at) = at else { return Ok(None) };
    let secs = time::parse_rfc3339(at)?;
    if secs <= now + 60 {
        return Err(CliError::Usage(format!(
            "--at {at} is not in the future; leave it out to use the queue's next slot"
        )));
    }
    Ok(Some(time::fmt_due_at(secs)))
}

fn create(ctx: &Ctx, a: &CreateArgs) -> Result<(), CliError> {
    // Everything that can be checked here is checked before the keychain or
    // the network.
    let cfg = ctx.config()?;
    ctx.chosen_org(&cfg)?;
    upload::check_video(&a.video)?;
    let text = caption(a)?;
    let due = due_at(a.at.as_deref(), crate::now() as i64)?;
    if !a.dry_run {
        confirm::require_confirmable(a.force, ctx.common.interactive(), "creating a post")?;
    }
    let sha = history::file_sha256(&a.video)?;

    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    let by_service = buffer::SERVICES
        .iter()
        .any(|s| s.eq_ignore_ascii_case(a.channel.trim()));
    let org_hint = if by_service {
        Some(ctx.organization(&client)?)
    } else {
        None
    };
    let ch = buffer::resolve_channel(&client, org_hint.as_deref(), &a.channel)?;
    if let Some(e) = buffer::refuse_automatic(&ch) {
        return Err(e);
    }
    let channel_id = ch["id"].as_str().unwrap_or_default().to_string();
    let service = ch["service"].as_str().unwrap_or_default().to_string();
    let org = ch["organizationId"]
        .as_str()
        .map(str::to_string)
        .or(org_hint)
        .ok_or_else(buffer::no_organization)?;

    let tiktok_flags = a.ai_generated || a.your_brand || a.branded_content;
    if tiktok_flags && service != "tiktok" {
        return Err(CliError::Usage(format!(
            "--ai-generated, --your-brand and --branded-content are TikTok's; this channel is \
             {service}"
        )));
    }
    if service == "tiktok" && text.chars().count() > TIKTOK_CAPTION_MAX {
        return Err(CliError::Usage(format!(
            "the caption is {} characters; TikTok takes {TIKTOK_CAPTION_MAX} with a video",
            text.chars().count()
        )));
    }
    if !a.again {
        say_unread(&refuse_repeat(
            ctx,
            &ctx.config()?,
            &sha,
            &channel_id,
            &a.video,
        )?);
    }
    let tiktok = tiktok_flags.then(|| {
        let mut t = json!({});
        if a.ai_generated {
            t["isAiGenerated"] = true.into();
        }
        if a.your_brand {
            t["isBrandOrganic"] = true.into();
        }
        if a.branded_content {
            t["isBrandedContent"] = true.into();
        }
        t
    });

    let channel_label = format!(
        "{service} channel {} ({})",
        channel_id,
        one_line(ch["name"].as_str().unwrap_or(""), 60)
    );
    let when = due
        .clone()
        .unwrap_or_else(|| "the queue's next slot".to_string());
    if a.dry_run {
        output::emit(
            ctx.json(),
            "post-create",
            json!({
                "dry_run": true,
                "channel_id": channel_id,
                "service": service,
                "channel_name": ch["name"],
                "scheduling_type": "automatic",
                "share_mode": if due.is_some() { "customScheduled" } else { "addToQueue" },
                "scheduled_at": due,
                "video": a.video.display().to_string(),
                "video_sha256": sha,
                "caption_chars": text.chars().count(),
                "tiktok": tiktok,
            }),
            |_| {
                println!(
                    "Would upload {} and post it to the {channel_label}",
                    a.video.display()
                );
                println!("Buffer would publish it itself, at {when}.");
            },
        );
        return Ok(());
    }
    confirm::confirm(
        a.force,
        &format!(
            "Post {} to the {channel_label}, published by Buffer at {when}? It will be public.",
            a.video.display()
        ),
    )?;

    ctx.note(format!("Uploading {} to Buffer…", a.video.display()));
    let up = Uploader {
        client: &client,
        root: ctx.upload_root(),
    };
    let asset = up.upload(&a.video, &org)?;
    let asset_id = asset["id"].as_str().unwrap_or_default().to_string();
    if asset["status"] != "ready" {
        wait_ready(ctx, &client, &org, &asset_id)?;
    }

    let mut record = Record {
        video: a
            .video
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        sha256: sha.clone(),
        channel_id: channel_id.clone(),
        asset_id: asset_id.clone(),
        post_id: None,
        created_at: pk_cli_core::dates::fmt_rfc3339(crate::now() as i64),
    };
    record_before_sending(ctx, &record, a)?;

    let new = NewPost {
        channel_id: &channel_id,
        text: &text,
        asset_id: &asset_id,
        due_at: due.clone(),
        thumbnail_ms: a.thumbnail_ms,
        tiktok,
    };
    let post = match buffer::create_post(&client, &new) {
        Ok(p) => p,
        Err(e) if e.reason() == Some(OUTCOME_UNKNOWN) => {
            // Kept in the history: `posts get --video` finds the post by its
            // asset if Buffer made it.
            return Err(e);
        }
        Err(e) => {
            settle_record(ctx, |h| h.remove(&asset_id));
            return Err(e);
        }
    };
    record.post_id = post["id"].as_str().map(str::to_string);
    settle_record(ctx, |h| h.put(&record));

    let mut v = buffer::post_json(&post);
    v["channel_name"] = ch["name"].clone();
    v["asset_id"] = asset_id.into();
    v["video_sha256"] = sha.into();
    output::emit(ctx.json(), "post-create", v, |v| {
        println!(
            "Created post {} on the {channel_label}.",
            v["id"].as_str().unwrap_or("")
        );
        match v["scheduled_at"].as_str() {
            Some(t) => println!("Buffer publishes it at {t}."),
            None => println!("Buffer publishes it from the queue."),
        }
        println!(
            "`{} posts get {}` shows its status and, once sent, its link.",
            crate::bfr(),
            v["id"].as_str().unwrap_or("")
        );
    });
    Ok(())
}

/// Refuse a video the profile's own history says went to this channel, or one
/// that no profile has says so: the config was lost or made anew, or
/// `history.json` was not adopted. The channel is Buffer's id for it, so it is
/// the same post whoever the history was. Returns what could not be read.
fn refuse_repeat(
    ctx: &Ctx,
    cfg: &Config,
    sha256: &str,
    channel_id: &str,
    video: &Path,
) -> Result<Vec<String>, CliError> {
    if let Some(r) = history(ctx)?.find(sha256, Some(channel_id))? {
        return Err(sent_before(&r, video, None));
    }
    let mut ownerless = history::ownerless(&ctx.store_cfg.path()?, &cfg.profiles);
    match ownerless.find(sha256, |c| c == channel_id) {
        Some((file, r)) => Err(sent_before(&r, video, Some(&file))),
        None => Ok(ownerless.problems),
    }
}

/// Say what the look for an earlier post could not read. Also with
/// `--quiet`: the post may be one that went out before.
fn say_unread(problems: &[String]) {
    if !problems.is_empty() {
        eprintln!(
            "warning: not every post history could be looked at, so a post they hold is not \
             known: {}",
            problems.join("; ")
        );
    }
}

/// The refusal of a video already sent. `lost` is the file of the history no
/// profile has that says so, when it is not the profile's own.
fn sent_before(r: &Record, video: &Path, lost: Option<&str>) -> CliError {
    let bfr = crate::bfr();
    let (by, recover) = match lost {
        Some(file) => {
            // As `profiles leftovers` lists it.
            let name =
                history::storage_of(file).map_or(file.to_string(), |storage| storage.to_string());
            (
                format!(
                    ", says the post history kept under `{name}`, which this config lost track of"
                ),
                format!("`{bfr} posts recover {name}` takes that history over (README, \"A lost config\"); "),
            )
        }
        None => Default::default(),
    };
    match &r.post_id {
        Some(id) => CliError::Usage(format!(
            "{} went to channel {} before, as post {id} ({}){by}",
            video.display(),
            r.channel_id,
            r.created_at
        ))
        .with_remedy(format!(
            "`{bfr} posts get {id}` shows it; {recover}pass --again to post it once more"
        )),
        None => CliError::Usage(format!(
            "{} was sent to channel {} before ({}) and Buffer never confirmed the post{by}",
            video.display(),
            r.channel_id,
            r.created_at
        ))
        .with_remedy(format!(
            "`{bfr} posts get --video {}` looks for it; {recover}pass --again to send it anyway",
            video.display()
        )),
    }
    .because(ALREADY_POSTED)
}

/// `bfr posts recover`: the records of a history no profile has, added to
/// this profile's. In one step under the config's lock, like every other
/// history write.
///
/// Only records of the key's own channels: the file can be another account's,
/// and its posts would be taken for this one's.
fn recover(ctx: &Ctx, from: &str) -> Result<(), CliError> {
    let path = ctx.store_cfg.path()?;
    let find = |cfg: &Config| {
        let ownerless = history::ownerless(&path, &cfg.profiles);
        match ownerless.named(from) {
            Some(lost) => Ok(History::beside(&path, &lost.file())),
            None => {
                say_unread(&ownerless.problems);
                Err(CliError::NotFound(format!(
                    "there is no post history `{from}` that no profile has"
                ))
                .with_remedy(format!("`{} profiles leftovers` lists them", crate::BIN)))
            }
        }
    };
    find(&ctx.config()?)?;
    let mine = channels_of_the_account(&ctx.client(&ctx.transport()?)?)?;
    let (name, file, (added, left), records) = config::update(&ctx.store_cfg, |cfg| {
        let name = ctx.still_here(cfg)?;
        let lost = find(cfg)?;
        let own = history(ctx)?;
        let took = own.take_over(&lost, |c| mine.iter().any(|m| m == c))?;
        Ok((name, lost.file(), took, own.records()?.len()))
    })?;
    output::emit(
        ctx.json(),
        "post-history-recovered",
        json!({
            "profile": name.as_str(),
            "file": file,
            "added": added,
            "other_channel_records": left,
            "records": records,
        }),
        |_| {
            println!(
                "Took {added} record(s) from {file} into the post history of `{name}`, which \
                 now has {records}. {file} stays as it was."
            );
            if left > 0 {
                println!(
                    "{left} record(s) are of channels this key does not reach and were left \
                     there. Do not remove {file} while another profile needs them."
                );
            }
        },
    );
    Ok(())
}

/// Poll the `assets` query until the asset is ready: 5 s first, doubling,
/// at most 60 s apart, for up to about five minutes.
fn wait_ready<T: Transport>(
    ctx: &Ctx,
    client: &Client<'_, T>,
    org: &str,
    id: &str,
) -> Result<(), CliError> {
    let mut wait = Duration::from_secs(5);
    let mut waited = Duration::ZERO;
    while waited < Duration::from_secs(300) {
        ctx.note(format!(
            "Buffer is still processing the video; asking again in {}s",
            wait.as_secs()
        ));
        (client.sleep)(wait);
        waited += wait;
        let found = buffer::assets(client, org, &[id])?;
        match found.first().and_then(|a| a["status"].as_str()) {
            Some("ready") => return Ok(()),
            Some("failed") => {
                return Err(CliError::Upstream(format!(
                    "Buffer could not process the video (asset {id})"
                ))
                .with_remedy("check the file plays, then send it again"))
            }
            Some(_) => {}
            None => {
                return Err(CliError::Upstream(format!(
                    "Buffer no longer has asset {id}"
                )))
            }
        }
        wait = (wait * 2).min(Duration::from_secs(60));
    }
    Err(CliError::Upstream(format!(
        "Buffer was still processing the video after five minutes (asset {id})"
    ))
    .with_remedy(format!(
        "`{} media get {id}` shows when it is ready",
        crate::bfr()
    )))
}

fn get(ctx: &Ctx, a: &GetArgs) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    ctx.chosen_org(&cfg)?;
    if let Some(id) = &a.id {
        let id = config::check_id(id, "post id")?;
        let transport = ctx.transport()?;
        let client = ctx.client(&transport)?;
        let post = buffer::post(&client, &id).map_err(not_found_post(&id))?;
        emit_post(ctx, &post);
        return Ok(());
    }
    let video = a
        .video
        .as_ref()
        .expect("clap requires --video without an id");
    if !video.is_file() {
        return Err(CliError::Usage(format!(
            "{} is not a file",
            video.display()
        )));
    }
    let sha = history::file_sha256(video)?;
    let history = history(ctx)?;
    // With no record of its own, the histories no profile has: `posts create`
    // refuses what they hold, so this finds it.
    let mut ownerless = history::ownerless(&ctx.store_cfg.path()?, &cfg.profiles);
    if history.find(&sha, None)?.is_none() && ownerless.find(&sha, |_| true).is_none() {
        say_unread(&ownerless.problems);
        return Err(CliError::NotFound(format!(
            "{} was never sent from this machine",
            video.display()
        )));
    }
    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    let channel_id = match &a.channel {
        None => None,
        Some(c)
            if buffer::SERVICES
                .iter()
                .any(|s| s.eq_ignore_ascii_case(c.trim())) =>
        {
            let org = ctx.organization(&client)?;
            let ch = buffer::resolve_channel(&client, Some(&org), c)?;
            ch["id"].as_str().map(str::to_string)
        }
        Some(c) => Some(config::check_id(c, "--channel")?),
    };
    let found = match history.find(&sha, channel_id.as_deref())? {
        Some(record) => Some(record),
        None => {
            let asked = |c: &str| channel_id.as_deref().is_none_or(|only| c == only);
            // Buffer is asked only about a record there is. Another account's
            // is not this one's post, and no post found for it is no reason
            // to send the video again.
            let mine = match ownerless.find(&sha, asked) {
                Some(_) => channels_of_the_account(&client)?,
                None => Vec::new(),
            };
            let wanted = |c: &str| asked(c) && mine.iter().any(|m| m == c);
            ownerless.find(&sha, wanted).map(|(_, record)| record)
        }
    };
    let Some(mut record) = found else {
        say_unread(&ownerless.problems);
        return Err(CliError::NotFound(format!(
            "{} was never sent to {} from this machine",
            video.display(),
            match &a.channel {
                Some(_) => "that channel",
                None => "a channel of this account",
            }
        )));
    };
    if let Some(id) = &record.post_id {
        let post = buffer::post(&client, id).map_err(not_found_post(id))?;
        emit_post(ctx, &post);
        return Ok(());
    }
    // Buffer never confirmed the post: look for one carrying the asset.
    let org = ctx.organization(&client)?;
    let statuses: Vec<String> = buffer::STATUSES.iter().map(|s| s.to_string()).collect();
    let (posts, _) = buffer::posts(&client, &org, &record.channel_id, &statuses, 50, None)?;
    match posts
        .iter()
        .find(|p| buffer::has_asset(p, &record.asset_id))
    {
        Some(post) => {
            record.post_id = post["id"].as_str().map(str::to_string);
            settle_record(ctx, |h| h.put(&record));
            emit_post(ctx, post);
            Ok(())
        }
        None => Err(CliError::NotFound(format!(
            "{} was sent ({}) but Buffer has no post with its upload: the post was not made",
            video.display(),
            record.created_at
        ))
        .with_remedy(format!(
            "send it again with `{} posts create ... --again`",
            crate::bfr()
        ))),
    }
}

/// The ids of every channel the key reaches, in all its organizations.
fn channels_of_the_account<T: Transport>(client: &Client<'_, T>) -> Result<Vec<String>, CliError> {
    let account = buffer::account(client)?;
    let mut ids = Vec::new();
    for org in buffer::organizations(&account) {
        let channels = buffer::channels(client, org["id"].as_str().unwrap_or_default())?;
        ids.extend(
            channels
                .iter()
                .filter_map(|c| c["id"].as_str())
                .map(str::to_string),
        );
    }
    Ok(ids)
}

fn not_found_post(id: &str) -> impl Fn(CliError) -> CliError + '_ {
    move |e| {
        if e.exit_code() == 4 {
            CliError::NotFound(format!("no post {id} in the key's organizations"))
        } else {
            e
        }
    }
}

fn emit_post(ctx: &Ctx, post: &Value) {
    output::emit(ctx.json(), "post", buffer::post_json(post), |v| {
        let mut shown = v.clone();
        if let Some(t) = v["text"].as_str() {
            shown["text"] = one_line(t, 100).into();
        }
        output::kv(&shown, 0)
    });
}

fn list(ctx: &Ctx, a: &ListArgs) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    ctx.chosen_org(&cfg)?;
    if !(1..=100).contains(&a.limit) {
        return Err(CliError::Usage(format!(
            "--limit {} is not between 1 and 100",
            a.limit
        )));
    }
    let statuses: Vec<String> = if a.status.is_empty() {
        DEFAULT_STATUSES.iter().map(|s| s.to_string()).collect()
    } else {
        a.status
            .iter()
            .map(|s| {
                let s = s.trim().to_ascii_lowercase();
                if buffer::STATUSES.contains(&s.as_str()) {
                    Ok(s)
                } else {
                    Err(CliError::Usage(format!(
                        "--status `{s}` is not one of {}",
                        buffer::STATUSES.join(", ")
                    )))
                }
            })
            .collect::<Result<_, _>>()?
    };
    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    let by_service = buffer::SERVICES
        .iter()
        .any(|s| s.eq_ignore_ascii_case(a.channel.trim()));
    let org_hint = if by_service {
        Some(ctx.organization(&client)?)
    } else {
        None
    };
    let ch = buffer::resolve_channel(&client, org_hint.as_deref(), &a.channel)?;
    let channel_id = ch["id"].as_str().unwrap_or_default().to_string();
    let org = ch["organizationId"]
        .as_str()
        .map(str::to_string)
        .or(org_hint)
        .ok_or_else(buffer::no_organization)?;
    let (posts, next) = buffer::posts(
        &client,
        &org,
        &channel_id,
        &statuses,
        a.limit,
        a.cursor.as_deref(),
    )?;
    let items: Vec<Value> = posts.iter().map(buffer::post_json).collect();
    output::emit(
        ctx.json(),
        "post-list",
        json!({
            "channel_id": channel_id,
            "statuses": statuses,
            "items": items,
            "next_cursor": next,
        }),
        |v| {
            let rows: Vec<Value> = v["items"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|mut p| {
                    p["text"] = one_line(p["text"].as_str().unwrap_or(""), 40).into();
                    p
                })
                .collect();
            output::table(&output::table_view(
                &rows,
                &["id", "status", "scheduled_at", "sent_at", "url", "text"],
            ));
            if let Some(c) = v["next_cursor"].as_str() {
                println!("More: --cursor {c}");
            }
        },
    );
    Ok(())
}

fn delete(ctx: &Ctx, id: &str, force: bool) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    ctx.chosen_org(&cfg)?;
    let id = config::check_id(id, "post id")?;
    confirm::gate(
        &ctx.common,
        force,
        &format!("Delete post {id} from Buffer? A post already sent stays on the network."),
    )?;
    let transport = ctx.transport()?;
    let client = ctx.client(&transport)?;
    buffer::delete_post(&client, &id).map_err(not_found_post(&id))?;
    output::emit(
        ctx.json(),
        "post-delete",
        json!({"id": id, "deleted": true}),
        |_| ctx.note(format!("Deleted post {id} from Buffer.")),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_must_be_in_the_future() {
        let now = time::parse_rfc3339("2026-12-11T12:00:00Z").unwrap();
        assert_eq!(
            due_at(Some("2026-12-24T18:00:00Z"), now)
                .unwrap()
                .as_deref(),
            Some("2026-12-24T18:00:00.000Z")
        );
        assert_eq!(
            due_at(Some("2026-12-11T11:00:00Z"), now)
                .unwrap_err()
                .exit_code(),
            2
        );
        assert!(due_at(None, now).unwrap().is_none());
    }
}
