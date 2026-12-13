//! Command implementations. [`run`] builds a [`Ctx`] and dispatches.

pub mod account;
pub mod api;
pub mod auth;
pub mod channels;
pub mod config;
pub mod media;
pub mod posts;
pub mod profiles;
pub mod setup;

use std::path::PathBuf;

use clap::CommandFactory;
use pk_cli_auth::profile::store_signin;
use pk_cli_config::profile::{ProfileName, StoredProfile};
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, CommonArgs, Reason};
use pk_cli_http::BlockingTransport;
use pk_cli_secrets::Secret;
use pk_cli_selfupdate::Updater;
use serde_json::Value;

use crate::cli::{Cli, Command, ConfigCmd};
use crate::client::{self, Client};
use crate::config::{Config, Settings};
use crate::store::{self, Store};
use crate::{buffer, upload, BIN, REPO};

/// Points the API and the upload service at another root, for the tests and
/// the smoke run. Read only in a build with the feature `test-keys`, and there only
/// with `BFR_KEYCHAIN_SERVICE` set; a release build has neither, so it can never send
/// the owner's real key elsewhere.
pub const TEST_ROOT_ENV: &str = "BFR_TEST_ROOT";

/// Whether `command` touches a Buffer account or its key, and so needs
/// `--profile`. `config show` takes one when given, to show that profile.
fn needs_profile(cli: &Cli) -> bool {
    match &cli.command {
        Command::Profiles(_)
        | Command::SelfUpdate(_)
        | Command::Completions { .. }
        | Command::Info => false,
        Command::Config(ConfigCmd::Path) => false,
        Command::Config(ConfigCmd::Show) => cli.profile.profile.is_some(),
        Command::Auth(_)
        | Command::Account
        | Command::Channels(_)
        | Command::Media(_)
        | Command::Posts(_)
        | Command::Limits
        | Command::Api(_)
        | Command::Config(_) => true,
    }
}

pub fn run(cli: &Cli) -> Result<(), CliError> {
    let mut ctx = Ctx::new(cli.common.clone(), cli.config.clone(), cli.org.clone());
    if needs_profile(cli) {
        // First, before any keychain read or request: no default profile.
        let profiles = ctx.config()?.profiles;
        let name = cli.profile.require(&profiles, BIN)?;
        let profile = profiles.stored(&name)?;
        crate::set_profile(ctx.store_cfg.path()?, &profile);
        ctx.profile = Some(profile);
    }
    match &cli.command {
        Command::Profiles(cmd) => profiles::run(&ctx, cmd),
        Command::Auth(cmd) => auth::run(&ctx, cmd),
        Command::Account => account::show(&ctx),
        Command::Channels(cmd) => channels::run(&ctx, cmd),
        Command::Media(cmd) => media::run(&ctx, cmd),
        Command::Posts(cmd) => posts::run(&ctx, cmd),
        Command::Limits => account::limits(&ctx),
        Command::Api(a) => api::run(&ctx, a),
        Command::Config(cmd) => config::run(&ctx, cmd),
        Command::SelfUpdate(args) => Updater {
            repo: REPO.into(),
            binary: BIN.into(),
            target: env!("BUILD_TARGET").into(),
            current: env!("CARGO_PKG_VERSION").into(),
        }
        .run(args, ctx.json(), ctx.common.quiet),
        Command::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), BIN, &mut std::io::stdout());
            Ok(())
        }
        Command::Info => setup::info(&ctx),
    }
}

pub struct Ctx {
    pub common: CommonArgs,
    pub store_cfg: ConfigStore,
    /// `--org` / `BFR_ORG`: the organization for this run, within the
    /// profile's account.
    pub org: Option<String>,
    /// The profile `--profile` named, as the config had it when the command
    /// started; set for every command that touches an account.
    pub profile: Option<StoredProfile>,
}

impl Ctx {
    pub fn new(common: CommonArgs, config: Option<PathBuf>, org: Option<String>) -> Self {
        Ctx {
            common,
            store_cfg: ConfigStore::new(BIN).with_override(config),
            org,
            profile: None,
        }
    }

    pub fn json(&self) -> bool {
        self.common.json
    }

    /// A note for people on stderr, unless `--quiet`.
    pub fn note(&self, msg: impl AsRef<str>) {
        if !self.common.quiet {
            eprintln!("{}", msg.as_ref());
        }
    }

    /// The profile this run acts on.
    pub fn profile(&self) -> Result<&StoredProfile, CliError> {
        self.profile
            .as_ref()
            .ok_or_else(|| CliError::Other("this command ran without its profile".into()))
    }

    /// The profile's settings.
    pub fn settings(&self, cfg: &Config) -> Result<Settings, CliError> {
        cfg.settings(&self.still_here(cfg)?)
    }

    /// The vault entry holding the profile's key.
    pub fn key_entry(&self) -> Result<String, CliError> {
        store::entry(self.profile()?)
    }

    pub fn config(&self) -> Result<Config, CliError> {
        self.store_cfg.load()
    }

    /// Change this profile's settings under the config's lock, on the
    /// config as it is then, so a change another run made meanwhile (say,
    /// while this one waited on Buffer) is kept. With the profile gone by
    /// now ([`Ctx::still_here`]) nothing is written. Returns the profile's
    /// name and settings as they are after it.
    pub fn update_settings(
        &self,
        change: impl FnOnce(&mut Settings) -> Result<(), CliError>,
    ) -> Result<(ProfileName, Settings), CliError> {
        crate::config::update(&self.store_cfg, |cfg| {
            let name = self.still_here(cfg)?;
            let before = cfg.settings(&name)?;
            let mut settings = before.clone();
            change(&mut settings)?;
            if settings != before {
                cfg.set_settings(&name, &settings)?;
            }
            Ok((name, settings))
        })
    }

    /// Store `key` as the profile's, under the lock `profiles remove` deletes
    /// under, only while the profile is still there: reading the key, or
    /// asking Buffer about it, can take as long as a person does. Returns the
    /// name the profile has now.
    pub fn store_key(&self, store: &Store, key: &Secret) -> Result<ProfileName, CliError> {
        let entry = self.key_entry()?;
        let load = || {
            let cfg = self.config()?;
            self.still_here(&cfg)?;
            Ok(cfg.profiles)
        };
        store_signin(store.lock(), load, self.profile()?, |name| {
            store.set_key(&entry, key)?;
            Ok(name.clone())
        })
    }

    /// The name this run's profile has in `cfg`: a rename meanwhile keeps
    /// its key, settings and history. An error when it was removed, also when
    /// another profile has its name now.
    pub fn still_here(&self, cfg: &Config) -> Result<ProfileName, CliError> {
        let profile = self.profile()?;
        cfg.profiles.holder(profile).map_err(|_| {
            CliError::Usage(format!(
                "profile `{}` was removed or replaced while this command ran",
                profile.name()
            ))
        })
    }

    /// What to call this run's profile in its output: the name it has now,
    /// or with it removed meanwhile the one it had.
    pub fn name_now(&self) -> Result<ProfileName, CliError> {
        let name = self.config().and_then(|cfg| self.still_here(&cfg));
        Ok(name.unwrap_or(self.profile()?.name().clone()))
    }

    /// The vault. Opening it reads no keychain item.
    pub fn store(&self) -> Result<Store, CliError> {
        Store::open()
    }

    #[cfg(feature = "test-keys")]
    fn test_root(&self) -> Option<String> {
        std::env::var(TEST_ROOT_ENV)
            .ok()
            .filter(|r| !r.trim().is_empty() && store::hermetic())
            .map(|r| r.trim_end_matches('/').to_string())
    }

    /// A build without the feature `test-keys` has no test root.
    #[cfg(not(feature = "test-keys"))]
    fn test_root(&self) -> Option<String> {
        None
    }

    /// Buffer's GraphQL endpoint, or the test root.
    pub fn api_root(&self) -> String {
        self.test_root()
            .unwrap_or_else(|| client::API_ROOT.to_string())
    }

    /// Buffer's upload service, or the test root.
    pub fn upload_root(&self) -> String {
        self.test_root()
            .unwrap_or_else(|| upload::UPLOAD_ROOT.to_string())
    }

    /// The organization given for this run (`--org`, `BFR_ORG`) or set in
    /// the profile's settings, checked before the key is read. `None` when
    /// neither.
    pub fn chosen_org(&self, cfg: &Config) -> Result<Option<String>, CliError> {
        match &self.org {
            Some(o) => crate::config::check_id(o, "--org").map(Some),
            None => Ok(self.settings(cfg)?.organization),
        }
    }

    /// The organization a command acts in: [`Ctx::chosen_org`], else the
    /// key's one organization, read from Buffer and saved to the profile's
    /// settings so the next run does not ask again.
    pub fn organization<T: pk_cli_core::transport::Transport>(
        &self,
        client: &Client<'_, T>,
    ) -> Result<String, CliError> {
        let cfg = self.config()?;
        if let Some(o) = self.chosen_org(&cfg)? {
            return Ok(o);
        }
        let account = buffer::account(client)?;
        let orgs = buffer::organizations(&account);
        match orgs.as_slice() {
            [one] => {
                let id = one["id"].as_str().unwrap_or_default().to_string();
                self.update_settings(|s| {
                    // One chosen meanwhile (`config set`) stands.
                    s.organization.get_or_insert_with(|| id.clone());
                    Ok(())
                })?;
                Ok(id)
            }
            _ => Err(buffer::no_organization()),
        }
    }

    /// The profile's key, from the vault. Checks the vault holds one before
    /// reading its key, so a run with nothing stored raises no keychain
    /// dialog.
    pub fn key(&self) -> Result<Secret, CliError> {
        store::refuse_env_key()?;
        let entry = self.key_entry()?;
        let not_logged_in = || {
            CliError::Auth(format!(
                "no Buffer API key is stored for profile `{}`",
                self.profile.as_ref().map_or("", |p| p.name().as_str())
            ))
            .because(Reason::NoCredential)
            .with_remedy(client::login_remedy())
        };
        let store = self.store()?;
        if !store.has_key(&entry)? {
            return Err(not_logged_in());
        }
        store.key(&entry)?.ok_or_else(not_logged_in)
    }

    pub fn transport(&self) -> Result<BlockingTransport, CliError> {
        BlockingTransport::new()
    }

    /// A client over `transport` with the key.
    pub fn client<'a>(
        &self,
        transport: &'a BlockingTransport,
    ) -> Result<Client<'a, BlockingTransport>, CliError> {
        let key = self.key()?;
        Ok(Client::new(transport, self.api_root(), key).verbose(self.common.verbose))
    }
}

/// A DTO as JSON.
pub fn to_json<T: serde::Serialize>(dto: &T) -> Result<Value, CliError> {
    serde_json::to_value(dto).map_err(|e| CliError::Other(format!("serializing the output: {e}")))
}

/// `text` on one line, cut to `max` characters: captions and names are
/// other people's words, printed after the command's own.
pub fn one_line(text: &str, max: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

#[cfg(test)]
impl Ctx {
    /// A context for profile `work` over a config in a directory of its own,
    /// the lock included.
    pub(crate) fn for_test(label: &str) -> (PathBuf, Ctx) {
        let dir = std::env::temp_dir().join(format!("bfr-ctx-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ctx = Ctx::new(CommonArgs::default(), None, None);
        ctx.store_cfg = ConfigStore::new(BIN)
            .with_override(Some(dir.join("config.json")))
            .with_lock_dir(&dir);
        let work = ProfileName::parse("work").unwrap();
        let stored = crate::config::update(&ctx.store_cfg, |cfg| {
            cfg.profiles.add(work.clone());
            cfg.profiles.stored(&work)
        });
        ctx.profile = Some(stored.unwrap());
        (dir, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_auth::vault::{MemoryKeys, Vault};

    fn name(s: &str) -> ProfileName {
        ProfileName::parse(s).unwrap()
    }

    fn add(ctx: &Ctx, profile: &str) {
        crate::config::update(&ctx.store_cfg, |cfg| {
            cfg.profiles.add(name(profile));
            Ok(())
        })
        .unwrap();
    }

    const ORG: &str = "000000000000000000000b01";

    fn set_org(s: &mut Settings) -> Result<(), CliError> {
        s.organization = Some(ORG.into());
        Ok(())
    }

    #[test]
    fn a_settings_write_keeps_what_other_runs_changed() {
        let (dir, ctx) = Ctx::for_test("kept");
        // This run read its config; another adds a profile meanwhile.
        add(&ctx, "home");
        ctx.update_settings(set_org).unwrap();
        let now = ctx.config().unwrap();
        assert!(now.profiles.contains(&name("home")));
        assert_eq!(
            now.settings(&name("work")).unwrap().organization.as_deref(),
            Some(ORG)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A rename meanwhile: what the run writes is the profile's, under its
    /// name now.
    #[test]
    fn a_profile_renamed_meanwhile_is_followed() {
        let (dir, ctx) = Ctx::for_test("renamed");
        let vault = Vault::new(MemoryKeys::new(), dir.join("vault"));
        let store = Store::with_vault(vault);
        crate::config::update(&ctx.store_cfg, |cfg| {
            cfg.profiles.rename(&name("work"), &name("brand2"))?;
            // Another account under the earlier name.
            cfg.profiles.add(name("work"));
            Ok(())
        })
        .unwrap();
        let key = Secret::new("synthetic-key-0001");
        assert_eq!(ctx.store_key(&store, &key).unwrap(), name("brand2"));
        ctx.update_settings(set_org).unwrap();

        let cfg = ctx.config().unwrap();
        let of = |n: &str| cfg.profiles.stored(&name(n)).unwrap();
        assert!(store
            .has_key(&store::entry(&of("brand2")).unwrap())
            .unwrap());
        assert!(!store.has_key(&store::entry(&of("work")).unwrap()).unwrap());
        let org = |n: &str| cfg.settings(&name(n)).unwrap().organization;
        assert_eq!(org("brand2").as_deref(), Some(ORG));
        assert_eq!(org("work"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The profile removed meanwhile, or its name given to another account,
    /// is not the one this run worked with: no setting and no key is written.
    #[test]
    fn a_profile_replaced_meanwhile_is_refused() {
        type Change = fn(&mut Config) -> Result<(), CliError>;
        let replacements: [Change; 3] = [
            |_| Ok(()),
            |cfg| {
                cfg.profiles.add(name("work"));
                Ok(())
            },
            |cfg| {
                cfg.profiles
                    .adopt_legacy(name("work"), store::LEGACY_KEY)
                    .map(|_| ())
            },
        ];
        for (i, replace) in replacements.into_iter().enumerate() {
            let (dir, ctx) = Ctx::for_test(&format!("replaced-{i}"));
            let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
            crate::config::update(&ctx.store_cfg, |cfg| {
                cfg.profiles.remove(&name("work"));
                replace(cfg)
            })
            .unwrap();
            let refused = ctx.update_settings(set_org).unwrap_err();
            assert_eq!(refused.exit_code(), 2);
            let key = Secret::new("synthetic-key-0001");
            assert_eq!(ctx.store_key(&store, &key).unwrap_err().exit_code(), 2);
            assert_eq!(store.vault().list().unwrap().names.len(), 0);
            let cfg = ctx.config().unwrap();
            if cfg.profiles.contains(&name("work")) {
                assert!(cfg.settings(&name("work")).unwrap().organization.is_none());
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A removal holds the lock while a login is about to store its key: the
    /// key is stored only after the wait, so not at all.
    #[test]
    fn a_key_waits_for_the_lock_and_finds_the_profile_gone() {
        let (dir, ctx) = Ctx::for_test("store-key-contended");
        let store = Store::with_vault(Vault::new(MemoryKeys::new(), dir.join("vault")));
        let entry = ctx.key_entry().unwrap();
        let key = Secret::new("synthetic-key-0001");
        std::thread::scope(|scope| {
            let stored = store
                .lock()
                .hold(|| {
                    let stored = scope.spawn(|| ctx.store_key(&store, &key));
                    // Long enough for a write that takes no lock to land.
                    for _ in 0..50 {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        assert!(!store.has_key(&entry)?, "stored without the lock");
                    }
                    crate::config::update(&ctx.store_cfg, |cfg| {
                        cfg.profiles.remove(&name("work"));
                        Ok(())
                    })?;
                    Ok(stored)
                })
                .unwrap();
            assert_eq!(stored.join().unwrap().unwrap_err().exit_code(), 2);
        });
        assert!(store.vault().list().unwrap().names.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_line_flattens_and_cuts() {
        assert_eq!(one_line("a\nb\tc", 10), "a b c");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
    }
}
