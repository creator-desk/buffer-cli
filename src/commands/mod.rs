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
use pk_cli_config::profile::ProfileName;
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
/// the smoke run. Honored only with `BFR_KEYCHAIN_SERVICE` set, so it can
/// never send the owner's real key elsewhere.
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
        let name = cli.profile.require(&ctx.config()?.profiles, BIN)?;
        crate::set_profile(name.as_str());
        ctx.profile = Some(name);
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
    /// The profile `--profile` named, checked; set for every command that
    /// touches an account.
    pub profile: Option<ProfileName>,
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
    pub fn profile(&self) -> Result<&ProfileName, CliError> {
        self.profile
            .as_ref()
            .ok_or_else(|| CliError::Other("this command ran without its profile".into()))
    }

    /// The profile's settings.
    pub fn settings(&self, cfg: &Config) -> Result<Settings, CliError> {
        cfg.settings(self.profile()?)
    }

    /// The vault entry holding the profile's key.
    pub fn key_entry(&self, cfg: &Config) -> Result<String, CliError> {
        Ok(store::entry(&cfg.profiles, self.profile()?))
    }

    pub fn config(&self) -> Result<Config, CliError> {
        self.store_cfg.load()
    }

    pub fn save_config(&self, cfg: &Config) -> Result<(), CliError> {
        crate::config::save(&self.store_cfg, cfg)
    }

    /// Change this profile's settings on the config as it is now: loaded
    /// again at the moment of writing, so a profile added, renamed or
    /// adopted by another run meanwhile (say, while this one waited on
    /// Buffer) is kept, and only this profile's settings change. Returns
    /// the settings written.
    pub fn update_settings(
        &self,
        change: impl FnOnce(&mut Settings) -> Result<(), CliError>,
    ) -> Result<Settings, CliError> {
        let name = self.profile()?;
        let mut cfg = self.config()?;
        if !cfg.profiles.contains(name) {
            return Err(CliError::Usage(format!(
                "profile `{name}` was removed or renamed while this command ran"
            )));
        }
        let mut settings = cfg.settings(name)?;
        change(&mut settings)?;
        cfg.set_settings(name, &settings)?;
        self.save_config(&cfg)?;
        Ok(settings)
    }

    /// The vault. Opening it reads no keychain item.
    pub fn store(&self) -> Result<Store, CliError> {
        Store::open()
    }

    fn test_root(&self) -> Option<String> {
        std::env::var(TEST_ROOT_ENV)
            .ok()
            .filter(|r| !r.trim().is_empty() && store::hermetic())
            .map(|r| r.trim_end_matches('/').to_string())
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
        if let Some(o) = self.chosen_org(&self.config()?)? {
            return Ok(o);
        }
        let account = buffer::account(client)?;
        let orgs = buffer::organizations(&account);
        match orgs.as_slice() {
            [one] => {
                let id = one["id"].as_str().unwrap_or_default().to_string();
                self.update_settings(|s| {
                    s.organization = Some(id.clone());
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
        let entry = self.key_entry(&self.config()?)?;
        let not_logged_in = || {
            CliError::Auth(format!(
                "no Buffer API key is stored for profile `{}`",
                self.profile.as_ref().map_or("", |p| p.as_str())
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
mod tests {
    use super::*;

    /// A settings write applies to the config as it is at that moment: a
    /// profile another run added or adopted since this run read the config
    /// survives it, and a profile removed meanwhile is not written back.
    #[test]
    fn a_settings_write_keeps_profile_changes_made_meanwhile() {
        let dir = std::env::temp_dir().join(format!("bfr-ctx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let mut ctx = Ctx::new(CommonArgs::default(), Some(path.clone()), None);
        let work = ProfileName::parse("work").unwrap();
        let mut cfg = Config::default();
        cfg.profiles.add(work.clone());
        ctx.save_config(&cfg).unwrap();
        ctx.profile = Some(work.clone());
        let stale = ctx.config().unwrap();

        // Another run adds a profile while this one waits on Buffer.
        let mut other = ctx.config().unwrap();
        other.profiles.add(ProfileName::parse("home").unwrap());
        ctx.save_config(&other).unwrap();

        ctx.update_settings(|s| {
            s.organization = Some("000000000000000000000b01".into());
            Ok(())
        })
        .unwrap();
        let now = ctx.config().unwrap();
        assert!(now.profiles.contains(&ProfileName::parse("home").unwrap()));
        assert_eq!(
            now.settings(&work).unwrap().organization.as_deref(),
            Some("000000000000000000000b01")
        );
        assert!(!stale
            .profiles
            .contains(&ProfileName::parse("home").unwrap()));

        // A profile removed meanwhile is refused, not written back.
        ctx.save_config(&Config::default()).unwrap();
        assert!(ctx.update_settings(|_| Ok(())).is_err());
        assert!(ctx.config().unwrap().profiles.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_line_flattens_and_cuts() {
        assert_eq!(one_line("a\nb\tc", 10), "a b c");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
    }
}
