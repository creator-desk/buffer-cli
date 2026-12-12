//! Non-secret settings (`~/.config/bfr/config.json`). The API key is never
//! here: it is in the vault (`store`).
//!
//! Each profile (one Buffer account) keeps its own settings under
//! `profiles.<name>`. Before profiles the organization was a top-level key;
//! it is still read for the profile that adopted the earlier sign-in, and
//! moves under that profile the first time its settings are written.

use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_config::ConfigStore;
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

/// The copy of the config kept before the first write that drops its
/// top-level (pre-profiles) organization: `config.json.pre-profiles`.
pub const PRE_PROFILES_SUFFIX: &str = "pre-profiles";

/// Change the config: `ConfigStore::update`, the locked read-modify-write
/// every config write goes through. When the change drops the top-level
/// organization bfr kept before profiles (it moves under the adopted
/// profile, or goes with it), the file as it was is copied to
/// `config.json.pre-profiles` first, once: bfr 0.1 reads only that key, so
/// the copy is how to go back to it.
pub fn update<R>(
    store: &ConfigStore,
    change: impl FnOnce(&mut Config) -> Result<R, CliError>,
) -> Result<R, CliError> {
    store.update(|cfg: &mut Config| {
        let had = cfg.organization.is_some();
        let result = change(cfg)?;
        if had && cfg.organization.is_none() {
            keep_copy(store)?;
        }
        Ok(result)
    })
}

/// [`update`] for a change that forgets `name`'s account (`auth logout
/// --forget`, `profiles remove`). For the adopted profile the copy kept
/// from before profiles holds the same account's organization, so it goes
/// too, and none is made.
pub fn forget_account<R>(
    store: &ConfigStore,
    name: &ProfileName,
    change: impl FnOnce(&mut Config) -> Result<R, CliError>,
) -> Result<R, CliError> {
    store.update(|cfg: &mut Config| {
        let adopted = cfg.is_adopted(name);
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

/// Copy the config as it is on disk, unless a copy is there already.
fn keep_copy(store: &ConfigStore) -> Result<(), CliError> {
    let path = store.path()?;
    let copy = copy_path(store)?;
    if !copy.exists() {
        // `copy` keeps the file's owner-only mode.
        std::fs::copy(&path, &copy)
            .map_err(|e| CliError::Other(format!("keeping a copy at {}: {e}", copy.display())))?;
    }
    Ok(())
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

    #[test]
    fn the_first_write_that_moves_the_organization_keeps_a_copy_once() {
        let dir = std::env::temp_dir().join(format!("bfr-config-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let copy = dir.join("config.json.pre-profiles");
        let store = ConfigStore::new("bfr")
            .with_override(Some(path.clone()))
            .with_lock_dir(&dir);
        let before = r#"{"organization": "000000000000000000000b01"}"#;
        std::fs::write(&path, before).unwrap();

        let work = ProfileName::parse("work").unwrap();
        // A write that keeps the top-level organization makes no copy.
        update(&store, |cfg| {
            cfg.profiles.adopt_legacy(work.clone(), "api-key")
        })
        .unwrap();
        assert!(!copy.exists());

        // The one that moves it keeps the file as it was.
        update(&store, |cfg| {
            let mut s = cfg.settings(&work)?;
            s.organization = Some("000000000000000000000b02".into());
            cfg.set_settings(&work, &s)
        })
        .unwrap();
        let first = std::fs::read_to_string(&copy).unwrap();
        let kept: Config = serde_json::from_str(&first).unwrap();
        assert_eq!(
            kept.organization.as_deref(),
            Some("000000000000000000000b01")
        );

        // Never replaced afterwards.
        std::fs::write(&path, before).unwrap();
        update(&store, |cfg| {
            cfg.organization = None;
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), first);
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
