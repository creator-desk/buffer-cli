//! Where the API key is kept: the one seam that knows.
//!
//! bfr keeps one secret per profile, a Buffer API key, in its vault
//! (`pk_cli_auth::vault`, cli-common DESIGN.md §2.5): an encrypted owner-only
//! file under `~/.config/bfr/vault/`, sealed with one key, the keychain item
//! `vault-key` in `piekstra.bfr`, which serves every profile. A run with
//! nothing stored reads no keychain item at all.
//!
//! A profile's key is the vault entry `<profile>/api-key` ([`entry`]). The
//! key stored before profiles is the entry `api-key` ([`LEGACY_KEY`]); the
//! profile that adopted it (`bfr profiles adopt <NAME>`) keeps reading it
//! there, so nothing is moved.
//!
//! No environment variable supplies the key: one would choose the account
//! whatever `--profile` says. `BFR_API_KEY`, which did before profiles, is
//! refused by name ([`refuse_env_key`]).
//!
//! [`KEYCHAIN_SERVICE_ENV`] is for the tests and the smoke run: while it is
//! set, the vault is under `$XDG_CONFIG_HOME/bfr/vault`, which must then be
//! set, and its key is a file beside it ([`TestFileKeys`]), not a keychain
//! item. No test reads or writes the keychain.

use std::path::PathBuf;
use std::sync::Arc;

use pk_cli_auth::vault::{self, KeyStore, Vault};
use pk_cli_config::profile::{ProfileName, Profiles};
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::Secret;

use crate::BIN;

/// Names the keychain service holding the vault's key instead of
/// `piekstra.bfr`, and moves the vault under `$XDG_CONFIG_HOME`. For the
/// tests and the smoke run only.
pub const KEYCHAIN_SERVICE_ENV: &str = "BFR_KEYCHAIN_SERVICE";

/// The variable that supplied the key before profiles; no longer read.
pub const KEY_ENV: &str = "BFR_API_KEY";

/// The name of a profile's entry under `<profile>/`, and the whole name of
/// the entry the key was kept in before profiles.
pub const LEGACY_KEY: &str = "api-key";

/// The vault entry holding `name`'s API key: the earlier entry for the
/// profile that adopted it, else `<name>/api-key`. (`pk_cli_auth::profile::
/// Slot` would call an adopted credential a keychain item; bfr's earlier
/// key was already a vault entry, so both cases are entries here.)
pub fn entry(profiles: &Profiles, name: &ProfileName) -> String {
    match profiles.legacy_credential(name) {
        Some(legacy) => legacy.to_string(),
        None => format!("{name}/{LEGACY_KEY}"),
    }
}

/// `BFR_API_KEY` set is an error naming it, so a script that relied on it
/// learns why its key is not used, rather than running as the named
/// profile's stored key without noticing.
pub fn refuse_env_key() -> Result<(), CliError> {
    let set = std::env::var(KEY_ENV)
        .ok()
        .is_some_and(|v| !v.trim().is_empty());
    if set {
        return Err(CliError::Usage(format!(
            "{KEY_ENV} is no longer read: a key from the environment would choose the account \
             whatever --profile says"
        ))
        .with_remedy(format!(
            "store it under the profile with `{} auth login --from-env {KEY_ENV}`, then unset \
             {KEY_ENV}",
            crate::bfr()
        )));
    }
    Ok(())
}

/// bfr's vault.
#[derive(Clone)]
pub struct Store {
    vault: Arc<Vault>,
}

impl Store {
    /// The store every command uses: the vault of `piekstra.bfr`, or with
    /// [`KEYCHAIN_SERVICE_ENV`] a test's.
    pub fn open() -> Result<Store, CliError> {
        if hermetic() {
            return Ok(Store::test_at(test_vault_dir()?));
        }
        Ok(Store {
            vault: Arc::new(Vault::for_binary(BIN)?),
        })
    }

    /// The hermetic store a test or the smoke run gets: the vault in
    /// `vault_dir`, its key a file in `test-keys` beside it. Public so the
    /// integration tests can lay out the state an older bfr left.
    pub fn test_at(vault_dir: PathBuf) -> Store {
        Store {
            vault: Arc::new(Vault::new(
                TestFileKeys {
                    dir: vault_dir.with_file_name("test-keys"),
                },
                vault_dir,
            )),
        }
    }

    /// A store over `vault`: the unit tests' in-memory one.
    pub fn with_vault(vault: Vault) -> Store {
        Store {
            vault: Arc::new(vault),
        }
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Whether a key is stored in `entry`, read without the key (no
    /// keychain read).
    pub fn has_key(&self, entry: &str) -> Result<bool, CliError> {
        self.vault.contains(entry)
    }

    /// The key stored in `entry`, `None` when there is none.
    pub fn key(&self, entry: &str) -> Result<Option<Secret>, CliError> {
        self.vault.get(entry).map_err(remedied)
    }

    pub fn set_key(&self, entry: &str, key: &Secret) -> Result<(), CliError> {
        self.vault.put(entry, key).map_err(remedied)
    }

    /// Undo [`Store::set_key`] of `wrote`: put `previous` back, or leave the
    /// entry empty without one. Only while the entry still holds `wrote`,
    /// so another run's key is never replaced.
    pub fn put_back(
        &self,
        entry: &str,
        wrote: &Secret,
        previous: Option<&Secret>,
    ) -> Result<(), CliError> {
        if self
            .key(entry)?
            .is_none_or(|k| k.expose() != wrote.expose())
        {
            return Ok(());
        }
        match previous {
            Some(key) => self.set_key(entry, key),
            None => self.delete_key(entry).map(|_| ()),
        }
    }

    /// Remove the key in `entry`; whether there was one. Reads no keychain
    /// item.
    pub fn delete_key(&self, entry: &str) -> Result<bool, CliError> {
        self.vault.delete(entry)
    }

    /// Whether the vault keeps a key that is not `name`'s: another
    /// configured profile's, or the key stored before profiles while no
    /// profile has adopted it yet (it is still waiting for `profiles
    /// adopt`). Read by entry file, so no keychain read. While this holds,
    /// the vault and its key must not be cleared.
    ///
    /// Only keys a configured profile points to are counted. One under a
    /// name no profile has (a `profiles rename` stopped between moving the
    /// key and the config, a profile dropped from the config) is missed:
    /// cli-common's `Vault` cannot yet count its entries without reading
    /// the keychain. The `--forget` help and docs state this limit.
    pub fn other_keys_kept(
        &self,
        profiles: &Profiles,
        name: &ProfileName,
    ) -> Result<bool, CliError> {
        for other in profiles.names().filter(|n| *n != name) {
            if self.has_key(&entry(profiles, other))? {
                return Ok(true);
            }
        }
        Ok(profiles.legacy_owner().is_none() && self.has_key(LEGACY_KEY)?)
    }

    /// Remove every entry and the vault's key; how many entries there were.
    pub fn clear(&self) -> Result<usize, CliError> {
        self.vault.clear()
    }
}

/// The vault's errors with bfr's own commands as their remedies.
fn remedied(e: CliError) -> CliError {
    let bfr = crate::bfr();
    match e.remedy() {
        Some(vault::REMEDY_DELETE_ENTRY) => e
            .with_remedy(format!("`{bfr} auth logout`, then `{bfr} auth login`"))
            .because(Reason::CredentialUnreadable),
        Some(vault::REMEDY_CLEAR) => e.with_remedy(format!(
            "`{bfr} auth logout --forget` removes the key, and the vault's key once the vault \
             holds no other key; then `{bfr} auth login`"
        )),
        _ => e,
    }
}

/// The vault's key as an owner-only file, for the tests and the smoke run
/// alone ([`KEYCHAIN_SERVICE_ENV`]): each `bfr` a test runs is a new process
/// on a freshly built binary, which a keychain item would make ask for
/// approval.
struct TestFileKeys {
    dir: PathBuf,
}

impl TestFileKeys {
    fn path(&self, account: &str) -> PathBuf {
        self.dir.join(account.replace(['/', '\\'], "_"))
    }
}

impl KeyStore for TestFileKeys {
    fn get(&self, account: &str) -> Result<Option<Secret>, CliError> {
        match std::fs::read_to_string(self.path(account)) {
            Ok(v) => Ok(Some(Secret::new(v))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(CliError::Keychain(format!("reading the test key: {e}"))),
        }
    }

    fn set(&self, account: &str, value: &Secret) -> Result<(), CliError> {
        let io = |e: std::io::Error| CliError::Keychain(format!("writing the test key: {e}"));
        pk_cli_core::private_file::create_dir_all(&self.dir).map_err(io)?;
        pk_cli_core::private_file::write(
            &self.path(account),
            value.expose().as_bytes(),
            pk_cli_core::private_file::Replace::Always,
        )
        .map_err(io)
    }

    fn delete(&self, account: &str) -> Result<bool, CliError> {
        match std::fs::remove_file(self.path(account)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(CliError::Keychain(format!("removing the test key: {e}"))),
        }
    }
}

/// Whether [`KEYCHAIN_SERVICE_ENV`] points the store elsewhere: a test or the
/// smoke run. A value that is not UTF-8 still counts as set, so it never
/// falls back to the real service; a blank one names no service.
pub fn hermetic() -> bool {
    std::env::var_os(KEYCHAIN_SERVICE_ENV)
        .map(|v| v.to_string_lossy().trim().to_string())
        .is_some_and(|v| !v.is_empty())
}

/// A test's vault: under `$XDG_CONFIG_HOME/bfr`, which must be set, so a
/// test never opens the owner's `~/.config/bfr/vault`.
fn test_vault_dir() -> Result<PathBuf, CliError> {
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(base) => Ok(PathBuf::from(base).join(BIN).join("vault")),
        None => Err(CliError::Usage(format!(
            "{KEYCHAIN_SERVICE_ENV} is for tests and goes with XDG_CONFIG_HOME, so a test's \
             vault is never the owner's"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::MemoryKeys;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("bfr-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_key_round_trips_and_is_deleted() {
        let dir = tmp("key");
        let keys = MemoryKeys::new();
        let store = Store::with_vault(Vault::new(keys, &dir));
        let e = "work/api-key";
        assert!(!store.has_key(e).unwrap());
        assert!(store.key(e).unwrap().is_none());
        store
            .set_key(e, &Secret::new("synthetic-key-0001"))
            .unwrap();
        assert!(store.has_key(e).unwrap());
        assert!(!store.has_key(LEGACY_KEY).unwrap());
        assert_eq!(
            store.key(e).unwrap().unwrap().expose(),
            "synthetic-key-0001"
        );
        assert!(store.delete_key(e).unwrap());
        assert!(!store.delete_key(e).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_adopted_profile_keeps_the_earlier_entry_and_others_get_their_own() {
        let name = |s: &str| ProfileName::parse(s).unwrap();
        let mut p = Profiles::new();
        p.add(name("home"));
        p.adopt_legacy(name("work"), LEGACY_KEY).unwrap();
        assert_eq!(entry(&p, &name("work")), "api-key");
        assert_eq!(entry(&p, &name("home")), "home/api-key");
    }

    #[test]
    fn an_unadopted_earlier_key_counts_as_another_profiles_key() {
        let name = |s: &str| ProfileName::parse(s).unwrap();
        let dir = tmp("others");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let mut p = Profiles::new();
        p.add(name("home"));
        store
            .set_key("home/api-key", &Secret::new("synthetic-key-0001"))
            .unwrap();
        assert!(!store.other_keys_kept(&p, &name("home")).unwrap());
        store
            .set_key(LEGACY_KEY, &Secret::new("synthetic-key-0002"))
            .unwrap();
        // Not adopted yet: it is kept for `profiles adopt`.
        assert!(store.other_keys_kept(&p, &name("home")).unwrap());
        // Adopted by `work`: it is work's key, another profile's.
        p.adopt_legacy(name("work"), LEGACY_KEY).unwrap();
        assert!(store.other_keys_kept(&p, &name("home")).unwrap());
        // For `work` itself, only home's key counts.
        assert!(store.other_keys_kept(&p, &name("work")).unwrap());
        store.delete_key("home/api-key").unwrap();
        assert!(!store.other_keys_kept(&p, &name("work")).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
