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

fn bfr_in(dir: &std::path::Path) -> Command {
    let mut cmd = support_bin::command();
    cmd.env("BFR_KEYCHAIN_SERVICE", "piekstra.bfr.hermetic-tests")
        .env("XDG_CONFIG_HOME", dir)
        .env("BFR_TEST_ROOT", "http://127.0.0.1:9")
        .env_remove("BFR_API_KEY")
        .env_remove("BFR_ORG")
        .env_remove("BFR_CONFIG")
        .env_remove("NO_COLOR");
    cmd
}

fn bfr() -> Command {
    bfr_in(&tmp())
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
    assert_eq!(v["repo"], "https://github.com/piekstra/buffer-cli");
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
        .stdout(predicate::str::contains("auth login --stdin"));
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
                .contains("auth login --stdin"),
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
    for args in cases {
        let out = bfr()
            .env("BFR_API_KEY", "synthetic-key")
            .args(&args)
            .arg("--json")
            .assert()
            .code(2);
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

    let out = bfr_in(&dir)
        .args(["auth", "status", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["authenticated"], true);
    assert_eq!(v["credential_in_keychain"], true);
    assert_eq!(v["key_source"], "keychain");

    bfr_in(&dir)
        .args(["auth", "login", "--stdin", "--no-verify", "--json"])
        .write_stdin("synthetic-key-0002\n")
        .assert()
        .code(2);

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
    assert_eq!(v["schema"], "config/v1");
    assert_eq!(v["organization"], "000000000000000000000b01");
    bfr_in(&dir)
        .args(["config", "unset", "organization"])
        .assert()
        .success();
    let out = bfr_in(&dir)
        .args(["config", "path", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert!(v["path"].as_str().unwrap().ends_with("bfr/config.json"));
}

#[test]
fn the_unreachable_api_is_exit_5() {
    let out = bfr()
        .env("BFR_API_KEY", "synthetic-key")
        .args(["account", "--json"])
        .assert()
        .code(5);
    assert_eq!(error_of(&out)["error"]["code"], "upstream");
}
