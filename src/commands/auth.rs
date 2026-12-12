//! `bfr auth login|status|logout|set-credential|key`.

use pk_cli_auth::{AuthMethod, AuthStatus};
use pk_cli_core::{output, CliError};
use pk_cli_secrets::Secret;
use serde_json::{json, Value};

use super::Ctx;
use crate::buffer;
use crate::cli::{AuthCmd, LoginCmd, StatusArgs};
use crate::client::Client;
use crate::config::Settings;
use crate::store;
use pk_cli_config::profile::ProfileName;

pub fn run(ctx: &Ctx, cmd: &AuthCmd) -> Result<(), CliError> {
    match cmd {
        AuthCmd::Login(a) => login(ctx, a),
        AuthCmd::Status(a) => status(ctx, a),
        AuthCmd::Logout(a) => logout(ctx, a.forget),
        AuthCmd::SetCredential(a) => {
            let name = ctx.profile()?;
            let entry = ctx.key_entry(&ctx.config()?)?;
            let store = ctx.store()?;
            if store.has_key(&entry)? && !a.overwrite {
                return Err(already_stored(name));
            }
            let key = clean(a.source.read(None)?)?;
            ctx.store_key(&store, &entry, &key)?;
            stored_unchecked(ctx, name);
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

fn already_stored(name: &ProfileName) -> CliError {
    CliError::Usage(format!("an API key is already stored for profile `{name}`"))
        .with_remedy("pass --overwrite to replace it")
}

/// The `auth-login` document of a key stored without asking Buffer.
fn stored_unchecked(ctx: &Ctx, name: &ProfileName) {
    output::emit(
        ctx.json(),
        "auth-login",
        json!({"stored": true, "verified": false, "profile": name.as_str()}),
        |_| {
            ctx.note(format!(
                "API key stored for profile `{name}` in the keychain vault, not checked with \
                 Buffer."
            ))
        },
    );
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
            "create a key at https://publish.buffer.com/settings/api, then `pbpaste | {} \
             auth login --stdin`",
            crate::bfr()
        )));
    }
    let name = ctx.profile()?;
    let entry = ctx.key_entry(&ctx.config()?)?;
    let store = ctx.store()?;
    if store.has_key(&entry)? && !args.overwrite {
        return Err(already_stored(name));
    }
    let prompt = if explicit {
        None
    } else {
        Some("Buffer API key")
    };
    let key = clean(args.source.read(prompt)?)?;

    if args.no_verify {
        ctx.store_key(&store, &entry, &key)?;
        stored_unchecked(ctx, name);
        return Ok(());
    }

    // Read the account with the new key before storing it, so a key Buffer
    // refuses is never kept.
    let transport = ctx.transport()?;
    let client = Client::new(&transport, ctx.api_root(), Secret::new(key.expose()))
        .verbose(ctx.common.verbose);
    let account = buffer::account(&client)?;
    // Kept to put back if the account cannot be recorded. One that does not
    // read (a damaged entry, which a login replaces) has nothing to restore.
    let previous = if store.has_key(&entry)? {
        store.key(&entry).ok().flatten()
    } else {
        None
    };
    ctx.store_key(&store, &entry, &key)?;

    let orgs = buffer::organizations(&account);
    let recorded = ctx.update_settings(Some(&entry), |s| {
        let still_reached = s
            .organization
            .as_deref()
            .is_some_and(|id| orgs.iter().any(|o| o["id"] == id));
        if !still_reached {
            s.organization = match orgs.as_slice() {
                [one] => one["id"].as_str().map(str::to_string),
                _ => None,
            };
        }
        Ok(())
    });
    let settings = match recorded {
        Ok(s) => s,
        Err(e) => {
            // The new key must not stay beside the earlier account's
            // organization.
            if let Err(undo) = store.put_back(&entry, &key, previous.as_ref()) {
                ctx.note(format!("the key from before could not be put back: {undo}"));
            }
            return Err(e);
        }
    };
    output::emit(
        ctx.json(),
        "auth-login",
        json!({
            "stored": true,
            "verified": true,
            "profile": name.as_str(),
            "organization": settings.organization,
            "organizations": orgs,
        }),
        |v| {
            let bfr = crate::bfr();
            println!("API key stored; Buffer accepted it.");
            match v["organization"].as_str() {
                Some(id) => println!("Organization: {id}"),
                None if orgs.is_empty() => println!("The key reaches no organization."),
                None => println!(
                    "The key reaches {} organizations: pick one with `{bfr} config set \
                     organization <ID>` (`{bfr} account` lists them).",
                    orgs.len()
                ),
            }
        },
    );
    Ok(())
}

fn status(ctx: &Ctx, a: &StatusArgs) -> Result<(), CliError> {
    store::refuse_env_key()?;
    let cfg = ctx.config()?;
    let stored = ctx.store()?.has_key(&ctx.key_entry(&cfg)?)?;
    let mut st = AuthStatus::new(true, stored, AuthMethod::Password);
    st.credential_in_keychain = Some(stored);
    st.account = ctx.chosen_org(&cfg)?;
    let mut v = st.to_json();
    v["profile"] = ctx.profile()?.as_str().into();
    if v["account"].is_string() {
        let source = ctx.org.as_ref().map_or("profile", |_| "override");
        v["organization_source"] = source.into();
    }
    if stored {
        v["key_source"] = "keychain".into();
    }
    if a.check && stored {
        let transport = ctx.transport()?;
        let client = ctx.client(&transport)?;
        match buffer::account(&client) {
            Ok(account) => {
                v["session_valid"] = true.into();
                let reached: Vec<Value> = buffer::organizations(&account)
                    .iter()
                    .map(|o| o["id"].clone())
                    .collect();
                // The config can name another account's organization, as
                // after a rollback: the key decides where a post goes.
                if let Some(org) = v["account"].as_str() {
                    v["organization_reached"] = reached.iter().any(|id| id == org).into();
                }
                v["organizations"] = reached.into();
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
        println!("Profile:       {}", v["profile"].as_str().unwrap_or(""));
        println!("Authenticated: {}", yes(v["authenticated"] == true));
        println!(
            "API key:       {}",
            match v["key_source"].as_str() {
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
        if v["organization_reached"] == false && v["organization_source"] == "override" {
            println!(
                "Mismatch:      the key does not reach that organization, which came from \
                 --org or BFR_ORG, not from the profile. Change or unset it."
            );
        } else if v["organization_reached"] == false {
            let bfr = crate::bfr();
            println!(
                "Mismatch:      the key does not reach that organization. Sign in to its \
                 account again with `{bfr} auth login --overwrite`, or pick one the key \
                 reaches: `{bfr} account`, then `{bfr} config set organization <ID>`"
            );
        }
        if v["authenticated"] != true {
            println!(
                "Next:          `{} auth login --stdin` with the key on standard input",
                crate::bfr()
            );
        }
    });
    Ok(())
}

/// What [`sign_out`] removed.
#[derive(Debug, PartialEq)]
struct SignedOut {
    removed: bool,
    /// The vault's key was left in place: always, without `--forget`.
    vault_kept: bool,
}

/// Remove the key in `entry`, the profile's when the command started; with
/// `forget` its settings too, and the vault's keychain key once no entry is
/// left ([`store::Store::clear_if_empty`]). One step under the config's
/// lock, so a profile replaced meanwhile is refused with nothing removed. It
/// looks at entry files and deletes the keychain item without reading it:
/// nothing raises a dialog while the lock is held.
fn sign_out(
    ctx: &Ctx,
    store: &store::Store,
    entry: &str,
    forget: bool,
) -> Result<SignedOut, CliError> {
    let name = ctx.profile()?;
    if !forget {
        return crate::config::update(&ctx.store_cfg, |cfg| {
            ctx.still_here(cfg, Some(entry))?;
            Ok(SignedOut {
                removed: store.delete_key(entry)?,
                vault_kept: true,
            })
        });
    }
    crate::config::forget_account(&ctx.store_cfg, name, |cfg| {
        ctx.still_here(cfg, Some(entry))?;
        let removed = store.delete_key(entry)?;
        cfg.set_settings(name, &Settings::default())?;
        Ok(SignedOut {
            removed,
            vault_kept: !store.clear_if_empty()?,
        })
    })
}

fn logout(ctx: &Ctx, forget: bool) -> Result<(), CliError> {
    let name = ctx.profile()?;
    let entry = ctx.key_entry(&ctx.config()?)?;
    let SignedOut {
        removed,
        vault_kept,
    } = sign_out(ctx, &ctx.store()?, &entry, forget)?;
    output::emit(
        ctx.json(),
        "auth-logout",
        json!({
            "profile": name.as_str(),
            "removed": removed,
            "forgot": forget,
            // Always 0, as only an empty vault is cleared. 0.1 had the field.
            "entries_cleared": 0,
            "vault_kept": vault_kept,
        }),
        |_| {
            ctx.note(match (removed, forget) {
                (true, false) => "API key removed. It still works at Buffer until it is deleted at https://publish.buffer.com/settings/api.",
                (false, false) => "No API key was stored for this profile.",
                (_, true) if vault_kept => "API key and the profile's settings removed; the vault's key stays for the other keys it holds.",
                (_, true) => "API key, the profile's settings and the vault's key removed.",
            });
        },
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Store, LEGACY_KEY};
    use pk_cli_auth::vault::{MemoryKeys, Vault};

    /// The profile was removed, and its name given to the earlier key,
    /// after logout looked up where its key is: neither key is the one it
    /// was asked to remove, and nothing goes.
    #[test]
    fn a_logout_of_a_profile_replaced_meanwhile_removes_nothing() {
        for forget in [false, true] {
            let (dir, ctx) = Ctx::for_test(&format!("logout-{forget}"));
            let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
            let entry = ctx.key_entry(&ctx.config().unwrap()).unwrap();
            let key = Secret::new("synthetic-key-0001");
            store.set_key(&entry, &key).unwrap();
            store.set_key(LEGACY_KEY, &key).unwrap();
            let work = ctx.profile().unwrap().clone();
            crate::config::update(&ctx.store_cfg, |cfg| {
                cfg.profiles.remove(&work);
                cfg.profiles.adopt_legacy(work.clone(), LEGACY_KEY)?;
                cfg.set_settings(
                    &work,
                    &Settings {
                        organization: Some("000000000000000000000b01".into()),
                    },
                )
            })
            .unwrap();
            assert!(sign_out(&ctx, &store, &entry, forget).is_err());
            assert!(store.has_key(&entry).unwrap() && store.has_key(LEGACY_KEY).unwrap());
            let cfg = ctx.config().unwrap();
            assert!(cfg.settings(&work).unwrap().organization.is_some());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A profile signed in after `--forget` started keeps its key: what
    /// else the vault holds is looked at under the lock.
    #[test]
    fn a_forget_sees_a_profile_added_meanwhile() {
        let (dir, ctx) = Ctx::for_test("forget-added");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let entry = ctx.key_entry(&ctx.config().unwrap()).unwrap();
        let key = Secret::new("synthetic-key-0001");
        store.set_key(&entry, &key).unwrap();
        crate::config::update(&ctx.store_cfg, |cfg| {
            cfg.profiles.add(ProfileName::parse("home")?);
            Ok(())
        })
        .unwrap();
        store.set_key("home/api-key", &key).unwrap();
        let out = sign_out(&ctx, &store, &entry, true).unwrap();
        assert!(out.removed && out.vault_kept);
        assert!(store.has_key("home/api-key").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
