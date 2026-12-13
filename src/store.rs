//! Where the API key is kept: the one seam that knows.
//!
//! bfr keeps one secret per profile, a Buffer API key, in its vault
//! (`pk_cli_auth::vault`, cli-common DESIGN.md §2.5): an encrypted owner-only
//! file under `~/.config/bfr/vault/`, sealed with one key, the keychain item
//! `vault-key` in `piekstra.bfr`, which serves every profile. A run with
//! nothing stored reads no keychain item at all.
//!
//! A profile's key is the vault entry `<storage name>/api-key` ([`entry`]).
//! A profile gets its storage name when it is added and keeps it when it is
//! renamed, so a key never moves. The key stored before profiles is the entry
//! `api-key` ([`LEGACY_KEY`]); the profile that adopted it (`bfr profiles
//! adopt <NAME>`) keeps reading it there.
//!
//! A key is written under [`Store::lock`], the lock `profiles remove` deletes
//! under, so a login that finishes after its profile was removed stores
//! nothing.
//!
//! No environment variable supplies the key: one would choose the account
//! whatever `--profile` says. `BFR_API_KEY`, which did before profiles, is
//! refused by name ([`refuse_env_key`]).
//!
//! [`KEYCHAIN_SERVICE_ENV`] is for the tests and the smoke run, in a build with the
//! feature `test-keys` alone; a plain build has none of it. While it is set, the
//! vault is under `$XDG_CONFIG_HOME/bfr/vault`, which must then be set, and its key
//! is a file beside it ([`TestFileKeys`]), not a keychain item. No test reads or
//! writes the keychain.

#[cfg(any(test, feature = "test-keys"))]
use std::path::PathBuf;
use std::sync::Arc;

use pk_cli_auth::profile::Slot;
use pk_cli_auth::refresh_lock::RefreshLock;
#[cfg(any(test, feature = "test-keys"))]
use pk_cli_auth::vault::KeyStore;
use pk_cli_auth::vault::{self, Vault};
use pk_cli_config::profile::StoredProfile;
use pk_cli_core::{CliError, Reason};
use pk_cli_secrets::Secret;

use crate::BIN;

/// Names the keychain service holding the vault's key instead of
/// `piekstra.bfr`, and moves the vault under `$XDG_CONFIG_HOME`. For the
/// tests and the smoke run only.
pub const KEYCHAIN_SERVICE_ENV: &str = "BFR_KEYCHAIN_SERVICE";

/// The variable that supplied the key before profiles; no longer read.
pub const KEY_ENV: &str = "BFR_API_KEY";

/// The name of a profile's entry under its storage name, and the whole name of
/// the entry the key was kept in before profiles.
pub const LEGACY_KEY: &str = "api-key";

/// The vault entry holding `profile`'s API key: the earlier entry for the
/// profile that adopted it, else `<storage name>/api-key`. ([`Slot`] calls an
/// adopted credential a keychain item; bfr's earlier key was already a vault
/// entry, so both cases are entries here.) An error when the entry is not the
/// profile's own.
pub fn entry(profile: &StoredProfile) -> Result<String, CliError> {
    match Slot::for_profile(profile, LEGACY_KEY) {
        Slot::Keychain(legacy) => Ok(legacy),
        Slot::Vault(entry) => Ok(entry.own()?.to_string()),
    }
}

/// The reason of [`refuse_env_key`]: not a refused profile.
pub const ENV_KEY_SET: Reason = Reason::Provider("env_key_set");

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
        .because(ENV_KEY_SET)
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
    lock: RefreshLock,
}

impl Store {
    /// The store every command uses: the vault of `piekstra.bfr`, or with
    /// [`KEYCHAIN_SERVICE_ENV`] a test's.
    pub fn open() -> Result<Store, CliError> {
        #[cfg(feature = "test-keys")]
        if hermetic() {
            return Ok(Store::test_at(test_vault_dir()?));
        }
        Ok(Store {
            vault: Arc::new(Vault::for_binary(BIN)?),
            lock: RefreshLock::for_binary(BIN)?,
        })
    }

    /// The hermetic store a test or the smoke run gets: the vault in
    /// `vault_dir`, its key a file in `test-keys` beside it. Public so the
    /// integration tests can lay out the state an older bfr left.
    #[cfg(any(test, feature = "test-keys"))]
    pub fn test_at(vault_dir: PathBuf) -> Store {
        Store::with_vault(Vault::new(
            TestFileKeys {
                dir: vault_dir.with_file_name("test-keys"),
            },
            vault_dir,
        ))
    }

    /// A store over a test's `vault`, its lock a file beside it.
    pub fn with_vault(vault: Vault) -> Store {
        Store {
            lock: RefreshLock::at(vault.dir().with_file_name("token-refresh.lock")),
            vault: Arc::new(vault),
        }
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// The lock held to store a key and to remove one. Taken before the
    /// config's lock, never inside it.
    pub fn lock(&self) -> &RefreshLock {
        &self.lock
    }

    /// Whether a key is stored in `entry`, read without the key (no
    /// keychain read).
    pub fn has_key(&self, entry: &str) -> Result<bool, CliError> {
        self.vault.contains(entry)
    }

    /// The key stored in `entry`, `None` when there is none.
    pub fn key(&self, entry: &str) -> Result<Option<Secret>, CliError> {
        self.vault.get(entry).map_err(|e| self.remedied(e))
    }

    pub fn set_key(&self, entry: &str, key: &Secret) -> Result<(), CliError> {
        self.vault.put(entry, key).map_err(|e| self.remedied(e))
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

    /// Remove the vault's key when no entry is left: `false`, and nothing
    /// removed, with any. It looks at the entry files, so a key no
    /// configured profile points to (one waiting for `profiles adopt`, one
    /// `profiles leftovers` lists) and a file that does not decrypt
    /// keep it. Reads no keychain item.
    pub fn clear_if_empty(&self) -> Result<bool, CliError> {
        self.vault.clear_if_empty()
    }

    /// The vault's errors with bfr's own commands as their remedies.
    fn remedied(&self, e: CliError) -> CliError {
        let bfr = crate::bfr();
        match e.remedy() {
            Some(vault::REMEDY_DELETE_ENTRY) => e
                .with_remedy(format!("`{bfr} auth logout`, then `{bfr} auth login`"))
                .because(Reason::CredentialUnreadable),
            // Every entry is lost with the key, and `--forget` clears the vault
            // only when it is empty.
            Some(vault::REMEDY_CLEAR) => e.with_remedy(format!(
                "no key in the vault can be read any more: move {} aside, run `{bfr} auth logout \
                 --forget`, then sign in to each profile again with `auth login`",
                self.vault.dir().display()
            )),
            _ => e,
        }
    }
}

/// The vault's key as an owner-only file, for the tests and the smoke run
/// alone ([`KEYCHAIN_SERVICE_ENV`]): each `bfr` a test runs is a new process
/// on a freshly built binary, which a keychain item would make ask for
/// approval.
#[cfg(any(test, feature = "test-keys"))]
struct TestFileKeys {
    dir: PathBuf,
}

#[cfg(any(test, feature = "test-keys"))]
impl TestFileKeys {
    fn path(&self, account: &str) -> PathBuf {
        self.dir.join(account.replace(['/', '\\'], "_"))
    }
}

#[cfg(any(test, feature = "test-keys"))]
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
#[cfg(feature = "test-keys")]
pub fn hermetic() -> bool {
    std::env::var_os(KEYCHAIN_SERVICE_ENV)
        .map(|v| v.to_string_lossy().trim().to_string())
        .is_some_and(|v| !v.is_empty())
}

/// A build without the feature `test-keys` is never a test's.
#[cfg(not(feature = "test-keys"))]
pub fn hermetic() -> bool {
    false
}

/// A test's vault: under `$XDG_CONFIG_HOME/bfr`, which must be set, so a
/// test never opens the owner's `~/.config/bfr/vault`.
#[cfg(feature = "test-keys")]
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
    use pk_cli_config::profile::{ProfileName, Profiles};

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
    fn put_back_undoes_only_its_own_write() {
        let dir = tmp("put-back");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), &dir));
        let e = "work/api-key";
        let [before, wrote, other] = ["before", "wrote", "other"].map(Secret::new);
        let held = || store.key(e).unwrap().map(|k| k.expose().to_string());

        // There was no key: the new one goes.
        store.set_key(e, &wrote).unwrap();
        store.put_back(e, &wrote, None).unwrap();
        assert_eq!(held(), None);

        // There was one: it returns.
        store.set_key(e, &wrote).unwrap();
        store.put_back(e, &wrote, Some(&before)).unwrap();
        assert_eq!(held().as_deref(), Some("before"));

        // Another run stored its key meanwhile: it stays.
        for previous in [None, Some(&before)] {
            store.set_key(e, &other).unwrap();
            store.put_back(e, &wrote, previous).unwrap();
            assert_eq!(held().as_deref(), Some("other"));
        }

        // Another run signed out meanwhile: nothing returns.
        store.delete_key(e).unwrap();
        store.put_back(e, &wrote, Some(&before)).unwrap();
        assert_eq!(held(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_adopted_profile_keeps_the_earlier_entry_and_others_get_their_own() {
        let name = |s: &str| ProfileName::parse(s).unwrap();
        let mut p = Profiles::new();
        p.add(name("home"));
        p.add_keyed_by_name(name("old"));
        p.adopt_legacy(name("work"), LEGACY_KEY).unwrap();
        let of = |p: &Profiles, n: &str| entry(&p.stored(&name(n)).unwrap()).unwrap();
        let home = of(&p, "home");
        assert!(
            home.starts_with("home.") && home.ends_with("/api-key"),
            "{home}"
        );
        assert_eq!(of(&p, "old"), "old/api-key");
        assert_eq!(of(&p, "work"), "api-key");
        // A rename changes none of them.
        for (from, to) in [("home", "home2"), ("old", "old2"), ("work", "work2")] {
            let before = of(&p, from);
            p.rename(&name(from), &name(to)).unwrap();
            assert_eq!(of(&p, to), before);
        }
    }
}
