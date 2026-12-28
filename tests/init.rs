//! Safe `--init` scaffolding end to end through the real CLI binary.
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn daemon(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("macro-daemon runs")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn entries(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        paths.sort();
        for path in paths {
            out.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            );
            if path.symlink_metadata().unwrap().is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.symlink_metadata().unwrap().is_dir() {
                walk(root, &path, out);
            } else if !path.symlink_metadata().unwrap().file_type().is_symlink() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn init_in_empty_directory_creates_valid_traceable_starter() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    assert!(entries(dir).is_empty());

    let out = daemon(dir, &["--init"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("created daemon.json"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("created profiles/default.json"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("run `macro-daemon --validate` to inspect it"),
        "{}",
        stdout(&out)
    );
    let after_init = entries(dir);
    assert_eq!(
        after_init,
        vec!["daemon.json", "profiles", "profiles/default.json"]
    );

    let daemon_json: Value =
        serde_json::from_slice(&std::fs::read(dir.join("daemon.json")).unwrap()).unwrap();
    assert_eq!(daemon_json["profiles_dir"], "profiles");
    assert_eq!(daemon_json["default_profile"], "default");
    assert_eq!(daemon_json["devices"], json!([]));
    assert_eq!(daemon_json["grab"], false);
    assert_eq!(daemon_json["toggle_hotkey"], "KEY_F11");

    let profile_json: Value =
        serde_json::from_slice(&std::fs::read(dir.join("profiles/default.json")).unwrap()).unwrap();
    assert_eq!(profile_json["version"], 1);
    assert_eq!(profile_json["profile"]["name"], "default");
    assert_eq!(profile_json["profile"]["apps"], json!([]));
    assert_eq!(profile_json["macros"].as_array().unwrap().len(), 1);
    assert_eq!(profile_json["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(profile_json["bindings"][0]["trigger_data"]["hidCode"], 92);
    assert_eq!(profile_json["bindings"][0]["macro_id"], "m-hold-e");
    assert_eq!(
        profile_json["macros"][0]["events"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    let out = daemon(dir, &["--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(text.contains("profiles dir: profiles"), "{text}");
    assert!(text.contains("default profile: default"), "{text}");
    assert!(text.contains("trigger hid=0x5c"), "{text}");
    assert!(
        text.contains("playback=playOnce (client 0 / wire 1)"),
        "{text}"
    );
    assert!(
        text.contains("device readiness (separate from file validity):"),
        "{text}"
    );

    let out = daemon(dir, &["--trace", "default:m-hold-e"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(
        text.contains("macro `numpad4-hold-e` (m-hold-e) from profile `default`"),
        "{text}"
    );
    assert!(text.contains("KEY_E (18) down"), "{text}");
    assert!(text.contains("sleep 400ms"), "{text}");
    assert!(text.contains("KEY_E (18) up"), "{text}");
    assert!(text.contains("single_run_ms=400"), "{text}");

    let out = daemon(dir, &["--doctor"]);
    let text = stdout(&out);
    assert!(text.contains("config: OK"), "{text}");
    assert!(text.contains("profiles: 1"), "{text}");
    assert!(text.contains("default profile: default"), "{text}");
    assert!(text.contains("toggle hotkey: KEY_F11"), "{text}");

    assert_eq!(
        entries(dir),
        after_init,
        "read-only commands write nothing beside the scaffold"
    );
}

#[test]
fn init_rerun_and_partial_targets_leave_every_file_byte_identical() {
    let tmp = tempfile::tempdir().unwrap();

    let fresh = tmp.path().join("fresh");
    std::fs::create_dir(&fresh).unwrap();
    let out = daemon(&fresh, &["--init"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let before = files(&fresh);
    let entries_before = entries(&fresh);

    let out = daemon(&fresh, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("refusing to overwrite existing"), "{text}");
    assert!(text.contains("daemon.json"), "{text}");
    assert!(text.contains("profiles/default.json"), "{text}");
    assert_eq!(
        files(&fresh),
        before,
        "rerun leaves both files byte-identical"
    );
    assert_eq!(entries(&fresh), entries_before);

    let edited = std::fs::read_to_string(fresh.join("daemon.json"))
        .unwrap()
        .replace("\"focus_poll_ms\": 500", "\"focus_poll_ms\": 250");
    assert!(edited.contains("250"));
    std::fs::write(fresh.join("daemon.json"), &edited).unwrap();
    let before_edit = files(&fresh);
    let out = daemon(&fresh, &["--init"]);
    assert!(!out.status.success());
    assert_eq!(
        files(&fresh),
        before_edit,
        "user edits survive a refused rerun"
    );

    let config_only = tmp.path().join("config-only");
    std::fs::create_dir(&config_only).unwrap();
    std::fs::write(
        config_only.join("daemon.json"),
        "{\"profiles_dir\":\"profiles\"}\n",
    )
    .unwrap();
    let before_only = files(&config_only);
    let out = daemon(&config_only, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("refusing to overwrite existing"), "{text}");
    assert!(text.contains("daemon.json"), "{text}");
    assert_eq!(files(&config_only), before_only);
    assert_eq!(entries(&config_only), vec!["daemon.json"]);

    let profile_only = tmp.path().join("profile-only");
    std::fs::create_dir_all(profile_only.join("profiles")).unwrap();
    let user_profile =
        r#"{"version":1,"profile":{"name":"default","apps":["code"]},"macros":[],"bindings":[]}"#;
    std::fs::write(profile_only.join("profiles/default.json"), user_profile).unwrap();
    let before_only = files(&profile_only);
    let out = daemon(&profile_only, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("refusing to overwrite existing"), "{text}");
    assert!(text.contains("profiles/default.json"), "{text}");
    assert_eq!(files(&profile_only), before_only);
    assert_eq!(
        entries(&profile_only),
        vec!["profiles", "profiles/default.json"]
    );
}

#[cfg(unix)]
#[test]
fn init_refuses_symlinked_target_directories() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let real_profiles = tmp.path().join("real-profiles");
    std::fs::create_dir(&real_profiles).unwrap();
    let dir = tmp.path().join("linked-profiles");
    std::fs::create_dir(&dir).unwrap();
    symlink(&real_profiles, dir.join("profiles")).unwrap();
    let out = daemon(&dir, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(
        text.contains("profiles directory `profiles` crosses symlink"),
        "{text}"
    );
    assert_eq!(entries(&dir), vec!["profiles"]);
    assert!(!dir.join("daemon.json").exists());
    assert!(!real_profiles.join("default.json").exists());

    let trailing = tmp.path().join("trailing-slash");
    std::fs::create_dir(&trailing).unwrap();
    symlink(&real_profiles, trailing.join("profiles")).unwrap();
    let out = daemon(&trailing, &["--init", "--profiles", "profiles/"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("profiles directory `profiles/` crosses symlink"),
        "{}",
        stderr(&out)
    );
    assert_eq!(entries(&trailing), vec!["profiles"]);
    assert!(!real_profiles.join("default.json").exists());
    assert!(!trailing.join("daemon.json").exists());

    let real_cfg = tmp.path().join("real-cfg");
    std::fs::create_dir(&real_cfg).unwrap();
    let linked_parent = tmp.path().join("linked-parent");
    std::fs::create_dir(&linked_parent).unwrap();
    symlink(&real_cfg, linked_parent.join("cfg")).unwrap();
    let out = daemon(&linked_parent, &["--init", "--config", "cfg/daemon.json"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("config directory `cfg` crosses symlink"),
        "{}",
        stderr(&out)
    );
    assert_eq!(entries(&linked_parent), vec!["cfg"]);
    assert!(!real_cfg.join("daemon.json").exists());
    assert!(!real_cfg.join("profiles").exists());

    let nested = tmp.path().join("nested-link");
    std::fs::create_dir(&nested).unwrap();
    symlink(&real_cfg, nested.join("data")).unwrap();
    let out = daemon(&nested, &["--init", "--profiles", "data/profiles"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("profiles directory `data/profiles` crosses symlink"),
        "{}",
        stderr(&out)
    );
    assert!(!real_cfg.join("profiles").exists());
    assert!(!nested.join("daemon.json").exists());
}

#[cfg(unix)]
#[test]
fn init_refuses_dangling_symlinks_without_following_them() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    symlink("missing-target.json", dir.join("daemon.json")).unwrap();
    let out = daemon(dir, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("refusing to overwrite existing"), "{text}");
    assert!(text.contains("daemon.json"), "{text}");
    assert_eq!(entries(dir), vec!["daemon.json"]);
    assert_eq!(
        std::fs::read_link(dir.join("daemon.json")).unwrap(),
        Path::new("missing-target.json")
    );
    assert!(!dir.join("missing-target.json").exists());
    assert!(!dir.join("profiles").exists());

    let profile_link = tmp.path().join("profile-link");
    std::fs::create_dir_all(profile_link.join("profiles")).unwrap();
    symlink("target.json", profile_link.join("profiles/default.json")).unwrap();
    let out = daemon(&profile_link, &["--init"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("profiles/default.json"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        entries(&profile_link),
        vec!["profiles", "profiles/default.json"]
    );
    assert!(!profile_link.join("profiles/target.json").exists());
    assert!(!profile_link.join("daemon.json").exists());

    let profiles_link = tmp.path().join("profiles-link");
    std::fs::create_dir(&profiles_link).unwrap();
    symlink("missing-dir", profiles_link.join("profiles")).unwrap();
    let out = daemon(&profiles_link, &["--init"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("profiles directory `profiles` crosses symlink"),
        "{}",
        stderr(&out)
    );
    assert_eq!(entries(&profiles_link), vec!["profiles"]);
    assert!(!profiles_link.join("daemon.json").exists());
    assert!(!profiles_link.join("missing-dir").exists());

    let out = daemon(&profiles_link, &["--init", "--profiles", "profiles/"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("profiles directory `profiles/` crosses symlink"),
        "{}",
        stderr(&out)
    );
    assert_eq!(entries(&profiles_link), vec!["profiles"]);
    assert!(!profiles_link.join("daemon.json").exists());
    assert!(!profiles_link.join("missing-dir").exists());
}

#[cfg(unix)]
#[test]
fn init_allows_symlinked_ancestors_above_existing_target_parent() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    std::fs::create_dir_all(real.join("proj")).unwrap();
    symlink(&real, tmp.path().join("home")).unwrap();
    let out = daemon(
        tmp.path(),
        &[
            "--init",
            "--config",
            "home/proj/daemon.json",
            "--profiles",
            "home/proj/profiles",
        ],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(real.join("proj/daemon.json").is_file());
    assert!(real.join("proj/profiles/default.json").is_file());
    let out = daemon(
        tmp.path(),
        &["--config", "home/proj/daemon.json", "--validate"],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("profiles dir: home/proj/profiles"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn init_adds_starter_beside_existing_valid_profiles() {
    let tmp = tempfile::tempdir().unwrap();

    let empty_dir = tmp.path().join("empty-profiles-dir");
    std::fs::create_dir_all(empty_dir.join("profiles")).unwrap();
    let out = daemon(&empty_dir, &["--init"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let out = daemon(&empty_dir, &["--validate"]);
    assert!(out.status.success(), "{}", stderr(&out));

    let neighbour_dir = tmp.path().join("neighbour");
    std::fs::create_dir_all(neighbour_dir.join("profiles")).unwrap();
    let neighbour = neighbour_dir.join("profiles/other.json");
    let neighbour_body =
        r#"{"version":1,"profile":{"name":"other","apps":["code"]},"macros":[],"bindings":[]}"#;
    std::fs::write(&neighbour, neighbour_body).unwrap();
    let out = daemon(&neighbour_dir, &["--init"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert_eq!(
        entries(&neighbour_dir),
        vec![
            "daemon.json",
            "profiles",
            "profiles/default.json",
            "profiles/other.json"
        ]
    );
    assert_eq!(
        std::fs::read(&neighbour).unwrap(),
        neighbour_body.as_bytes()
    );
    let out = daemon(&neighbour_dir, &["--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(text.contains("default profile: default"), "{text}");
    assert!(text.contains("other"), "{text}");
    assert!(text.contains("apps=code"), "{text}");
    let out = daemon(&neighbour_dir, &["--explain-app", "/usr/bin/code"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("selected profile: other"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn init_uses_explicit_config_and_profiles_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();

    let out = daemon(
        &work,
        &[
            "--init",
            "--config",
            "custom/daemon.json",
            "--profiles",
            "cfg/profiles",
        ],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("created custom/daemon.json"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("created cfg/profiles/default.json"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out)
            .contains("run `macro-daemon --config custom/daemon.json --validate` to inspect it"),
        "{}",
        stdout(&out)
    );
    let config: Value =
        serde_json::from_slice(&std::fs::read(work.join("custom/daemon.json")).unwrap()).unwrap();
    assert_eq!(config["profiles_dir"], "cfg/profiles");

    let out = daemon(&work, &["--config", "custom/daemon.json", "--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("profiles dir: cfg/profiles"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("default profile: default"),
        "{}",
        stdout(&out)
    );

    let out = daemon(
        &work,
        &[
            "--config",
            "custom/daemon.json",
            "--trace",
            "default:m-hold-e",
        ],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("single_run_ms=400"),
        "{}",
        stdout(&out)
    );

    let before = files(&work);
    let out = daemon(
        &work,
        &[
            "--init",
            "--config",
            "custom/daemon.json",
            "--profiles",
            "cfg/profiles",
        ],
    );
    assert!(!out.status.success());
    assert_eq!(
        files(&work),
        before,
        "rerun with explicit paths preserves both files"
    );

    let abs_work = tmp.path().join("abs");
    std::fs::create_dir(&abs_work).unwrap();
    let abs_config = abs_work.join("daemon.json");
    let abs_profiles = abs_work.join("profiles");
    let config_arg = abs_config.display().to_string();
    let profiles_arg = abs_profiles.display().to_string();
    let out = daemon(
        tmp.path(),
        &[
            "--init",
            "--config",
            &config_arg,
            "--profiles",
            &profiles_arg,
        ],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains(&format!(
            "run `macro-daemon --config {config_arg} --validate` to inspect it"
        )),
        "{}",
        stdout(&out)
    );
    let config: Value = serde_json::from_slice(&std::fs::read(&abs_config).unwrap()).unwrap();
    assert_eq!(config["profiles_dir"], profiles_arg);

    let out = daemon(tmp.path(), &["--config", &config_arg, "--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(
        stdout(&out).contains("default profile: default"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn init_rejects_conflicting_layouts_modes_and_existing_broken_config() {
    let tmp = tempfile::tempdir().unwrap();

    let profiles_file = tmp.path().join("profiles-file");
    std::fs::create_dir(&profiles_file).unwrap();
    std::fs::write(profiles_file.join("profiles"), "occupied").unwrap();
    let out = daemon(&profiles_file, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(
        text.contains("profiles directory `profiles` exists and is not a directory"),
        "{text}"
    );
    assert_eq!(
        files(&profiles_file),
        BTreeMap::from([("profiles".to_string(), b"occupied".to_vec())])
    );

    let broken = tmp.path().join("broken");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join("daemon.json"), "{ not json").unwrap();
    let out = daemon(&broken, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("refusing to overwrite existing"), "{text}");
    assert!(!text.contains("parsing daemon config"), "{text}");
    assert_eq!(entries(&broken), vec!["daemon.json"]);
    assert_eq!(
        std::fs::read(broken.join("daemon.json")).unwrap(),
        b"{ not json"
    );

    let duplicate = tmp.path().join("duplicate");
    std::fs::create_dir_all(duplicate.join("profiles")).unwrap();
    let neighbour = duplicate.join("profiles/other.json");
    let other = r#"{"version":1,"profile":{"name":"default","apps":[]},"macros":[],"bindings":[]}"#;
    std::fs::write(&neighbour, other).unwrap();
    let before = files(&duplicate);
    let out = daemon(&duplicate, &["--init"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("duplicate profile name `default`"), "{text}");
    assert!(text.contains("other.json"), "{text}");
    assert_eq!(files(&duplicate), before);
    assert_eq!(entries(&duplicate), vec!["profiles", "profiles/other.json"]);

    let alias = tmp.path().join("alias");
    std::fs::create_dir(&alias).unwrap();
    let out = daemon(
        &alias,
        &[
            "--init",
            "--config",
            "./profiles/default.json",
            "--profiles",
            "profiles",
        ],
    );
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("resolve to the same file"), "{text}");
    assert!(entries(&alias).is_empty(), "{:?}", entries(&alias));

    let inside = tmp.path().join("inside");
    std::fs::create_dir(&inside).unwrap();
    let out = daemon(
        &inside,
        &[
            "--init",
            "--config",
            "profiles/daemon.json",
            "--profiles",
            "profiles",
        ],
    );
    assert!(
        !out.status.success(),
        "config inside profiles dir must not leave a broken set"
    );
    assert!(entries(&inside).is_empty(), "{:?}", entries(&inside));

    let modes = tmp.path().join("modes");
    std::fs::create_dir(&modes).unwrap();
    for args in [
        &["--init", "--validate"][..],
        &["--init", "--doctor"][..],
        &["--init", "--dry-run"][..],
        &["--init", "--list-devices"][..],
        &["--init", "--trace", "default:m-hold-e"][..],
        &["--init", "--explain-app", "/bin/sh"][..],
        &["--init", "-d", "/dev/null"][..],
    ] {
        let out = daemon(&modes, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={args:?} stderr={}",
            stderr(&out)
        );
        assert!(entries(&modes).is_empty(), "args={args:?} wrote files");
    }
}
