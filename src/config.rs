//! Non-secret settings (`~/.config/bfr/config.json`). The API key is never
//! here: it is in the vault (`store`).

use pk_cli_core::CliError;
use serde::{Deserialize, Serialize};

pub const KEYS: &str = "organization";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// The Buffer organization commands act in unless `--org` says
    /// otherwise. Set by `auth login` when the key reaches one organization,
    /// or with `config set organization <ID>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
}

impl Config {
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
    fn set_checks_the_organization() {
        let mut c = Config::default();
        c.set("organization", "000000000000000000000b01").unwrap();
        assert_eq!(c.organization.as_deref(), Some("000000000000000000000b01"));
        assert!(c.set("organization", "not an id").is_err());
        assert!(c.set("organization", "").is_err());
        assert!(c.set("colour", "x").is_err());
        c.unset("org").unwrap();
        assert!(c.organization.is_none());
    }
}
