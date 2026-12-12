//! `bfr profiles list|add|rename|remove|adopt|leftovers` (cli-common's
//! `ProfilesCommand`): one profile per Buffer account. What bfr keeps for a
//! profile: its key (the vault entry `<storage name>/api-key`) and its post
//! history (`history-<storage name>.json`), which a rename leaves where they
//! are, and its settings in the config. The profile that adopted the key
//! stored before profiles keeps the vault entry `api-key`, the top-level
//! organization and `history.json` where they are.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use pk_cli_auth::profile::{remove_vault_leftover, vault_leftovers};
use pk_cli_auth::vault::ProfileRemoval;
use pk_cli_config::profile::command::{self, Change, DropEntry, ProfileHost, ProfilesCommand};
use pk_cli_config::profile::leftovers::{Leftover, Leftovers, LeftoversArgs};
use pk_cli_config::profile::{DefaultHelp, Profiles, StorageName, StoredProfile};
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
        // The profile is added: a look that fails is said, and is never the
        // command's result.
        let unadopted = host
            .unadopted(name)
            .unwrap_or_else(|e| Some(format!("warning: {}", e.message())));
        for note in unadopted.into_iter().chain(host.ownerless(name)) {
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
    /// The history of the profile being removed: set by `remove_data`, gone
    /// in `update` with the config change itself. `posts create` writes its
    /// record under the same lock, so it goes to a profile that is there, or
    /// is refused.
    removing: RefCell<Option<PathBuf>>,
}

impl<'a> Host<'a> {
    pub fn new(config: &'a ConfigStore, store: Store, quiet: bool) -> Self {
        Host {
            config,
            store,
            quiet,
            removing: RefCell::new(None),
        }
    }

    /// The directory the histories are in: the config's.
    fn history_dir(&self) -> Result<PathBuf, CliError> {
        Ok(history::dir_of(&self.config.path()?).to_path_buf())
    }

    /// The histories in [`Host::history_dir`] kept under a storage name, and
    /// those a removal stopped partway set aside.
    fn kept_histories(&self) -> Result<Vec<(StorageName, PathBuf)>, CliError> {
        let dir = self.history_dir()?;
        let mut kept = Vec::new();
        for file in history::names_beside(&self.config.path()?)? {
            let name = file.strip_suffix(ASIDE).unwrap_or(&file);
            if let Some(storage) = history::storage_of(name) {
                kept.push((storage, dir.join(&file)));
            }
        }
        Ok(kept)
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
             has none of it."
        )))
    }

    /// What to say after `profiles add <added>` while a post history is kept
    /// under a storage name no profile has, as after a config was lost, and
    /// when that could not all be looked at.
    fn ownerless(&self, added: &str) -> Vec<String> {
        let look = || -> Result<history::Ownerless, CliError> {
            let profiles = self.config.load::<Config>()?.profiles;
            Ok(history::ownerless(&self.config.path()?, &profiles))
        };
        let found = look().unwrap_or_else(|e| history::Ownerless {
            histories: Vec::new(),
            problems: vec![e.message().to_string()],
        });
        let mut notes = Vec::new();
        // `unadopted` speaks of the file from before profiles.
        let kept: Vec<String> = (found.histories.iter())
            .filter_map(|h| history::storage_of(&h.file()))
            .map(|s| format!("`{s}`"))
            .collect();
        if !kept.is_empty() {
            notes.push(format!(
                "No profile of this config has the post history kept under {}. If `{added}` is \
                 that same Buffer account, `{BIN} --profile {added} posts recover <STORAGE_NAME>` \
                 takes it over (README, \"A lost config\").",
                kept.join(", ")
            ));
        }
        if !found.problems.is_empty() {
            notes.push(format!(
                "warning: not every post history could be looked at: {}",
                found.problems.join("; ")
            ));
        }
        notes
    }

    /// The post history from before profiles.
    fn earlier_history(&self) -> Result<PathBuf, CliError> {
        Ok(self.history_dir()?.join(history::EARLIER_FILE))
    }

    /// Say how many vault files did not decrypt: they cannot be told apart
    /// by profile, so they were left.
    fn report(&self, removed: &ProfileRemoval) {
        if removed.unreadable > 0 && !self.quiet {
            eprintln!(
                "{} file(s) in the vault at {} do not decrypt and were left as they are. To \
                 start the vault over, move that directory aside and sign in to each profile \
                 again.",
                removed.unreadable,
                self.store.vault().dir().display()
            );
        }
    }
}

/// Added to a history's file name while its profile's removal is written.
const ASIDE: &str = ".removed";

fn io(path: &Path) -> impl Fn(std::io::Error) -> CliError + '_ {
    move |e| CliError::Other(format!("{}: {e}", path.display()))
}

fn remove_file(path: &Path) -> Result<(), CliError> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(path)(e)),
        _ => Ok(()),
    }
}

impl ProfileHost for Host<'_> {
    type Help = DefaultHelp;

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

    /// The store's locked read-modify-write. A removed profile's history goes
    /// inside it, once the change is known to land: a refused or failed
    /// removal leaves it as it was.
    fn update(&self, change: Change<'_>) -> Result<(), CliError> {
        let removing = self.removing.take();
        let mut moved = None;
        let result = crate::config::update(self.config, |cfg| {
            let before = cfg.profiles.clone();
            change(&mut cfg.profiles)?;
            // Unchanged: another run did it, the history included.
            let Some(file) = removing.filter(|_| cfg.profiles != before) else {
                return Ok(());
            };
            // Aside first, deleted once the config is written.
            let mut aside = file.clone().into_os_string();
            aside.push(ASIDE);
            let aside = PathBuf::from(aside);
            if file.exists() {
                std::fs::rename(&file, &aside).map_err(io(&file))?;
            }
            moved = Some((file, aside));
            Ok(())
        });
        match (&result, &moved) {
            (Ok(()), Some((_, aside))) => remove_file(aside)?,
            // The config was not written: the history goes back with it.
            (Err(_), Some((file, aside))) if aside.exists() => {
                std::fs::rename(aside, file).map_err(io(aside))?
            }
            _ => {}
        }
        result
    }

    fn remove_data(&self, gone: &StoredProfile, drop_entry: DropEntry<'_>) -> Result<(), CliError> {
        let history = self.history_dir()?.join(history::file_name(gone));
        // By name, as bfr keeps one entry for a profile: listing the entries
        // would need the vault's key, and a lost one must not keep a profile
        // from being removed.
        let delete = || {
            let vault = self.store.vault();
            vault.remove_entries(gone.storage(), &[store::LEGACY_KEY])?;
            if let Some(earlier) = gone.legacy_credential() {
                self.store.delete_key(earlier)?;
                // The earlier organization and the copy of the config holding
                // it, both outside the profile's own settings.
                crate::config::forget_account(self.config, gone, |cfg| {
                    if cfg.adopted_by(gone) {
                        cfg.organization = None;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        };
        self.store.lock().forget_then(delete, || {
            *self.removing.borrow_mut() = Some(history);
            drop_entry()
        })
    }

    fn leftovers(&self, args: &LeftoversArgs, found: &mut Leftovers) -> Result<(), CliError> {
        for (storage, _) in self.kept_histories()? {
            found.file(storage);
        }
        vault_leftovers(self.store.vault(), args, &[], found)
    }

    fn remove_leftover(&self, left: &Leftover) -> Result<(), CliError> {
        let removed = self.store.lock().forget(|| {
            for (storage, path) in self.kept_histories()? {
                if storage == left.storage_name {
                    remove_file(&path)?;
                }
            }
            remove_vault_leftover(self.store.vault(), left)
        })?;
        self.report(&removed);
        Ok(())
    }

    /// None: the vault's only entry outside a profile is `api-key`, which has
    /// no first part a storage name could be.
    fn reserved_names(&self) -> &[&str] {
        &[]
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
    use pk_cli_config::profile::ProfileName;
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

    fn config_in(dir: &Path) -> ConfigStore {
        ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(dir)
    }

    fn store_in(dir: &Path) -> Store {
        Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")))
    }

    fn run(host: &Host, cmd: ProfilesCommand) -> Result<(), CliError> {
        let common = pk_cli_core::CommonArgs {
            quiet: true,
            ..Default::default()
        };
        command::run(&cmd, host, &common)
    }

    fn add(host: &Host, name: &str) -> Result<(), CliError> {
        run(host, ProfilesCommand::Add { name: name.into() })
    }

    fn remove(host: &Host, name: &str) -> Result<(), CliError> {
        let (name, force) = (name.into(), true);
        run(host, ProfilesCommand::Remove { name, force })
    }

    fn rename(host: &Host, from: &str, to: &str) -> Result<(), CliError> {
        let (from, to) = (from.into(), to.into());
        run(host, ProfilesCommand::Rename { from, to })
    }

    /// The vault entry and the history of the profile `n`.
    fn kept(host: &Host, n: &str) -> (String, PathBuf) {
        let stored = host.load().unwrap().stored(&name(n)).unwrap();
        let dir = host.history_dir().unwrap();
        (
            store::entry(&stored).unwrap(),
            dir.join(history::file_name(&stored)),
        )
    }

    /// Gives the profile `n` a key and a history, and says where they are.
    fn fill(host: &Host, n: &str, key: &str) -> (String, PathBuf) {
        let (entry, file) = kept(host, n);
        host.store.set_key(&entry, &Secret::new(key)).unwrap();
        std::fs::write(&file, "[]").unwrap();
        (entry, file)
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

    /// Removing a profile removes its own key, settings and history; a
    /// rename moves nothing, and a new profile under an earlier name starts
    /// with nothing.
    #[test]
    fn a_rename_moves_nothing_and_a_remove_takes_only_the_profiles_own() {
        let dir = tmp("host");
        let (config, store) = (config_in(&dir), store_in(&dir));
        let host = Host::new(&config, store.clone(), true);

        // Nothing from before profiles: nothing to adopt.
        assert_eq!(host.legacy_credential().unwrap(), None);

        // The earlier key, organization and history.
        store
            .set_key(store::LEGACY_KEY, &Secret::new("synthetic-key-0001"))
            .unwrap();
        config
            .save(&Config {
                organization: Some("000000000000000000000b01".into()),
                ..Config::default()
            })
            .unwrap();
        std::fs::write(dir.join("history.json"), "[]").unwrap();
        let adopt = ProfilesCommand::Adopt {
            name: "work".into(),
        };
        run(&host, adopt).unwrap();
        let adopted = kept(&host, "work");
        assert_eq!(adopted, ("api-key".into(), dir.join("history.json")));

        add(&host, "home").unwrap();
        let home = fill(&host, "home", "synthetic-key-0002");

        rename(&host, "home", "brand2").unwrap();
        rename(&host, "work", "brand1").unwrap();
        assert_eq!(kept(&host, "brand2"), home);
        assert_eq!(kept(&host, "brand1"), adopted);
        assert!(store.has_key(&home.0).unwrap() && home.1.exists());

        // Another account under the earlier name.
        add(&host, "home").unwrap();
        let again = kept(&host, "home");
        assert!(again != home && !store.has_key(&again.0).unwrap() && !again.1.exists());

        remove(&host, "brand2").unwrap();
        assert!(!store.has_key(&home.0).unwrap() && !home.1.exists());
        assert!(store.has_key("api-key").unwrap() && adopted.1.exists());

        // Removing the adopted one removes the earlier key, organization,
        // history, and the copy of the config.
        let copy = dir.join("config.json.pre-profiles");
        std::fs::write(&copy, "{}").unwrap();
        remove(&host, "brand1").unwrap();
        assert!(!copy.exists());
        assert!(!store.has_key("api-key").unwrap() && !adopted.1.exists());
        assert!(!dir.join("history.json.removed").exists());
        assert!(config.load::<Config>().unwrap().organization.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The profile leaves the config before the lock is released, so a login
    /// waiting for it finds the profile gone.
    #[test]
    fn a_remove_drops_the_profile_while_it_holds_the_lock() {
        let dir = tmp("locked");
        let (config, store) = (config_in(&dir), store_in(&dir));
        let host = Host::new(&config, store.clone(), true);
        add(&host, "home").unwrap();
        let gone = host.load().unwrap().stored(&name("home")).unwrap();
        let held = std::cell::Cell::new(false);
        host.remove_data(&gone, &|| {
            held.set(store.lock().try_hold(|| Ok(()))?.is_none());
            Ok(())
        })
        .unwrap();
        assert!(held.get());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A removal whose config change is refused, or cannot be written, keeps
    /// the profile and its history, and run again it finishes.
    #[test]
    fn a_remove_stopped_before_its_commit_keeps_the_history_and_can_run_again() {
        let dir = tmp("again");
        let (config, store) = (config_in(&dir), store_in(&dir));
        let host = Host::new(&config, store.clone(), true);
        add(&host, "home").unwrap();
        let (entry, file) = fill(&host, "home", "synthetic-key-0005");
        let gone = host.load().unwrap().stored(&name("home")).unwrap();

        host.remove_data(&gone, &|| {
            host.update(&mut |p| {
                p.remove(&name("home"));
                Err(CliError::Other("changed".into()))
            })
        })
        .unwrap_err();
        assert!(file.exists());

        // The config's directory takes no new file, so it cannot be written
        // after the history was set aside.
        #[cfg(unix)]
        {
            let blocked = dir.join("config.json");
            let text = std::fs::read(&blocked).unwrap();
            host.remove_data(&gone, &|| {
                host.update(&mut |p| {
                    p.remove(&name("home"));
                    // What the store replaces is no file any more.
                    std::fs::remove_file(&blocked).unwrap();
                    std::fs::create_dir(&blocked).unwrap();
                    std::fs::write(blocked.join("in-the-way"), "").unwrap();
                    Ok(())
                })
            })
            .unwrap_err();
            assert!(file.exists());
            std::fs::remove_dir_all(&blocked).unwrap();
            std::fs::write(&blocked, text).unwrap();
        }

        assert!(host.load().unwrap().contains(&name("home")));
        remove(&host, "home").unwrap();
        assert!(!file.exists() && !store.has_key(&entry).unwrap());
        assert!(host.load().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the vault's key lost every profile can still be removed, and
    /// nothing is left half done.
    #[test]
    fn a_remove_needs_no_vault_key() {
        let dir = tmp("lost-key");
        let (config, store) = (config_in(&dir), store_in(&dir));
        let host = Host::new(&config, store.clone(), true);
        store
            .set_key(store::LEGACY_KEY, &Secret::new("synthetic-key-0001"))
            .unwrap();
        let adopt = ProfilesCommand::Adopt {
            name: "work".into(),
        };
        run(&host, adopt).unwrap();
        add(&host, "home").unwrap();
        add(&host, "other").unwrap();
        let home = fill(&host, "home", "synthetic-key-0002");
        let other = fill(&host, "other", "synthetic-key-0003");

        // The same files, and a keychain that holds no key for them.
        let lost = store_in(&dir);
        lost.vault().list().unwrap_err();
        let host = Host::new(&config, lost, true);
        remove(&host, "work").unwrap();
        remove(&host, "home").unwrap();
        assert!(!store.has_key(store::LEGACY_KEY).unwrap());
        assert!(!store.has_key(&home.0).unwrap() && !home.1.exists());
        assert!(store.has_key(&other.0).unwrap() && other.1.exists());
        let left = host.load().unwrap();
        assert_eq!(left.names().collect::<Vec<_>>(), [&name("other")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only what no profile has is a leftover, and removing one takes its key
    /// and its history.
    #[test]
    fn leftovers_are_the_keys_and_histories_no_profile_has() {
        let dir = tmp("leftovers");
        let (config, store) = (config_in(&dir), store_in(&dir));
        let host = Host::new(&config, store.clone(), true);
        add(&host, "home").unwrap();
        let home = fill(&host, "home", "synthetic-key-0001");
        rename(&host, "home", "brand2").unwrap();
        let key = Secret::new("synthetic-key-0002");
        // From before profiles, waiting for `profiles adopt`.
        store.set_key(store::LEGACY_KEY, &key).unwrap();
        std::fs::write(dir.join("history.json"), "[]").unwrap();
        // No profile's: a key with two files, and a history alone.
        store.set_key("old/api-key", &key).unwrap();
        for file in [
            "history-old.json",
            "history-old.json.removed",
            "history-older.json",
        ] {
            std::fs::write(dir.join(file), "[]").unwrap();
        }
        let list = || -> Vec<(String, usize, usize)> {
            let mut found = Leftovers::new(BIN, &host.load().unwrap()).unwrap();
            host.leftovers(&LeftoversArgs::default(), &mut found)
                .unwrap();
            found
                .list()
                .leftovers
                .iter()
                .map(|l| (l.storage_name.to_string(), l.entries, l.files))
                .collect()
        };
        assert_eq!(list(), [("old".into(), 1, 2), ("older".into(), 0, 1)]);
        for storage in ["old", "older"] {
            let args = LeftoversArgs {
                remove: Some(storage.into()),
                force: true,
                ..LeftoversArgs::default()
            };
            run(&host, ProfilesCommand::Leftovers(args)).unwrap();
        }
        assert!(list().is_empty());
        assert!(!store.has_key("old/api-key").unwrap());
        assert!(store.has_key(&home.0).unwrap() && home.1.exists());
        assert!(store.has_key(store::LEGACY_KEY).unwrap());
        assert!(dir.join("history.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
