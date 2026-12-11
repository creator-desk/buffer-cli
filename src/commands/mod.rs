//! Command implementations. [`run`] builds a [`Ctx`] and dispatches.

pub mod account;
pub mod api;
pub mod auth;
pub mod channels;
pub mod config;
pub mod media;
pub mod posts;
pub mod setup;

use std::path::PathBuf;

use clap::CommandFactory;
use pk_cli_config::ConfigStore;
use pk_cli_core::{CliError, CommonArgs, Reason};
use pk_cli_http::BlockingTransport;
use pk_cli_secrets::Secret;
use pk_cli_selfupdate::Updater;
use serde_json::Value;

use crate::cli::{Cli, Command};
use crate::client::{self, Client};
use crate::config::Config;
use crate::store::{self, Source, Store};
use crate::{buffer, upload, BIN, REPO};

/// Points the API and the upload service at another root, for the tests and
/// the smoke run. Honored only with `BFR_KEYCHAIN_SERVICE` set, so it can
/// never send the owner's real key elsewhere.
pub const TEST_ROOT_ENV: &str = "BFR_TEST_ROOT";

pub fn run(cli: &Cli) -> Result<(), CliError> {
    let ctx = Ctx::new(cli.common.clone(), cli.config.clone(), cli.org.clone());
    match &cli.command {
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
    /// `--org` / `BFR_ORG`: the organization for this run.
    pub org: Option<String>,
}

impl Ctx {
    pub fn new(common: CommonArgs, config: Option<PathBuf>, org: Option<String>) -> Self {
        Ctx {
            common,
            store_cfg: ConfigStore::new(BIN).with_override(config),
            org,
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

    pub fn config(&self) -> Result<Config, CliError> {
        self.store_cfg.load()
    }

    pub fn save_config(&self, cfg: &Config) -> Result<(), CliError> {
        self.store_cfg.save(cfg)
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
    /// the config, checked before the key is read. `None` when neither.
    pub fn chosen_org(&self, cfg: &Config) -> Result<Option<String>, CliError> {
        match &self.org {
            Some(o) => crate::config::check_id(o, "--org").map(Some),
            None => Ok(cfg.organization.clone()),
        }
    }

    /// The organization a command acts in: [`Ctx::chosen_org`], else the
    /// key's one organization, read from Buffer and saved to the config so
    /// the next run does not ask again.
    pub fn organization<T: pk_cli_core::transport::Transport>(
        &self,
        client: &Client<'_, T>,
    ) -> Result<String, CliError> {
        let mut cfg = self.config()?;
        if let Some(o) = self.chosen_org(&cfg)? {
            return Ok(o);
        }
        let account = buffer::account(client)?;
        let orgs = buffer::organizations(&account);
        match orgs.as_slice() {
            [one] => {
                let id = one["id"].as_str().unwrap_or_default().to_string();
                cfg.organization = Some(id.clone());
                self.save_config(&cfg)?;
                Ok(id)
            }
            _ => Err(buffer::no_organization()),
        }
    }

    /// The key and where it came from: `BFR_API_KEY`, else the vault.
    /// Checks the vault holds one before reading its key, so a run with
    /// nothing stored raises no keychain dialog.
    pub fn key(&self) -> Result<(Secret, Source), CliError> {
        if let Some(t) = store::env_key() {
            return Ok((t, Source::Env));
        }
        let not_logged_in = || {
            CliError::Auth("no Buffer API key is stored".into())
                .because(Reason::NoCredential)
                .with_remedy(client::login_remedy())
        };
        let store = self.store()?;
        if !store.has_key()? {
            return Err(not_logged_in());
        }
        let key = store.key()?.ok_or_else(not_logged_in)?;
        Ok((key, Source::Vault))
    }

    pub fn transport(&self) -> Result<BlockingTransport, CliError> {
        BlockingTransport::new()
    }

    /// A client over `transport` with the key.
    pub fn client<'a>(
        &self,
        transport: &'a BlockingTransport,
    ) -> Result<Client<'a, BlockingTransport>, CliError> {
        let (key, _) = self.key()?;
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

    #[test]
    fn one_line_flattens_and_cuts() {
        assert_eq!(one_line("a\nb\tc", 10), "a b c");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
    }
}
