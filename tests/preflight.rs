//! Shared preflight behavior across the library, CLI, and MCP surfaces.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use macro_daemon::config::{DaemonConfig, ProfileFile, ProfileSet, RecordingOptions};
use macro_daemon::keymap::Keymap;
use macro_daemon::preflight;
use serde_json::{json, Value};

fn base_profile() -> Value {
    json!({
        "version": 1,
        "profile": {"name": "default", "apps": []},
        "macros": [{
            "id": "m-e",
            "name": "hold-e",
            "events": [
                {"type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0},
                {"type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0},
                {"type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0}
            ]
        }],
        "bindings": [{
            "type": "customAction",
            "id": "b-kp4",
            "macro_id": "m-e",
            "trigger_data": {"hidCode": 92, "page": 1, "type": 2, "direction": 1},
            "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
        }]
    })
}

fn base_daemon() -> Value {
    json!({
        "devices": [],
        "profiles_dir": "profiles",
        "default_profile": "default",
        "toggle_hotkey": "KEY_F11",
        "grab": false
    })
}

fn write_case(root: &Path, profile: &Value, daemon: &Value) -> PathBuf {
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/default.json"),
        serde_json::to_string_pretty(profile).unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.join("daemon.json"),
        serde_json::to_string_pretty(daemon).unwrap(),
    )
    .unwrap();
    root.to_path_buf()
}

fn daemon_cmd(case: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .current_dir(case)
        .arg("--config")
        .arg("daemon.json")
        .args(args)
        .output()
        .expect("macro-daemon runs")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn mcp_call(tool: &str, arguments: Value) -> Value {
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_macro-mcp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("macro-mcp starts");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        writeln!(stdin, "{message}").unwrap();
    }
    let output = child.wait_with_output().expect("macro-mcp exits");
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_else(|| {
            panic!(
                "no response; stderr={}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let response: Value = serde_json::from_str(line).expect("JSON-RPC response");
    response["result"].clone()
}

fn tool_text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing tool text: {result}"))
        .to_string()
}

#[test]
fn daemon_config_rejects_unknown_fields_with_path_and_suggestion() {
    let err = preflight::parse_daemon_config(
        r#"{"profiles_dir":"profiles","default_profil":"default","unknown_key":true}"#,
    )
    .unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("default_profil"), "{text}");
    assert!(text.contains("did you mean `default_profile`"), "{text}");
    assert!(text.contains("unknown_key"), "{text}");
    assert!(text.contains("allowed fields"), "{text}");

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("daemon.json");
    std::fs::write(&path, r#"{"default_profil":"default"}"#).unwrap();
    let err = DaemonConfig::load(&path).unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("daemon.json"), "{text}");
    assert!(text.contains("default_profil"), "{text}");
}

#[test]
fn profile_rejects_unsupported_chord_tap_hold_layer_and_device_fields() {
    let mut chord = base_profile();
    chord["bindings"][0]["trigger_data"]["hidCode"] = json!(25);
    chord["bindings"][0]["chord"] = json!({"keys": [224, 25]});
    let err = preflight::parse_profile(&chord.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].chord"), "{err}");
    assert!(
        err.contains("multi-key chords are not implemented"),
        "{err}"
    );

    let mut taphold = base_profile();
    taphold["bindings"][0]["trigger_data"]["hidCode"] = json!(57);
    taphold["bindings"][0]["trigger_data"]["tapping_term_ms"] = json!(400);
    taphold["bindings"][0]["trigger_data"]["tap"] = json!({"hidCode": 41});
    taphold["bindings"][0]["trigger_data"]["hold"] = json!({"hidCode": 224});
    let err = preflight::parse_profile(&taphold.to_string())
        .unwrap_err()
        .to_string();
    for path in [
        "bindings[0].trigger_data.tapping_term_ms",
        "bindings[0].trigger_data.tap",
        "bindings[0].trigger_data.hold",
    ] {
        assert!(err.contains(path), "missing {path}: {err}");
    }
    assert!(
        err.contains("tap-hold triggers are not implemented"),
        "{err}"
    );

    let mut layer = base_profile();
    layer["bindings"][0]["layer"] = json!("nav");
    layer["layers"] = json!({"nav": {"bindings": []}});
    let err = preflight::parse_profile(&layer.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].layer"), "{err}");
    assert!(err.contains("layers: unsupported field `layers`"), "{err}");
    assert!(err.contains("layers are not implemented"), "{err}");

    let mut device = base_profile();
    device["bindings"][0]["device"] = json!("Keyboard B");
    let err = preflight::parse_profile(&device.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].device"), "{err}");
    assert!(
        err.contains("device-scoped bindings are not implemented"),
        "{err}"
    );
}

#[test]
fn unknown_profile_fields_report_paths_and_preserve_supported_metadata() {
    let mut unknown = base_profile();
    unknown["top_level_extra"] = json!(true);
    unknown["profile"]["mystery"] = json!("x");
    unknown["macros"][0]["mystery"] = json!(1);
    unknown["macros"][0]["events"][0]["mystery"] = json!(2);
    unknown["macros"][0]["recordingOptions"] = json!({"timeout": 120, "extra": 1});
    unknown["bindings"][0]["mystery"] = json!(3);
    unknown["bindings"][0]["trigger_data"]["mystery"] = json!(4);
    unknown["bindings"][0]["playback_options_data"]["mystery"] = json!(5);
    unknown["bindings"][0]["transparent_macro_data"] =
        json!({"hidCode": 8, "page": 1, "type": 2, "mystery": 6});
    let err = preflight::parse_profile(&unknown.to_string())
        .unwrap_err()
        .to_string();
    for path in [
        "top_level_extra",
        "profile.mystery",
        "macros[0].mystery",
        "macros[0].recordingOptions.extra",
        "macros[0].events[0].mystery",
        "bindings[0].mystery",
        "bindings[0].trigger_data.mystery",
        "bindings[0].playback_options_data.mystery",
        "bindings[0].transparent_macro_data.mystery",
    ] {
        assert!(err.contains(path), "missing {path}: {err}");
    }
    assert!(err.contains("recordingOptions"), "{err}");
    assert!(
        err.contains("config_id"),
        "allowed list names metadata fields: {err}"
    );

    let mut typo = base_profile();
    typo["bindings"][0]["trigger_data"] =
        json!({"hid_code": 92, "page": 1, "type": 2, "direction": 1});
    let err = preflight::parse_profile(&typo.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.hid_code"), "{err}");
    assert!(err.contains("did you mean `hidCode`"), "{err}");

    let mut metadata = base_profile();
    metadata["profile"]["apps"] = json!(["code"]);
    metadata["macros"][0]["recordingOptions"] = json!({"timeout": 120});
    metadata["macros"][0]["cloud_last_updated_at"] = json!("2026-01-01T00:00:00Z");
    metadata["macros"][0]["is_new"] = json!(1);
    metadata["bindings"][0]["config_id"] = json!("cfg-1");
    metadata["bindings"][0]["os_macro_type"] = json!("none");
    metadata["bindings"][0]["is_passthrough"] = json!(true);
    metadata["bindings"].as_array_mut().unwrap().push(json!({
        "type": "transparentMacro",
        "id": "b-transparent",
        "trigger_data": {"hidCode": 62, "page": 1, "type": 2, "direction": 1},
        "transparent_macro_data": {"hidCode": 8, "page": 1, "type": 2}
    }));
    let file = preflight::parse_profile(&metadata.to_string()).expect("metadata profile validates");
    assert_eq!(file.profile.apps, vec!["code".to_string()]);
    assert_eq!(
        file.macros[0].recording_options,
        Some(RecordingOptions { timeout: 120 })
    );
    assert_eq!(file.macros[0].cloud_last_updated_at, "2026-01-01T00:00:00Z");
    assert_eq!(file.macros[0].is_new, 1);
    assert_eq!(file.bindings[0].config_id.as_deref(), Some("cfg-1"));
    assert_eq!(file.bindings[0].os_macro_type, "none");
    assert!(file.bindings[0].is_passthrough);
    assert!(file.bindings[1].transparent_macro_data.is_some());

    let roundtrip = serde_json::to_string_pretty(&file).unwrap();
    let reparsed = preflight::parse_profile(&roundtrip).expect("roundtrip validates");
    assert_eq!(reparsed.macros, file.macros);
    assert_eq!(reparsed.bindings, file.bindings);
    let value: Value = serde_json::from_str(&roundtrip).unwrap();
    assert_eq!(value["macros"][0]["recordingOptions"]["timeout"], 120);
    assert_eq!(
        value["macros"][0]["cloud_last_updated_at"],
        "2026-01-01T00:00:00Z"
    );
    assert_eq!(value["macros"][0]["is_new"], 1);
    assert_eq!(value["bindings"][0]["config_id"], "cfg-1");
    assert_eq!(value["bindings"][0]["os_macro_type"], "none");
    assert_eq!(value["profile"]["apps"][0], "code");
}

#[test]
fn semantic_errors_name_field_paths_on_all_profile_surfaces() {
    let mut bad = base_profile();
    bad["version"] = json!(2);
    bad["macros"].as_array_mut().unwrap().push(json!({
        "id": "m-e", "name": "duplicate", "events": []
    }));
    bad["bindings"][0]["macro_id"] = json!("m-gone");
    bad["bindings"].as_array_mut().unwrap().push(json!({
        "type": "customAction",
        "id": "b-missing",
        "trigger_data": {"hidCode": 4, "page": 1, "type": 2, "direction": 1}
    }));
    let text = bad.to_string();
    let err = preflight::parse_profile(&text).unwrap_err().to_string();
    for needle in [
        "version: unsupported config version 2",
        "macros[1].id: duplicate macro id `m-e`",
        "bindings[0].macro_id: references missing macro `m-gone`",
        "bindings[1].macro_id: customAction binding without macro_id",
    ] {
        assert!(err.contains(needle), "missing {needle}: {err}");
    }
    let file: ProfileFile = serde_json::from_str(&text).unwrap();
    let err = file.validate().unwrap_err().to_string();
    assert!(err.contains("bindings[0].macro_id"), "{err}");
    assert!(err.contains("bindings[1].macro_id"), "{err}");
}

#[test]
fn daemon_checks_reject_unknown_hotkey_and_grab_passthrough_with_paths() {
    let keymap = Keymap::load_embedded().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("default.json"),
        serde_json::to_string_pretty(&base_profile()).unwrap(),
    )
    .unwrap();
    let profiles = ProfileSet::load_dir(&dir).unwrap();

    let mut bad_hotkey: DaemonConfig = serde_json::from_value(base_daemon()).unwrap();
    bad_hotkey.toggle_hotkey = Some("KEY_NOPE".into());
    bad_hotkey.default_profile = "default".into();
    let err = preflight::check_daemon(&bad_hotkey, &profiles, &keymap)
        .unwrap_err()
        .to_string();
    assert!(err.contains("toggle_hotkey"), "{err}");
    assert!(err.contains("KEY_NOPE"), "{err}");
    assert!(err.contains("use a KEY_* name from keymap.json"), "{err}");

    let mut passthrough = base_profile();
    passthrough["bindings"][0]["is_passthrough"] = json!(true);
    std::fs::write(
        dir.join("default.json"),
        serde_json::to_string_pretty(&passthrough).unwrap(),
    )
    .unwrap();
    let profiles = ProfileSet::load_dir(&dir).unwrap();

    let mut grab: DaemonConfig = serde_json::from_value(base_daemon()).unwrap();
    grab.grab = true;
    let err = preflight::check_daemon(&grab, &profiles, &keymap)
        .unwrap_err()
        .to_string();
    assert!(err.contains("grab: true conflicts"), "{err}");
    assert!(err.contains("bindings[0]"), "{err}");
    assert!(err.contains("is_passthrough"), "{err}");
    assert!(err.contains("set `grab` to false"), "{err}");

    grab.grab = false;
    let check = preflight::check_daemon(&grab, &profiles, &keymap).unwrap();
    assert_eq!(check.hotkey, keymap.hotkey_hid("KEY_F11"));
    assert!(check.warnings.is_empty());

    grab.default_profile = "does-not-exist".into();
    let check = preflight::check_daemon(&grab, &profiles, &keymap).unwrap();
    assert_eq!(check.warnings.len(), 1);
    let warning = check.warnings[0].to_string();
    assert!(warning.contains("default_profile"), "{warning}");
    assert!(warning.contains("does-not-exist"), "{warning}");
    assert!(warning.contains("falling back to `default`"), "{warning}");
}

#[test]
fn cli_validate_matches_startup_and_separates_device_readiness() {
    let tmp = tempfile::tempdir().unwrap();
    let valid = write_case(&tmp.path().join("valid"), &base_profile(), &base_daemon());

    let out = daemon_cmd(
        &valid,
        &["--validate", "--device", "/definitely/missing/event0"],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(text.contains("default profile: default"), "{text}");
    assert!(
        text.contains("device readiness (separate from file validity)"),
        "{text}"
    );
    assert!(text.contains("triggers: not ready"), "{text}");
    assert!(text.contains("/definitely/missing/event0"), "{text}");

    let out = daemon_cmd(
        &valid,
        &["--doctor", "--device", "/definitely/missing/event0"],
    );
    assert!(!out.status.success(), "doctor must fail without hardware");
    let text = stdout(&out);
    assert!(text.contains("config: OK"), "{text}");
    assert!(text.contains("device readiness:"), "{text}");
    assert!(text.contains("triggers: not ready"), "{text}");
    assert!(text.contains("/definitely/missing/event0"), "{text}");

    let mut bad_hotkey = base_daemon();
    bad_hotkey["toggle_hotkey"] = json!("KEY_NOPE");
    let case = write_case(&tmp.path().join("badhotkey"), &base_profile(), &bad_hotkey);
    for args in [&["--validate"][..], &["--dry-run"][..]] {
        let out = daemon_cmd(&case, args);
        assert!(!out.status.success(), "args={args:?}");
        let text = stderr(&out);
        assert!(text.contains("toggle_hotkey"), "{text}");
        assert!(text.contains("KEY_NOPE"), "{text}");
        assert!(text.contains("use a KEY_* name from keymap.json"), "{text}");
    }

    let mut grab = base_daemon();
    grab["grab"] = json!(true);
    let mut passthrough = base_profile();
    passthrough["bindings"][0]["is_passthrough"] = json!(true);
    let case = write_case(&tmp.path().join("grab"), &passthrough, &grab);
    for args in [&["--validate"][..], &["--dry-run"][..]] {
        let out = daemon_cmd(&case, args);
        assert!(!out.status.success(), "args={args:?}");
        let text = stderr(&out);
        assert!(text.contains("grab: true conflicts"), "{text}");
        assert!(text.contains("bindings[0]"), "{text}");
        assert!(text.contains("is_passthrough"), "{text}");
    }

    let mut chord = base_profile();
    chord["bindings"][0]["chord"] = json!({"keys": [224, 25]});
    let case = write_case(&tmp.path().join("chord"), &chord, &base_daemon());
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("bindings[0].chord"), "{text}");
    assert!(
        text.contains("multi-key chords are not implemented"),
        "{text}"
    );

    let mut unknown = base_daemon();
    unknown.as_object_mut().unwrap().remove("default_profile");
    unknown["default_profil"] = json!("default");
    unknown["unknown_key"] = json!(true);
    let case = write_case(&tmp.path().join("unknown"), &base_profile(), &unknown);
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("default_profil"), "{text}");
    assert!(text.contains("did you mean `default_profile`"), "{text}");
    assert!(text.contains("unknown_key"), "{text}");

    let mut metadata = base_profile();
    metadata["macros"][0]["recordingOptions"] = json!({"timeout": 120});
    let case = write_case(&tmp.path().join("metadata"), &metadata, &base_daemon());
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert!(stdout(&out).contains("default profile: default"));
}

#[test]
fn mcp_validate_and_bind_hold_use_shared_preflight() {
    let tmp = tempfile::tempdir().unwrap();

    let mut chord = base_profile();
    chord["bindings"][0]["chord"] = json!({"keys": [224, 25]});
    let chord_dir = tmp.path().join("chord");
    write_case(&chord_dir, &chord, &base_daemon());
    let result = mcp_call(
        "validate",
        json!({"profiles_dir": chord_dir.join("profiles").display().to_string()}),
    );
    assert_eq!(result["isError"], true, "{result}");
    let text = tool_text(&result);
    assert!(text.contains("bindings[0].chord"), "{text}");
    assert!(
        text.contains("multi-key chords are not implemented"),
        "{text}"
    );

    let valid_dir = write_case(&tmp.path().join("valid"), &base_profile(), &base_daemon());
    let result = mcp_call(
        "validate",
        json!({"profiles_dir": valid_dir.join("profiles").display().to_string()}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let body: Value = serde_json::from_str(&tool_text(&result)).unwrap();
    assert_eq!(body["ok"], true, "{body}");

    let existing = chord_dir.join("profiles/default.json");
    let before = std::fs::read(&existing).unwrap();
    let result = mcp_call(
        "bind_hold",
        json!({
            "profiles_dir": chord_dir.join("profiles").display().to_string(),
            "profile": "default",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400
        }),
    );
    assert_eq!(result["isError"], true, "{result}");
    let text = tool_text(&result);
    assert!(text.contains("bindings[0].chord"), "{text}");
    assert_eq!(
        std::fs::read(&existing).unwrap(),
        before,
        "file must stay byte-identical"
    );

    let mut metadata = base_profile();
    metadata["profile"]["apps"] = json!(["code"]);
    metadata["macros"][0]["recordingOptions"] = json!({"timeout": 120});
    metadata["macros"][0]["cloud_last_updated_at"] = json!("2026-01-01T00:00:00Z");
    metadata["macros"][0]["is_new"] = json!(1);
    metadata["bindings"][0]["config_id"] = json!("cfg-1");
    metadata["bindings"][0]["os_macro_type"] = json!("none");
    metadata["bindings"][0]["is_passthrough"] = json!(true);
    let metadata_dir = write_case(&tmp.path().join("metadata"), &metadata, &base_daemon());
    let result = mcp_call(
        "bind_hold",
        json!({
            "profiles_dir": metadata_dir.join("profiles").display().to_string(),
            "profile": "default",
            "trigger": "F6",
            "hold_key": "E",
            "hold_ms": 250
        }),
    );
    assert_eq!(result["isError"], false, "{}", tool_text(&result));
    let path = metadata_dir.join("profiles/default.json");
    let written = preflight::parse_profile(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written.profile.apps, vec!["code".to_string()]);
    let original = written.macros.iter().find(|m| m.id == "m-e").unwrap();
    assert_eq!(
        original.recording_options,
        Some(RecordingOptions { timeout: 120 })
    );
    assert_eq!(original.cloud_last_updated_at, "2026-01-01T00:00:00Z");
    assert_eq!(original.is_new, 1);
    let existing = written
        .bindings
        .iter()
        .find(|binding| binding.id.as_deref() == Some("b-kp4"))
        .unwrap();
    assert_eq!(existing.config_id.as_deref(), Some("cfg-1"));
    assert_eq!(existing.os_macro_type, "none");
    assert!(existing.is_passthrough);
}

#[test]
fn focus_readiness_does_not_gate_daemon_start() {
    use macro_daemon::readiness::{Component, Readiness};
    let ready = Readiness {
        uinput: Component::ready("ok"),
        triggers: Component::ready("ok"),
        focus: Component::not_ready("no probe"),
    };
    assert!(ready.daemon_can_start());
    let no_uinput = Readiness {
        uinput: Component::not_ready("missing"),
        triggers: Component::ready("ok"),
        focus: Component::ready("ok"),
    };
    assert!(!no_uinput.daemon_can_start());
    let no_triggers = Readiness {
        uinput: Component::ready("ok"),
        triggers: Component::not_ready("none"),
        focus: Component::ready("ok"),
    };
    assert!(!no_triggers.daemon_can_start());
}

#[test]
fn doctor_reports_config_fail_when_profile_is_invalid() {
    let tmp = tempfile::tempdir().unwrap();
    let mut chord = base_profile();
    chord["bindings"][0]["chord"] = json!({"keys": [224, 25]});
    let case = write_case(&tmp.path().join("bad"), &chord, &base_daemon());
    let out = daemon_cmd(&case, &["--doctor"]);
    assert!(!out.status.success());
    let text = stdout(&out);
    assert!(text.contains("config: FAIL"), "{text}");
    assert!(text.contains("bindings[0].chord"), "{text}");
}

#[test]
fn bind_hold_previews_and_repairs_dangling_target_without_weakening_neighbours() {
    let tmp = tempfile::tempdir().unwrap();
    let mut dangling = base_profile();
    dangling["macros"] = json!([]);
    let case = write_case(&tmp.path().join("dangling"), &dangling, &base_daemon());
    let profiles = case.join("profiles");
    let path = profiles.join("default.json");
    let before = std::fs::read(&path).unwrap();

    let preview = mcp_call(
        "bind_hold",
        json!({
            "profiles_dir": profiles.display().to_string(),
            "profile": "default",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "replace": true,
            "preview": true
        }),
    );
    assert_eq!(preview["isError"], false, "{}", tool_text(&preview));
    let body: Value = serde_json::from_str(&tool_text(&preview)).unwrap();
    assert_eq!(body["preview"], true, "{body}");
    assert_eq!(body["written"], false, "{body}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "preview leaves file byte-identical"
    );

    let written = mcp_call(
        "bind_hold",
        json!({
            "profiles_dir": profiles.display().to_string(),
            "profile": "default",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "replace": true
        }),
    );
    assert_eq!(written["isError"], false, "{}", tool_text(&written));
    let repaired = preflight::parse_profile(&std::fs::read_to_string(&path).unwrap())
        .expect("repaired profile validates");
    assert!(repaired.macros.iter().any(|m| m.id == "hold-KEY_KP4"));
    assert!(repaired
        .bindings
        .iter()
        .any(|b| b.id.as_deref() == Some("trig-KEY_KP4")));

    let broken = write_case(
        &tmp.path().join("broken-neighbour"),
        &dangling,
        &base_daemon(),
    );
    let bytes = std::fs::read(broken.join("profiles/default.json")).unwrap();
    std::fs::write(broken.join("profiles/neighbour.json"), "{ not json").unwrap();
    let rejected = mcp_call(
        "bind_hold",
        json!({
            "profiles_dir": broken.join("profiles").display().to_string(),
            "profile": "default",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "replace": true
        }),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
    let text = tool_text(&rejected);
    assert!(text.contains("neighbour.json"), "{text}");
    assert_eq!(
        std::fs::read(broken.join("profiles/default.json")).unwrap(),
        bytes,
        "a rejected write leaves every profile byte-identical"
    );
}
