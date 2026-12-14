//! Black-box tests of the binary's surface. None reaches Buffer: each
//! renders help or info, or is refused by argument checks that run before
//! the vault or the network is read, or reads an empty test vault. The
//! config directory is a temp dir, never the developer's.
//! `BFR_KEYCHAIN_SERVICE` is set, so the vault's key is a test file, never a
//! keychain item, and `BFR_TEST_ROOT` points the API at a closed port.

mod support_bin;

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::Value;

fn tmp() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "bfr-surface-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The test's config: profile `work`, with nothing stored.
const PROFILE: &str = "work";

/// `bfr` with nothing set up and no `--profile`.
fn bare_in(dir: &std::path::Path) -> Command {
    let mut cmd = support_bin::command();
    cmd.env("BFR_KEYCHAIN_SERVICE", "piekstra.bfr.hermetic-tests")
        .env("XDG_CONFIG_HOME", dir)
        .env("HOME", dir)
        .env("BFR_TEST_ROOT", "http://127.0.0.1:9")
        .env_remove("BFR_API_KEY")
        .env_remove("BFR_ORG")
        .env_remove("BFR_CONFIG")
        .env_remove("NO_COLOR");
    cmd
}

/// `bfr --profile work` in `dir`, adding the profile when the config has
/// none.
fn bfr_in(dir: &std::path::Path) -> Command {
    let config = dir.join("bfr").join("config.json");
    if !config.exists() {
        bare_in(dir)
            .args(["profiles", "add", PROFILE])
            .assert()
            .success();
    }
    let mut cmd = bare_in(dir);
    cmd.args(["--profile", PROFILE]);
    cmd
}

fn bfr() -> Command {
    bfr_in(&tmp())
}

/// Store a key for the test's profile without checking it.
fn stored_key(dir: &std::path::Path) {
    bfr_in(dir)
        .args(["auth", "set-credential", "--stdin"])
        .write_stdin("synthetic-key\n")
        .assert()
        .success();
}

fn error_of(out: &assert_cmd::assert::Assert) -> Value {
    serde_json::from_slice(&out.get_output().stdout).expect("one JSON error document on stdout")
}

/// A video and a caption file in a temp dir.
fn media() -> (String, String) {
    let dir = tmp();
    let video = dir.join("clip.mp4");
    std::fs::write(&video, b"not really a video").unwrap();
    let caption = dir.join("caption.txt");
    std::fs::write(&caption, "A caption\n").unwrap();
    (video.display().to_string(), caption.display().to_string())
}

const COMMANDS: &[&str] = &[
    "profiles list",
    "profiles add",
    "profiles rename",
    "profiles remove",
    "profiles adopt",
    "profiles leftovers",
    "auth login",
    "auth status",
    "auth logout",
    "auth set-credential",
    "auth key",
    "account",
    "channels list",
    "channels get",
    "media upload",
    "media get",
    "posts create",
    "posts get",
    "posts list",
    "posts recover",
    "posts delete",
    "limits",
    "api",
    "config path",
    "config show",
    "config set",
    "config unset",
    "self-update",
    "completions",
    "info",
];

#[test]
fn every_command_renders_help() {
    for c in COMMANDS {
        let args: Vec<&str> = c.split(' ').chain(["--help"]).collect();
        bfr().args(&args).assert().success();
    }
}

#[test]
fn help_says_unofficial() {
    let out = bfr().arg("--help").assert().success();
    let text = String::from_utf8_lossy(&out.get_output().stdout).to_string();
    assert!(
        text.contains("Unofficial; not affiliated with or endorsed by Buffer"),
        "{text}"
    );
}

#[test]
fn version_names_the_build() {
    bfr()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("bfr "));
    bfr()
        .arg("-V")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("bfr 0."));
}

#[test]
fn info_is_cli_info_v1() {
    let out = bfr().arg("info").assert().success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "cli-info/v1");
    assert_eq!(v["name"], "bfr");
    assert_eq!(v["spec"], "piekstra-cli/1");
    assert_eq!(v["repo"], "https://github.com/creator-desk/buffer-cli");
    assert_eq!(v["auth"]["required"], true);
    let caps: Vec<&str> = v["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for c in ["channels", "media", "posts", "limits"] {
        assert!(caps.contains(&c), "{c} missing from {caps:?}");
    }
    assert!(v["build"].is_object(), "info carries the build: {v}");
}

#[test]
fn completions_render() {
    for shell in ["bash", "zsh", "fish"] {
        bfr()
            .args(["completions", shell])
            .assert()
            .success()
            .stdout(predicate::str::contains("bfr"));
    }
}

#[test]
fn no_color_is_accepted() {
    bfr().env("NO_COLOR", "1").arg("info").assert().success();
}

#[test]
fn logged_out_status_reads_nothing_and_says_so() {
    let out = bfr().args(["auth", "status", "--json"]).assert().success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "auth-status/v1");
    assert_eq!(v["required"], true);
    assert_eq!(v["authenticated"], false);
    assert_eq!(v["credential_in_keychain"], false);
    assert!(v.get("key_source").is_none(), "{v}");
    bfr()
        .args(["auth", "status"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "bfr --profile work auth login --stdin",
        ));
}

#[test]
fn a_read_without_a_key_is_exit_3_naming_login() {
    let (video, _) = media();
    for args in [
        &["account", "--json"][..],
        &["channels", "list", "--json"],
        &["limits", "--json"],
        &["posts", "get", "000000000000000000000d01", "--json"],
        &["posts", "list", "--channel", "tiktok", "--json"],
        &["media", "upload", &video, "--json"],
    ] {
        let out = bfr().args(args).assert().code(3);
        let e = error_of(&out);
        assert_eq!(e["error"]["code"], "auth", "{args:?}: {e}");
        assert_eq!(e["error"]["reason"], "no_credential", "{args:?}: {e}");
        assert!(
            e["error"]["remedy"]
                .as_str()
                .unwrap()
                .contains("bfr --profile work auth login --stdin"),
            "{e}"
        );
    }
}

#[test]
fn bad_arguments_are_exit_2_before_any_read() {
    let (video, caption) = media();
    let dir = tmp();
    let gif = dir.join("clip.gif");
    std::fs::write(&gif, b"x").unwrap();
    let gif = gif.display().to_string();
    let empty = dir.join("empty.mp4");
    std::fs::write(&empty, b"").unwrap();
    let empty = empty.display().to_string();
    let create = |extra: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = ["posts", "create", "--channel", "tiktok", "--force"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        v.extend(extra.iter().map(|s| s.to_string()));
        v
    };
    let cases: Vec<Vec<String>> = vec![
        create(&[
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--at",
            "tomorrow",
        ]),
        create(&[
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--at",
            "2026-12-24T18:00:00",
        ]),
        create(&[
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--at",
            "2001-01-01T00:00:00Z",
        ]),
        create(&["--video", &gif, "--caption-file", &caption]),
        create(&["--video", &empty, "--caption-file", &caption]),
        create(&[
            "--video",
            "/nonexistent/clip.mp4",
            "--caption-file",
            &caption,
        ]),
        create(&[
            "--video",
            &video,
            "--caption-file",
            "/nonexistent/caption.txt",
        ]),
        create(&["--video", &video]),
        vec!["posts".into(), "get".into(), "not an id".into()],
        vec!["posts".into(), "get".into()],
        vec![
            "posts".into(),
            "delete".into(),
            "not/an/id".into(),
            "--force".into(),
        ],
        vec![
            "--org".into(),
            "not an id".into(),
            "channels".into(),
            "list".into(),
        ],
        vec!["media".into(), "upload".into(), gif.clone()],
        vec!["media".into(), "get".into(), "bad id".into()],
        vec!["config".into(), "set".into(), "colour".into(), "red".into()],
        vec![
            "api".into(),
            "--query".into(),
            "{ x }".into(),
            "--variables".into(),
            "nope".into(),
        ],
        vec!["api".into()],
    ];
    let keyed = tmp();
    stored_key(&keyed);
    for args in cases {
        let out = bfr_in(&keyed).args(&args).arg("--json").assert().code(2);
        let e = error_of(&out);
        assert_eq!(e["error"]["code"], "usage", "{args:?}: {e}");
    }
}

#[test]
fn writes_without_force_are_exit_6_before_the_key() {
    let (video, caption) = media();
    for args in [
        &[
            "posts",
            "create",
            "--channel",
            "tiktok",
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--json",
        ][..],
        &["posts", "delete", "000000000000000000000d01", "--json"],
        &[
            "api",
            "--query",
            "mutation { deletePost(input: {id: \"x\"}) { __typename } }",
            "--json",
        ],
    ] {
        let out = bfr().args(args).assert().code(6);
        assert_eq!(
            error_of(&out)["error"]["code"],
            "confirmation_required",
            "{args:?}"
        );
    }
}

#[test]
fn login_takes_no_key_on_argv_and_refuses_an_empty_one() {
    bfr()
        .args(["auth", "login", "synthetic-key"])
        .assert()
        .code(2);
    let out = bfr()
        .args(["auth", "login", "--stdin", "--no-verify", "--json"])
        .write_stdin("   \n")
        .assert()
        .code(2);
    assert!(error_of(&out)["error"]["message"]
        .as_str()
        .unwrap()
        .contains("empty"));
    bfr().args(["auth", "login", "--json"]).assert().code(2);
}

#[test]
fn a_key_stored_without_verify_is_reported_and_removed() {
    let dir = tmp();
    let out = bfr_in(&dir)
        .args(["auth", "login", "--stdin", "--no-verify", "--json"])
        .write_stdin("synthetic-key-0001\n")
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "auth-login/v1");
    assert_eq!(v["stored"], true);
    assert_eq!(v["verified"], false);
    assert_eq!(v["profile"], "work");

    let out = bfr_in(&dir)
        .args(["auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], true);
    assert_eq!(v["credential_in_keychain"], true);
    assert_eq!(v["key_source"], "keychain");

    let out = bfr_in(&dir)
        .args(["auth", "login", "--stdin", "--no-verify", "--json"])
        .write_stdin("synthetic-key-0002\n")
        .assert()
        .code(2);
    assert!(error_of(&out)["error"]["message"]
        .as_str()
        .unwrap()
        .contains("profile `work`"));
    let out = bfr_in(&dir)
        .args(["auth", "set-credential", "--stdin", "--overwrite", "--json"])
        .write_stdin("synthetic-key-0002\n")
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "auth-login/v1");
    assert_eq!(v["profile"], "work");

    let out = bfr_in(&dir)
        .args(["auth", "logout", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["removed"], true);
    let out = bfr_in(&dir)
        .args(["auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], false);
}

#[test]
fn config_round_trips() {
    let dir = tmp();
    bfr_in(&dir)
        .args(["config", "set", "organization", "000000000000000000000b01"])
        .assert()
        .success();
    let out = bfr_in(&dir)
        .args(["config", "show", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "profile-settings/v1");
    assert_eq!(v["profile"], "work");
    assert_eq!(v["settings"]["organization"], "000000000000000000000b01");
    // Without --profile, the whole file: the setting is the profile's.
    let out = bare_in(&dir)
        .args(["config", "show", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "config-file/v1");
    assert!(v.get("organization").is_none(), "{v}");
    assert_eq!(
        v["profiles"]["work"]["organization"],
        "000000000000000000000b01"
    );
    let out = bfr_in(&dir)
        .args(["config", "unset", "organization", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "profile-settings/v1");
    assert!(v["settings"].get("organization").is_none(), "{v}");
    let out = bare_in(&dir)
        .args(["config", "path", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert!(v["path"].as_str().unwrap().ends_with("bfr/config.json"));
}

#[test]
fn the_unreachable_api_is_exit_5() {
    let dir = tmp();
    stored_key(&dir);
    let out = bfr_in(&dir).args(["account", "--json"]).assert().code(5);
    assert_eq!(error_of(&out)["error"]["code"], "upstream");
}

/// Every command that touches the account, without `--profile`.
const ACCOUNT_COMMANDS: &[&[&str]] = &[
    &["auth", "login", "--stdin"],
    &["auth", "status"],
    &["auth", "logout"],
    &["auth", "set-credential", "--stdin"],
    &["auth", "key"],
    &["account"],
    &["channels", "list"],
    &["channels", "get", "tiktok"],
    &["media", "upload", "clip.mp4"],
    &["media", "get", "000000000000000000000e01"],
    &[
        "posts",
        "create",
        "--channel",
        "tiktok",
        "--video",
        "clip.mp4",
        "--caption",
        "hi",
        "--force",
    ],
    &["posts", "get", "000000000000000000000d01"],
    &["posts", "list", "--channel", "tiktok"],
    &["posts", "recover", "history.json"],
    &["posts", "delete", "000000000000000000000d01", "--force"],
    &["limits"],
    &["api", "--query", "{ account { id } }"],
    &["config", "set", "organization", "000000000000000000000b01"],
    &["config", "unset", "organization"],
];

#[test]
fn an_account_command_without_profile_is_exit_2_listing_the_profiles() {
    let dir = tmp();
    for name in ["work", "home"] {
        bare_in(&dir)
            .args(["profiles", "add", name])
            .assert()
            .success();
    }
    stored_key(&dir);
    for args in ACCOUNT_COMMANDS {
        let out = bare_in(&dir)
            .args(*args)
            .arg("--json")
            .write_stdin("synthetic-key\n")
            .assert()
            .code(2);
        let e = error_of(&out);
        assert_eq!(e["error"]["code"], "usage", "{args:?}: {e}");
        let text = e.to_string();
        assert!(text.contains("--profile"), "{args:?}: {e}");
        assert!(
            text.contains("home") && text.contains("work"),
            "{args:?}: {e}"
        );
        // And in text, on stderr.
        bare_in(&dir)
            .args(*args)
            .write_stdin("synthetic-key\n")
            .assert()
            .code(2)
            .stderr(predicate::str::contains("--profile"))
            .stderr(predicate::str::contains("home"));
    }
    // A lone profile is never picked either.
    let lone = tmp();
    bare_in(&lone)
        .args(["profiles", "add", "work"])
        .assert()
        .success();
    stored_key(&lone);
    bare_in(&lone).args(["account", "--json"]).assert().code(2);
}

#[test]
fn with_no_profile_configured_the_remedy_is_profiles_add() {
    let out = bare_in(&tmp())
        .args(["channels", "list", "--json"])
        .assert()
        .code(2);
    let e = error_of(&out);
    assert!(
        e["error"]["remedy"]
            .as_str()
            .unwrap_or_default()
            .contains("bfr profiles add"),
        "{e}"
    );
    // After an upgrade the way in is `adopt`.
    assert!(e.to_string().contains("bfr profiles adopt"), "{e}");
}

#[test]
fn an_unknown_or_malformed_profile_is_exit_2() {
    let dir = tmp();
    bare_in(&dir)
        .args(["profiles", "add", "work"])
        .assert()
        .success();
    for name in ["home", "Work", "a b", ""] {
        bare_in(&dir)
            .args(["--profile", name, "auth", "status", "--json"])
            .assert()
            .code(2);
    }
}

#[test]
fn profile_free_commands_run_without_profile() {
    let dir = tmp();
    bare_in(&dir).arg("--help").assert().success();
    bare_in(&dir).arg("--version").assert().success();
    bare_in(&dir).arg("info").assert().success();
    bare_in(&dir)
        .args(["completions", "zsh"])
        .assert()
        .success();
    bare_in(&dir).args(["config", "path"]).assert().success();
    bare_in(&dir)
        .args(["config", "show", "--json"])
        .assert()
        .success();
    let out = bare_in(&dir)
        .args(["profiles", "list", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "profile-list/v1");
    assert_eq!(v["profiles"].as_array().unwrap().len(), 0);
}

#[test]
fn profiles_add_list_rename_remove() {
    let dir = tmp();
    let list = |dir: &std::path::Path| -> Vec<String> {
        let out = bare_in(dir)
            .args(["profiles", "list", "--json"])
            .assert()
            .success();
        let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    };
    for name in ["work", "home"] {
        bare_in(&dir)
            .args(["profiles", "add", name])
            .assert()
            .success();
    }
    bare_in(&dir)
        .args(["profiles", "add", "work"])
        .assert()
        .code(2);
    bare_in(&dir)
        .args(["profiles", "add", "Bad Name"])
        .assert()
        .code(2);
    assert_eq!(list(&dir), ["home", "work"]);

    // A key stored for `home` is still the profile's after a rename.
    bare_in(&dir)
        .args(["--profile", "home", "auth", "set-credential", "--stdin"])
        .write_stdin("synthetic-key-0002\n")
        .assert()
        .success();
    let out = bare_in(&dir)
        .args(["profiles", "rename", "home", "brand2", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["schema"], "profile-change/v1");
    assert_eq!(v["action"], "renamed");
    assert_eq!(list(&dir), ["brand2", "work"]);
    let status = |dir: &std::path::Path, name: &str| -> Value {
        let out = bare_in(dir)
            .args(["--profile", name, "auth", "status", "--json"])
            .assert()
            .success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    };
    assert_eq!(status(&dir, "brand2")["authenticated"], true);
    assert_eq!(status(&dir, "brand2")["profile"], "brand2");
    assert_eq!(status(&dir, "work")["authenticated"], false);

    // Remove asks; without a terminal and without --force it cannot.
    bare_in(&dir)
        .args(["profiles", "remove", "brand2", "--json"])
        .assert()
        .code(6);
    bare_in(&dir)
        .args(["profiles", "remove", "brand2", "--force", "--json"])
        .assert()
        .success();
    assert_eq!(list(&dir), ["work"]);
    // Its key went with it: a profile added again under the name has none.
    bare_in(&dir)
        .args(["profiles", "add", "brand2"])
        .assert()
        .success();
    assert_eq!(status(&dir, "brand2")["authenticated"], false);
}

#[test]
fn adopt_names_the_key_stored_before_profiles() {
    let dir = tmp();
    // Nothing from before profiles: nothing to adopt.
    bare_in(&dir)
        .args(["profiles", "adopt", "work"])
        .assert()
        .code(2);

    // What an earlier bfr left: the vault entry `api-key`, a top-level
    // organization and history.json.
    let bfr_dir = dir.join("bfr");
    bfr::store::Store::test_at(bfr_dir.join("vault"))
        .set_key(
            "api-key",
            &pk_cli_secrets::Secret::new("synthetic-key-0001"),
        )
        .unwrap();
    std::fs::write(
        bfr_dir.join("config.json"),
        r#"{"organization": "000000000000000000000b01"}"#,
    )
    .unwrap();
    std::fs::write(bfr_dir.join("history.json"), "[]").unwrap();

    let out = bare_in(&dir)
        .args(["profiles", "adopt", "work", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["action"], "adopted");
    assert_eq!(v["name"], "work");
    let out = bare_in(&dir)
        .args(["profiles", "adopt", "work", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["action"], "unchanged");
    bare_in(&dir)
        .args(["profiles", "adopt", "other"])
        .assert()
        .code(2);

    let out = bare_in(&dir)
        .args(["--profile", "work", "auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], true);
    assert_eq!(v["account"], "000000000000000000000b01");

    // A second profile has no key and no organization of its own.
    bare_in(&dir)
        .args(["profiles", "add", "home"])
        .assert()
        .success();
    let out = bare_in(&dir)
        .args(["--profile", "home", "auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], false);
    assert!(v["account"].is_null(), "{v}");

    // Renaming the adopted profile moves nothing: the key stays `api-key`.
    bare_in(&dir)
        .args(["profiles", "rename", "work", "brand1"])
        .assert()
        .success();
    let out = bare_in(&dir)
        .args(["--profile", "brand1", "auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], true);
    assert_eq!(v["account"], "000000000000000000000b01");
    assert!(bfr_dir.join("history.json").exists());

    // Removing it removes the earlier key, organization and history.
    bare_in(&dir)
        .args(["profiles", "remove", "brand1", "--force"])
        .assert()
        .success();
    assert!(!bfr_dir.join("history.json").exists());
    assert!(!bfr::store::Store::test_at(bfr_dir.join("vault"))
        .has_key("api-key")
        .unwrap());
    let config = std::fs::read_to_string(bfr_dir.join("config.json")).unwrap();
    assert!(!config.contains("000000000000000000000b01"), "{config}");
    bare_in(&dir)
        .args(["profiles", "adopt", "work"])
        .assert()
        .code(2);
}

#[test]
fn bfr_api_key_is_refused_by_name_where_a_key_is_read() {
    let dir = tmp();
    stored_key(&dir);
    for args in [&["account", "--json"][..], &["auth", "status", "--json"]] {
        let out = bfr_in(&dir)
            .env("BFR_API_KEY", "synthetic-key")
            .args(args)
            .assert()
            .code(2);
        let e = error_of(&out);
        assert!(
            e["error"]["message"]
                .as_str()
                .unwrap()
                .contains("BFR_API_KEY"),
            "{e}"
        );
        assert!(
            e["error"]["remedy"]
                .as_str()
                .unwrap()
                .contains("bfr --profile work auth login --from-env BFR_API_KEY"),
            "{e}"
        );
        assert_eq!(e["error"]["reason"], "env_key_set", "{e}");
    }
    // The remedy itself works: login reads the variable it is told to.
    let fresh = tmp();
    bfr_in(&fresh)
        .env("BFR_API_KEY", "synthetic-key")
        .args([
            "auth",
            "set-credential",
            "--from-env",
            "BFR_API_KEY",
            "--json",
        ])
        .assert()
        .success();
}

#[test]
fn logout_forget_keeps_the_vault_while_another_profile_has_a_key() {
    let dir = tmp();
    for name in ["work", "home"] {
        bare_in(&dir)
            .args(["profiles", "add", name])
            .assert()
            .success();
        bare_in(&dir)
            .args(["--profile", name, "auth", "set-credential", "--stdin"])
            .write_stdin("synthetic-key\n")
            .assert()
            .success();
    }
    let out = bare_in(&dir)
        .args(["--profile", "work", "auth", "logout", "--forget", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["removed"], true);
    assert_eq!(v["vault_kept"], true);
    let out = bare_in(&dir)
        .args(["--profile", "home", "auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], true);
    let out = bare_in(&dir)
        .args(["--profile", "home", "auth", "logout", "--forget", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["vault_kept"], false);
}

#[test]
fn logout_forget_keeps_the_earlier_key_waiting_to_be_adopted() {
    let dir = tmp();
    let vault = dir.join("bfr").join("vault");
    bfr::store::Store::test_at(vault.clone())
        .set_key(
            "api-key",
            &pk_cli_secrets::Secret::new("synthetic-key-0001"),
        )
        .unwrap();
    // Upgraded, not adopted yet: a new profile signs in and forgets.
    bare_in(&dir)
        .args(["profiles", "add", "home"])
        .assert()
        .success();
    bare_in(&dir)
        .args(["--profile", "home", "auth", "set-credential", "--stdin"])
        .write_stdin("synthetic-key-0002\n")
        .assert()
        .success();
    let out = bare_in(&dir)
        .args(["--profile", "home", "auth", "logout", "--forget", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["vault_kept"], true);
    assert_eq!(v["entries_cleared"], 0);
    let store = bfr::store::Store::test_at(vault);
    assert!(store.has_key("api-key").unwrap());
    assert_eq!(
        store.key("api-key").unwrap().unwrap().expose(),
        "synthetic-key-0001"
    );
    // ...and it can still be adopted.
    bare_in(&dir)
        .args(["profiles", "adopt", "work"])
        .assert()
        .success();
}

#[test]
fn adding_a_profile_says_what_from_before_profiles_is_not_adopted() {
    let dir = tmp();
    let bfr_dir = dir.join("bfr");
    let add = |name: &str| {
        let out = bare_in(&dir)
            .args(["profiles", "add", name])
            .assert()
            .success();
        String::from_utf8_lossy(&out.get_output().stderr).to_string()
    };
    assert!(!add("first").contains("adopt"));
    // Signed out before the upgrade: only the post history is left.
    std::fs::write(bfr_dir.join("history.json"), "[]").unwrap();
    let said = add("home");
    assert!(said.contains("post history from before profiles"), "{said}");
    assert!(said.contains("bfr profiles adopt home"), "{said}");
    bfr::store::Store::test_at(bfr_dir.join("vault"))
        .set_key(
            "api-key",
            &pk_cli_secrets::Secret::new("synthetic-key-0001"),
        )
        .unwrap();
    assert!(add("other").contains("key and the post history"));
    // Adopted, there is nothing left to say.
    bare_in(&dir)
        .args(["profiles", "adopt", "work"])
        .assert()
        .success();
    assert!(!add("last").contains("adopt"));
}

/// The copy is the newest config from before profiles. It names the
/// account's organization, so forgetting the adopted profile removes it.
#[test]
fn the_copy_of_the_earlier_config_follows_it_and_goes_with_the_account() {
    let dir = tmp();
    let bfr_dir = dir.join("bfr");
    std::fs::create_dir_all(&bfr_dir).unwrap();
    let copy = bfr_dir.join("config.json.pre-profiles");
    bfr::store::Store::test_at(bfr_dir.join("vault"))
        .set_key(
            "api-key",
            &pk_cli_secrets::Secret::new("synthetic-key-0001"),
        )
        .unwrap();
    let run = |args: &[&str]| {
        bare_in(&dir).args(args).assert().success();
    };
    // The second round is an upgrade after going back to 0.1, which wrote
    // another organization: the copy follows.
    for earlier in [
        r#"{"organization": "000000000000000000000b01"}"#,
        r#"{"organization": "000000000000000000000b03"}"#,
    ] {
        std::fs::write(bfr_dir.join("config.json"), earlier).unwrap();
        run(&["profiles", "adopt", "work"]);
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), earlier);
    }
    run(&["profiles", "add", "home"]);
    let org = "000000000000000000000b02";
    run(&["--profile", "work", "config", "set", "organization", org]);
    assert!(copy.exists());
    // Another profile's goodbye leaves it.
    run(&["--profile", "home", "auth", "logout", "--forget"]);
    assert!(copy.exists());
    run(&["--profile", "work", "auth", "logout", "--forget"]);
    assert!(!copy.exists());
}

/// Every command help or an error shows runs as shown: it names a profile,
/// or needs none.
#[test]
fn commands_shown_in_help_name_a_profile() {
    for c in std::iter::once("").chain(COMMANDS.iter().copied()) {
        let out = bfr()
            .args(c.split(' ').filter(|w| !w.is_empty()))
            .arg("--help")
            .assert()
            .success();
        let help = String::from_utf8_lossy(&out.get_output().stdout).to_string();
        let flat = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for shown in flat.split("`bfr ").skip(1) {
            assert!(
                shown.starts_with("--profile ") || shown.starts_with("profiles "),
                "`bfr {c} --help` shows `bfr {shown}"
            );
        }
    }
}

/// A key no profile has outlives another profile's `--forget`, until
/// `profiles leftovers --remove` deletes it. So does a file that does not
/// decrypt.
#[test]
fn logout_forget_keeps_a_key_no_profile_has() {
    let dir = tmp();
    let vault = dir.join("bfr").join("vault");
    let store = || bfr::store::Store::test_at(vault.clone());
    let key = pk_cli_secrets::Secret::new("synthetic-key-0002");
    let forget = |name: &str| -> Value {
        let out = bare_in(&dir)
            .args(["--profile", name, "auth", "logout", "--forget", "--json"])
            .assert()
            .success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    };
    stored_key(&dir);
    store().set_key("brand2/api-key", &key).unwrap();

    let v = forget("work");
    assert_eq!(
        (&v["removed"], &v["vault_kept"]),
        (&true.into(), &true.into())
    );
    assert_eq!(
        store().key("brand2/api-key").unwrap().unwrap().expose(),
        "synthetic-key-0002"
    );
    let leftovers = |args: &[&str]| -> Value {
        let out = bare_in(&dir)
            .args(["profiles", "leftovers", "--json"])
            .args(args)
            .assert()
            .success();
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    };
    let v = leftovers(&[]);
    assert_eq!(v["schema"], "profile-leftovers/v1");
    assert_eq!(v["leftovers"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["leftovers"][0]["storage_name"], "brand2");
    let v = leftovers(&["--remove", "brand2", "--force"]);
    assert_eq!(v["schema"], "profile-leftover-removed/v1");
    assert!(!store().has_key("brand2/api-key").unwrap());

    stored_key(&dir);
    let damaged = vault.join("damaged.pkv");
    std::fs::write(&damaged, "x").unwrap();
    assert_eq!(forget("work")["vault_kept"], true);
    assert!(damaged.exists());
    std::fs::remove_file(&damaged).unwrap();
    assert_eq!(forget("work")["vault_kept"], false);
}

/// With the vault's key lost, the remedy names the vault's directory, and
/// following it works.
#[test]
fn a_lost_vault_key_names_a_way_out_that_works() {
    let dir = tmp();
    let vault = dir.join("bfr").join("vault");
    stored_key(&dir);
    std::fs::remove_dir_all(dir.join("bfr").join("test-keys")).unwrap();
    let out = bfr_in(&dir).args(["account", "--json"]).assert().failure();
    let e = error_of(&out);
    let remedy = e["error"]["remedy"].as_str().unwrap_or_default();
    assert!(remedy.contains(&vault.display().to_string()), "{e}");
    assert!(
        remedy.contains("bfr --profile work auth logout --forget"),
        "{e}"
    );
    std::fs::rename(&vault, dir.join("aside")).unwrap();
    bfr_in(&dir)
        .args(["auth", "logout", "--forget"])
        .assert()
        .success();
    stored_key(&dir);
}

/// Without `--forget` the vault's key always stays, and the JSON says so.
#[test]
fn a_plain_logout_reports_the_vault_kept() {
    let dir = tmp();
    stored_key(&dir);
    let out = bfr_in(&dir)
        .args(["auth", "logout", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["removed"], true);
    assert_eq!(v["forgot"], false);
    assert_eq!(v["vault_kept"], true);
    assert!(dir.join("bfr").join("test-keys").exists());
}
