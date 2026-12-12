//! The binary end to end against the stub Buffer in `tests/support`: login,
//! channels, uploads, posts and their errors. Nothing reaches Buffer or the
//! keychain: `BFR_KEYCHAIN_SERVICE` keeps the vault's key in a test file and
//! `BFR_TEST_ROOT` points the API and the upload service at the stub.

mod support;
mod support_bin;

use assert_cmd::Command;
use pk_cli_config::profile::{ProfileName, StoredProfile};
use serde_json::Value;
use support::{Stub, ASSET, INSTAGRAM, KEY, ORG, POST, TIKTOK};

fn tmp() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "bfr-e2e-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A config directory and a stub, with the key stored through `auth login`.
struct World {
    dir: std::path::PathBuf,
    stub: Stub,
}

impl World {
    fn new() -> World {
        let w = World::empty();
        w.bfr()
            .args(["auth", "login", "--stdin", "--json"])
            .write_stdin(format!("{KEY}\n"))
            .assert()
            .success();
        w
    }

    /// A config with profile `work` and nothing stored.
    fn empty() -> World {
        let w = World {
            dir: tmp(),
            stub: Stub::start(),
        };
        w.bare()
            .args(["profiles", "add", "work"])
            .assert()
            .success();
        w
    }

    /// `bfr --profile work`.
    fn bfr(&self) -> Command {
        self.as_profile("work")
    }

    fn as_profile(&self, name: &str) -> Command {
        let mut cmd = self.bare();
        cmd.args(["--profile", name]);
        cmd
    }

    /// `bfr` without `--profile`.
    fn bare(&self) -> Command {
        let mut cmd = support_bin::command();
        cmd.env("BFR_KEYCHAIN_SERVICE", "piekstra.bfr.hermetic-tests")
            .env("XDG_CONFIG_HOME", &self.dir)
            .env("HOME", &self.dir)
            .env("BFR_TEST_ROOT", &self.stub.root)
            .env_remove("BFR_API_KEY")
            .env_remove("BFR_ORG")
            .env_remove("BFR_CONFIG")
            .env_remove("NO_COLOR");
        cmd
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self
            .bfr()
            .args(args)
            .arg("--json")
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).expect("one JSON document")
    }

    fn fails(&self, args: &[&str], code: i32) -> Value {
        let out = self
            .bfr()
            .args(args)
            .arg("--json")
            .assert()
            .code(code)
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).expect("one JSON error document")
    }

    /// The profile `name` as the config has it.
    fn stored(&self, name: &str) -> StoredProfile {
        let text = std::fs::read(self.dir.join("bfr/config.json")).unwrap();
        let config: bfr::config::Config = serde_json::from_slice(&text).unwrap();
        config
            .profiles
            .stored(&ProfileName::parse(name).unwrap())
            .unwrap()
    }

    /// The file name of the profile `name`'s post history.
    fn history_file(&self, name: &str) -> String {
        bfr::history::file_name(&self.stored(name))
    }

    /// The files there are with a post history in them, sorted.
    fn history_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.join("bfr"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with("history"))
            .collect();
        names.sort();
        names
    }

    /// The key in the profile `name`'s vault entry.
    fn stored_key(&self, name: &str) -> Option<String> {
        bfr::store::Store::test_at(self.dir.join("bfr/vault"))
            .key(&bfr::store::entry(&self.stored(name)).unwrap())
            .unwrap()
            .map(|k| k.expose().to_string())
    }

    /// A small file standing in for a video, and a caption file.
    fn media(&self) -> (String, String) {
        let video = self.dir.join("aurora.mp4");
        std::fs::write(&video, b"not really a video").unwrap();
        let caption = self.dir.join("caption.txt");
        std::fs::write(&caption, "Pixel snow over a tiny village #pixelart\n").unwrap();
        (video.display().to_string(), caption.display().to_string())
    }
}

#[test]
fn login_checks_the_key_and_picks_the_one_organization() {
    let w = World::empty();
    let v: Value = serde_json::from_slice(
        &w.bfr()
            .args(["auth", "login", "--stdin", "--json"])
            .write_stdin(format!("  {KEY}  \n"))
            .assert()
            .success()
            .get_output()
            .stdout,
    )
    .unwrap();
    assert_eq!(v["schema"], "auth-login/v1");
    assert_eq!(v["verified"], true);
    assert_eq!(v["organization"], ORG);
    let r = &w.stub.ops("Account")[0];
    assert_eq!(r.header("Authorization"), Some("Bearer synthetic-key"));
    assert!(
        !r.json()["query"].as_str().unwrap().contains("email"),
        "the account's email is not asked for"
    );

    let status = w.json(&["auth", "status", "--check"]);
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["session_valid"], true);
    assert_eq!(status["account"], ORG);
    assert_eq!(status["organization_reached"], true);
    assert_eq!(status["key_source"], "keychain");
}

/// The config names an organization of another account than the key's, as
/// after a rollback: the check says so, and signing in again settles it.
#[test]
fn a_check_says_when_the_key_does_not_reach_the_organization() {
    let w = World::new();
    let check = || {
        let out = w.bfr().args(["auth", "status", "--check"]).assert();
        String::from_utf8_lossy(&out.success().get_output().stdout).to_string()
    };
    assert!(!check().contains("Mismatch"));
    let other = "000000000000000000000b09";
    w.json(&["config", "set", "organization", other]);
    let status = w.json(&["auth", "status", "--check"]);
    assert_eq!(status["account"], other);
    assert_eq!(status["organizations"], serde_json::json!([ORG]));
    assert_eq!(status["organization_reached"], false);
    assert_eq!(status["organization_source"], "profile");
    let text = check();
    assert!(text.contains("Mismatch"), "{text}");
    assert!(
        text.contains("`bfr --profile work auth login --overwrite`"),
        "{text}"
    );
    w.bfr()
        .args(["auth", "login", "--overwrite", "--stdin"])
        .write_stdin(KEY)
        .assert()
        .success();
    assert!(!check().contains("Mismatch"));
}

/// The organization came from `--org` or `BFR_ORG`: replacing the key or the
/// setting would not help, so neither is named.
#[test]
fn a_check_of_an_organization_given_for_the_run_names_the_override() {
    let w = World::new();
    let other = "000000000000000000000b09";
    let check = |flag: &[&str], env: Option<&str>| {
        let run = |json: &[&str]| {
            let mut cmd = w.bfr();
            cmd.args(["auth", "status", "--check"])
                .args(flag)
                .args(json);
            if let Some(org) = env {
                cmd.env("BFR_ORG", org);
            }
            let out = cmd.assert().success();
            String::from_utf8_lossy(&out.get_output().stdout).to_string()
        };
        let v: Value = serde_json::from_str(&run(&["--json"])).unwrap();
        (run(&[]), v)
    };
    for (flag, env) in [(&["--org", other][..], None), (&[][..], Some(other))] {
        let (text, v) = check(flag, env);
        assert_eq!(v["account"], other);
        assert_eq!(v["organization_reached"], false);
        assert_eq!(v["organization_source"], "override");
        let line = text.lines().find(|l| l.starts_with("Mismatch")).unwrap();
        assert!(line.contains("--org or BFR_ORG"), "{line}");
        assert!(line.contains("Change or unset it"), "{line}");
        assert!(!line.contains("auth login"), "{line}");
        assert!(!line.contains("config set"), "{line}");
    }
    // One the key reaches is no mismatch, and without one the profile's
    // setting is checked.
    let (text, v) = check(&["--org", ORG], None);
    assert!(!text.contains("Mismatch"), "{text}");
    assert_eq!(v["organization_source"], "override");
    let (_, v) = check(&[], None);
    assert_eq!(v["organization_source"], "profile");
    assert_eq!(v["organization_reached"], true);
}

#[test]
fn a_refused_key_is_never_stored() {
    let w = World::empty();
    let e: Value = serde_json::from_slice(
        &w.bfr()
            .args(["auth", "login", "--stdin", "--json"])
            .write_stdin("wrong-key\n")
            .assert()
            .code(3)
            .get_output()
            .stdout,
    )
    .unwrap();
    assert_eq!(e["error"]["reason"], "credential_refused");
    let status = w.json(&["auth", "status"]);
    assert_eq!(status["authenticated"], false);
    w.fails(&["channels", "list"], 3);
}

#[test]
fn two_organizations_leave_the_choice_to_the_owner() {
    let w = World::empty();
    w.stub.set(|s| s.two_orgs = true);
    let v: Value = serde_json::from_slice(
        &w.bfr()
            .args(["auth", "login", "--stdin", "--json"])
            .write_stdin(KEY)
            .assert()
            .success()
            .get_output()
            .stdout,
    )
    .unwrap();
    assert!(v["organization"].is_null());
    assert_eq!(v["organizations"].as_array().unwrap().len(), 2);
    // As the scheduler calls it, too.
    let posts = ["posts", "list", "--channel", "tiktok", "--status", "sent"];
    let e = w.fails(&posts, 2);
    assert_eq!(e["error"]["reason"], "no_organization", "{e}");
    let e = w.fails(&["channels", "list"], 2);
    assert_eq!(e["error"]["reason"], "no_organization", "{e}");
    assert!(e["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no Buffer organization"));
    let list = w.json(&["channels", "list", "--org", ORG]);
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
}

#[test]
fn channels_say_how_each_publishes() {
    let w = World::new();
    let list = w.json(&["channels", "list"]);
    assert_eq!(list["schema"], "channel-list/v1");
    let items = list["items"].as_array().unwrap();
    assert_eq!(items[0]["id"], TIKTOK);
    assert_eq!(items[0]["publishing"], "automatic_or_notification");
    assert_eq!(items[0]["default_to_reminders"], false);
    assert_eq!(items[1]["publishing"], "notification_only");

    let one = w.json(&["channels", "get", "tiktok"]);
    assert_eq!(one["schema"], "channel/v1");
    assert_eq!(one["id"], TIKTOK);
    let by_id = w.json(&["channels", "get", TIKTOK]);
    assert_eq!(by_id["service"], "tiktok");
    let e = w.fails(&["channels", "get", "youtube"], 4);
    assert!(e["error"]["message"].as_str().unwrap().contains("youtube"));
    w.fails(&["channels", "get", "000000000000000000000c99"], 4);
}

#[test]
fn a_post_is_uploaded_and_scheduled_for_buffer_to_publish() {
    let w = World::new();
    let (video, caption) = w.media();
    let v = w.json(&[
        "posts",
        "create",
        "--channel",
        "tiktok",
        "--video",
        &video,
        "--caption-file",
        &caption,
        "--at",
        "2036-12-24T13:00:00-05:00",
        "--force",
    ]);
    assert_eq!(v["schema"], "post-create/v1");
    assert_eq!(v["id"], POST);
    assert_eq!(v["status"], "scheduled");
    assert_eq!(v["scheduled_at"], "2036-12-24T18:00:00.000Z");
    assert_eq!(v["scheduling_type"], "automatic");
    assert_eq!(v["asset_id"], ASSET);
    assert_eq!(v["video_sha256"].as_str().unwrap().len(), 64);

    let up = &w.stub.uploads()[0];
    assert_eq!(up.method, "POST");
    assert_eq!(up.header("Tus-Resumable"), Some("1.0.0"));
    assert_eq!(up.header("Upload-Length"), Some("18"));
    assert_eq!(
        up.header("Upload-Metadata"),
        Some("filename YXVyb3JhLm1wNA==,organizationId MDAwMDAwMDAwMDAwMDAwMDAwMDAwYjAx")
    );
    let create = &w.stub.ops("CreatePost")[0];
    let input = &create.variables()["input"];
    assert_eq!(input["mode"], "customScheduled");
    assert_eq!(input["dueAt"], "2036-12-24T18:00:00.000Z");
    assert_eq!(input["schedulingType"], "automatic");
    assert_eq!(input["text"], "Pixel snow over a tiny village #pixelart");

    // The same file to the same channel again is refused, by its contents.
    let e = w.fails(
        &[
            "posts",
            "create",
            "--channel",
            TIKTOK,
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--force",
        ],
        2,
    );
    assert!(e["error"]["message"].as_str().unwrap().contains(POST));
    assert_eq!(w.stub.uploads().len(), 1, "nothing was uploaded again");

    // ...and it is found by the file.
    let got = w.json(&["posts", "get", "--video", &video]);
    assert_eq!(got["id"], POST);
    assert_eq!(got["status"], "sent");
    assert_eq!(
        got["url"],
        "https://www.tiktok.com/@examplebrand/video/7000000000000000001"
    );

    // --again sends it anyway, to the queue this time.
    let again = w.json(&[
        "posts",
        "create",
        "--channel",
        TIKTOK,
        "--video",
        &video,
        "--caption-file",
        &caption,
        "--again",
        "--force",
    ]);
    assert_eq!(again["share_mode"], "addToQueue");
    let input = &w.stub.ops("CreatePost")[1].variables()["input"];
    assert_eq!(input["mode"], "addToQueue");
    assert!(input.get("dueAt").is_none());
}

#[test]
fn a_mutation_needs_force_before_anything_is_read() {
    let w = World::new();
    let (video, caption) = w.media();
    let before = w.stub.requests().len();
    w.fails(
        &[
            "posts",
            "create",
            "--channel",
            "tiktok",
            "--video",
            &video,
            "--caption-file",
            &caption,
        ],
        6,
    );
    w.fails(&["posts", "delete", POST], 6);
    w.fails(
        &[
            "api",
            "--query",
            "mutation D { deletePost(input: {id: \"x\"}) { __typename } }",
        ],
        6,
    );
    assert_eq!(w.stub.requests().len(), before, "no request went out");
}

#[test]
fn a_dry_run_checks_the_channel_and_sends_nothing() {
    let w = World::new();
    let (video, caption) = w.media();
    let v = w.json(&[
        "posts",
        "create",
        "--channel",
        "tiktok",
        "--video",
        &video,
        "--caption-file",
        &caption,
        "--dry-run",
    ]);
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["channel_id"], TIKTOK);
    assert_eq!(v["share_mode"], "addToQueue");
    assert!(w.stub.uploads().is_empty());
    assert!(w.stub.ops("CreatePost").is_empty());
}

#[test]
fn a_notification_only_or_paused_channel_is_refused_before_uploading() {
    let w = World::new();
    let (video, caption) = w.media();
    let e = w.fails(
        &[
            "posts",
            "create",
            "--channel",
            INSTAGRAM,
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--force",
        ],
        2,
    );
    assert!(e["error"]["message"]
        .as_str()
        .unwrap()
        .contains("notification"));
    w.stub.set(|s| s.paused = true);
    let e = w.fails(
        &[
            "posts",
            "create",
            "--channel",
            TIKTOK,
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--force",
        ],
        2,
    );
    assert!(e["error"]["message"].as_str().unwrap().contains("paused"));
    assert!(w.stub.uploads().is_empty());
}

#[test]
fn buffer_refusing_the_post_is_exit_2_and_a_full_queue_names_itself() {
    let w = World::new();
    let (video, caption) = w.media();
    let args = [
        "posts",
        "create",
        "--channel",
        TIKTOK,
        "--video",
        &video,
        "--caption-file",
        &caption,
        "--force",
    ];
    w.stub.set(|s| s.create = "invalid".into());
    let e = w.fails(&args, 2);
    assert!(e["error"]["message"].as_str().unwrap().contains("2200"));
    // A refused post leaves no history, so it can be sent again.
    w.stub.set(|s| s.create = "limit".into());
    let e = w.fails(&args, 5);
    assert_eq!(e["error"]["reason"], "limit_reached");
}

#[test]
fn a_create_buffer_never_confirmed_is_not_retried_and_is_found_later() {
    let w = World::new();
    let (video, caption) = w.media();
    w.stub.set(|s| s.create = "502".into());
    let e = w.fails(
        &[
            "posts",
            "create",
            "--channel",
            TIKTOK,
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--force",
        ],
        5,
    );
    assert_eq!(e["error"]["reason"], "outcome_unknown");
    assert_eq!(
        w.stub.ops("CreatePost").len(),
        1,
        "a mutation is not retried"
    );
    // Sending again is refused until it is looked for.
    let e = w.fails(
        &[
            "posts",
            "create",
            "--channel",
            TIKTOK,
            "--video",
            &video,
            "--caption-file",
            &caption,
            "--force",
        ],
        2,
    );
    assert!(e["error"]["message"]
        .as_str()
        .unwrap()
        .contains("never confirmed"));
    // The stub's posts page holds a post carrying the uploaded asset.
    let found = w.json(&["posts", "get", "--video", &video]);
    assert_eq!(found["id"], POST);
    assert_eq!(found["asset_ids"][0], ASSET);
}

#[test]
fn posts_list_shows_status_links_and_errors() {
    let w = World::new();
    let v = w.json(&["posts", "list", "--channel", "tiktok", "--limit", "2"]);
    assert_eq!(v["schema"], "post-list/v1");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items[0]["status"], "sent");
    assert!(items[0]["url"]
        .as_str()
        .unwrap()
        .starts_with("https://www.tiktok.com/"));
    assert_eq!(items[1]["status"], "error");
    assert!(items[1]["error"]["message"]
        .as_str()
        .unwrap()
        .contains("3 seconds"));
    assert_eq!(v["next_cursor"], "Y3Vyc29yOjI=");
    let q = &w.stub.ops("Posts")[0].variables();
    assert_eq!(q["first"], 2);
    assert_eq!(q["filter"]["channelIds"][0], TIKTOK);
    assert_eq!(
        q["filter"]["status"],
        serde_json::json!(["scheduled", "sending", "sent", "error"])
    );
    w.json(&[
        "posts",
        "list",
        "--channel",
        TIKTOK,
        "--status",
        "sent,error",
    ]);
    assert_eq!(
        w.stub.ops("Posts")[1].variables()["filter"]["status"],
        serde_json::json!(["sent", "error"])
    );
    w.fails(
        &["posts", "list", "--channel", TIKTOK, "--status", "posted"],
        2,
    );
    w.fails(&["posts", "list", "--channel", TIKTOK, "--limit", "0"], 2);
}

#[test]
fn posts_get_and_delete() {
    let w = World::new();
    let v = w.json(&["posts", "get", POST]);
    assert_eq!(v["schema"], "post/v1");
    assert_eq!(v["sent_at"], "2026-12-24T18:00:04.000Z");
    w.fails(&["posts", "get", "000000000000000000000d99"], 4);
    let d = w.json(&["posts", "delete", POST, "--force"]);
    assert_eq!(d["deleted"], true);
    w.fails(&["posts", "get", "--video", "/nonexistent/clip.mp4"], 2);
}

#[test]
fn rate_limits_are_named_and_reported() {
    let w = World::new();
    let l = w.json(&["limits"]);
    assert_eq!(l["schema"], "rate-limits/v1");
    assert_eq!(l["windows"][0]["window"], "15m");
    assert_eq!(l["windows"][0]["remaining"], 148);
    assert_eq!(l["windows"][0]["quota"], 150);

    // A brief 429 is waited out.
    w.stub.set(|s| s.throttle_once = true);
    w.json(&["channels", "list"]);

    // A long one is reported, named, with its wait.
    w.stub.set(|s| s.rate_limited = true);
    let e = w.fails(&["channels", "list"], 5);
    assert_eq!(e["error"]["reason"], "rate_limited");
    assert!(e["error"]["message"]
        .as_str()
        .unwrap()
        .contains("15-minute"));
    assert!(e["error"]["remedy"].as_str().unwrap().contains("753s"));
}

#[test]
fn media_upload_prints_the_asset_id() {
    let w = World::new();
    let (video, _) = w.media();
    let v = w.json(&["media", "upload", &video]);
    assert_eq!(v["schema"], "asset/v1");
    assert_eq!(v["id"], ASSET);
    assert_eq!(v["status"], "ready");
    assert_eq!(v["video"]["duration_ms"], 15000);
    let out = w.bfr().args(["media", "upload", &video]).assert().success();
    assert_eq!(
        String::from_utf8_lossy(&out.get_output().stdout).trim(),
        ASSET
    );
    let got = w.json(&["media", "get", ASSET]);
    assert_eq!(got["items"][0]["status"], "ready");
}

#[test]
fn a_video_over_100_mb_goes_in_parts() {
    let w = World::new();
    let video = w.dir.join("long.mp4");
    let f = std::fs::File::create(&video).unwrap();
    // Sparse: 100 MB and one byte, without writing them.
    f.set_len(100 * 1024 * 1024 + 1).unwrap();
    drop(f);
    let v = w.json(&["media", "upload", &video.display().to_string()]);
    assert_eq!(v["id"], ASSET);
    let ups = w.stub.uploads();
    assert_eq!(ups[0].method, "POST");
    assert_eq!(ups[0].header("Upload-Length"), Some("104857601"));
    let patches: Vec<_> = ups.iter().filter(|r| r.method == "PATCH").collect();
    assert_eq!(patches.len(), 3);
    assert_eq!(patches[1].header("Upload-Offset"), Some("50331648"));
    assert_eq!(
        patches[0].header("Authorization"),
        Some("Bearer synthetic-key")
    );
}

#[test]
fn api_passes_graphql_through() {
    let w = World::new();
    let v = w.json(&["api", "--query", "query Account { account { id } }"]);
    assert_eq!(v["data"]["account"]["id"], "000000000000000000000a01");
    let e = w.fails(&["api", "--query", "query Nope { nope }"], 5);
    assert!(e["error"]["message"]
        .as_str()
        .unwrap()
        .contains("GRAPHQL_VALIDATION_FAILED"));
    w.fails(&["api", "--query", "{ x }", "--variables", "[1]"], 2);
}

#[test]
fn each_profile_has_its_own_key_organization_and_history() {
    let w = World::new();
    let (video, caption) = w.media();
    let create = |cmd: &mut Command| -> Value {
        let out = cmd
            .args([
                "posts",
                "create",
                "--channel",
                "tiktok",
                "--video",
                &video,
                "--caption-file",
                &caption,
                "--force",
                "--json",
            ])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    };
    create(&mut w.bfr());
    assert_eq!(w.history_files(), [w.history_file("work")]);

    // A second brand's profile: no key until it logs in, then its own.
    w.bare()
        .args(["profiles", "add", "home"])
        .assert()
        .success();
    let out = w
        .as_profile("home")
        .args(["channels", "list", "--json"])
        .assert()
        .code(3)
        .get_output()
        .stdout
        .clone();
    let e: Value = serde_json::from_slice(&out).unwrap();
    assert!(
        e["error"]["remedy"]
            .as_str()
            .unwrap()
            .contains("bfr --profile home auth login"),
        "{e}"
    );
    let v: Value = serde_json::from_slice(
        &w.as_profile("home")
            .args(["auth", "login", "--stdin", "--json"])
            .write_stdin(format!("{KEY}\n"))
            .assert()
            .success()
            .get_output()
            .stdout,
    )
    .unwrap();
    assert_eq!(v["profile"], "home");
    assert_eq!(v["organization"], ORG);

    // The duplicate guard is per profile: the video `work` sent goes out
    // under `home` without --again, and lands in home's history.
    let v = create(&mut w.as_profile("home"));
    assert_eq!(v["id"], POST);
    assert_eq!(
        w.history_files(),
        [w.history_file("home"), w.history_file("work")]
    );
    let config = std::fs::read_to_string(w.dir.join("bfr/config.json")).unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["profiles"]["work"]["organization"], ORG);
    assert_eq!(config["profiles"]["home"]["organization"], ORG);
    assert!(config.get("organization").is_none(), "{config}");
}

impl World {
    /// Run `args` (without --profile) once, while `on` waits for its answer.
    fn meanwhile(&self, on: &'static str, args: &[&str]) {
        let mut cmd = self.bare();
        cmd.args(args);
        self.stub
            .set(|s| s.during = Some((on, Box::new(move || drop(cmd.assert().success())))));
    }

    fn history(&self, file: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.dir.join("bfr").join(file)).ok()?;
        Some(serde_json::from_str(&text).unwrap())
    }
}

/// `posts create` of `video` to the TikTok channel.
fn create_args<'a>(video: &'a str, caption: &'a str) -> Vec<&'a str> {
    vec![
        "posts",
        "create",
        "--channel",
        TIKTOK,
        "--video",
        video,
        "--caption-file",
        caption,
        "--force",
    ]
}

const RENAME: &[&str] = &["profiles", "rename", "work", "brand2"];
const REMOVE: &[&str] = &["profiles", "remove", "work", "--force"];

#[test]
fn a_profile_removed_during_the_upload_stops_the_post() {
    let w = World::new();
    let (video, caption) = w.media();
    w.meanwhile("upload", REMOVE);
    let e = w.fails(&create_args(&video, &caption), 2);
    let error = &e["error"];
    assert!(
        error["message"].as_str().unwrap().contains("profile"),
        "{e}"
    );
    assert!(
        error["remedy"]
            .as_str()
            .unwrap()
            .contains("no post was made"),
        "{e}"
    );
    assert!(!w.stub.uploads().is_empty());
    assert!(w.stub.ops("CreatePost").is_empty());
    assert!(w.history_files().is_empty());
}

#[test]
fn a_rename_during_a_post_leaves_its_record_with_the_profile() {
    for on in ["upload", "CreatePost"] {
        let w = World::new();
        let (video, caption) = w.media();
        let file = w.history_file("work");
        w.meanwhile(on, RENAME);
        let v = w.json(&create_args(&video, &caption));
        assert_eq!(v["id"], POST);
        assert_eq!(w.history_file("brand2"), file);
        assert_eq!(w.history_files(), [file.as_str()]);
        assert_eq!(w.history(&file).unwrap()[0]["post_id"], POST);
        // Under its new name the profile knows the video was posted.
        w.as_profile("brand2")
            .args(create_args(&video, &caption))
            .assert()
            .code(2);
        assert_eq!(w.stub.ops("CreatePost").len(), 1);
    }
}

/// The remedy of a post that failed after a rename names the profile as it
/// is called now, never another account that took its earlier name.
#[test]
fn a_remedy_after_a_rename_names_the_profile_it_is_about() {
    let w = World::new();
    let (video, caption) = w.media();
    let (mut rename, mut add) = (w.bare(), w.bare());
    rename.args(RENAME);
    add.args(["profiles", "add", "work"]);
    w.stub.set(|s| {
        let replace = move || {
            rename.assert().success();
            add.assert().success();
        };
        s.during = Some(("upload", Box::new(replace)));
        s.create = "502".into();
    });
    let out = w
        .bfr()
        .args(create_args(&video, &caption))
        .arg("--json")
        .assert()
        .failure();
    let e: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let remedy = e["error"]["remedy"].as_str().unwrap();
    assert!(remedy.contains("bfr --profile brand2 "), "{e}");
    assert!(!remedy.contains("--profile work"), "{e}");
}

/// The README's "A lost config": the video is refused while the history is
/// no profile's, `posts get --video` finds its post, and `posts recover`
/// takes the history over beside what was posted since.
#[test]
fn a_lost_configs_history_refuses_a_repeat_and_is_recovered() {
    let w = World::new();
    let (video, caption) = w.media();
    w.json(&create_args(&video, &caption));
    let earlier = w.stored("work").storage().to_string();
    // The stub gives every upload one asset id; Buffer does not.
    let file = w.history_file("work");
    write_history(&w, &file, &video, "000000000000000000000a09");
    std::fs::remove_file(w.dir.join("bfr/config.json")).unwrap();

    let added = w
        .bare()
        .args(["profiles", "add", "work"])
        .assert()
        .success();
    let said = String::from_utf8_lossy(&added.get_output().stderr).to_string();
    assert!(
        said.contains(&earlier) && said.contains("posts recover"),
        "{said}"
    );
    w.sign_in("work");

    // Refused as a post of its own is: the same exit code and reason.
    let mut dry = create_args(&video, &caption);
    dry.push("--dry-run");
    for args in [&create_args(&video, &caption), &dry] {
        let e = w.fails(args, 2);
        let error = &e["error"];
        let message = error["message"].as_str().unwrap();
        assert!(message.contains(POST) && message.contains(&earlier), "{e}");
        assert_eq!(error["reason"], "already_posted", "{e}");
        let remedy = error["remedy"].as_str().unwrap();
        assert!(
            remedy.contains(&format!("posts recover {earlier}"))
                && remedy.contains("A lost config"),
            "{e}"
        );
    }
    // What a scheduler asks after a refusal.
    let get = ["posts", "get", "--video", &video, "--channel", "tiktok"];
    assert_eq!(w.json(&get)["id"], POST);
    // Another video, posted since; the first one goes only with --again.
    let other = w.dir.join("other.mp4").display().to_string();
    std::fs::write(&other, b"another video").unwrap();
    w.json(&create_args(&other, &caption));
    let mut again = create_args(&video, &caption);
    again.push("--again");
    again.push("--dry-run");
    assert_eq!(w.json(&again)["dry_run"], true);
    let posted = w.stub.ops("CreatePost").len();
    assert_eq!(posted, 2);

    let listed = w
        .bare()
        .args(["profiles", "leftovers", "--json"])
        .assert()
        .success();
    let v: Value = serde_json::from_slice(&listed.get_output().stdout).unwrap();
    assert_eq!(v["leftovers"][0]["storage_name"], earlier, "{v}");
    let v = w.json(&["posts", "recover", &earlier]);
    assert_eq!(v["profile"], "work");
    assert_eq!(v["file"], format!("history-{earlier}.json"));
    assert_eq!((&v["added"], &v["records"]), (&1.into(), &2.into()), "{v}");
    assert_eq!(w.json(&["posts", "recover", &earlier])["added"], 0);

    // Another account's history, picked by mistake, gives it nothing.
    write_history(&w, "history-other.json", &video, "000000000000000000000a08");
    let file = w.dir.join("bfr/history-other.json");
    let mut v = w.history("history-other.json").unwrap();
    v[0]["channel_id"] = "000000000000000000000c99".into();
    std::fs::write(&file, v.to_string()).unwrap();
    let v = w.json(&["posts", "recover", "history-other.json"]);
    assert_eq!(v["added"], 0);
    assert_eq!(v["other_channel_records"], 1);
    assert_eq!(v["records"], 2);
    std::fs::remove_file(&file).unwrap();

    // With the leftover gone, the profile's own history knows both.
    w.bare()
        .args(["profiles", "leftovers", "--remove", &earlier, "--force"])
        .assert()
        .success();
    assert_eq!(w.history_files(), [w.history_file("work")]);
    for video in [&video, &other] {
        let e = w.fails(&create_args(video, &caption), 2);
        assert_eq!(e["error"]["reason"], "already_posted", "{e}");
        assert!(!e.to_string().contains(&earlier), "{e}");
    }
    assert_eq!(w.stub.ops("CreatePost").len(), posted);
    w.fails(&["posts", "recover", &earlier], 4);
}

/// The same video went out for two accounts whose histories no profile has.
/// `posts get --video` answers with this account's post, also when the other
/// record is newer, and never advises to send it again for the other one.
#[test]
fn another_accounts_record_is_not_this_ones_post() {
    const OTHER: &str = "000000000000000000000c99";
    let w = World::new();
    let (video, _) = w.media();
    let foreign = |post: Option<&str>| {
        write_history(&w, "history-other.json", &video, "000000000000000000000a08");
        let file = w.dir.join("bfr/history-other.json");
        let mut v = w.history("history-other.json").unwrap();
        v[0]["channel_id"] = OTHER.into();
        v[0]["created_at"] = "2026-12-11T15:00:00Z".into();
        v[0]["post_id"] = post.into();
        std::fs::write(file, v.to_string()).unwrap();
    };
    let get = ["posts", "get", "--video", &video];
    let on = |c: &'static str| ["posts", "get", "--video", &video, "--channel", c];
    for post in [Some("000000000000000000000d99"), None] {
        foreign(post);
        let _ = std::fs::remove_file(w.dir.join("bfr/history-mine.json"));
        for args in [&get[..], &on("tiktok"), &on(OTHER)] {
            let e = w.fails(args, 4);
            assert!(e["error"]["remedy"].is_null(), "{e}");
            assert!(!e.to_string().contains("--again"), "{e}");
        }
        write_history(&w, "history-mine.json", &video, "000000000000000000000a09");
        for args in [&get[..], &on("tiktok"), &on(TIKTOK)] {
            assert_eq!(w.json(args)["id"], POST, "{args:?}");
        }
        w.fails(&on(OTHER), 4);
    }

    // "Not to that channel" names the history that does not read, once.
    std::fs::remove_file(w.dir.join("bfr/history-mine.json")).unwrap();
    std::fs::write(w.dir.join("bfr/history-broken.json"), "{nope").unwrap();
    let out = w.bfr().args(on("tiktok")).assert().code(4);
    let said = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert_eq!(said.matches("history-broken.json").count(), 1, "{said}");
}

/// With the video in no ownerless history for the asked channel, Buffer is
/// asked nothing and the answer is local, also when Buffer would refuse. Once
/// there is a record, whose channel it is comes from Buffer.
#[test]
fn a_video_sent_to_another_channel_only_is_answered_without_buffer() {
    let w = World::new();
    let (video, _) = w.media();
    write_history(
        &w,
        &w.history_file("work"),
        &video,
        "000000000000000000000a09",
    );
    std::fs::write(w.dir.join("bfr/history-broken.json"), "{nope").unwrap();
    w.stub.set(|s| s.refused = Some("Account"));
    let get = ["posts", "get", "--video", &video, "--channel", INSTAGRAM];
    let before = w.stub.requests().len();
    let out = w.bfr().args(get).assert().code(4);
    let said = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert_eq!(said.matches("history-broken.json").count(), 1, "{said}");
    assert_eq!(w.stub.requests().len(), before);

    write_history(&w, "history-other.json", &video, "000000000000000000000a08");
    let file = w.dir.join("bfr/history-other.json");
    let mut v = w.history("history-other.json").unwrap();
    v[0]["channel_id"] = INSTAGRAM.into();
    std::fs::write(file, v.to_string()).unwrap();
    let out = w.bfr().args(get).assert().failure();
    assert_ne!(out.get_output().status.code(), Some(4));
    w.stub.set(|s| s.refused = None);
    assert_eq!(w.json(&get)["id"], POST);
}

/// `history.json` while no profile has adopted it counts the same, and a
/// damaged profile hides neither it nor the result of `profiles add`.
#[test]
fn an_unadopted_history_refuses_a_repeat_beside_a_damaged_profile() {
    let w = World::new();
    let (video, caption) = w.media();
    write_history(&w, "history.json", &video, "000000000000000000000a09");
    let config = w.dir.join("bfr/config.json");
    let text = std::fs::read_to_string(&config).unwrap();
    let mut v: Value = serde_json::from_str(&text).unwrap();
    v["profiles"]["bad"] = serde_json::json!({"storage_name": "Not A Name"});
    std::fs::write(&config, v.to_string()).unwrap();

    let added = w
        .bare()
        .args(["profiles", "add", "other"])
        .assert()
        .success();
    let said = String::from_utf8_lossy(&added.get_output().stderr).to_string();
    assert!(said.contains("warning") && said.contains("bad"), "{said}");

    let e = w.fails(&create_args(&video, &caption), 2);
    let message = e["error"]["message"].as_str().unwrap();
    assert!(message.contains("`history.json`"), "{e}");
    assert!(w.stub.ops("CreatePost").is_empty());

    w.json(&["posts", "recover", "history.json"]);
    let e = w.fails(&create_args(&video, &caption), 2);
    assert!(!e.to_string().contains("history.json"), "{e}");

    // A video no history has goes out, with a word on what was not read.
    let other = w.dir.join("other.mp4").display().to_string();
    std::fs::write(&other, b"another video").unwrap();
    let mut args = create_args(&other, &caption);
    args.push("--quiet");
    let out = w.bfr().args(&args).assert().success();
    let said = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(said.contains("warning") && said.contains("bad"), "{said}");
}

/// A login whose profile was removed and added again while Buffer answered
/// stores its key for neither; one whose profile was renamed stores it.
#[test]
fn a_login_stores_its_key_only_for_the_profile_it_started_for() {
    let login = |w: &World, code: i32| -> Value {
        let out = w
            .bfr()
            .args(["auth", "login", "--stdin", "--json"])
            .write_stdin(KEY)
            .assert()
            .code(code);
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    };
    let w = World::empty();
    w.meanwhile("Account", RENAME);
    assert_eq!(login(&w, 0)["profile"], "brand2");
    assert_eq!(w.stored_key("brand2").as_deref(), Some(KEY));

    let w = World::empty();
    let (mut remove, mut add) = (w.bare(), w.bare());
    remove.args(REMOVE);
    add.args(["profiles", "add", "work"]);
    w.stub.set(|s| {
        let replace = move || {
            remove.assert().success();
            add.assert().success();
        };
        s.during = Some(("Account", Box::new(replace)));
    });
    login(&w, 2);
    assert_eq!(w.stored_key("work"), None);
    let vault = bfr::store::Store::test_at(w.dir.join("bfr/vault"));
    assert!(vault.vault().names().unwrap().is_empty());
}

#[test]
fn a_remove_while_buffer_makes_the_post_leaves_no_history_behind() {
    let w = World::new();
    let (video, caption) = w.media();
    w.meanwhile("CreatePost", REMOVE);
    let v = w.json(&create_args(&video, &caption));
    assert_eq!(v["id"], POST);
    assert!(w.history_files().is_empty());
}

/// Two runs of one post at once: the one that gets to send second finds the
/// other's record.
#[test]
fn the_same_video_sent_by_another_run_during_the_upload_is_not_posted_twice() {
    let w = World::new();
    let (video, caption) = w.media();
    let mut args = vec!["--profile", "work"];
    args.extend(create_args(&video, &caption));
    w.meanwhile("upload", &args);
    let e = w.fails(&create_args(&video, &caption), 2);
    assert!(
        e["error"]["message"].as_str().unwrap().contains(POST),
        "{e}"
    );
    assert_eq!(w.stub.ops("CreatePost").len(), 1);
}

/// A login whose account cannot be recorded puts the key from before back.
#[cfg(unix)]
#[test]
fn a_login_that_cannot_record_the_account_keeps_the_earlier_key() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::empty();
    let dir = w.dir.join("bfr");
    let stored = || w.stored_key("work");
    let mode = |m: u32| {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
    };
    let login = |code: i32| {
        w.bfr()
            .args(["auth", "login", "--stdin", "--overwrite", "--json"])
            .write_stdin(KEY)
            .assert()
            .code(code);
    };
    w.bfr()
        .args(["auth", "set-credential", "--stdin"])
        .write_stdin("synthetic-key-before")
        .assert()
        .success();
    // The config cannot be replaced; the vault, its own directory, can.
    mode(0o500);
    login(1);
    mode(0o700);
    assert_eq!(stored().as_deref(), Some("synthetic-key-before"));
    login(0);
    assert_eq!(stored().as_deref(), Some(KEY));
}

/// What bfr 0.1 left: the key in the vault entry `api-key` (unless signed
/// out), the organization at the top level, and history.json with `video`
/// sent to the TikTok channel.
fn world_of_0_1(signed_in: bool) -> (World, String, String) {
    let w = World {
        dir: tmp(),
        stub: Stub::start(),
    };
    let (video, caption) = w.media();
    let bfr_dir = w.dir.join("bfr");
    std::fs::create_dir_all(&bfr_dir).unwrap();
    if signed_in {
        bfr::store::Store::test_at(bfr_dir.join("vault"))
            .set_key("api-key", &pk_cli_secrets::Secret::new(KEY))
            .unwrap();
    }
    std::fs::write(
        bfr_dir.join("config.json"),
        support::fixture("../upgrade/config-0.1.json"),
    )
    .unwrap();
    write_history(&w, "history.json", &video, ASSET);
    (w, video, caption)
}

/// A post history of `video`, sent to the TikTok channel.
fn write_history(w: &World, file: &str, video: &str, asset: &str) {
    let sha = bfr::history::file_sha256(std::path::Path::new(video)).unwrap();
    std::fs::write(
        w.dir.join("bfr").join(file),
        serde_json::to_string(&serde_json::json!([{
            "video": "aurora.mp4",
            "sha256": sha,
            "channel_id": TIKTOK,
            "asset_id": asset,
            "post_id": POST,
            "created_at": "2026-12-10T15:00:00Z",
        }]))
        .unwrap(),
    )
    .unwrap();
}

/// What a build with profiles from before storage names left: `work`, which
/// adopted the key stored before profiles, and `home`, both signed in and
/// with `video` in their histories.
fn world_with_profiles() -> (World, String, String) {
    let (w, video, caption) = world_of_0_1(true);
    std::fs::write(
        w.dir.join("bfr/config.json"),
        support::fixture("../upgrade/config-profiles.json"),
    )
    .unwrap();
    bfr::store::Store::test_at(w.dir.join("bfr/vault"))
        .set_key("home/api-key", &pk_cli_secrets::Secret::new(KEY))
        .unwrap();
    write_history(&w, "history-home.json", &video, ASSET);
    (w, video, caption)
}

/// Each profile finds its key, organization and history where an earlier
/// build left them, also once renamed, with no new sign-in.
#[test]
fn what_an_earlier_build_with_profiles_left_keeps_working() {
    let (w, video, caption) = world_with_profiles();
    let check = |name: &str, entry: &str, org: &str, file: &str| {
        let out = w
            .as_profile(name)
            .args(["auth", "status", "--json"])
            .assert()
            .success();
        let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(v["authenticated"], true, "{v}");
        assert_eq!(v["account"], org, "{v}");
        assert_eq!(bfr::store::entry(&w.stored(name)).unwrap(), entry);
        assert_eq!(w.history_file(name), file);
        w.as_profile(name)
            .args(create_args(&video, &caption))
            .assert()
            .code(2)
            .stderr(predicates::str::contains(POST));
    };
    let home_org = "000000000000000000000b02";
    check("work", "api-key", ORG, "history.json");
    check("home", "home/api-key", home_org, "history-home.json");
    assert!(w.stub.uploads().is_empty());

    for (from, to) in [("work", "brand1"), ("home", "brand2")] {
        w.bare()
            .args(["profiles", "rename", from, to])
            .assert()
            .success();
    }
    check("brand1", "api-key", ORG, "history.json");
    check("brand2", "home/api-key", home_org, "history-home.json");
    assert_eq!(w.history_files(), ["history-home.json", "history.json"]);

    // A new `home` has none of it, and removing it leaves the renamed one's.
    let home = |args: &[&str]| {
        w.bare().args(args).assert().success();
    };
    home(&["profiles", "add", "home"]);
    assert_eq!(w.stored_key("home"), None);
    home(&["profiles", "remove", "home", "--force"]);
    check("brand2", "home/api-key", home_org, "history-home.json");
    home(&["profiles", "remove", "brand2", "--force"]);
    assert_eq!(w.history_files(), ["history.json"]);
    check("brand1", "api-key", ORG, "history.json");
}

impl World {
    /// `work` refuses to post the video 0.1 sent, and sends nothing.
    fn refuses_a_repeat(&self, video: &str, caption: &str) {
        let e = self.fails(&create_args(video, caption), 2);
        assert!(
            e["error"]["message"].as_str().unwrap().contains(POST),
            "{e}"
        );
        assert!(self.stub.uploads().is_empty(), "nothing was uploaded");
        assert!(self.stub.ops("CreatePost").is_empty());
    }

    fn sign_in(&self, name: &str) {
        self.as_profile(name)
            .args(["auth", "login", "--stdin"])
            .write_stdin(KEY)
            .assert()
            .success();
    }
}

#[test]
fn the_adopted_profile_keeps_the_earlier_history_for_its_duplicate_guard() {
    let (w, video, caption) = world_of_0_1(true);
    w.bare()
        .args(["profiles", "adopt", "work"])
        .assert()
        .success();
    w.refuses_a_repeat(&video, &caption);
    // ...and the post is found by its file.
    let got = w.json(&["posts", "get", "--video", &video]);
    assert_eq!(got["id"], POST);
    assert_eq!(w.history_files(), ["history.json"]);
}

/// The README's "A lost config" for the profile that had adopted the sign-in
/// from before profiles: `adopt` gives it its key and history back.
#[test]
fn a_lost_config_gives_the_adopted_key_and_history_back_with_adopt() {
    let (w, video, caption) = world_of_0_1(true);
    let adopt = || {
        w.bare()
            .args(["profiles", "adopt", "work"])
            .assert()
            .success();
    };
    adopt();
    std::fs::remove_file(w.dir.join("bfr/config.json")).unwrap();
    adopt();
    w.refuses_a_repeat(&video, &caption);
    assert_eq!(w.json(&["posts", "get", "--video", &video])["id"], POST);
    assert_eq!(w.history_files(), ["history.json"]);
}

/// Signed out of 0.1 before the upgrade: the history alone is adopted, and
/// guards the profile once it signs in.
#[test]
fn a_post_history_without_a_key_is_adopted() {
    let (w, video, caption) = world_of_0_1(false);
    w.bare()
        .args(["profiles", "adopt", "work"])
        .assert()
        .success();
    w.sign_in("work");
    w.refuses_a_repeat(&video, &caption);
}

/// The `sh` blocks under "Rolling back to 0.1.x" in CHANGELOG.md: the way
/// back to 0.1, then the way to 0.2 again.
#[cfg(unix)]
fn rollback_steps() -> [String; 2] {
    let text =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/CHANGELOG.md")).unwrap();
    let section = text.split_once("### Rolling back to 0.1.x").unwrap().1;
    let section = section.split_once("\n## ").unwrap().0;
    let blocks: Vec<String> = section
        .split("```sh")
        .skip(1)
        .map(|block| block.split_once("```").unwrap().0.to_string())
        .collect();
    blocks.try_into().expect("two sh blocks")
}

#[cfg(unix)]
#[test]
fn the_rollback_steps_lead_to_0_1_and_back_to_every_profile() {
    let [back, again] = rollback_steps();
    let (w, video, caption) = world_of_0_1(true);
    let dir = w.dir.join("bfr");
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let of_0_1 = read("config.json");
    for args in [["profiles", "adopt", "work"], ["profiles", "add", "home"]] {
        w.bare().args(args).assert().success();
    }
    w.sign_in("home");
    w.json(&["config", "set", "organization", ORG]);
    let of_0_2 = read("config.json");

    // The steps as written, with ~/.config/bfr the test's directory.
    let home = w.dir.join("shell-home");
    std::fs::create_dir_all(home.join(".config")).unwrap();
    std::os::unix::fs::symlink(&dir, home.join(".config/bfr")).unwrap();
    // An empty environment: a `bfr` in a block would find neither an
    // installed binary nor the real home.
    let sh = |script: &str| -> Result<(), String> {
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .output()
            .unwrap();
        if out.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&out.stderr);
        Err(format!("{}: {said}\n{script}", out.status))
    };
    let files = || {
        let mut all: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_file())
            .map(|p| (p.clone(), std::fs::read(p).unwrap()))
            .collect();
        all.sort();
        all
    };
    // Each block works once; run again, it stops and changes nothing.
    let run = |script: &str| {
        sh(script).unwrap_or_else(|e| panic!("{e}"));
        let after = files();
        assert!(sh(script).is_err(), "ran twice: {script}");
        assert_eq!(files(), after, "{script}");
    };
    run(&back);
    assert_eq!(read("config.json"), of_0_1);
    assert_eq!(read("config.json.profiles"), of_0_2);

    // 0.1 writes its one setting, and no `profiles`. Its block run once
    // more does not undo that.
    let by_0_1 = r#"{"organization": "000000000000000000000b09"}"#;
    std::fs::write(dir.join("config.json"), by_0_1).unwrap();
    assert!(sh(&back).is_err());
    assert_eq!(read("config.json"), by_0_1);

    run(&again);
    assert!(!dir.join("config.json.profiles").exists());
    assert_eq!(read("config.json"), of_0_2);
    for name in ["work", "home"] {
        let out = w
            .as_profile(name)
            .args(["auth", "status", "--check", "--json"])
            .assert()
            .success();
        let v: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(v["authenticated"], true, "{name}: {v}");
        w.as_profile(name)
            .args(["channels", "list"])
            .assert()
            .success();
    }
    w.refuses_a_repeat(&video, &caption);
    // A later write leaves the copy: it is what 0.1 last had.
    w.json(&["config", "unset", "organization"]);
    assert_eq!(read("config.json.pre-profiles"), by_0_1);

    // With no copy of 0.1's, it starts with no settings, and the way back
    // is the same.
    std::fs::remove_file(dir.join("config.json.pre-profiles")).unwrap();
    let of_0_2 = read("config.json");
    run(&back);
    assert_eq!(read("config.json").trim(), "{}");
    run(&again);
    assert_eq!(read("config.json"), of_0_2);
    assert_eq!(read("config.json.pre-profiles").trim(), "{}");

    // A config with profiles is never kept as 0.1's, and one 0.1 removed
    // does not stop the way back.
    for left in [Some(of_0_2.as_str()), None] {
        run(&back);
        match left {
            Some(text) => std::fs::write(dir.join("config.json"), text).unwrap(),
            None => std::fs::remove_file(dir.join("config.json")).unwrap(),
        }
        run(&again);
        assert_eq!(read("config.json"), of_0_2);
        assert_eq!(read("config.json.pre-profiles").trim(), "{}");
    }
}

#[test]
fn the_key_is_never_taken_from_the_environment() {
    let w = World::empty();
    let out = w
        .bfr()
        .env("BFR_API_KEY", KEY)
        .args(["channels", "list", "--json"])
        .assert()
        .code(2)
        .get_output()
        .stdout
        .clone();
    let e: Value = serde_json::from_slice(&out).unwrap();
    assert!(e["error"]["message"]
        .as_str()
        .unwrap()
        .contains("BFR_API_KEY is no longer read"));
    assert!(w.stub.ops("Channels").is_empty() && w.stub.ops("Account").is_empty());
}
