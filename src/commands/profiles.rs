//! `bfr profiles list|add|rename|remove|adopt` (cli-common's
//! `ProfilesCommand`): one profile per Buffer account. What bfr keeps under
//! a profile's name: its key (the vault entry `<profile>/api-key`), its
//! settings in the config, and its post history (`history-<profile>.json`).
//! The profile that adopted the key stored before profiles keeps the vault
//! entry `api-key`, the top-level organization and `history.json` where they
//! are.

use std::path::PathBuf;

use pk_cli_auth::vault::ProfileMove;
use pk_cli_config::profile::command::{self, ProfileHost, ProfilesCommand};
use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_config::ConfigStore;
use pk_cli_core::CliError;

use super::Ctx;
use crate::config::Config;
use crate::history;
use crate::store::{self, Store};
use crate::BIN;

pub fn run(ctx: &Ctx, cmd: &ProfilesCommand) -> Result<(), CliError> {
    let host = Host {
        config: &ctx.store_cfg,
        store: ctx.store()?,
        quiet: ctx.common.quiet,
    };
    command::run(cmd, &host, &ctx.common)
}

/// The `profiles` command's view of bfr.
pub struct Host<'a> {
    pub config: &'a ConfigStore,
    pub store: Store,
    pub quiet: bool,
}

impl Host<'_> {
    fn history_path(&self, name: &ProfileName, adopted: bool) -> Result<PathBuf, CliError> {
        let cfg = self.config.path()?;
        let dir = cfg.parent().map(PathBuf::from).unwrap_or_default();
        Ok(dir.join(history::file_name(name.as_str(), adopted)))
    }

    /// Say how many vault files did not decrypt: they cannot be told apart
    /// by profile, so they were left.
    fn report(&self, moved: &ProfileMove) {
        if moved.unreadable > 0 && !self.quiet {
            eprintln!(
                "{} file(s) in the vault do not decrypt and were left as they are; `{BIN} \
                 --profile <NAME> auth logout --forget` clears the vault once no other profile \
                 keeps a key",
                moved.unreadable
            );
        }
    }
}

fn io(path: &std::path::Path) -> impl Fn(std::io::Error) -> CliError + '_ {
    move |e| CliError::Other(format!("{}: {e}", path.display()))
}

impl ProfileHost for Host<'_> {
    fn bin(&self) -> &str {
        BIN
    }

    fn load(&self) -> Result<Profiles, CliError> {
        Ok(self.config.load::<Config>()?.profiles)
    }

    fn save(&self, profiles: &Profiles) -> Result<(), CliError> {
        let mut cfg: Config = self.config.load()?;
        cfg.profiles = profiles.clone();
        crate::config::save(self.config, &cfg)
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
        // Refuse before anything moves: a history already under the new
        // name (a stale file, an interrupted remove) is another account's
        // record, never one to inherit.
        if new.exists() {
            return Err(CliError::Usage(format!(
                "{} exists already; move it aside to rename `{from}` to `{to}`",
                new.display()
            )));
        }
        // The vault first: run again after a failure, it finds the key under
        // the new name and only removes the old entry.
        let moved = self
            .store
            .vault()
            .rename_profile(from.as_str(), to.as_str())?;
        self.report(&moved);
        if old.exists() {
            std::fs::rename(&old, &new).map_err(io(&old))?;
        }
        Ok(())
    }

    fn remove_data(&self, name: &ProfileName, legacy: Option<&str>) -> Result<(), CliError> {
        let history = self.history_path(name, legacy.is_some())?;
        match legacy {
            Some(entry) => {
                // The adopted profile: the earlier key and the earlier
                // organization, both outside the profile's own namespace.
                self.store.delete_key(entry)?;
                let mut cfg: Config = self.config.load()?;
                if cfg.organization.take().is_some() {
                    crate::config::save(self.config, &cfg)?;
                }
            }
            None => {
                let moved = self.store.vault().remove_profile(name.as_str())?;
                self.report(&moved);
            }
        }
        match std::fs::remove_file(&history) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&history)(e)),
            _ => Ok(()),
        }
    }

    fn legacy_credential(&self) -> Result<Option<String>, CliError> {
        // The key from before profiles is the vault entry `api-key`. Whether
        // its file is there needs no key, so no keychain dialog.
        Ok(self
            .store
            .has_key(store::LEGACY_KEY)?
            .then(|| store::LEGACY_KEY.to_string()))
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

    #[test]
    fn adopt_names_the_earlier_key_and_rename_and_remove_move_only_a_new_profiles_data() {
        let dir = tmp("host");
        let cfg_store = ConfigStore::new(BIN).with_override(Some(dir.join("config.json")));
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host {
            config: &cfg_store,
            store: store.clone(),
            quiet: true,
        };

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
        host.rename_data(&name("home"), &name("brand2")).unwrap();
        assert!(!store.has_key("home/api-key").unwrap());
        assert_eq!(
            store.key("brand2/api-key").unwrap().unwrap().expose(),
            "synthetic-key-0002"
        );
        assert!(dir.join("history-brand2.json").exists());
        assert!(!dir.join("history-home.json").exists());

        // The adopted profile's key and history stay put on a rename.
        host.rename_data(&name("work"), &name("brand1")).unwrap();
        assert!(store.has_key("api-key").unwrap());
        assert!(dir.join("history.json").exists());

        // Removing a new profile removes its key and history only.
        host.remove_data(&name("brand2"), None).unwrap();
        assert!(!store.has_key("brand2/api-key").unwrap());
        assert!(!dir.join("history-brand2.json").exists());
        assert!(store.has_key("api-key").unwrap());

        // Removing the adopted one removes the earlier key, organization and
        // history.
        host.remove_data(&name("work"), Some("api-key")).unwrap();
        assert!(!store.has_key("api-key").unwrap());
        assert!(!dir.join("history.json").exists());
        assert!(cfg_store.load::<Config>().unwrap().organization.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_onto_a_stale_history_is_refused_even_without_one_of_its_own() {
        let dir = tmp("stale");
        let cfg_store = ConfigStore::new(BIN).with_override(Some(dir.join("config.json")));
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host {
            config: &cfg_store,
            store: store.clone(),
            quiet: true,
        };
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
        let cfg_store = ConfigStore::new(BIN).with_override(Some(dir.join("config.json")));
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let host = Host {
            config: &cfg_store,
            store: store.clone(),
            quiet: true,
        };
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
