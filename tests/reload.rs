//! Focused-app selection precedence and SIGHUP reload behavior with simulated focus/input.
use std::path::{Path, PathBuf};
use std::process::Command;

use macro_daemon::config::{match_rule, path_matches, FallbackReason, MatchKind, ProfileSet};
use macro_daemon::keymap::Keymap;
use macro_daemon::runtime::{ConfigSource, RestartOnly, RuntimeState};
use macro_daemon::trigger::{InputSample, TRIGGER_KEYBOARD};
use serde_json::{json, Value};

const HID_F5: u16 = 62;
const HID_F6: u16 = 63;
const HID_F7: u16 = 64;
const HID_F11: u16 = 68;
const HID_F12: u16 = 69;

fn keymap() -> Keymap {
    Keymap::load_embedded().unwrap()
}

fn profile(name: &str, apps: &[&str], hid: u16, macro_id: &str, event_code: u16) -> Value {
    json!({
        "version": 1,
        "profile": {"name": name, "apps": apps},
        "macros": [{
            "id": macro_id,
            "name": macro_id,
            "events": [
                {"type": 2, "page": 1, "code": event_code, "extraData": 1, "timestamp": 0},
                {"type": 2, "page": 1, "code": event_code, "extraData": 0, "timestamp": 0}
            ]
        }],
        "bindings": [{
            "type": "customAction",
            "id": format!("b-{macro_id}"),
            "macro_id": macro_id,
            "trigger_data": {"hidCode": hid, "page": 1, "type": 2, "direction": 1},
            "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
        }]
    })
}

fn daemon_json(profiles_dir: &Path) -> Value {
    json!({
        "devices": [],
        "profiles_dir": profiles_dir.display().to_string(),
        "default_profile": "default",
        "jitter_ms": 0,
        "toggle_hotkey": "KEY_F11",
        "focus_poll_ms": 500,
        "debounce_ms": 5,
        "grab": false
    })
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn write_profile(profiles_dir: &Path, file: &str, value: &Value) {
    std::fs::create_dir_all(profiles_dir).unwrap();
    write_json(&profiles_dir.join(file), value);
}

fn setup(root: &Path, files: &[(&str, Value)]) -> (PathBuf, ConfigSource) {
    let profiles = root.join("profiles");
    for (file, value) in files {
        write_profile(&profiles, file, value);
    }
    let config_path = root.join("daemon.json");
    write_json(&config_path, &daemon_json(&profiles));
    (
        config_path.clone(),
        ConfigSource::new(Some(config_path), None, vec![]),
    )
}

fn press(hid: u16) -> InputSample {
    InputSample {
        page: 1,
        hid_code: hid,
        trigger_type: TRIGGER_KEYBOARD,
        pressed: true,
        direction: 1,
        device: None,
    }
}

fn matched_macro(runtime: &RuntimeState, hid: u16) -> Option<String> {
    let matches = runtime.matching_bindings(&press(hid));
    matches
        .first()
        .and_then(|matched| matched.binding.macro_id.clone())
}

#[test]
fn exact_path_rule_beats_alphabetically_earlier_basename_rule() {
    let dir = tempfile::tempdir().unwrap();
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "m-default", 4),
            ),
            (
                "aaa-first.json",
                profile("aaa-first", &["code"], HID_F6, "m-aaa", 8),
            ),
            (
                "zzz-second.json",
                profile("zzz-second", &["/usr/bin/code"], HID_F7, "m-zzz", 9),
            ),
        ],
    );
    let km = keymap();
    let app = Path::new("/usr/bin/code");
    let runtime = RuntimeState::load(&source, &km, Some(app)).unwrap();

    assert_eq!(runtime.selection.profile, "zzz-second");
    let rule = runtime.selection.rule.as_ref().expect("rule matched");
    assert_eq!(rule.rule, "/usr/bin/code");
    assert_eq!(rule.kind, MatchKind::ExactPath);
    assert!(runtime.selection.rule_label().contains("exact path"));

    let explanation = runtime
        .profiles
        .explain_app(Some(app), &runtime.cfg.default_profile);
    assert_eq!(explanation.matches.len(), 2);
    assert_eq!(explanation.matches[0].profile, "zzz-second");
    assert_eq!(explanation.matches[0].kind, MatchKind::ExactPath);
    assert_eq!(explanation.matches[1].profile, "aaa-first");
    assert_eq!(explanation.matches[1].kind, MatchKind::Basename);

    assert_eq!(matched_macro(&runtime, HID_F7).as_deref(), Some("m-zzz"));
    assert!(matched_macro(&runtime, HID_F6).is_none());

    assert_eq!(
        match_rule("/usr/bin/code", "/opt/code"),
        Some(MatchKind::Basename)
    );
    assert_eq!(match_rule("code", "code"), Some(MatchKind::Basename));
    assert!(path_matches("/usr/bin/code", "/opt/code"));
    assert!(!path_matches("", "/usr/bin/code"));
}

#[test]
fn selection_ties_break_by_profile_name_not_file_order() {
    let dir = tempfile::tempdir().unwrap();
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "m-default", 4),
            ),
            (
                "aa-file.json",
                profile("beta", &["code"], HID_F6, "m-beta", 8),
            ),
            (
                "zz-file.json",
                profile("alpha", &["code"], HID_F7, "m-alpha", 9),
            ),
        ],
    );
    let km = keymap();
    let runtime = RuntimeState::load(&source, &km, Some(Path::new("/usr/bin/code"))).unwrap();
    assert_eq!(runtime.selection.profile, "alpha");

    let dir2 = tempfile::tempdir().unwrap();
    let profiles = dir2.path().join("profiles");
    write_profile(
        &profiles,
        "01.json",
        &profile("zeta", &["/usr/bin/code"], HID_F6, "m-zeta", 8),
    );
    write_profile(
        &profiles,
        "99.json",
        &profile("aaa", &["/usr/bin/code"], HID_F7, "m-aaa", 9),
    );
    write_profile(
        &profiles,
        "default.json",
        &profile("default", &[], HID_F5, "m-default", 4),
    );
    let config_path = dir2.path().join("daemon.json");
    write_json(&config_path, &daemon_json(&profiles));
    let source2 = ConfigSource::new(Some(config_path), None, vec![]);
    let runtime2 = RuntimeState::load(&source2, &km, Some(Path::new("/usr/bin/code"))).unwrap();
    assert_eq!(runtime2.selection.profile, "aaa");
    assert_eq!(
        runtime2.selection.rule.as_ref().unwrap().kind,
        MatchKind::ExactPath
    );
}

#[test]
fn apply_focus_and_reload_reselect_without_focus_change() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "press-a", 4),
            ),
            (
                "editor.json",
                profile("editor", &["code"], HID_F6, "press-b", 8),
            ),
        ],
    );
    let km = keymap();
    let mut runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert_eq!(runtime.selection.profile, "default");
    assert_eq!(
        runtime.selection.fallback,
        Some(FallbackReason::DefaultProfile)
    );

    let focus = Path::new("/usr/bin/code");
    let change = runtime
        .apply_focus(Some(focus))
        .expect("focus changes profile");
    assert!(change.profile_changed());
    assert_eq!(change.previous.profile, "default");
    assert_eq!(change.current.profile, "editor");
    let rule = change.current.rule.as_ref().unwrap();
    assert_eq!(rule.rule, "code");
    assert_eq!(rule.kind, MatchKind::Basename);
    assert_eq!(runtime.selection.rule_label(), "code (basename)");

    assert_eq!(matched_macro(&runtime, HID_F6).as_deref(), Some("press-b"));
    assert!(matched_macro(&runtime, HID_F5).is_none());

    write_profile(
        &profiles,
        "editor.json",
        &profile("editor", &["other"], HID_F6, "press-b", 8),
    );
    assert_eq!(runtime.selection.profile, "editor", "reload not run yet");

    let outcome = runtime.reload(&source, &km, Some(focus)).unwrap();
    assert_eq!(outcome.previous_profile, "editor");
    assert_eq!(outcome.restart_only, Vec::<RestartOnly>::new());
    assert_eq!(outcome.state.selection.profile, "default");
    assert_eq!(
        outcome.state.selection.fallback,
        Some(FallbackReason::DefaultProfile)
    );
    assert_eq!(outcome.state.selection.rule_label(), "default profile");
    runtime = outcome.state;

    assert!(matched_macro(&runtime, HID_F6).is_none());
    assert_eq!(matched_macro(&runtime, HID_F5).as_deref(), Some("press-a"));
}

#[test]
fn reload_applies_live_daemon_settings_and_reports_restart_only_fields() {
    let dir = tempfile::tempdir().unwrap();
    let profiles2 = dir.path().join("profiles2");
    let (_config, source) = setup(
        dir.path(),
        &[("default.json", profile("default", &[], HID_F5, "m-dir1", 4))],
    );
    write_profile(
        &profiles2,
        "other.json",
        &profile("other", &[], HID_F6, "m-dir2", 8),
    );
    let km = keymap();
    let runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert_eq!(runtime.selection.profile, "default");

    let mut next = daemon_json(&profiles2);
    next["default_profile"] = json!("other");
    next["toggle_hotkey"] = json!("KEY_F12");
    next["focus_poll_ms"] = json!(120);
    next["debounce_ms"] = json!(20);
    next["jitter_ms"] = json!(7);
    next["devices"] = json!(["/dev/input/event9"]);
    next["grab"] = json!(true);
    write_json(&dir.path().join("daemon.json"), &next);

    let outcome = runtime.reload(&source, &km, None).unwrap();
    assert_eq!(
        outcome.restart_only,
        vec![RestartOnly::Devices, RestartOnly::Grab]
    );
    let state = outcome.state;
    assert_eq!(state.cfg.profiles_dir, profiles2);
    assert_eq!(state.cfg.default_profile, "other");
    assert_eq!(state.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
    assert_eq!(state.cfg.focus_poll_ms, 120);
    assert_eq!(state.cfg.debounce_ms, 20);
    assert_eq!(state.cfg.jitter_ms, 7);
    assert!(state.cfg.devices.is_empty(), "devices stay startup-only");
    assert!(!state.cfg.grab, "grab stays startup-only");
    assert_eq!(state.hotkey, km.hotkey_hid("KEY_F12"));
    assert_eq!(state.selection.profile, "other");
    assert_eq!(
        state.selection.fallback,
        Some(FallbackReason::DefaultProfile)
    );
    assert_eq!(matched_macro(&state, HID_F6).as_deref(), Some("m-dir2"));

    let (page, hid) = state.hotkey.unwrap();
    assert!(!press(HID_F11).is_hotkey(page, hid));
    assert!(press(HID_F12).is_hotkey(page, hid));

    let mut fixed = next.clone();
    fixed["devices"] = json!([]);
    fixed["grab"] = json!(false);
    write_json(&dir.path().join("daemon.json"), &fixed);
    let outcome = state.reload(&source, &km, None).unwrap();
    assert!(outcome.restart_only.is_empty());
    assert!(outcome.state.cfg.devices.is_empty());
    assert!(!outcome.state.cfg.grab);
}

#[test]
fn reload_failures_retain_previous_working_state() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let config_path = dir.path().join("daemon.json");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "press-a", 4),
            ),
            (
                "editor.json",
                profile("editor", &["code"], HID_F6, "press-b", 8),
            ),
        ],
    );
    let km = keymap();
    let focus = Path::new("/usr/bin/code");
    let runtime = RuntimeState::load(&source, &km, Some(focus)).unwrap();

    let assert_working = |runtime: &RuntimeState| {
        assert_eq!(runtime.selection.profile, "editor");
        assert_eq!(runtime.selection.rule_label(), "code (basename)");
        assert_eq!(runtime.cfg.default_profile, "default");
        assert_eq!(runtime.cfg.focus_poll_ms, 500);
        assert_eq!(runtime.hotkey, km.hotkey_hid("KEY_F11"));
        assert_eq!(matched_macro(runtime, HID_F6).as_deref(), Some("press-b"));
        assert!(matched_macro(runtime, HID_F5).is_none());
    };

    let original_daemon = daemon_json(&profiles);
    let original_editor = profile("editor", &["code"], HID_F6, "press-b", 8);

    std::fs::write(&config_path, "{ not json").unwrap();
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("daemon.json"), "{err}");
    assert_working(&runtime);

    let mut unknown = original_daemon.clone();
    unknown["unknown_key"] = json!(true);
    write_json(&config_path, &unknown);
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("unknown_key"), "{err}");
    assert!(err.contains("allowed fields"), "{err}");
    assert_working(&runtime);

    let mut bad_hotkey = original_daemon.clone();
    bad_hotkey["toggle_hotkey"] = json!("KEY_NOPE");
    write_json(&config_path, &bad_hotkey);
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("toggle_hotkey"), "{err}");
    assert!(err.contains("KEY_NOPE"), "{err}");
    assert_working(&runtime);

    write_json(&config_path, &original_daemon);
    std::fs::write(profiles.join("editor.json"), "{ broken").unwrap();
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("editor.json"), "{err}");
    assert_working(&runtime);

    write_profile(&profiles, "editor.json", &original_editor);
    write_profile(
        &profiles,
        "dup.json",
        &profile("default", &[], HID_F5, "m-dup", 4),
    );
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("duplicate profile name"), "{err}");
    assert!(err.contains("default.json"), "{err}");
    assert!(err.contains("dup.json"), "{err}");
    assert_working(&runtime);
    std::fs::remove_file(profiles.join("dup.json")).unwrap();

    let mut passthrough = original_editor.clone();
    passthrough["bindings"][0]["is_passthrough"] = json!(true);
    write_profile(&profiles, "editor.json", &passthrough);
    let mut grab = original_daemon.clone();
    grab["grab"] = json!(true);
    write_json(&config_path, &grab);
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("grab"), "{err}");
    assert!(err.contains("is_passthrough"), "{err}");
    assert_working(&runtime);

    write_profile(&profiles, "editor.json", &original_editor);
    let mut missing_dir = original_daemon.clone();
    missing_dir["profiles_dir"] = json!(dir.path().join("missing").display().to_string());
    write_json(&config_path, &missing_dir);
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("loading profiles from"), "{err}");
    assert_working(&runtime);

    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let mut empty_dir = original_daemon.clone();
    empty_dir["profiles_dir"] = json!(empty.display().to_string());
    write_json(&config_path, &empty_dir);
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("no profiles found"), "{err}");
    assert_working(&runtime);

    write_json(&config_path, &original_daemon);
    let outcome = runtime.reload(&source, &km, Some(focus)).unwrap();
    assert_eq!(outcome.state.selection.profile, "editor");
    assert_eq!(
        matched_macro(&outcome.state, HID_F6).as_deref(),
        Some("press-b")
    );
}

#[test]
fn empty_default_profile_keeps_first_profile_explanation() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let config_path = dir.path().join("daemon.json");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "m-default", 4),
            ),
            (
                "editor.json",
                profile("editor", &["code"], HID_F6, "m-editor", 8),
            ),
        ],
    );
    let mut cfg = daemon_json(&profiles);
    cfg["default_profile"] = json!("");
    write_json(&config_path, &cfg);
    let km = keymap();
    let mut runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert_eq!(runtime.selection.profile, "default");
    assert_eq!(
        runtime.selection.fallback,
        Some(FallbackReason::FirstProfile)
    );
    assert!(runtime
        .selection
        .rule_label()
        .contains("default_profile is empty"));

    runtime.apply_focus(Some(Path::new("/usr/bin/code")));
    assert_eq!(runtime.selection.profile, "editor");
    runtime.apply_focus(Some(Path::new("/usr/bin/unmatched")));
    assert_eq!(
        runtime.selection.fallback,
        Some(FallbackReason::FirstProfile)
    );

    let out = Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .current_dir(dir.path())
        .args([
            "--config",
            "daemon.json",
            "--explain-app",
            "/usr/bin/unmatched",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("winning rule: first profile (default_profile is empty)"),
        "{text}"
    );
}

#[test]
fn implicit_config_disappearance_fails_reload_instead_of_resetting_settings() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    write_profile(
        &profiles,
        "default.json",
        &profile("default", &[], HID_F5, "m-default", 4),
    );
    let config_path = dir.path().join("daemon.json");
    let mut cfg = daemon_json(&profiles);
    cfg["toggle_hotkey"] = json!("KEY_F12");
    cfg["jitter_ms"] = json!(7);
    cfg["focus_poll_ms"] = json!(123);
    write_json(&config_path, &cfg);
    let source = ConfigSource {
        config: None,
        default_config: config_path.clone(),
        profiles_override: None,
        devices_override: None,
    };
    let km = keymap();
    let runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert_eq!(runtime.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
    assert_eq!(runtime.cfg.jitter_ms, 7);
    assert_eq!(runtime.hotkey, km.hotkey_hid("KEY_F12"));

    std::fs::remove_file(&config_path).unwrap();
    let err = format!("{:#}", runtime.reload(&source, &km, None).unwrap_err());
    assert!(err.contains("daemon.json"), "{err}");
    assert!(err.contains("disappeared"), "{err}");
    assert_eq!(runtime.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
    assert_eq!(runtime.cfg.jitter_ms, 7);
    assert_eq!(runtime.cfg.focus_poll_ms, 123);

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path().join("missing.json"), &config_path).unwrap();
        let err = format!("{:#}", runtime.reload(&source, &km, None).unwrap_err());
        assert!(err.contains("daemon.json"), "{err}");
        assert_eq!(runtime.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
        std::fs::remove_file(&config_path).unwrap();
    }

    cfg["jitter_ms"] = json!(9);
    write_json(&config_path, &cfg);
    let outcome = runtime.reload(&source, &km, None).unwrap();
    assert_eq!(outcome.state.cfg.jitter_ms, 9);
    assert_eq!(outcome.state.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
}

#[test]
fn implicit_config_appearing_later_becomes_required() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    write_profile(
        &profiles,
        "default.json",
        &profile("default", &[], HID_F5, "m-default", 4),
    );
    let config_path = dir.path().join("daemon.json");
    let source = ConfigSource {
        config: None,
        default_config: config_path.clone(),
        profiles_override: Some(profiles.clone()),
        devices_override: None,
    };
    let km = keymap();
    let runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert!(runtime.cfg.toggle_hotkey.is_none());

    let mut cfg = daemon_json(&profiles);
    cfg["toggle_hotkey"] = json!("KEY_F12");
    cfg["jitter_ms"] = json!(5);
    write_json(&config_path, &cfg);
    let outcome = runtime.reload(&source, &km, None).unwrap();
    assert_eq!(outcome.state.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
    assert_eq!(outcome.state.cfg.jitter_ms, 5);
    assert_eq!(outcome.state.hotkey, km.hotkey_hid("KEY_F12"));

    std::fs::remove_file(&config_path).unwrap();
    let err = format!(
        "{:#}",
        outcome.state.reload(&source, &km, None).unwrap_err()
    );
    assert!(err.contains("disappeared"), "{err}");
    assert_eq!(outcome.state.cfg.toggle_hotkey.as_deref(), Some("KEY_F12"));
    assert_eq!(outcome.state.cfg.jitter_ms, 5);
}

#[test]
fn reload_validates_grab_against_running_value_after_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let config_path = dir.path().join("daemon.json");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "press-a", 4),
            ),
            (
                "editor.json",
                profile("editor", &["code"], HID_F6, "press-b", 8),
            ),
        ],
    );
    let mut cfg = daemon_json(&profiles);
    cfg["grab"] = json!(true);
    write_json(&config_path, &cfg);
    let km = keymap();
    let focus = Path::new("/usr/bin/code");
    let runtime = RuntimeState::load(&source, &km, Some(focus)).unwrap();
    assert!(runtime.cfg.grab);

    let mut passthrough = profile("editor", &["code"], HID_F6, "press-b", 8);
    passthrough["bindings"][0]["is_passthrough"] = json!(true);
    write_profile(&profiles, "editor.json", &passthrough);
    let mut file_cfg = cfg.clone();
    file_cfg["grab"] = json!(false);
    write_json(&config_path, &file_cfg);

    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("grab"), "{err}");
    assert!(err.contains("is_passthrough"), "{err}");
    assert!(
        runtime.cfg.grab,
        "running grab stays true on rejected reload"
    );
    assert_eq!(runtime.selection.profile, "editor");
    assert_eq!(matched_macro(&runtime, HID_F6).as_deref(), Some("press-b"));

    let plain = profile("editor", &["code"], HID_F6, "press-b", 8);
    write_profile(&profiles, "editor.json", &plain);
    let outcome = runtime.reload(&source, &km, Some(focus)).unwrap();
    assert!(
        outcome.state.cfg.grab,
        "restart-only grab keeps running value"
    );
    assert_eq!(outcome.restart_only, vec![RestartOnly::Grab]);
}

#[test]
fn reload_swap_is_atomic_across_config_and_profiles() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let config_path = dir.path().join("daemon.json");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "press-a", 4),
            ),
            (
                "editor.json",
                profile("editor", &["code"], HID_F6, "press-b", 8),
            ),
        ],
    );
    let km = keymap();
    let focus = Path::new("/usr/bin/code");
    let runtime = RuntimeState::load(&source, &km, Some(focus)).unwrap();

    write_profile(
        &profiles,
        "editor.json",
        &profile("editor", &["code"], HID_F7, "press-new", 9),
    );
    let mut bad_config = daemon_json(&profiles);
    bad_config["toggle_hotkey"] = json!("KEY_NOPE");
    write_json(&config_path, &bad_config);
    let err = format!(
        "{:#}",
        runtime.reload(&source, &km, Some(focus)).unwrap_err()
    );
    assert!(err.contains("KEY_NOPE"), "{err}");
    assert_eq!(runtime.selection.profile, "editor");
    assert_eq!(matched_macro(&runtime, HID_F6).as_deref(), Some("press-b"));
    assert!(matched_macro(&runtime, HID_F7).is_none());

    let mut good_config = daemon_json(&profiles);
    good_config["focus_poll_ms"] = json!(250);
    write_json(&config_path, &good_config);
    let outcome = runtime.reload(&source, &km, Some(focus)).unwrap();
    assert_eq!(outcome.state.selection.profile, "editor");
    assert_eq!(outcome.state.cfg.focus_poll_ms, 250);
    assert!(matched_macro(&outcome.state, HID_F6).is_none());
    assert_eq!(
        matched_macro(&outcome.state, HID_F7).as_deref(),
        Some("press-new")
    );
}

#[test]
fn reload_reevaluates_exact_priority_while_focus_stays_fixed() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "m-default", 4),
            ),
            (
                "aaa-first.json",
                profile("aaa-first", &["code"], HID_F6, "m-aaa", 8),
            ),
            (
                "zzz-second.json",
                profile("zzz-second", &["/usr/bin/code"], HID_F7, "m-zzz", 9),
            ),
        ],
    );
    let km = keymap();
    let focus = Path::new("/usr/bin/code");
    let runtime = RuntimeState::load(&source, &km, Some(focus)).unwrap();
    assert_eq!(runtime.selection.profile, "zzz-second");

    write_profile(
        &profiles,
        "mmm-mid.json",
        &profile("mmm-mid", &["/usr/bin/code"], HID_F7, "m-mmm", 9),
    );
    let outcome = runtime.reload(&source, &km, Some(focus)).unwrap();
    assert_eq!(outcome.previous_profile, "zzz-second");
    assert_eq!(outcome.state.selection.profile, "mmm-mid");
    assert_eq!(
        outcome.state.selection.rule.as_ref().unwrap().kind,
        MatchKind::ExactPath
    );
    assert_eq!(
        matched_macro(&outcome.state, HID_F7).as_deref(),
        Some("m-mmm")
    );

    write_profile(
        &profiles,
        "mmm-mid.json",
        &profile("mmm-mid", &["code"], HID_F7, "m-mmm", 9),
    );
    let outcome = outcome.state.reload(&source, &km, Some(focus)).unwrap();
    assert_eq!(outcome.previous_profile, "mmm-mid");
    assert_eq!(outcome.state.selection.profile, "zzz-second");
    assert_eq!(
        outcome.state.selection.rule.as_ref().unwrap().kind,
        MatchKind::ExactPath
    );
    assert_eq!(
        matched_macro(&outcome.state, HID_F7).as_deref(),
        Some("m-zzz")
    );
}

#[test]
fn missing_default_profile_warns_and_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    let config_path = dir.path().join("daemon.json");
    let (_config, source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "m-default", 4),
            ),
            (
                "editor.json",
                profile("editor", &["code"], HID_F6, "m-editor", 8),
            ),
        ],
    );
    let mut cfg = daemon_json(&profiles);
    cfg["default_profile"] = json!("does-not-exist");
    write_json(&config_path, &cfg);
    let km = keymap();
    let runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert_eq!(runtime.selection.profile, "default");
    assert_eq!(
        runtime.selection.fallback,
        Some(FallbackReason::MissingDefaultProfile {
            configured: "does-not-exist".into()
        })
    );
    assert!(runtime.selection.rule_label().contains("does-not-exist"));
    assert!(runtime
        .warnings
        .iter()
        .any(|finding| finding.path == "default_profile"));

    write_json(&config_path, &daemon_json(&profiles));
    let outcome = runtime.reload(&source, &km, None).unwrap();
    assert!(outcome.state.warnings.is_empty());
    assert_eq!(
        outcome.state.selection.fallback,
        Some(FallbackReason::DefaultProfile)
    );
}

#[test]
fn cli_explain_app_reports_winner_and_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let (_config, _source) = setup(
        dir.path(),
        &[
            (
                "default.json",
                profile("default", &[], HID_F5, "m-default", 4),
            ),
            (
                "aaa-first.json",
                profile("aaa-first", &["code"], HID_F6, "m-aaa", 8),
            ),
            (
                "zzz-second.json",
                profile("zzz-second", &["/usr/bin/code"], HID_F7, "m-zzz", 9),
            ),
        ],
    );
    let run = |app: &str| {
        Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
            .current_dir(dir.path())
            .args(["--config", "daemon.json", "--explain-app", app])
            .output()
            .unwrap()
    };

    let out = run("/usr/bin/code");
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("app: /usr/bin/code"), "{text}");
    assert!(text.contains("selected profile: zzz-second"), "{text}");
    assert!(
        text.contains("winning rule: /usr/bin/code (exact path)"),
        "{text}"
    );
    let exact = text
        .find("  zzz-second: /usr/bin/code (exact path)")
        .unwrap();
    let basename = text.find("  aaa-first: code (basename)").unwrap();
    assert!(exact < basename, "exact path must be listed first:\n{text}");

    let out = run("/usr/bin/unmatched");
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("selected profile: default"), "{text}");
    assert!(text.contains("winning rule: default profile"), "{text}");
    assert!(text.contains("matching rules: none"), "{text}");

    let out = run("code");
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("selected profile: aaa-first"), "{text}");
    assert!(text.contains("winning rule: code (basename)"), "{text}");
}

#[test]
fn cli_profiles_and_device_overrides_survive_reload() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    write_profile(
        &profiles,
        "default.json",
        &profile("default", &[], HID_F5, "m-default", 4),
    );
    let config_path = dir.path().join("daemon.json");
    let mut cfg = daemon_json(&dir.path().join("configured-profiles"));
    cfg["devices"] = json!(["/dev/input/from-file"]);
    write_json(&config_path, &cfg);
    let override_devices = vec![PathBuf::from("/dev/input/from-cli")];
    let source = ConfigSource::new(
        Some(config_path.clone()),
        Some(profiles.clone()),
        override_devices.clone(),
    );
    let km = keymap();
    let runtime = RuntimeState::load(&source, &km, None).unwrap();
    assert_eq!(runtime.cfg.profiles_dir, profiles);
    assert_eq!(runtime.cfg.devices, override_devices);

    let mut next = daemon_json(&dir.path().join("other-profiles"));
    next["devices"] = json!(["/dev/input/other-file"]);
    write_json(&config_path, &next);
    let outcome = runtime.reload(&source, &km, None).unwrap();
    assert_eq!(outcome.state.cfg.profiles_dir, profiles);
    assert_eq!(outcome.state.cfg.devices, override_devices);
    assert!(outcome.restart_only.is_empty());
    assert_eq!(outcome.state.selection.profile, "default");
}

#[test]
fn profile_set_explain_matches_old_select_for_on_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    write_profile(&profiles, "b.json", &profile("b", &[], HID_F5, "m-b", 4));
    write_profile(&profiles, "a.json", &profile("a", &[], HID_F6, "m-a", 8));
    let set = ProfileSet::load_dir(&profiles).unwrap();
    assert_eq!(set.select_for(None, ""), "a");
    assert_eq!(set.select_for(None, "b"), "b");
    assert_eq!(set.select_for(None, "missing"), "a");
}
