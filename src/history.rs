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
        History {
            path: dir_of(config).join(file),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file's name, as [`Ownerless`] lists it.
    pub fn file(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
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
        self.write(&all)
    }

    /// Take over the records of `other`, which keeps them, of the channels
    /// `wanted` takes: each upload once, the confirmed record of two, oldest
    /// first. Returns how many records are new here or were confirmed by it,
    /// and how many it left; running it again changes nothing.
    pub fn take_over(
        &self,
        other: &History,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<(usize, usize), CliError> {
        let mut all = self.records()?;
        let (mut taken, mut left) = (0, 0);
        for theirs in other.records()? {
            if !wanted(&theirs.channel_id) {
                left += 1;
                continue;
            }
            match all.iter_mut().find(|r| r.asset_id == theirs.asset_id) {
                Some(ours) if ours.post_id.is_none() && theirs.post_id.is_some() => *ours = theirs,
                Some(_) => continue,
                None => all.push(theirs),
            }
            taken += 1;
        }
        if taken > 0 {
            // RFC 3339 in UTC, so the text's order is the time's.
            all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            self.write(&all)?;
        }
        Ok((taken, left))
    }

    fn write(&self, records: &[Record]) -> Result<(), CliError> {
        let text = serde_json::to_string_pretty(records)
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
        self.write(&kept)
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

/// The histories no profile has, and what could not be looked at.
#[derive(Default)]
pub struct Ownerless {
    /// [`EARLIER_FILE`] while no profile has adopted it, and those kept under
    /// a storage name no profile has: of a config that was lost or made anew.
    pub histories: Vec<History>,
    /// Why the look was not complete, one line each. A profile whose storage
    /// name does not read may be the one a history here belongs to.
    pub problems: Vec<String>,
}

impl Ownerless {
    /// The history named `name`: its file, or the storage name it is kept
    /// under.
    pub fn named(&self, name: &str) -> Option<&History> {
        self.histories.iter().find(|h| {
            let file = h.file();
            file == name || storage_of(&file).is_some_and(|s| s.as_str() == name)
        })
    }

    /// The newest record of this file's contents on a channel `wanted` takes,
    /// and the history it is in. These histories can be another account's, so
    /// the caller says which channels count. One that does not read is added
    /// to the problems, once, and the others are still looked at.
    pub fn find(
        &mut self,
        sha256: &str,
        wanted: impl Fn(&str) -> bool,
    ) -> Option<(String, Record)> {
        let mut newest: Option<(String, Record)> = None;
        for h in &self.histories {
            let records = match h.records() {
                Ok(records) => records,
                Err(e) => {
                    let problem = e.message().to_string();
                    if !self.problems.contains(&problem) {
                        self.problems.push(problem);
                    }
                    continue;
                }
            };
            for r in records.into_iter().rev() {
                let newer = (newest.as_ref()).is_none_or(|(_, n)| n.created_at < r.created_at);
                if r.sha256 == sha256 && newer && wanted(&r.channel_id) {
                    newest = Some((h.file(), r));
                }
            }
        }
        newest
    }
}

/// The histories beside `config` that none of `profiles` has. It never
/// fails: what it cannot read is in [`Ownerless::problems`], and the rest is
/// still there.
pub fn ownerless(config: &Path, profiles: &Profiles) -> Ownerless {
    let mut found = Ownerless::default();
    let mut used = Vec::new();
    for name in profiles.names() {
        match profiles.stored(name) {
            Ok(p) => used.push(file_name(&p)),
            Err(e) => found.problems.push(e.message().to_string()),
        }
    }
    match names_beside(config) {
        Ok(files) => {
            found.histories = files
                .iter()
                .filter(|f| *f == EARLIER_FILE || storage_of(f).is_some())
                .filter(|f| !used.contains(f))
                .map(|f| History::beside(config, f))
                .collect()
        }
        Err(e) => found.problems.push(e.message().to_string()),
    }
    found
}

/// The directory `config` is in; `.` for a bare file name, whose parent is
/// the empty path.
pub fn dir_of(config: &Path) -> &Path {
    match config.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// The names of the files beside `config`, sorted; none without its
/// directory.
pub fn names_beside(config: &Path) -> Result<Vec<String>, CliError> {
    let dir = dir_of(config);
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
    fn a_bare_config_name_is_in_the_current_directory() {
        for (config, dir) in [
            ("config.json", "."),
            ("./config.json", "."),
            ("sub/config.json", "sub"),
            ("/etc/config.json", "/etc"),
        ] {
            assert_eq!(dir_of(Path::new(config)), Path::new(dir), "{config}");
        }
        // Listed, where the empty path would read as no directory at all:
        // the tests run in the crate's own.
        let names = names_beside(Path::new("config.json")).unwrap();
        assert!(names.iter().any(|n| n == "Cargo.toml"), "{names:?}");
    }

    /// A directory of the test's own, gone after it.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> TestDir {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!("bfr-histories-{}-{n}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn record(asset: &str, post: Option<&str>, at: &str) -> Record {
        Record {
            video: "aurora.mp4".into(),
            sha256: "00ff".into(),
            channel_id: "c1".into(),
            asset_id: asset.into(),
            post_id: post.map(str::to_string),
            created_at: at.into(),
        }
    }

    #[test]
    fn a_history_is_taken_over_once_and_in_order() {
        let dir = TestDir::new();
        let config = dir.0.join("config.json");
        let (old, new) = (
            History::beside(&config, "history-old.json"),
            History::beside(&config, "history-new.json"),
        );
        old.put(&record("a1", Some("p1"), "2026-12-01T00:00:00Z"))
            .unwrap();
        old.put(&record("a2", Some("p2"), "2026-12-02T00:00:00Z"))
            .unwrap();
        // Posted since the config was lost; `a2` here is not confirmed yet.
        new.put(&record("a3", Some("p3"), "2026-12-03T00:00:00Z"))
            .unwrap();
        new.put(&record("a2", None, "2026-12-02T00:00:00Z"))
            .unwrap();
        // Nothing of a channel that is not asked for.
        assert_eq!(new.take_over(&old, |_| false).unwrap(), (0, 2));
        assert_eq!(new.take_over(&old, |_| true).unwrap(), (2, 0));
        let posts = |h: &History| -> Vec<Option<String>> {
            h.records()
                .unwrap()
                .into_iter()
                .map(|r| r.post_id)
                .collect()
        };
        let want = ["p1", "p2", "p3"].map(|p| Some(p.to_string()));
        assert_eq!(posts(&new), want);
        assert_eq!(new.take_over(&old, |_| true).unwrap(), (0, 0));
        assert_eq!(posts(&new), want);
        assert_eq!(posts(&old).len(), 2);
    }

    /// One damaged profile, or history, does not hide the others'.
    #[test]
    fn what_does_not_read_is_named_and_the_rest_is_looked_at() {
        let dir = TestDir::new();
        let config = dir.0.join("config.json");
        let profiles: Profiles = serde_json::from_value(serde_json::json!({
            "home": {},
            "bad": {"storage_name": "Not A Name"},
        }))
        .unwrap();
        let at = "2026-12-01T00:00:00Z";
        for file in ["history-old.json", "history-home.json", EARLIER_FILE] {
            let h = History::beside(&config, file);
            h.put(&record(file, Some(file), at)).unwrap();
        }
        std::fs::write(dir.0.join("history-broken.json"), "{nope").unwrap();
        let mut found = ownerless(&config, &profiles);
        let files: Vec<String> = found.histories.iter().map(History::file).collect();
        assert_eq!(
            files,
            ["history-broken.json", "history-old.json", "history.json"]
        );
        assert!(found.named("old").is_some() && found.named("history.json").is_some());
        assert!(found.named("home").is_none());
        assert_eq!(found.problems.len(), 1, "{:?}", found.problems);
        let (file, _) = found.find("00ff", |c| c == "c1").unwrap();
        assert_eq!(file, "history-old.json");
        assert_eq!(found.problems.len(), 2, "{:?}", found.problems);
        assert!(found.find("00ff", |c| c == "c2").is_none());
        assert_eq!(found.problems.len(), 2, "each said once");
    }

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
