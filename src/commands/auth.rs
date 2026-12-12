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
use crate::store::{self, Store};
use pk_cli_config::profile::ProfileName;

pub fn run(ctx: &Ctx, cmd: &AuthCmd) -> Result<(), CliError> {
    match cmd {
        AuthCmd::Login(a) => login(ctx, a),
        AuthCmd::Status(a) => status(ctx, a),
        AuthCmd::Logout(a) => logout(ctx, a.forget),
        AuthCmd::SetCredential(a) => {
            let store = ctx.store()?;
            before_reading(ctx, &store, a.overwrite)?;
            let key = clean(a.source.read(None)?)?;
            stored_unchecked(ctx, &ctx.store_key(&store, &key)?);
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

/// What can refuse a new key, checked before anyone gives it: one already
/// stored, and a lock that cannot be taken.
fn before_reading(ctx: &Ctx, store: &Store, overwrite: bool) -> Result<(), CliError> {
    if store.has_key(&ctx.key_entry()?)? && !overwrite {
        return Err(CliError::Usage(format!(
            "an API key is already stored for profile `{}`",
            ctx.profile()?.name()
        ))
        .with_remedy("pass --overwrite to replace it"));
    }
    store.lock().before_signin()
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
    let entry = ctx.key_entry()?;
    let store = ctx.store()?;
    before_reading(ctx, &store, args.overwrite)?;
    let prompt = if explicit {
        None
    } else {
        Some("Buffer API key")
    };
    let key = clean(args.source.read(prompt)?)?;

    if args.no_verify {
        stored_unchecked(ctx, &ctx.store_key(&store, &key)?);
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
    ctx.store_key(&store, &key)?;

    let orgs = buffer::organizations(&account);
    let recorded = ctx.update_settings(|s| {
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
    let (name, settings) = match recorded {
        Ok(s) => s,
        Err(e) => {
            // The new key must not stay beside the earlier account's
            // organization.
            let undone = store
                .lock()
                .store_signin(|| store.put_back(&entry, &key, previous.as_ref()));
            if let Err(undo) = undone {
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
    let stored = ctx.store()?.has_key(&ctx.key_entry()?)?;
    let mut st = AuthStatus::new(true, stored, AuthMethod::Password);
    st.credential_in_keychain = Some(stored);
    st.account = ctx.chosen_org(&cfg)?;
    let mut v = st.to_json();
    v["profile"] = Value::Null;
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
    v["profile"] = ctx.name_now()?.as_str().into();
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
    /// What the profile is called now.
    profile: ProfileName,
    removed: bool,
    /// The vault's key was left in place: always, without `--forget`.
    vault_kept: bool,
}

/// Remove the profile's key; with `forget` its settings too, and the vault's
/// keychain key once no entry is left ([`Store::clear_if_empty`]). One step
/// under the config's lock, so a profile replaced meanwhile is refused with
/// nothing removed. It looks at entry files and deletes the keychain item
/// without reading it: nothing raises a dialog while the lock is held.
/// Tolerates running twice, as [`logout`] may.
fn sign_out(ctx: &Ctx, store: &Store, forget: bool) -> Result<SignedOut, CliError> {
    let entry = ctx.key_entry()?;
    if !forget {
        return crate::config::update(&ctx.store_cfg, |cfg| {
            Ok(SignedOut {
                profile: ctx.still_here(cfg)?,
                removed: store.delete_key(&entry)?,
                vault_kept: true,
            })
        });
    }
    crate::config::forget_account(&ctx.store_cfg, ctx.profile()?, |cfg| {
        let profile = ctx.still_here(cfg)?;
        let removed = store.delete_key(&entry)?;
        cfg.set_settings(&profile, &Settings::default())?;
        Ok(SignedOut {
            profile,
            removed,
            vault_kept: !store.clear_if_empty()?,
        })
    })
}

/// [`sign_out`] under the lock keys are stored under. While another process
/// holds it the key goes at once, and again after, with what that one stored.
fn sign_out_locked(ctx: &Ctx, store: &Store, forget: bool) -> Result<SignedOut, CliError> {
    store.lock().forget(|| sign_out(ctx, store, forget))
}

fn logout(ctx: &Ctx, forget: bool) -> Result<(), CliError> {
    let store = ctx.store()?;
    let SignedOut {
        profile,
        removed,
        vault_kept,
    } = sign_out_locked(ctx, &store, forget)?;
    output::emit(
        ctx.json(),
        "auth-logout",
        json!({
            "profile": profile.as_str(),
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
    use crate::store::LEGACY_KEY;
    use pk_cli_auth::vault::{MemoryKeys, Vault};

    /// The profile was removed, and its name given to the earlier key,
    /// after logout looked up where its key is: neither key is the one it
    /// was asked to remove, and nothing goes.
    #[test]
    fn a_logout_of_a_profile_replaced_meanwhile_removes_nothing() {
        for forget in [false, true] {
            let (dir, ctx) = Ctx::for_test(&format!("logout-{forget}"));
            let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
            let entry = ctx.key_entry().unwrap();
            let key = Secret::new("synthetic-key-0001");
            store.set_key(&entry, &key).unwrap();
            store.set_key(LEGACY_KEY, &key).unwrap();
            let work = ctx.profile().unwrap().name().clone();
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
            assert!(sign_out(&ctx, &store, forget).is_err());
            assert!(store.has_key(&entry).unwrap() && store.has_key(LEGACY_KEY).unwrap());
            let cfg = ctx.config().unwrap();
            assert!(cfg.settings(&work).unwrap().organization.is_some());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A login that holds the lock stores a key after the logout deleted the
    /// first: the logout waits for it and deletes that one too.
    #[test]
    fn a_logout_takes_the_key_a_login_in_flight_stores() {
        let (dir, ctx) = Ctx::for_test("logout-contended");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let entry = ctx.key_entry().unwrap();
        let key = Secret::new("synthetic-key-0001");
        store.set_key(&entry, &key).unwrap();
        std::thread::scope(|scope| {
            let out = store
                .lock()
                .hold(|| {
                    let out = scope.spawn(|| sign_out_locked(&ctx, &store, false));
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while store.has_key(&entry)? {
                        assert!(std::time::Instant::now() < until, "nothing was deleted");
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    store.set_key(&entry, &key)?;
                    Ok(out)
                })
                .unwrap();
            assert!(out.join().unwrap().unwrap().removed);
        });
        assert!(!store.has_key(&entry).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rename while a logout waits: the profile's own key goes, and the
    /// document names it as it is called now, not the account that has its
    /// earlier name.
    #[test]
    fn a_logout_of_a_profile_renamed_meanwhile_names_it_as_it_is_now() {
        for forget in [false, true] {
            let (dir, ctx) = Ctx::for_test(&format!("logout-renamed-{forget}"));
            let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
            let entry = ctx.key_entry().unwrap();
            let [work, brand] = ["work", "brand2"].map(|n| ProfileName::parse(n).unwrap());
            let other = crate::config::update(&ctx.store_cfg, |cfg| {
                cfg.profiles.rename(&work, &brand)?;
                cfg.profiles.add(work.clone());
                store::entry(&cfg.profiles.stored(&work)?)
            })
            .unwrap();
            let key = Secret::new("synthetic-key-0001");
            store.set_key(&entry, &key).unwrap();
            store.set_key(&other, &key).unwrap();
            let out = sign_out(&ctx, &store, forget).unwrap();
            assert_eq!(out.profile, brand);
            assert!(out.removed);
            assert!(!store.has_key(&entry).unwrap() && store.has_key(&other).unwrap());
            assert_eq!(ctx.name_now().unwrap(), brand);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A profile signed in after `--forget` started keeps its key: what
    /// else the vault holds is looked at under the lock.
    #[test]
    fn a_forget_sees_a_profile_added_meanwhile() {
        let (dir, ctx) = Ctx::for_test("forget-added");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let key = Secret::new("synthetic-key-0001");
        store.set_key(&ctx.key_entry().unwrap(), &key).unwrap();
        let home = ProfileName::parse("home").unwrap();
        let home = crate::config::update(&ctx.store_cfg, |cfg| {
            cfg.profiles.add(home.clone());
            store::entry(&cfg.profiles.stored(&home)?)
        })
        .unwrap();
        store.set_key(&home, &key).unwrap();
        let out = sign_out(&ctx, &store, true).unwrap();
        assert!(out.removed && out.vault_kept);
        assert!(store.has_key(&home).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
