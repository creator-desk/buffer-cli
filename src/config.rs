//! Non-secret settings (`~/.config/bfr/config.json`). The API key is never
//! here: it is in the vault (`store`).
//!
//! Each profile (one Buffer account) keeps its own settings under
//! `profiles.<name>`. Before profiles the organization was a top-level key;
//! it is still read for the profile that adopted the earlier sign-in, and
//! moves under that profile the first time its settings are written.

use pk_cli_config::profile::{ProfileName, Profiles, StoredProfile};
use pk_cli_config::ConfigStore;
use pk_cli_core::private_file::{self, Replace};
use pk_cli_core::CliError;
use serde::{Deserialize, Serialize};

pub const KEYS: &str = "organization";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// The organization from before profiles, read only for the profile
    /// that adopted the earlier sign-in ([`Config::settings`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The profiles, one per Buffer account; every account command names
    /// one with `--profile`.
    #[serde(default, skip_serializing_if = "Profiles::is_empty")]
    pub profiles: Profiles,
}

/// One profile's settings.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// The Buffer organization commands act in unless `--org` says
    /// otherwise. Set by `auth login` when the key reaches one organization,
    /// or with `config set organization <ID>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
}

impl Config {
    /// Whether `name` adopted the sign-in kept from before profiles.
    pub fn is_adopted(&self, name: &ProfileName) -> bool {
        self.profiles.legacy_owner() == Some(name)
    }

    /// Whether the profile that adopted it is `stored`, whatever its name is
    /// now.
    pub fn adopted_by(&self, stored: &StoredProfile) -> bool {
        self.profiles
            .holder(stored)
            .is_ok_and(|name| self.is_adopted(&name))
    }

    /// `name`'s settings; for the adopted profile, the top-level ones it had
    /// before profiles where it has none of its own.
    pub fn settings(&self, name: &ProfileName) -> Result<Settings, CliError> {
        let mut s: Settings = self.profiles.settings(name)?;
        if s.organization.is_none() && self.is_adopted(name) {
            s.organization = self.organization.clone();
        }
        Ok(s)
    }

    /// Replace `name`'s settings. For the adopted profile this also drops
    /// the top-level ones, which now live under the profile.
    pub fn set_settings(&mut self, name: &ProfileName, s: &Settings) -> Result<(), CliError> {
        self.profiles.set_settings(name, s)?;
        if self.is_adopted(name) {
            self.organization = None;
        }
        Ok(())
    }
}

/// The config as bfr 0.1 last left it: `config.json.pre-profiles`.
pub const PRE_PROFILES_SUFFIX: &str = "pre-profiles";

/// Change the config: `ConfigStore::update`, the locked read-modify-write
/// every config write goes through. bfr 0.1 reads and writes only the
/// top-level organization, so the file it left is kept as the way back to
/// it: every change that replaces such a file (it has no profiles) first
/// makes `config.json.pre-profiles` a copy of it, in place of any copy from
/// an earlier upgrade.
pub fn update<R>(
    store: &ConfigStore,
    change: impl FnOnce(&mut Config) -> Result<R, CliError>,
) -> Result<R, CliError> {
    store.update(|cfg: &mut Config| {
        let earlier = cfg.profiles.is_empty();
        let organization = cfg.organization.clone();
        let result = change(cfg)?;
        if earlier && (!cfg.profiles.is_empty() || cfg.organization != organization) {
            keep_copy(store, organization.is_some())?;
        }
        Ok(result)
    })
}

/// [`update`] for a change that forgets `gone`'s account (`auth logout
/// --forget`, `profiles remove`). For the adopted profile the copy kept
/// from before profiles holds the same account's organization, so it goes
/// too, and none is made.
pub fn forget_account<R>(
    store: &ConfigStore,
    gone: &StoredProfile,
    change: impl FnOnce(&mut Config) -> Result<R, CliError>,
) -> Result<R, CliError> {
    store.update(|cfg: &mut Config| {
        let adopted = cfg.adopted_by(gone);
        let result = change(cfg)?;
        if adopted {
            let copy = copy_path(store)?;
            match std::fs::remove_file(&copy) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(CliError::Other(format!("removing {}: {e}", copy.display())))
                }
                _ => {}
            }
        }
        Ok(result)
    })
}

fn copy_path(store: &ConfigStore) -> Result<std::path::PathBuf, CliError> {
    let mut name = store.path()?.into_os_string();
    name.push(format!(".{PRE_PROFILES_SUFFIX}"));
    Ok(name.into())
}

/// Make the copy the config as it is on disk, owner-only, and whole or not
/// at all. With nothing to go back to (no file, or one with no
/// organization) none is made, but one from an earlier upgrade is brought up
/// to date, or removed with the file: it may name another account.
fn keep_copy(store: &ConfigStore, has_organization: bool) -> Result<(), CliError> {
    let path = store.path()?;
    let copy = copy_path(store)?;
    let failed = |e| CliError::Other(format!("keeping a copy at {}: {e}", copy.display()));
    let stale = copy.symlink_metadata().is_ok();
    match std::fs::read(&path) {
        Ok(bytes) if has_organization || stale => {
            private_file::write(&copy, &bytes, Replace::Always).map_err(failed)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && stale => {
            std::fs::remove_file(&copy).map_err(failed)
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(e)),
        _ => Ok(()),
    }
}

impl Settings {
    /// `config set <key> <value>`, checked before it is saved.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), CliError> {
        match key {
            "organization" | "org" | "organization_id" => {
                self.organization = Some(check_id(value, "organization")?)
            }
            _ => {
                return Err(CliError::Usage(format!(
                    "unknown key `{key}` (keys: {KEYS})"
                )))
            }
        }
        Ok(())
    }

    pub fn unset(&mut self, key: &str) -> Result<(), CliError> {
        match key {
            "organization" | "org" | "organization_id" => self.organization = None,
            _ => {
                return Err(CliError::Usage(format!(
                    "unknown key `{key}` (keys: {KEYS})"
                )))
            }
        }
        Ok(())
    }
}

/// A Buffer id (organization, channel, post, asset): letters and digits,
/// as Buffer's ids are hexadecimal object ids. `what` names it in the error.
pub fn check_id(value: &str, what: &str) -> Result<String, CliError> {
    let v = value.trim();
    if !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric()) {
        Ok(v.to_string())
    } else {
        Err(CliError::Usage(format!(
            "{what} `{value}` is not a Buffer id (letters and digits)"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = r#"{"organization": "000000000000000000000b01"}"#;
    const B: &str = r#"{ "organization": "000000000000000000000b02" }"#;

    /// An empty directory with a config store in it, the config's path and
    /// its copy's.
    fn setup(label: &str) -> (std::path::PathBuf, ConfigStore, [std::path::PathBuf; 2]) {
        let dir = std::env::temp_dir().join(format!("bfr-config-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let store = ConfigStore::new("bfr")
            .with_override(Some(path.clone()))
            .with_lock_dir(&dir);
        let copy = dir.join("config.json.pre-profiles");
        (dir, store, [path, copy])
    }

    /// What `profiles adopt work` and then a sign-in write.
    fn upgrade(store: &ConfigStore) -> Result<(), CliError> {
        let work = name("work");
        update(store, |cfg| {
            cfg.profiles.adopt_legacy(work.clone(), "api-key")
        })?;
        update(store, |cfg| {
            let mut s = cfg.settings(&work)?;
            s.organization = Some("000000000000000000000b03".into());
            cfg.set_settings(&work, &s)
        })
    }

    #[test]
    fn the_copy_is_the_newest_config_from_before_profiles() {
        let (dir, store, [path, copy]) = setup("newest");
        let read = |p: &std::path::Path| std::fs::read_to_string(p).unwrap();
        std::fs::write(&path, A).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        upgrade(&store).unwrap();
        assert_eq!(read(&copy), A);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Back to 0.1 with the copy, another organization set there, then
        // upgraded again.
        std::fs::copy(&copy, &path).unwrap();
        std::fs::write(&path, B).unwrap();
        upgrade(&store).unwrap();
        assert_eq!(read(&copy), B);

        // The same with the organization unset there.
        std::fs::write(&path, "{}").unwrap();
        upgrade(&store).unwrap();
        assert_eq!(read(&copy), "{}");

        // And with the account forgotten there, which removes the config.
        std::fs::write(&copy, B).unwrap();
        std::fs::remove_file(&path).unwrap();
        upgrade(&store).unwrap();
        assert!(!copy.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_config_this_version_wrote_is_never_the_copy() {
        let (dir, store, [path, copy]) = setup("own");
        let read = |p: &std::path::Path| std::fs::read_to_string(p).unwrap();
        // A refused change copies nothing.
        std::fs::write(&path, A).unwrap();
        update(&store, |cfg| {
            cfg.profiles.add(name("home"));
            Err::<(), _>(CliError::Other("refused".into()))
        })
        .unwrap_err();
        assert!(!copy.exists());

        // `adopt` leaves the organization at the top level; the write that
        // moves it replaces a file with profiles in it.
        upgrade(&store).unwrap();
        assert!(read(&path).contains("profiles"));
        assert_eq!(read(&copy), A);
        update(&store, |cfg| {
            cfg.profiles.add(name("home"));
            Ok(())
        })
        .unwrap();
        assert_eq!(read(&copy), A);

        // Nothing to go back to: no copy.
        std::fs::remove_file(&copy).unwrap();
        std::fs::remove_file(&path).unwrap();
        upgrade(&store).unwrap();
        assert!(!copy.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The copy was made, the config could not be written: run again, the
    /// copy is still the file from before profiles.
    #[test]
    fn a_write_that_fails_after_the_copy_can_be_run_again() {
        let (dir, _, [path, copy]) = setup("again");
        std::fs::write(&path, A).unwrap();
        // No lock can be made, so the config is not written.
        std::fs::write(dir.join("file"), "x").unwrap();
        let blocked = ConfigStore::new("bfr")
            .with_override(Some(path.clone()))
            .with_lock_dir(dir.join("file").join("none"));
        upgrade(&blocked).unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), A);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), A);
        let store = ConfigStore::new("bfr")
            .with_override(Some(path.clone()))
            .with_lock_dir(&dir);
        upgrade(&store).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), A);
        // A copy that cannot be written stops the change.
        std::fs::write(&path, B).unwrap();
        std::fs::remove_file(&copy).unwrap();
        std::fs::create_dir(&copy).unwrap();
        upgrade(&store).unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), B);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn name(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    #[test]
    fn set_checks_the_organization() {
        let mut c = Settings::default();
        c.set("organization", "000000000000000000000b01").unwrap();
        assert_eq!(c.organization.as_deref(), Some("000000000000000000000b01"));
        assert!(c.set("organization", "not an id").is_err());
        assert!(c.set("organization", "").is_err());
        assert!(c.set("colour", "x").is_err());
        c.unset("org").unwrap();
        assert!(c.organization.is_none());
    }

    #[test]
    fn the_adopted_profile_reads_the_top_level_organization_until_it_writes_its_own() {
        let mut cfg = Config {
            organization: Some("000000000000000000000b01".into()),
            ..Config::default()
        };
        cfg.profiles.add(name("home"));
        cfg.profiles.adopt_legacy(name("work"), "api-key").unwrap();
        // A new profile never sees the earlier organization.
        assert_eq!(cfg.settings(&name("home")).unwrap(), Settings::default());
        let mut work = cfg.settings(&name("work")).unwrap();
        assert_eq!(
            work.organization.as_deref(),
            Some("000000000000000000000b01")
        );
        work.set("organization", "000000000000000000000b02")
            .unwrap();
        cfg.set_settings(&name("work"), &work).unwrap();
        assert!(cfg.organization.is_none());
        assert_eq!(cfg.settings(&name("work")).unwrap(), work);
        assert_eq!(
            cfg.profiles.legacy_credential(&name("work")),
            Some("api-key")
        );
        // Unset under the profile stays unset: the top level is gone.
        work.unset("organization").unwrap();
        cfg.set_settings(&name("work"), &work).unwrap();
        assert!(cfg.settings(&name("work")).unwrap().organization.is_none());
    }
}
