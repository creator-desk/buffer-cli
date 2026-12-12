//! What this machine has sent to Buffer: one record per `posts create`, per
//! profile, beside the config (owner-only): `history-<storage name>.json`, or
//! `history.json`, the file from before profiles, for the profile that
//! adopted the earlier sign-in. It keeps the same video
//! from going to the same channel twice by accident, and lets `posts get
//! --video` find a post by its file. A record is written with the asset id
//! before `createPost` is sent, so a post whose creation was never confirmed
//! can still be found by the asset it carries.

use std::io::Read;
use std::path::{Path, PathBuf};

use pk_cli_config::profile::{Profiles, StorageName, StoredProfile};
use pk_cli_core::private_file::{self, Replace};
use pk_cli_core::CliError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The file's name, without its folder.
    pub video: String,
    pub sha256: String,
    pub channel_id: String,
    pub asset_id: String,
    /// Unset until Buffer confirms the post.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_id: Option<String>,
    /// RFC 3339.
    pub created_at: String,
}

pub struct History {
    path: PathBuf,
}

impl History {
    /// The history beside `config` (`~/.config/bfr/config.json`) named
    /// `file` ([`file_name`]).
    pub fn beside(config: &Path, file: &str) -> History {
        let dir = config.parent().unwrap_or(Path::new("."));
        History {
            path: dir.join(file),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn records(&self) -> Result<Vec<Record>, CliError> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| {
                CliError::Other(format!(
                    "{} does not read as bfr's post history; move it aside to start a new one",
                    self.path.display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(CliError::Other(format!(
                "reading {}: {e}",
                self.path.display()
            ))),
        }
    }

    /// Add `record`, or replace the one with its asset id.
    pub fn put(&self, record: &Record) -> Result<(), CliError> {
        let mut all = self.records()?;
        match all.iter_mut().find(|r| r.asset_id == record.asset_id) {
            Some(r) => *r = record.clone(),
            None => all.push(record.clone()),
        }
        let text = serde_json::to_string_pretty(&all)
            .map_err(|e| CliError::Other(format!("serializing the post history: {e}")))?;
        let io =
            |e: std::io::Error| CliError::Other(format!("writing {}: {e}", self.path.display()));
        if let Some(dir) = self.path.parent() {
            private_file::create_dir_all(dir).map_err(io)?;
        }
        private_file::write(&self.path, text.as_bytes(), Replace::Always).map_err(io)
    }

    /// Remove the record of `asset_id`: its post was refused, so nothing was
    /// sent.
    pub fn remove(&self, asset_id: &str) -> Result<(), CliError> {
        let all = self.records()?;
        if !all.iter().any(|r| r.asset_id == asset_id) {
            return Ok(());
        }
        let kept: Vec<Record> = all.into_iter().filter(|r| r.asset_id != asset_id).collect();
        let text = serde_json::to_string_pretty(&kept)
            .map_err(|e| CliError::Other(format!("serializing the post history: {e}")))?;
        private_file::write(&self.path, text.as_bytes(), Replace::Always)
            .map_err(|e| CliError::Other(format!("writing {}: {e}", self.path.display())))
    }

    /// The newest record of this file's contents, on `channel` when given.
    pub fn find(&self, sha256: &str, channel: Option<&str>) -> Result<Option<Record>, CliError> {
        Ok(self
            .records()?
            .into_iter()
            .rev()
            .find(|r| r.sha256 == sha256 && channel.is_none_or(|c| r.channel_id == c)))
    }
}

/// The post history from before profiles.
pub const EARLIER_FILE: &str = "history.json";

/// The file name of `profile`'s history: the one from before profiles for
/// the profile that adopted the earlier sign-in, else its own, under its
/// storage name.
pub fn file_name(profile: &StoredProfile) -> String {
    match profile.legacy_credential() {
        Some(_) => EARLIER_FILE.into(),
        None => kept_under(profile.storage()),
    }
}

/// The history kept under `storage`.
pub fn kept_under(storage: &StorageName) -> String {
    format!("history-{storage}.json")
}

/// The storage name in a file name [`kept_under`] gave; `None` for any other
/// file.
pub fn storage_of(file: &str) -> Option<StorageName> {
    let storage = file.strip_prefix("history-")?.strip_suffix(".json")?;
    StorageName::parse(storage).ok()
}

/// The histories beside `config` kept under a storage name none of
/// `profiles` has: those of a config that was lost or made anew.
pub fn ownerless(
    config: &Path,
    profiles: &Profiles,
) -> Result<Vec<(StorageName, History)>, CliError> {
    let used: Result<Vec<_>, _> = profiles.names().map(|n| profiles.stored(n)).collect();
    let used = used?;
    Ok(names_beside(config)?
        .iter()
        .filter_map(|file| Some((storage_of(file)?, History::beside(config, file))))
        .filter(|(storage, _)| {
            !used
                .iter()
                .any(|p| p.storage().as_str() == storage.as_str())
        })
        .collect())
}

/// The names of the files beside `config`, sorted; none without its
/// directory.
pub fn names_beside(config: &Path) -> Result<Vec<String>, CliError> {
    let dir = config.parent().unwrap_or(Path::new("."));
    let failed = |e| CliError::Other(format!("reading {}: {e}", dir.display()));
    let files = match std::fs::read_dir(dir) {
        Ok(files) => files,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
    };
    let mut names = Vec::new();
    for file in files {
        if let Ok(name) = file.map_err(failed)?.file_name().into_string() {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// The SHA-256 of a file, in lowercase hex, read in 1 MiB pieces.
pub fn file_sha256(path: &Path) -> Result<String, CliError> {
    let io = |e: std::io::Error| CliError::Usage(format!("reading {}: {e}", path.display()));
    let mut f = std::fs::File::open(path).map_err(io)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pk_cli_config::profile::ProfileName;

    #[test]
    fn records_are_added_replaced_and_found() {
        let dir = std::env::temp_dir().join(format!("bfr-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let name = |s: &str| ProfileName::parse(s).unwrap();
        let mut p = Profiles::new();
        p.add_keyed_by_name(name("work"));
        p.add(name("home"));
        p.adopt_legacy(name("first"), "api-key").unwrap();
        let file = |n: &str| file_name(&p.stored(&name(n)).unwrap());
        let h = History::beside(&dir.join("config.json"), &file("work"));
        assert!(h.path().ends_with("history-work.json"));
        assert_eq!(file("first"), "history.json");
        let home = p.stored(&name("home")).unwrap();
        assert_eq!(storage_of(&file("home")).as_ref(), Some(home.storage()));
        for other in ["history.json", "history-.json", "config.json"] {
            assert!(storage_of(other).is_none(), "{other}");
        }
        assert!(h.records().unwrap().is_empty());
        let mut r = Record {
            video: "aurora.mp4".into(),
            sha256: "00ff".into(),
            channel_id: "c1".into(),
            asset_id: "a1".into(),
            post_id: None,
            created_at: "2026-12-10T15:00:00Z".into(),
        };
        h.put(&r).unwrap();
        r.post_id = Some("p1".into());
        h.put(&r).unwrap();
        assert_eq!(h.records().unwrap().len(), 1);
        assert_eq!(
            h.find("00ff", Some("c1"))
                .unwrap()
                .unwrap()
                .post_id
                .as_deref(),
            Some("p1")
        );
        assert!(h.find("00ff", Some("c2")).unwrap().is_none());
        assert!(h.find("00ff", None).unwrap().is_some());
        assert!(h.find("abcd", None).unwrap().is_none());
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"abc").unwrap();
        assert_eq!(
            file_sha256(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
