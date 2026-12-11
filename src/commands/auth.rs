//! `bfr auth login|status|logout|set-credential|key`.

use pk_cli_auth::{AuthMethod, AuthStatus};
use pk_cli_core::{output, CliError};
use pk_cli_secrets::Secret;
use serde_json::{json, Value};

use super::Ctx;
use crate::buffer;
use crate::cli::{AuthCmd, LoginCmd, StatusArgs};
use crate::client::Client;
use crate::store::{self, Source};
use crate::BIN;

pub fn run(ctx: &Ctx, cmd: &AuthCmd) -> Result<(), CliError> {
    match cmd {
        AuthCmd::Login(a) => login(ctx, a),
        AuthCmd::Status(a) => status(ctx, a),
        AuthCmd::Logout(a) => logout(ctx, a.forget),
        AuthCmd::SetCredential(a) => {
            let store = ctx.store()?;
            if store.has_key()? && !a.overwrite {
                return Err(already_stored());
            }
            let key = clean(a.source.read(None)?)?;
            store.set_key(&key)?;
            output::emit(
                ctx.json(),
                "auth-login",
                json!({"stored": true, "verified": false}),
                |_| ctx.note("API key stored in the keychain vault, not checked with Buffer."),
            );
            Ok(())
        }
        AuthCmd::Key(a) => {
            let store = ctx.store()?;
            let code = store.vault().check_key(a)?.emit(ctx.json());
            if code != 0 {
                // The report is the one document; an error would be another.
                std::process::exit(code);
            }
            Ok(())
        }
    }
}

fn already_stored() -> CliError {
    CliError::Usage("an API key is already stored".into())
        .with_remedy("pass --overwrite to replace it")
}

/// A key as pasted: surrounding whitespace dropped, and refused when empty
/// or when it holds whitespace inside, which no Buffer key does.
fn clean(key: Secret) -> Result<Secret, CliError> {
    let t = key.expose().trim();
    if t.is_empty() {
        return Err(CliError::Usage("the API key is empty".into()));
    }
    if t.chars().any(char::is_whitespace) {
        return Err(CliError::Usage(
            "the API key holds whitespace; give the key alone".into(),
        ));
    }
    Ok(Secret::new(t))
}

fn login(ctx: &Ctx, a: &LoginCmd) -> Result<(), CliError> {
    let args = &a.login;
    let explicit = args.source.stdin || args.source.from_env.is_some();
    if !explicit && (args.non_interactive || !ctx.common.interactive()) {
        return Err(CliError::Usage(
            "no API key given: pipe it in with --stdin, or name a variable with --from-env".into(),
        )
        .with_remedy(format!(
            "create a key at https://publish.buffer.com/settings/api, then `pbpaste | {BIN} \
             auth login --stdin`"
        )));
    }
    let store = ctx.store()?;
    if store.has_key()? && !args.overwrite {
        return Err(already_stored());
    }
    let prompt = if explicit {
        None
    } else {
        Some("Buffer API key")
    };
    let key = clean(args.source.read(prompt)?)?;

    if args.no_verify {
        store.set_key(&key)?;
        output::emit(
            ctx.json(),
            "auth-login",
            json!({"stored": true, "verified": false}),
            |_| ctx.note("API key stored in the keychain vault, not checked with Buffer."),
        );
        return Ok(());
    }

    // Read the account with the new key before storing it, so a key Buffer
    // refuses is never kept.
    let transport = ctx.transport()?;
    let client = Client::new(&transport, ctx.api_root(), Secret::new(key.expose()))
        .verbose(ctx.common.verbose);
    let account = buffer::account(&client)?;
    store.set_key(&key)?;

    let orgs = buffer::organizations(&account);
    let mut cfg = ctx.config()?;
    let still_reached = cfg
        .organization
        .as_deref()
        .is_some_and(|id| orgs.iter().any(|o| o["id"] == id));
    if !still_reached {
        cfg.organization = match orgs.as_slice() {
            [one] => one["id"].as_str().map(str::to_string),
            _ => None,
        };
        ctx.save_config(&cfg)?;
    }
    output::emit(
        ctx.json(),
        "auth-login",
        json!({
            "stored": true,
            "verified": true,
            "organization": cfg.organization,
            "organizations": orgs,
        }),
        |v| {
            println!("API key stored; Buffer accepted it.");
            match v["organization"].as_str() {
                Some(id) => println!("Organization: {id}"),
                None if orgs.is_empty() => println!("The key reaches no organization."),
                None => println!(
                    "The key reaches {} organizations: pick one with `{BIN} config set \
                     organization <ID>` (`{BIN} account` lists them).",
                    orgs.len()
                ),
            }
        },
    );
    Ok(())
}

fn status(ctx: &Ctx, a: &StatusArgs) -> Result<(), CliError> {
    let cfg = ctx.config()?;
    let env = store::env_key().is_some();
    let stored = ctx.store()?.has_key()?;
    let mut st = AuthStatus::new(true, env || stored, AuthMethod::Password);
    st.credential_in_keychain = Some(stored);
    st.account = ctx.chosen_org(&cfg)?;
    let mut v = st.to_json();
    match (env, stored) {
        (true, _) => v["key_source"] = Source::Env.as_str().into(),
        (false, true) => v["key_source"] = Source::Vault.as_str().into(),
        (false, false) => {}
    }
    if a.check && (env || stored) {
        let transport = ctx.transport()?;
        let client = ctx.client(&transport)?;
        match buffer::account(&client) {
            Ok(account) => {
                v["session_valid"] = true.into();
                v["organizations"] = buffer::organizations(&account)
                    .iter()
                    .map(|o| o["id"].clone())
                    .collect::<Vec<Value>>()
                    .into();
            }
            Err(e) if e.is_auth() => {
                v["session_valid"] = false.into();
                v["authenticated"] = false.into();
            }
            Err(e) => return Err(e),
        }
    }
    output::emit(ctx.json(), "auth-status", v, |v| {
        let yes = |b: bool| if b { "yes" } else { "no" };
        println!("Authenticated: {}", yes(v["authenticated"] == true));
        println!(
            "API key:       {}",
            match v["key_source"].as_str() {
                Some("env") => "from BFR_API_KEY",
                Some(_) => "stored in the keychain vault",
                None => "none stored",
            }
        );
        if let Some(org) = v["account"].as_str() {
            println!("Organization:  {org}");
        }
        if let Some(valid) = v["session_valid"].as_bool() {
            println!(
                "Buffer:        {}",
                if valid {
                    "accepts the key"
                } else {
                    "refuses the key"
                }
            );
        }
        if v["authenticated"] != true {
            println!("Next:          `{BIN} auth login --stdin` with the key on standard input");
        }
    });
    Ok(())
}

fn logout(ctx: &Ctx, forget: bool) -> Result<(), CliError> {
    let store = ctx.store()?;
    let removed = store.delete_key()?;
    let mut cleared = 0;
    if forget {
        cleared = store.clear()?;
        ctx.store_cfg.clear()?;
    }
    output::emit(
        ctx.json(),
        "auth-logout",
        json!({"removed": removed, "forgot": forget, "entries_cleared": cleared}),
        |_| {
            ctx.note(match (removed, forget) {
                (true, false) => "API key removed. It still works at Buffer until it is deleted at https://publish.buffer.com/settings/api.",
                (false, false) => "No API key was stored.",
                (_, true) => "API key, vault key and settings removed.",
            });
            if store::env_key().is_some() {
                ctx.note("BFR_API_KEY is still set in this shell and still works.");
            }
        },
    );
    Ok(())
}
