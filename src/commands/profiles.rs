//! `bfr profiles list|add|rename|remove|adopt` (cli-common's
//! `ProfilesCommand`): one profile per Buffer account. What bfr keeps under
//! a profile's name: its key (the vault entry `<profile>/api-key`), its
//! settings in the config, and its post history (`history-<profile>.json`).
//! The profile that adopted the key stored before profiles keeps the vault
//! entry `api-key`, the top-level organization and `history.json` where they
//! are.

use std::cell::RefCell;
use std::path::PathBuf;

use pk_cli_auth::vault::ProfileMove;
use pk_cli_config::profile::command::{self, update_in, Change, ProfileHost, ProfilesCommand};
use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_config::ConfigStore;
use pk_cli_core::CliError;

use super::Ctx;
use crate::config::Config;
use crate::history;
use crate::store::{self, Store};
use crate::BIN;

pub fn run(ctx: &Ctx, cmd: &ProfilesCommand) -> Result<(), CliError> {
    let host = Host::new(&ctx.store_cfg, ctx.store()?, ctx.common.quiet);
    command::run(cmd, &host, &ctx.common)?;
    if let ProfilesCommand::Add { name } = cmd {
        if let Some(note) = host.unadopted(name)? {
            ctx.note(note);
        }
    }
    Ok(())
}

/// The `profiles` command's view of bfr.
pub struct Host<'a> {
    config: &'a ConfigStore,
    store: Store,
    quiet: bool,
    /// What a rename or remove does to the history: set by `rename_data` or
    /// `remove_data`, done by `update` with the config change itself.
    history_change: RefCell<Option<HistoryChange>>,
}

/// A history file's change, landing with the config's: `posts create`
/// writes its record under the same lock, so it goes to the file the
/// profile has then, or is refused.
enum HistoryChange {
    Move { from: PathBuf, to: PathBuf },
    Remove(PathBuf),
}

impl<'a> Host<'a> {
    pub fn new(config: &'a ConfigStore, store: Store, quiet: bool) -> Self {
        Host {
            config,
            store,
            quiet,
            history_change: RefCell::new(None),
        }
    }

    fn history_path(&self, name: &ProfileName, adopted: bool) -> Result<PathBuf, CliError> {
        let cfg = self.config.path()?;
        let dir = cfg.parent().map(PathBuf::from).unwrap_or_default();
        Ok(dir.join(history::file_name(name.as_str(), adopted)))
    }

    /// What to say after `profiles add <added>` while the key or the post
    /// history from before profiles belongs to no profile: a new profile for
    /// that same account would not know what was already posted. Looks at
    /// files only.
    fn unadopted(&self, added: &str) -> Result<Option<String>, CliError> {
        let cfg: Config = self.config.load()?;
        if cfg.profiles.legacy_owner().is_some() {
            return Ok(None);
        }
        let what = match (
            self.store.has_key(store::LEGACY_KEY)?,
            self.earlier_history()?.exists(),
        ) {
            (true, true) => "The key and the post history from before profiles belong",
            (true, false) => "The key from before profiles belongs",
            (false, true) => "The post history from before profiles belongs",
            (false, false) => return Ok(None),
        };
        Ok(Some(format!(
            "{what} to no profile yet. If `{added}` is that same Buffer account, run `{BIN} \
             profiles remove {added}`, then `{BIN} profiles adopt {added}`: without it, `{added}` \
             does not know which videos were already posted."
        )))
    }

    /// The post history from before profiles.
    fn earlier_history(&self) -> Result<PathBuf, CliError> {
        Ok(self
            .config
            .path()?
            .with_file_name(history::file_name("", true)))
    }

    /// Say how many vault files did not decrypt: they cannot be told apart
    /// by profile, so they were left.
    fn report(&self, moved: &ProfileMove) {
        if moved.unreadable > 0 && !self.quiet {
            eprintln!(
                "{} file(s) in the vault at {} do not decrypt and were left as they are. To \
                 start the vault over, move that directory aside and sign in to each profile \
                 again.",
                moved.unreadable,
                self.store.vault().dir().display()
            );
        }
    }
}

fn io(path: &std::path::Path) -> impl Fn(std::io::Error) -> CliError + '_ {
    move |e| CliError::Other(format!("{}: {e}", path.display()))
}

/// A history already under the new name (a stale file, an interrupted
/// remove) is another account's record, never one to inherit.
fn refuse_existing(old: &std::path::Path, new: &std::path::Path) -> Result<(), CliError> {
    if !new.exists() {
        return Ok(());
    }
    Err(
        CliError::Usage(format!("{} exists already", new.display())).with_remedy(format!(
            "move it aside and rename again; if it is this profile's own history, move it to {}",
            old.display()
        )),
    )
}

impl ProfileHost for Host<'_> {
    fn bin(&self) -> &str {
        BIN
    }

    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.config.load::<Config>()?.profiles)
    }

    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        self.update(&mut |now| {
            *now = profiles.clone();
            Ok(())
        })
    }

    /// The store's locked read-modify-write. The history file moves or goes
    /// inside it, once the change is known to land: a refused or failed
    /// rename or remove leaves it as it was, and a rename run again is not
    /// mistaken for a history that was there before.
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        let pending = self.history_change.take();
        let mut moved = None;
        let result = update_in(
            self.config,
            |cfg: &mut Config| &mut cfg.profiles,
            &mut |now| {
                let before = now.clone();
                change(now)?;
                // Unchanged: another run did it, the history included.
                let (old, new) = match pending.as_ref().filter(|_| *now != before) {
                    None => return Ok(()),
                    Some(HistoryChange::Move { from, to }) => {
                        refuse_existing(from, to)?;
                        (from.clone(), to.clone())
                    }
                    // Aside first, deleted once the config is written.
                    Some(HistoryChange::Remove(file)) => {
                        (file.clone(), file.with_extension("json.removed"))
                    }
                };
                if old.exists() {
                    std::fs::rename(&old, &new).map_err(io(&old))?;
                    moved = Some((old, new));
                }
                Ok(())
            },
        );
        match (&result, &moved, &pending) {
            // The config was not written: the history goes back with it.
            (Err(_), Some((old, new)), _) => std::fs::rename(new, old).map_err(io(new))?,
            (Ok(()), Some((_, aside)), Some(HistoryChange::Remove(_))) => {
                std::fs::remove_file(aside).map_err(io(aside))?
            }
            _ => {}
        }
        result
    }

    fn rename_data(&self, from: &ProfileName, to: &ProfileName) -> Result<(), CliError> {
        let cfg: Config = self.config.load()?;
        if cfg.is_adopted(from) {
            // Its key, top-level organization and history.json stay where
            // they are: the profile points at them, whatever its name.
            return Ok(());
        }
        let (old, new) = (
            self.history_path(from, false)?,
            self.history_path(to, false)?,
        );
        // Before anything moves.
        refuse_existing(&old, &new)?;
        // Run again after a failure, this finds the key under the new name
        // and only removes the old entry.
        let moved = self
            .store
            .vault()
            .rename_profile(from.as_str(), to.as_str())?;
        self.report(&moved);
        *self.history_change.borrow_mut() = Some(HistoryChange::Move { from: old, to: new });
        Ok(())
    }

    fn remove_data(&self, name: &ProfileName, legacy: Option<&str>) -> Result<(), CliError> {
        let history = self.history_path(name, legacy.is_some())?;
        match legacy {
            Some(entry) => {
                // The adopted profile: the earlier key, the earlier
                // organization and the copy of the config holding it, all
                // outside the profile's own namespace.
                self.store.delete_key(entry)?;
                crate::config::forget_account(self.config, name, |cfg| {
                    if cfg.is_adopted(name) {
                        cfg.organization = None;
                    }
                    Ok(())
                })?;
            }
            None => {
                let moved = self.store.vault().remove_profile(name.as_str())?;
                self.report(&moved);
            }
        }
        *self.history_change.borrow_mut() = Some(HistoryChange::Remove(history));
        Ok(())
    }

    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        // The key from before profiles is the vault entry `api-key`. Whether
        // its file is there needs no key, so no keychain dialog. A post
        // history alone (signed out before the upgrade) is adopted too: the
        // profile signs in again, and keeps knowing what was posted.
        Ok(
            (self.store.has_key(store::LEGACY_KEY)? || self.earlier_history()?.exists())
                .then(|| store::LEGACY_KEY.to_string()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::{MemoryKeys, Vault};
    use pk_cli_secrets::Secret;

    fn name(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    fn tmp(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bfr-profiles-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn remove(host: &Host, profile: &str) -> Result<(), CliError> {
        let common = pk_cli_core::CommonArgs {
            quiet: true,
            ..Default::default()
        };
        let cmd = ProfilesCommand::Remove {
            name: profile.into(),
            force: true,
        };
        command::run(&cmd, host, &common)
    }

    fn rename(host: &Host, from: &str, to: &str) -> Result<(), CliError> {
        let common = pk_cli_core::CommonArgs {
            quiet: true,
            ..Default::default()
        };
        let cmd = ProfilesCommand::Rename {
            from: from.into(),
            to: to.into(),
        };
        command::run(&cmd, host, &common)
    }

    /// A rename whose config change is refused, or cannot be written, after
    /// the key moved: the history stays, and the same rename run again
    /// finishes.
    #[test]
    fn a_rename_stopped_after_the_key_moved_finishes_when_run_again() {
        let dir = tmp("again");
        let cfg_store = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host::new(&cfg_store, store.clone(), true);
        let mut p = Profiles::new();
        p.add(name("home"));
        host.save(&p).unwrap();
        store
            .set_key("home/api-key", &Secret::new("synthetic-key-0005"))
            .unwrap();
        let (old, new) = (
            dir.join("history-home.json"),
            dir.join("history-brand2.json"),
        );
        std::fs::write(&old, "[]").unwrap();

        // Refused in the commit, as when the profile changed meanwhile.
        host.rename_data(&name("home"), &name("brand2")).unwrap();
        host.update(&mut |_| Err(CliError::Other("changed".into())))
            .unwrap_err();
        assert!(store.has_key("brand2/api-key").unwrap());
        assert!(old.exists() && !new.exists());

        // The config cannot be written: no lock can be made for it.
        std::fs::write(dir.join("file"), "x").unwrap();
        let locked_out = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(dir.join("file").join("none"));
        let blocked = Host::new(&locked_out, store.clone(), true);
        rename(&blocked, "home", "brand2").unwrap_err();
        assert!(old.exists() && !new.exists());

        rename(&host, "home", "brand2").unwrap();
        assert!(!old.exists() && new.exists());
        assert!(store.has_key("brand2/api-key").unwrap());
        assert!(host.load().unwrap().contains(&name("brand2")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Profiles added at once with another command's settings write all
    /// land.
    #[test]
    fn concurrent_profile_and_settings_writes_all_land() {
        let dir = tmp("concurrent");
        let open = || {
            ConfigStore::new(BIN)
                .with_override(Some(dir.join("config.json")))
                .with_lock_dir(&dir)
        };
        std::thread::scope(|scope| {
            for i in 0..6 {
                let open = &open;
                let dir = &dir;
                scope.spawn(move || {
                    let cfg = open();
                    let vault = Vault::new(MemoryKeys::new(), dir.join("vault"));
                    let host = Host::new(&cfg, Store::with_vault(vault), true);
                    host.update(&mut |p| {
                        p.add(name(&format!("p{i}")));
                        Ok(())
                    })
                    .unwrap();
                });
            }
            scope.spawn(|| {
                crate::config::update(&open(), |cfg| {
                    cfg.organization = Some("000000000000000000000b01".into());
                    Ok(())
                })
                .unwrap();
            });
        });
        let cfg: Config = open().load().unwrap();
        assert_eq!(cfg.profiles.names().count(), 6);
        assert!(cfg.organization.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adopt_names_the_earlier_key_and_rename_and_remove_move_only_a_new_profiles_data() {
        let dir = tmp("host");
        let cfg_store = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host::new(&cfg_store, store.clone(), true);

        // Nothing from before profiles: nothing to adopt.
        assert_eq!(host.legacy_credential().unwrap(), None);

        // The earlier key, organization and history.
        store
            .set_key(store::LEGACY_KEY, &Secret::new("synthetic-key-0001"))
            .unwrap();
        cfg_store
            .save(&Config {
                organization: Some("000000000000000000000b01".into()),
                ..Config::default()
            })
            .unwrap();
        std::fs::write(dir.join("history.json"), "[]").unwrap();
        assert_eq!(
            host.legacy_credential().unwrap().as_deref(),
            Some("api-key")
        );

        let mut p = host.load().unwrap();
        p.adopt_legacy(name("work"), "api-key").unwrap();
        p.add(name("home"));
        host.save(&p).unwrap();
        store
            .set_key("home/api-key", &Secret::new("synthetic-key-0002"))
            .unwrap();
        std::fs::write(dir.join("history-home.json"), "[]").unwrap();

        // A new profile's key and history move with it.
        rename(&host, "home", "brand2").unwrap();
        assert!(!store.has_key("home/api-key").unwrap());
        assert_eq!(
            store.key("brand2/api-key").unwrap().unwrap().expose(),
            "synthetic-key-0002"
        );
        assert!(dir.join("history-brand2.json").exists());
        assert!(!dir.join("history-home.json").exists());

        // The adopted profile's key and history stay put on a rename.
        rename(&host, "work", "brand1").unwrap();
        assert!(store.has_key("api-key").unwrap());
        assert!(dir.join("history.json").exists());

        // Removing a new profile removes its key and history only.
        remove(&host, "brand2").unwrap();
        assert!(!store.has_key("brand2/api-key").unwrap());
        assert!(!dir.join("history-brand2.json").exists());
        assert!(store.has_key("api-key").unwrap());

        // Removing the adopted one removes the earlier key, organization,
        // history, and the copy of the config. One that stops before the
        // commit keeps the history, and run again it finishes.
        let copy = dir.join("config.json.pre-profiles");
        std::fs::write(&copy, "{}").unwrap();
        host.remove_data(&name("brand1"), Some("api-key")).unwrap();
        host.update(&mut |_| Err(CliError::Other("changed".into())))
            .unwrap_err();
        assert!(dir.join("history.json").exists());
        remove(&host, "brand1").unwrap();
        assert!(!copy.exists());
        assert!(!dir.join("history.json.removed").exists());
        assert!(!store.has_key("api-key").unwrap());
        assert!(!dir.join("history.json").exists());
        assert!(cfg_store.load::<Config>().unwrap().organization.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_onto_a_stale_history_is_refused_even_without_one_of_its_own() {
        let dir = tmp("stale");
        let cfg_store = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host::new(&cfg_store, store.clone(), true);
        let mut p = Profiles::new();
        p.add(name("home"));
        host.save(&p).unwrap();
        store
            .set_key("home/api-key", &Secret::new("synthetic-key-0004"))
            .unwrap();
        // `home` has posted nothing; a stale history sits under `brand2`.
        std::fs::write(dir.join("history-brand2.json"), "[]").unwrap();
        assert!(host.rename_data(&name("home"), &name("brand2")).is_err());
        assert!(store.has_key("home/api-key").unwrap());
        assert!(!store.has_key("brand2/api-key").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_onto_an_existing_history_moves_nothing() {
        let dir = tmp("clash");
        let cfg_store = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host::new(&cfg_store, store.clone(), true);
        let mut p = Profiles::new();
        p.add(name("home"));
        host.save(&p).unwrap();
        store
            .set_key("home/api-key", &Secret::new("synthetic-key-0003"))
            .unwrap();
        std::fs::write(dir.join("history-home.json"), "[]").unwrap();
        std::fs::write(dir.join("history-brand2.json"), "[]").unwrap();
        assert!(host.rename_data(&name("home"), &name("brand2")).is_err());
        assert!(store.has_key("home/api-key").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
