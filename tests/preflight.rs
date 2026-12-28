//! Shared preflight behavior across the library, CLI, and MCP surfaces.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use macro_daemon::config::{DaemonConfig, ProfileFile, ProfileSet, RecordingOptions, TriggerKind};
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

fn key_trigger(hid: u16) -> Value {
    json!({"hidCode": hid, "page": 1, "type": 2, "direction": 1})
}

fn chord_trigger(keys: &[u16], timeout_ms: u32) -> Value {
    json!({
        "kind": "chord",
        "keys": keys
            .iter()
            .map(|hid| json!({"hidCode": hid, "page": 1, "type": 2}))
            .collect::<Vec<_>>(),
        "timeout_ms": timeout_ms
    })
}

fn tap_hold_trigger(tap: Value, hold: Value) -> Value {
    json!({
        "kind": "tap_hold",
        "hidCode": 57,
        "page": 1,
        "type": 2,
        "direction": 1,
        "tapping_term_ms": 400,
        "tap": tap,
        "hold": hold
    })
}

fn tap_hold_binding(id: &str, tap: Value, hold: Value) -> Value {
    json!({
        "type": "customAction",
        "id": id,
        "trigger_data": tap_hold_trigger(tap, hold),
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    })
}

fn binding_with_trigger(id: Option<&str>, trigger: Value) -> Value {
    let mut binding = base_profile()["bindings"][0].clone();
    match id {
        Some(id) => binding["id"] = json!(id),
        None => {
            binding.as_object_mut().unwrap().remove("id");
        }
    }
    binding["trigger_data"] = trigger;
    binding
}

fn warnings_at(root: &Path) -> Vec<String> {
    let keymap = Keymap::load_embedded().unwrap();
    let profiles = ProfileSet::load_dir(&root.join("profiles")).unwrap();
    let cfg: DaemonConfig = serde_json::from_value(base_daemon()).unwrap();
    preflight::check_daemon(&cfg, &profiles, &keymap)
        .unwrap()
        .warnings
        .iter()
        .map(|finding| finding.to_string())
        .collect()
}

fn warnings_for(profile: &Value) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let root = write_case(tmp.path(), profile, &base_daemon());
    warnings_at(&root)
}

#[test]
fn typed_chord_and_tap_hold_profiles_validate_and_roundtrip() {
    let mut chord = base_profile();
    chord["bindings"][0]["trigger_data"] = chord_trigger(&[224, 25], 100);
    let file = preflight::parse_profile(&chord.to_string()).expect("chord profile validates");
    assert_eq!(file.bindings[0].trigger_data.kind(), TriggerKind::Chord);
    let round = serde_json::to_value(&file.bindings[0].trigger_data).unwrap();
    assert_eq!(round["kind"], "chord");
    assert_eq!(round["keys"].as_array().unwrap().len(), 2);
    assert_eq!(round["timeout_ms"], 100);
    let reparsed =
        preflight::parse_profile(&serde_json::to_string(&file).unwrap()).expect("roundtrip");
    assert_eq!(reparsed.bindings, file.bindings);

    let mut key_targets = base_profile();
    key_targets["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    let file =
        preflight::parse_profile(&key_targets.to_string()).expect("tap-hold key targets validate");
    assert_eq!(file.bindings[0].trigger_data.kind(), TriggerKind::TapHold);
    let round = serde_json::to_value(&file.bindings[0].trigger_data).unwrap();
    assert_eq!(round["kind"], "tap_hold");
    assert_eq!(round["hidCode"], 57);
    assert_eq!(round["tapping_term_ms"], 400);
    assert_eq!(round["tap"]["hidCode"], 41);
    assert_eq!(round["hold"]["hidCode"], 224);
    assert!(round.get("key").is_none());

    let mut macro_targets = key_targets.clone();
    macro_targets["macros"].as_array_mut().unwrap().push(json!({
        "id": "m-esc", "name": "esc", "events": [
            {"type": 2, "page": 1, "code": 41, "extraData": 1, "timestamp": 0},
            {"type": 2, "page": 1, "code": 41, "extraData": 0, "timestamp": 0}
        ]
    }));
    macro_targets["macros"].as_array_mut().unwrap().push(json!({
        "id": "m-hold", "name": "hold", "events": [
            {"type": 2, "page": 1, "code": 224, "extraData": 1, "timestamp": 0}
        ]
    }));
    macro_targets["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"macro_id": "m-esc"}),
        json!({"macro_id": "m-hold"}),
    );
    let file = preflight::parse_profile(&macro_targets.to_string())
        .expect("tap-hold macro targets validate");
    let round = serde_json::to_value(&file.bindings[0].trigger_data).unwrap();
    assert_eq!(round["tap"]["macro_id"], "m-esc");
    assert_eq!(round["hold"]["macro_id"], "m-hold");
}

#[test]
fn typed_triggers_reject_missing_targets_bad_ranges_and_conflicts_with_paths() {
    let mut missing_chord = base_profile();
    missing_chord["bindings"][0]["trigger_data"] = chord_trigger(&[224, 25], 100);
    missing_chord["bindings"][0]["macro_id"] = json!("m-gone");
    let err = preflight::parse_profile(&missing_chord.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].macro_id"), "{err}");
    assert!(err.contains("references missing macro `m-gone`"), "{err}");

    let mut missing_targets = base_profile();
    missing_targets["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"macro_id": "m-missing-tap"}),
        json!({"macro_id": "m-missing-hold"}),
    );
    let err = preflight::parse_profile(&missing_targets.to_string())
        .unwrap_err()
        .to_string();
    for needle in [
        "bindings[0].trigger_data.tap.macro_id",
        "references missing macro `m-missing-tap`",
        "bindings[0].trigger_data.hold.macro_id",
        "references missing macro `m-missing-hold`",
    ] {
        assert!(err.contains(needle), "missing {needle}: {err}");
    }

    let mut binding_macro = base_profile();
    binding_macro["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    binding_macro["bindings"][0]["macro_id"] = json!("m-e");
    let err = preflight::parse_profile(&binding_macro.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].macro_id"), "{err}");
    assert!(
        err.contains("defines its own tap and hold targets"),
        "{err}"
    );

    let mut one_key = base_profile();
    one_key["bindings"][0]["trigger_data"] = chord_trigger(&[224], 100);
    let err = preflight::parse_profile(&one_key.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.keys"), "{err}");
    assert!(err.contains("expected 2 to 8"), "{err}");

    let mut timeout = base_profile();
    timeout["bindings"][0]["trigger_data"] = chord_trigger(&[224, 25], 0);
    let err = preflight::parse_profile(&timeout.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.timeout_ms"), "{err}");
    assert!(err.contains("outside 1..=1000"), "{err}");

    let mut duplicate = base_profile();
    duplicate["bindings"][0]["trigger_data"] = chord_trigger(&[224, 224], 100);
    let err = preflight::parse_profile(&duplicate.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.keys[1]"), "{err}");
    assert!(err.contains("duplicate key in chord"), "{err}");

    let mut wheel = base_profile();
    wheel["bindings"][0]["trigger_data"] = json!({
        "kind": "chord",
        "keys": [
            {"hidCode": 0, "page": 0, "type": 1},
            {"hidCode": 25, "page": 1, "type": 2}
        ],
        "timeout_ms": 100
    });
    let err = preflight::parse_profile(&wheel.to_string())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("bindings[0].trigger_data.keys[0].type"),
        "{err}"
    );
    assert!(err.contains("cannot be held"), "{err}");

    let mut term = base_profile();
    term["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    term["bindings"][0]["trigger_data"]["tapping_term_ms"] = json!(0);
    let err = preflight::parse_profile(&term.to_string())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("bindings[0].trigger_data.tapping_term_ms"),
        "{err}"
    );
    assert!(err.contains("outside 1..=5000"), "{err}");

    let mut mixed = base_profile();
    mixed["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"macro_id": "m-e", "hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    let err = preflight::parse_profile(&mixed.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.tap"), "{err}");
    assert!(err.contains("mixes `macro_id` with key fields"), "{err}");

    let mut empty_target = base_profile();
    empty_target["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({}),
    );
    let err = preflight::parse_profile(&empty_target.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.hold"), "{err}");
    assert!(err.contains("empty or missing fields"), "{err}");

    let mut duplicate_tap = base_profile();
    let first = tap_hold_binding(
        "b-caps-1",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    let second = tap_hold_binding(
        "b-caps-2",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    duplicate_tap["bindings"] = json!([first, second]);
    let err = preflight::parse_profile(&duplicate_tap.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[1].trigger_data"), "{err}");
    assert!(err.contains("duplicate tap_hold trigger"), "{err}");

    let mut plain_conflict = base_profile();
    plain_conflict["bindings"][0]["trigger_data"] = key_trigger(57);
    plain_conflict["bindings"]
        .as_array_mut()
        .unwrap()
        .push(tap_hold_binding(
            "b-caps",
            json!({"hidCode": 41, "page": 1, "type": 2}),
            json!({"hidCode": 224, "page": 1, "type": 2}),
        ));
    let err = preflight::parse_profile(&plain_conflict.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data"), "{err}");
    assert!(
        err.contains("single-key trigger conflicts with tap_hold"),
        "{err}"
    );

    let mut chord_conflict = base_profile();
    chord_conflict["bindings"][0]["trigger_data"] = chord_trigger(&[57, 25], 100);
    chord_conflict["bindings"]
        .as_array_mut()
        .unwrap()
        .push(tap_hold_binding(
            "b-caps",
            json!({"hidCode": 41, "page": 1, "type": 2}),
            json!({"hidCode": 224, "page": 1, "type": 2}),
        ));
    let err = preflight::parse_profile(&chord_conflict.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.keys[0]"), "{err}");
    assert!(err.contains("chord key conflicts with tap_hold"), "{err}");
}

#[test]
fn profile_rejects_misplaced_trigger_fields_layer_and_device_with_paths() {
    let mut chord = base_profile();
    chord["bindings"][0]["chord"] = json!({"keys": [224, 25]});
    let err = preflight::parse_profile(&chord.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].chord"), "{err}");
    assert!(err.contains("kind\": \"chord"), "{err}");

    let mut taphold = base_profile();
    taphold["bindings"][0]["trigger_data"]["hidCode"] = json!(57);
    taphold["bindings"][0]["trigger_data"]["tapping_term_ms"] = json!(400);
    taphold["bindings"][0]["trigger_data"]["tap"] = json!({"hidCode": 41, "page": 1, "type": 2});
    taphold["bindings"][0]["trigger_data"]["hold"] = json!({"hidCode": 224, "page": 1, "type": 2});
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
    assert!(err.contains("not valid for a `key` trigger"), "{err}");
    assert!(err.contains("kind `tap_hold`"), "{err}");

    let mut nested_key = base_profile();
    let mut trigger = tap_hold_trigger(
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    let object = trigger.as_object_mut().unwrap();
    for field in ["hidCode", "page", "type", "direction"] {
        object.remove(field);
    }
    object.insert("key".into(), json!({"hidCode": 57, "page": 1, "type": 2}));
    nested_key["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    nested_key["bindings"][0]["trigger_data"] = trigger;
    let err = preflight::parse_profile(&nested_key.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.key"), "{err}");
    assert!(err.contains("not valid for a `tap_hold` trigger"), "{err}");

    let mut missing_fields = base_profile();
    missing_fields["bindings"][0]["trigger_data"] = json!({
        "kind": "chord",
        "keys": [{"hidCode": 224, "page": 1, "type": 2}]
    });
    let err = preflight::parse_profile(&missing_fields.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.timeout_ms"), "{err}");
    assert!(err.contains("missing required field `timeout_ms`"), "{err}");

    let mut unknown_kind = base_profile();
    unknown_kind["bindings"][0]["trigger_data"]["kind"] = json!("combo");
    let err = preflight::parse_profile(&unknown_kind.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.kind"), "{err}");
    assert!(err.contains("unknown trigger kind `combo`"), "{err}");

    let mut misplaced = base_profile();
    misplaced["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    misplaced["bindings"][0]["trigger_data"]["key"] = json!({"hidCode": 57});
    let err = preflight::parse_profile(&misplaced.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.key"), "{err}");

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
    device["bindings"][0]["trigger_data"]["device"] = json!("Keyboard B");
    let err = preflight::parse_profile(&device.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.device"), "{err}");
    assert!(err.contains("unsupported field `device`"), "{err}");
    assert!(err.contains("set `device` on the binding"), "{err}");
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
    chord["bindings"][0]["trigger_data"] = chord_trigger(&[224, 25], 100);
    let case = write_case(&tmp.path().join("chord-valid"), &chord, &base_daemon());
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let text = stdout(&out);
    assert!(text.contains("kind=chord"), "{text}");
    assert!(text.contains("KEY_LEFTCTRL+KEY_V"), "{text}");
    assert!(text.contains("timeout=100ms"), "{text}");

    let mut broken_chord = chord.clone();
    broken_chord["bindings"][0]["macro_id"] = json!("m-gone");
    let case = write_case(
        &tmp.path().join("chord-broken"),
        &broken_chord,
        &base_daemon(),
    );
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("bindings[0].macro_id"), "{text}");
    assert!(text.contains("references missing macro `m-gone`"), "{text}");

    let mut misplaced = base_profile();
    misplaced["bindings"][0]["chord"] = json!({"keys": [224, 25]});
    let case = write_case(
        &tmp.path().join("chord-misplaced"),
        &misplaced,
        &base_daemon(),
    );
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(!out.status.success());
    let text = stderr(&out);
    assert!(text.contains("bindings[0].chord"), "{text}");
    assert!(text.contains("kind\": \"chord"), "{text}");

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
    chord["bindings"][0]["trigger_data"] = chord_trigger(&[224, 25], 100);
    chord["bindings"][0]["macro_id"] = json!("m-gone");
    let chord_dir = tmp.path().join("chord");
    write_case(&chord_dir, &chord, &base_daemon());
    let result = mcp_call(
        "validate",
        json!({"profiles_dir": chord_dir.join("profiles").display().to_string()}),
    );
    assert_eq!(result["isError"], true, "{result}");
    let text = tool_text(&result);
    assert!(text.contains("bindings[0].macro_id"), "{text}");
    assert!(text.contains("references missing macro `m-gone`"), "{text}");

    let valid_dir = write_case(&tmp.path().join("valid"), &base_profile(), &base_daemon());
    let result = mcp_call(
        "validate",
        json!({"profiles_dir": valid_dir.join("profiles").display().to_string()}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let body: Value = serde_json::from_str(&tool_text(&result)).unwrap();
    assert_eq!(body["ok"], true, "{body}");

    let mut tap_hold = base_profile();
    tap_hold["macros"].as_array_mut().unwrap().push(json!({
        "id": "m-esc", "name": "esc", "events": [
            {"type": 2, "page": 1, "code": 41, "extraData": 1, "timestamp": 0},
            {"type": 2, "page": 1, "code": 41, "extraData": 0, "timestamp": 0}
        ]
    }));
    tap_hold["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"macro_id": "m-esc"}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    let tap_hold_dir = write_case(&tmp.path().join("tap-hold"), &tap_hold, &base_daemon());
    let result = mcp_call(
        "validate",
        json!({"profiles_dir": tap_hold_dir.join("profiles").display().to_string()}),
    );
    assert_eq!(result["isError"], false, "{}", tool_text(&result));
    let body: Value = serde_json::from_str(&tool_text(&result)).unwrap();
    assert_eq!(body["ok"], true, "{body}");
    let tap_hold_file = tap_hold_dir.join("profiles/default.json");
    let tap_hold_before = std::fs::read(&tap_hold_file).unwrap();
    let result = mcp_call(
        "bind_hold",
        json!({
            "profiles_dir": tap_hold_dir.join("profiles").display().to_string(),
            "profile": "default",
            "trigger": "CapsLock",
            "hold_key": "E",
            "hold_ms": 400
        }),
    );
    assert_eq!(result["isError"], true, "{result}");
    let text = tool_text(&result);
    assert!(text.contains("binding `b-caps`"), "{text}");
    assert!(text.contains("replace:true"), "{text}");
    assert_eq!(
        std::fs::read(&tap_hold_file).unwrap(),
        tap_hold_before,
        "a conflicting write leaves files byte-identical"
    );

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
    assert!(text.contains("bindings[0].macro_id"), "{text}");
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

#[test]
fn keyboard_trigger_keys_require_page_one_but_targets_allow_page_twelve() {
    let mut chord = base_profile();
    chord["bindings"][0]["trigger_data"] = json!({
        "kind": "chord",
        "keys": [
            {"hidCode": 4, "page": 12, "type": 2},
            {"hidCode": 25, "page": 1, "type": 2}
        ],
        "timeout_ms": 50
    });
    let err = preflight::parse_profile(&chord.to_string())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("bindings[0].trigger_data.keys[0].page"),
        "{err}"
    );
    assert!(
        err.contains("keyboard trigger key requires page 1"),
        "{err}"
    );

    let mut tap_hold = base_profile();
    tap_hold["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 41, "page": 1, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    tap_hold["bindings"][0]["trigger_data"]["page"] = json!(12);
    let err = preflight::parse_profile(&tap_hold.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("bindings[0].trigger_data.page"), "{err}");
    assert!(
        err.contains("keyboard trigger key requires page 1"),
        "{err}"
    );

    let mut target = base_profile();
    target["bindings"][0] = tap_hold_binding(
        "b-caps",
        json!({"hidCode": 48, "page": 12, "type": 2}),
        json!({"hidCode": 224, "page": 1, "type": 2}),
    );
    preflight::parse_profile(&target.to_string())
        .expect("consumer-page keyboard injection targets remain valid");
}

#[test]
fn validation_warns_for_legal_trigger_overlaps_with_both_binding_identities() {
    let mut dup_plain = base_profile();
    dup_plain["bindings"] = json!([
        binding_with_trigger(Some("b-plain-a"), key_trigger(92)),
        binding_with_trigger(Some("b-plain-b"), key_trigger(92)),
    ]);
    preflight::parse_profile(&dup_plain.to_string()).expect("legal overlap still validates");
    let warnings = warnings_for(&dup_plain);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = &warnings[0];
    for needle in [
        "bindings[1].trigger_data",
        "profile `default`",
        "binding `b-plain-a` (bindings[0])",
        "binding `b-plain-b` (bindings[1])",
        "KEY_KP4",
        "both bindings fire together whenever KEY_KP4 fires",
    ] {
        assert!(warning.contains(needle), "missing {needle}: {warning}");
    }

    dup_plain["bindings"][0] = binding_with_trigger(None, key_trigger(92));
    let warnings = warnings_for(&dup_plain);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("binding at bindings[0]"),
        "{}",
        warnings[0]
    );
    assert!(
        warnings[0].contains("binding `b-plain-b` (bindings[1])"),
        "{}",
        warnings[0]
    );

    let mut dup_chord = base_profile();
    dup_chord["bindings"] = json!([
        binding_with_trigger(Some("b-copy-a"), chord_trigger(&[224, 25], 100)),
        binding_with_trigger(Some("b-copy-b"), chord_trigger(&[25, 224], 100)),
    ]);
    preflight::parse_profile(&dup_chord.to_string()).expect("duplicate chord still validates");
    let warnings = warnings_for(&dup_chord);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = &warnings[0];
    for needle in [
        "bindings[1].trigger_data",
        "binding `b-copy-a` (bindings[0])",
        "binding `b-copy-b` (bindings[1])",
        "[KEY_LEFTCTRL+KEY_V]",
        "chord keys match in any order",
        "wins ties",
        "cannot fire",
    ] {
        assert!(warning.contains(needle), "missing {needle}: {warning}");
    }

    dup_chord["bindings"][1]["trigger_data"] = chord_trigger(&[25, 224], 200);
    let warnings = warnings_for(&dup_chord);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("after the earlier 100ms window closes"),
        "{}",
        warnings[0]
    );

    let mut nested = base_profile();
    nested["bindings"] = json!([
        binding_with_trigger(Some("b-short"), chord_trigger(&[224, 25], 100)),
        binding_with_trigger(Some("b-long"), chord_trigger(&[224, 25, 8], 100)),
    ]);
    preflight::parse_profile(&nested.to_string()).expect("nested chords still validate");
    let warnings = warnings_for(&nested);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = &warnings[0];
    for needle in [
        "bindings[1].trigger_data",
        "binding `b-short` (bindings[0])",
        "binding `b-long` (bindings[1])",
        "overlaps",
        "longer chord [KEY_E+KEY_LEFTCTRL+KEY_V] wins",
        "shorter chord [KEY_LEFTCTRL+KEY_V] that completes first fires and blocks the longer chord until a shorter-chord key is released",
        "longer chord can fire alone after the shorter window expires",
    ] {
        assert!(warning.contains(needle), "missing {needle}: {warning}");
    }

    nested["bindings"] = json!([
        binding_with_trigger(Some("b-long"), chord_trigger(&[224, 25, 8], 100)),
        binding_with_trigger(Some("b-short"), chord_trigger(&[224, 25], 100)),
    ]);
    let warnings = warnings_for(&nested);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    let warning = &warnings[0];
    assert!(
        warning.contains("binding `b-short` (bindings[1])"),
        "{warning}"
    );
    assert!(
        warning.contains("binding `b-long` (bindings[0])"),
        "{warning}"
    );
    assert!(
        warning.contains("longer chord [KEY_E+KEY_LEFTCTRL+KEY_V] wins"),
        "{warning}"
    );
}

#[test]
fn validation_does_not_warn_for_intentional_or_disjoint_mappings() {
    let mut plain_member = base_profile();
    plain_member["bindings"] = json!([
        binding_with_trigger(Some("b-v"), key_trigger(25)),
        binding_with_trigger(Some("b-copy"), chord_trigger(&[224, 25], 100)),
    ]);
    preflight::parse_profile(&plain_member.to_string()).expect("plain chord member validates");
    assert!(warnings_for(&plain_member).is_empty());

    let mut tap_targets = base_profile();
    tap_targets["bindings"] = json!([
        tap_hold_binding(
            "b-caps",
            json!({"hidCode": 41, "page": 1, "type": 2}),
            json!({"hidCode": 224, "page": 1, "type": 2})
        ),
        binding_with_trigger(Some("b-esc"), key_trigger(41)),
        binding_with_trigger(Some("b-ctrl"), key_trigger(224)),
    ]);
    preflight::parse_profile(&tap_targets.to_string()).expect("tap-hold targets validate");
    assert!(warnings_for(&tap_targets).is_empty());

    let mut shared_modifier = base_profile();
    shared_modifier["bindings"] = json!([
        binding_with_trigger(Some("b-copy"), chord_trigger(&[224, 25], 100)),
        binding_with_trigger(Some("b-select-all"), chord_trigger(&[224, 4], 100)),
    ]);
    assert!(warnings_for(&shared_modifier).is_empty());

    let mut wheels = base_profile();
    wheels["bindings"] = json!([
        binding_with_trigger(
            Some("b-wheel-down"),
            json!({"hidCode": 0, "page": 0, "type": 1, "direction": 1})
        ),
        binding_with_trigger(
            Some("b-wheel-up"),
            json!({"hidCode": 0, "page": 0, "type": 1, "direction": -1})
        ),
    ]);
    preflight::parse_profile(&wheels.to_string()).expect("wheel triggers validate");
    assert!(
        warnings_for(&wheels).is_empty(),
        "opposite wheel directions are disjoint"
    );
    wheels["bindings"][1]["trigger_data"]["direction"] = json!(1);
    let warnings = warnings_for(&wheels);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("wheel down"), "{}", warnings[0]);
    assert!(
        warnings[0].contains("both bindings fire together"),
        "{}",
        warnings[0]
    );

    let mut mouse_types = base_profile();
    mouse_types["bindings"] = json!([
        binding_with_trigger(
            Some("b-mouse"),
            json!({"hidCode": 6, "page": 0, "type": 0, "direction": 1})
        ),
        binding_with_trigger(
            Some("b-mouse-extra"),
            json!({"hidCode": 6, "page": 0, "type": 13, "direction": 1})
        ),
    ]);
    preflight::parse_profile(&mouse_types.to_string()).expect("mouse triggers validate");
    let warnings = warnings_for(&mouse_types);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("mouse6"), "{}", warnings[0]);
    assert!(
        warnings[0].contains("mouse6 (extra button)"),
        "{}",
        warnings[0]
    );
    assert!(warnings[0].contains("matches both"), "{}", warnings[0]);

    let mut dead_mouse_types = base_profile();
    dead_mouse_types["bindings"] = json!([
        binding_with_trigger(
            Some("b-mouse-low"),
            json!({"hidCode": 4, "page": 0, "type": 0, "direction": 1})
        ),
        binding_with_trigger(
            Some("b-mouse-low-extra"),
            json!({"hidCode": 4, "page": 0, "type": 13, "direction": 1})
        ),
    ]);
    preflight::parse_profile(&dead_mouse_types.to_string()).expect("mouse triggers validate");
    assert!(
        warnings_for(&dead_mouse_types).is_empty(),
        "type 13 on buttons 1 to 5 never matches a physical sample"
    );

    let mut dead_wheel = base_profile();
    dead_wheel["bindings"] = json!([
        binding_with_trigger(
            Some("b-wheel-zero-a"),
            json!({"hidCode": 0, "page": 0, "type": 1, "direction": 0})
        ),
        binding_with_trigger(
            Some("b-wheel-zero-b"),
            json!({"hidCode": 0, "page": 0, "type": 1, "direction": 0})
        ),
    ]);
    preflight::parse_profile(&dead_wheel.to_string()).expect("wheel triggers validate");
    assert!(
        warnings_for(&dead_wheel).is_empty(),
        "wheel input only emits directions -1 and 1"
    );

    let mut disjoint_types = base_profile();
    disjoint_types["bindings"] = json!([
        binding_with_trigger(Some("b-keyboard"), key_trigger(5)),
        binding_with_trigger(
            Some("b-mouse-type"),
            json!({"hidCode": 5, "page": 1, "type": 0, "direction": 1})
        ),
    ]);
    preflight::parse_profile(&disjoint_types.to_string()).expect("disjoint types validate");
    assert!(warnings_for(&disjoint_types).is_empty());

    let tmp = tempfile::tempdir().unwrap();
    let root = write_case(tmp.path(), &base_profile(), &base_daemon());
    let mut other = base_profile();
    other["profile"]["name"] = json!("other");
    other["profile"]["apps"] = json!(["code"]);
    std::fs::write(
        root.join("profiles/other.json"),
        serde_json::to_string_pretty(&other).unwrap(),
    )
    .unwrap();
    assert!(
        warnings_at(&root).is_empty(),
        "bindings in different profiles are disjoint"
    );
}

#[test]
fn overlap_warnings_surface_on_cli_runtime_and_mcp_without_failing() {
    let tmp = tempfile::tempdir().unwrap();
    let mut profile = base_profile();
    profile["bindings"] = json!([
        binding_with_trigger(Some("b-plain-a"), key_trigger(92)),
        binding_with_trigger(Some("b-plain-b"), key_trigger(92)),
    ]);
    let case = write_case(&tmp.path().join("dup"), &profile, &base_daemon());
    let out = daemon_cmd(&case, &["--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    let err = stderr(&out);
    assert!(err.contains("warning:"), "{err}");
    assert!(err.contains("bindings[1].trigger_data"), "{err}");
    assert!(err.contains("binding `b-plain-a` (bindings[0])"), "{err}");
    assert!(err.contains("binding `b-plain-b` (bindings[1])"), "{err}");
    assert!(err.contains("both bindings fire together"), "{err}");

    let keymap = Keymap::load_embedded().unwrap();
    let profiles = ProfileSet::load_dir(&case.join("profiles")).unwrap();
    let cfg: DaemonConfig = serde_json::from_value(base_daemon()).unwrap();
    let runtime =
        macro_daemon::runtime::RuntimeState::from_loaded(cfg, profiles, &keymap, None, false)
            .unwrap();
    let runtime_warnings = runtime
        .warnings
        .iter()
        .map(|finding| finding.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        runtime_warnings.contains("binding `b-plain-a` (bindings[0])"),
        "{runtime_warnings}"
    );
    assert!(
        runtime_warnings.contains("binding `b-plain-b` (bindings[1])"),
        "{runtime_warnings}"
    );

    let result = mcp_call(
        "validate",
        json!({"profiles_dir": case.join("profiles").display().to_string()}),
    );
    assert_eq!(result["isError"], false, "{result}");
    let body: Value = serde_json::from_str(&tool_text(&result)).unwrap();
    assert_eq!(body["ok"], true, "{body}");
    let warnings = body["warnings"].as_array().expect("warnings array");
    assert_eq!(warnings.len(), 1, "{body}");
    let warning = warnings[0].as_str().unwrap();
    assert!(
        warning.contains("binding `b-plain-a` (bindings[0])"),
        "{warning}"
    );
    assert!(
        warning.contains("binding `b-plain-b` (bindings[1])"),
        "{warning}"
    );

    let out = daemon_cmd(&case, &["--doctor"]);
    let text = stdout(&out);
    assert!(text.contains("config: OK"), "{text}");
    assert!(text.contains("warning:"), "{text}");
    assert!(text.contains("both bindings fire together"), "{text}");
}
