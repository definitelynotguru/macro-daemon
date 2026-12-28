//! MCP write previews, strict arguments, explicit replacement, stale tokens, and name collisions.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};

use macro_daemon::config::ProfileSet;
use serde_json::{json, Value};

struct Rpc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next_id: i64,
}

impl Rpc {
    fn spawn() -> Self {
        let bin = env!("CARGO_BIN_EXE_macro-mcp");
        let mut child = Command::new(bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("macro-mcp starts");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut rpc = Self {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        let init = rpc.request(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "preview-test", "version": "0"}
            }),
        );
        assert!(init.get("result").is_some(), "initialize failed: {init}");
        rpc.notify("notifications/initialized");
        rpc
    }

    fn notify(&mut self, method: &str) {
        self.send(&json!({"jsonrpc": "2.0", "method": method}));
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write");
        self.stdin.flush().expect("flush");
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("read");
        assert!(!line.is_empty(), "server closed stdout");
        let message: Value = serde_json::from_str(&line).expect("response is JSON");
        assert_eq!(message["id"], id, "response id: {line}");
        message
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let message = self.request("tools/call", json!({"name": name, "arguments": arguments}));
        if let Some(error) = message.get("error") {
            return json!({"isError": true, "text": error.to_string(), "json": Value::Null});
        }
        let result = &message["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let json = serde_json::from_str(&text).unwrap_or(Value::Null);
        json!({
            "isError": result["isError"].as_bool().unwrap_or(true),
            "text": text,
            "json": json,
        })
    }

    fn tool_json(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.call(name, arguments);
        assert_eq!(result["isError"], false, "{result}");
        result["json"].clone()
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    if !dir.exists() {
        return files;
    }
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_file() {
            files.insert(
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(&path).unwrap(),
            );
        }
    }
    files
}

fn copy_default(dir: &Path) {
    std::fs::copy("profiles/default.json", dir.join("default.json")).unwrap();
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(
        path,
        format!("{}\n", serde_json::to_string_pretty(value).unwrap()),
    )
    .unwrap();
}

fn hold_profile(
    name: &str,
    macro_id: &str,
    binding_id: &str,
    trig_hid: u16,
    hold_hid: u16,
) -> Value {
    json!({
        "version": 1,
        "profile": {"name": name, "apps": []},
        "macros": [{
            "id": macro_id,
            "name": format!("hold-{macro_id}"),
            "events": [
                {"type": 2, "page": 1, "code": hold_hid, "extraData": 1, "timestamp": 0},
                {"type": 4, "page": 0, "code": 0, "extraData": 100, "timestamp": 0},
                {"type": 2, "page": 1, "code": hold_hid, "extraData": 0, "timestamp": 0}
            ]
        }],
        "bindings": [{
            "type": "customAction",
            "id": binding_id,
            "macro_id": macro_id,
            "trigger_data": {"hidCode": trig_hid, "page": 1, "type": 2, "direction": 1},
            "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
        }]
    })
}

fn unreferenced_macros(file: &Value) -> Vec<String> {
    let referenced: Vec<&str> = file["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|binding| binding["macro_id"].as_str())
        .collect();
    file["macros"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|macro_row| macro_row["id"].as_str())
        .filter(|id| !referenced.contains(id))
        .map(str::to_string)
        .collect()
}

fn cli_profiles(profiles_dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_macro-daemon"));
    command
        .arg("--profiles")
        .arg(profiles_dir)
        .args(extra)
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    command.output().expect("macro-daemon runs")
}

#[test]
fn strict_arguments_reject_unknown_and_bad_types_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let dir_text = dir.path().display().to_string();
    let base = json!({
        "profiles_dir": dir_text,
        "profile": "default",
        "trigger": "F6",
        "hold_key": "A",
        "hold_ms": 50
    });

    let mut with_dry_run = base.clone();
    with_dry_run["dry_run"] = json!(true);
    let dry = rpc.call("bind_hold", with_dry_run);
    assert_eq!(dry["isError"], true, "{dry}");
    assert!(dry["text"].as_str().unwrap().contains("dry_run"), "{dry}");
    assert_eq!(snapshot(dir.path()), before);

    let mut with_apps = base.clone();
    with_apps["apps"] = json!(["/usr/bin/code"]);
    let apps = rpc.call("bind_hold", with_apps);
    assert_eq!(apps["isError"], true, "{apps}");
    assert!(apps["text"].as_str().unwrap().contains("apps"), "{apps}");
    assert_eq!(snapshot(dir.path()), before);

    let mut bad_type = base.clone();
    bad_type["hold_ms"] = json!("400");
    let bad_type = rpc.call("bind_hold", bad_type);
    assert_eq!(bad_type["isError"], true, "{bad_type}");
    assert!(
        bad_type["text"].as_str().unwrap().contains("hold_ms"),
        "{bad_type}"
    );
    assert_eq!(snapshot(dir.path()), before);

    let mut bad_bool = base.clone();
    bad_bool["replace"] = json!("yes");
    let bad_bool = rpc.call("bind_hold", bad_bool);
    assert_eq!(bad_bool["isError"], true, "{bad_bool}");
    assert!(
        bad_bool["text"].as_str().unwrap().contains("replace"),
        "{bad_bool}"
    );

    let mut missing = base.clone();
    missing.as_object_mut().unwrap().remove("hold_ms");
    let missing = rpc.call("bind_hold", missing);
    assert_eq!(missing["isError"], true, "{missing}");
    assert!(
        missing["text"].as_str().unwrap().contains("hold_ms"),
        "{missing}"
    );

    let proof = rpc.call("hold_proof", json!({"hold_ms": 10, "iters": 1, "key": "A"}));
    assert_eq!(proof["isError"], true, "{proof}");
    assert!(proof["text"].as_str().unwrap().contains("key"), "{proof}");

    let resolve = rpc.call("resolve_key", json!({"name": "E", "extra": 1}));
    assert_eq!(resolve["isError"], true, "{resolve}");
    assert!(
        resolve["text"].as_str().unwrap().contains("extra"),
        "{resolve}"
    );

    let non_object = rpc.call("bind_hold", json!(["x"]));
    assert_eq!(non_object["isError"], true, "{non_object}");
    assert_eq!(snapshot(dir.path()), before);

    let listed = rpc.request("tools/list", json!({}));
    let bind_schema = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "bind_hold")
        .unwrap()["inputSchema"]
        .clone();
    assert_eq!(bind_schema["additionalProperties"], false);
    for arg in ["preview", "replace", "preview_token"] {
        assert!(
            bind_schema["properties"].get(arg).is_some(),
            "{bind_schema}"
        );
    }
    assert_eq!(bind_schema["properties"]["preview"]["type"], "boolean");
    assert_eq!(bind_schema["properties"]["replace"]["type"], "boolean");
    assert_eq!(bind_schema["properties"]["preview_token"]["type"], "string");
}

#[test]
fn preview_shows_plan_without_touching_files_and_token_applies_it() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let args = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "default",
        "trigger": "ScrollLock",
        "hold_key": "B",
        "hold_ms": 250,
        "replace": true,
        "preview": true
    });

    let preview = rpc.tool_json("bind_hold", args.clone());
    assert_eq!(snapshot(dir.path()), before, "preview must not write");
    assert_eq!(preview["preview"], true);
    assert_eq!(preview["written"], false);
    assert_eq!(
        preview["path"],
        dir.path().join("default.json").display().to_string()
    );
    assert_eq!(preview["proposed_file"]["profile"]["name"], "default");
    assert_eq!(
        preview["proposed_file"]["macros"].as_array().unwrap().len(),
        3
    );
    assert_eq!(
        preview["proposed_file"]["bindings"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(preview["proposed_file"]["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|binding| binding["id"] != "b-paste"));
    assert_eq!(preview["old_binding"]["id"], "b-paste");
    assert_eq!(preview["old_binding"]["macro_id"], "m-paste");
    assert_eq!(preview["old_binding"]["trigger_data"]["hidCode"], 71);
    assert_eq!(preview["new_events"].as_array().unwrap().len(), 3);
    assert_eq!(preview["new_events"][0]["type"], 2);
    assert_eq!(preview["new_events"][0]["code"], 5);
    assert_eq!(preview["new_events"][1]["type"], 4);
    assert_eq!(preview["new_events"][1]["extraData"], 250);
    assert_eq!(preview["new_events"][2]["code"], 5);
    assert_eq!(preview["new_events"][2]["extraData"], 0);
    let affected = preview["affected_macros"].as_array().unwrap();
    assert!(
        affected
            .iter()
            .any(|row| row["id"] == "m-paste" && row["action"] == "remove"),
        "{preview}"
    );
    let token = preview["preview_token"].as_str().expect("preview token");
    assert!(token.len() >= 16, "{token}");

    let mut apply_args = args;
    apply_args["preview"] = json!(false);
    apply_args["preview_token"] = json!(token);
    let applied = rpc.tool_json("bind_hold", apply_args);
    assert_eq!(applied["preview"], false);
    assert_eq!(applied["written"], true);
    assert!(applied.get("preview_token").is_none(), "{applied}");

    let text = std::fs::read_to_string(dir.path().join("default.json")).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file["macros"].as_array().unwrap().len(), 3);
    assert_eq!(file["bindings"].as_array().unwrap().len(), 3);
    assert!(unreferenced_macros(&file).is_empty(), "{text}");
    assert!(
        !file["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|binding| binding["id"] == "b-paste"),
        "{text}"
    );
    assert!(
        file["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|binding| binding["id"] == "trig-KEY_SCROLLLOCK"),
        "{text}"
    );
    let validated = rpc.tool_json(
        "validate",
        json!({"profiles_dir": dir.path().display().to_string()}),
    );
    assert_eq!(validated["ok"], true, "{validated}");

    let validate = cli_profiles(dir.path(), &["--validate"]);
    assert!(validate.status.success(), "{validate:?}");
    let trace = cli_profiles(dir.path(), &["--trace", "default:hold-KEY_SCROLLLOCK"]);
    assert!(trace.status.success(), "{trace:?}");
    let stdout = String::from_utf8_lossy(&trace.stdout);
    assert!(stdout.contains("KEY_B"), "{stdout}");
    assert!(stdout.contains("sleep 250ms"), "{stdout}");
}

#[test]
fn preview_of_new_profile_creates_nothing_until_applied() {
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("brand-new");
    let before = snapshot(parent.path());
    let mut rpc = Rpc::spawn();
    let preview = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": target.display().to_string(),
            "profile": "sentence",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "preview": true
        }),
    );
    assert_eq!(snapshot(parent.path()), before);
    assert!(!target.exists(), "preview must not create the directory");
    assert_eq!(preview["file_exists"], false);
    assert_eq!(
        preview["path"],
        target.join("sentence.json").display().to_string()
    );
    assert_eq!(preview["old_binding"], Value::Null);
    assert_eq!(preview["old_bindings"], json!([]));
    assert_eq!(preview["new_events"].as_array().unwrap().len(), 3);
    assert!(preview["affected_macros"].is_array());
    assert_eq!(preview["proposed_file"]["profile"]["name"], "sentence");
    assert_eq!(
        preview["proposed_file"]["macros"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        preview["proposed_file"]["bindings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let applied = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": target.display().to_string(),
            "profile": "sentence",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400
        }),
    );
    assert_eq!(
        applied["path"],
        target.join("sentence.json").display().to_string()
    );
    assert!(target.join("sentence.json").is_file());
}

#[test]
fn replacement_requires_explicit_replace_and_removes_orphans() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "default",
        "trigger": "ScrollLock",
        "hold_key": "B",
        "hold_ms": 250
    });

    let refused = rpc.call("bind_hold", base.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    let text = refused["text"].as_str().unwrap();
    assert!(text.contains("b-paste"), "{text}");
    assert!(text.contains("m-paste"), "{text}");
    assert!(text.contains("replace:true"), "{text}");
    assert!(text.contains("preview:true"), "{text}");
    assert_eq!(snapshot(dir.path()), before);

    let mut explicit_false = base.clone();
    explicit_false["replace"] = json!(false);
    let refused = rpc.call("bind_hold", explicit_false);
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused["text"].as_str().unwrap().contains("b-paste"),
        "{refused}"
    );
    assert_eq!(snapshot(dir.path()), before);

    let mut preview_conflict = base.clone();
    preview_conflict["preview"] = json!(true);
    let preview_conflict = rpc.tool_json("bind_hold", preview_conflict);
    assert_eq!(preview_conflict["preview"], true);
    assert_eq!(preview_conflict["written"], false);
    assert_eq!(preview_conflict["requires_replace"], true);
    assert_eq!(
        preview_conflict["conflict"]["requires_replace"], true,
        "{preview_conflict}"
    );
    assert_eq!(
        preview_conflict["conflict"]["bindings"][0]["binding_id"],
        "b-paste"
    );
    assert_eq!(
        preview_conflict["conflict"]["bindings"][0]["macro_id"],
        "m-paste"
    );
    assert_eq!(preview_conflict["old_binding"]["id"], "b-paste");
    assert_eq!(preview_conflict["new_events"].as_array().unwrap().len(), 3);
    assert!(
        preview_conflict["affected_macros"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "m-paste" && row["action"] == "remove"),
        "{preview_conflict}"
    );
    assert!(
        preview_conflict.get("preview_token").is_none(),
        "{preview_conflict}"
    );
    assert!(
        preview_conflict["proposed_file"]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|binding| binding["id"] != "b-paste"),
        "{preview_conflict}"
    );
    assert_eq!(snapshot(dir.path()), before);

    let mut explicit_true = base;
    explicit_true["replace"] = json!(true);
    let applied = rpc.tool_json("bind_hold", explicit_true);
    assert_eq!(applied["written"], true);

    let text = std::fs::read_to_string(dir.path().join("default.json")).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file["macros"].as_array().unwrap().len(), 3, "{text}");
    assert_eq!(file["bindings"].as_array().unwrap().len(), 3, "{text}");
    assert!(unreferenced_macros(&file).is_empty(), "{text}");
    let ids: Vec<&str> = file["macros"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&"m-paste"), "{ids:?}");
    assert!(ids.contains(&"hold-KEY_SCROLLLOCK"), "{ids:?}");
    let triggers: Vec<u64> = file["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|binding| binding["trigger_data"]["hidCode"].as_u64().unwrap())
        .collect();
    assert!(triggers.contains(&71), "{triggers:?}");
    assert_eq!(triggers.len(), 3, "{triggers:?}");
}

#[test]
fn stale_preview_token_is_rejected_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let mut rpc = Rpc::spawn();
    let args = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "default",
        "trigger": "ScrollLock",
        "hold_key": "B",
        "hold_ms": 250,
        "replace": true
    });
    let mut preview_args = args.clone();
    preview_args["preview"] = json!(true);
    let preview = rpc.tool_json("bind_hold", preview_args.clone());
    let token = preview["preview_token"].as_str().unwrap().to_string();

    let path = dir.path().join("default.json");
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    file["macros"][1]["events"][3]["extraData"] = json!(999);
    write_json(&path, &file);
    let mutated = snapshot(dir.path());

    let mut apply = args.clone();
    apply["preview_token"] = json!(token);
    let stale = rpc.call("bind_hold", apply);
    assert_eq!(stale["isError"], true, "{stale}");
    assert!(
        stale["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{stale}"
    );
    assert_eq!(
        snapshot(dir.path()),
        mutated,
        "stale confirmation must not write"
    );

    let preview = rpc.tool_json("bind_hold", preview_args.clone());
    let fresh_token = preview["preview_token"].as_str().unwrap().to_string();
    let before_changed_request = snapshot(dir.path());
    let mut changed_request = args.clone();
    changed_request["hold_ms"] = json!(251);
    changed_request["preview_token"] = json!(fresh_token);
    let changed = rpc.call("bind_hold", changed_request);
    assert_eq!(changed["isError"], true, "{changed}");
    assert!(
        changed["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{changed}"
    );
    assert_eq!(snapshot(dir.path()), before_changed_request);

    let preview = rpc.tool_json("bind_hold", preview_args);
    let field_token = preview["preview_token"].as_str().unwrap().to_string();
    let before_field_change = snapshot(dir.path());
    let mut changed_trigger = args.clone();
    changed_trigger["trigger"] = json!("F6");
    changed_trigger["preview_token"] = json!(field_token);
    let stale_trigger = rpc.call("bind_hold", changed_trigger);
    assert_eq!(stale_trigger["isError"], true, "{stale_trigger}");
    assert!(
        stale_trigger["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{stale_trigger}"
    );
    assert_eq!(snapshot(dir.path()), before_field_change);
    let mut changed_key = args.clone();
    changed_key["hold_key"] = json!("C");
    changed_key["preview_token"] = json!(field_token);
    let stale_key = rpc.call("bind_hold", changed_key);
    assert_eq!(stale_key["isError"], true, "{stale_key}");
    assert!(
        stale_key["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{stale_key}"
    );
    assert_eq!(snapshot(dir.path()), before_field_change);
    let mut changed_replace = args.clone();
    changed_replace["replace"] = json!(false);
    changed_replace["preview_token"] = json!(field_token);
    let stale_replace = rpc.call("bind_hold", changed_replace);
    assert_eq!(stale_replace["isError"], true, "{stale_replace}");
    assert!(
        stale_replace["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{stale_replace}"
    );
    assert_eq!(snapshot(dir.path()), before_field_change);

    let mut apply = args;
    apply["preview_token"] = json!(fresh_token);
    let applied = rpc.tool_json("bind_hold", apply);
    assert_eq!(applied["written"], true);
}

#[test]
fn duplicate_profile_names_fail_loader_writes_and_cli() {
    let dir = tempfile::tempdir().unwrap();
    let file_a = hold_profile("shared", "m-a", "b-a", 4, 8);
    let file_b = hold_profile("shared", "m-b", "b-b", 5, 5);
    write_json(&dir.path().join("a.json"), &file_a);
    write_json(&dir.path().join("b.json"), &file_b);
    let before = snapshot(dir.path());

    let err = ProfileSet::load_dir(dir.path()).unwrap_err().to_string();
    assert!(err.contains("a.json"), "{err}");
    assert!(err.contains("b.json"), "{err}");
    assert!(err.contains("shared"), "{err}");

    let mut rpc = Rpc::spawn();
    let validated = rpc.call(
        "validate",
        json!({"profiles_dir": dir.path().display().to_string()}),
    );
    assert_eq!(validated["isError"], true, "{validated}");
    let text = validated["text"].as_str().unwrap();
    assert!(text.contains("a.json") && text.contains("b.json"), "{text}");

    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "a",
        "trigger": "F",
        "hold_key": "A",
        "hold_ms": 50
    });
    let mut preview = base.clone();
    preview["preview"] = json!(true);
    let preview = rpc.call("bind_hold", preview);
    assert_eq!(preview["isError"], true, "{preview}");
    let text = preview["text"].as_str().unwrap();
    assert!(text.contains("a.json") && text.contains("b.json"), "{text}");

    let write = rpc.call("bind_hold", base.clone());
    assert_eq!(write["isError"], true, "{write}");
    let text = write["text"].as_str().unwrap();
    assert!(text.contains("a.json") && text.contains("b.json"), "{text}");

    let mut other = base;
    other["profile"] = json!("work");
    let other = rpc.call("bind_hold", other);
    assert_eq!(other["isError"], true, "{other}");
    let text = other["text"].as_str().unwrap();
    assert!(text.contains("a.json") && text.contains("b.json"), "{text}");

    assert_eq!(snapshot(dir.path()), before);
    assert!(!dir.path().join("work.json").exists());

    let validate = cli_profiles(dir.path(), &["--validate"]);
    assert!(!validate.status.success());
    let stderr = String::from_utf8_lossy(&validate.stderr);
    assert!(
        stderr.contains("a.json") && stderr.contains("b.json"),
        "{stderr}"
    );
    for spec in ["shared:m-a", "shared:m-b"] {
        let trace = cli_profiles(dir.path(), &["--trace", spec]);
        assert!(!trace.status.success(), "{spec} unexpectedly traced");
    }
}

#[test]
fn new_file_name_collision_is_rejected_without_creating_target() {
    let dir = tempfile::tempdir().unwrap();
    write_json(
        &dir.path().join("other.json"),
        &hold_profile("work", "m-other", "b-other", 4, 8),
    );
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "work",
        "trigger": "F",
        "hold_key": "A",
        "hold_ms": 50
    });
    let mut preview = base.clone();
    preview["preview"] = json!(true);
    let preview = rpc.call("bind_hold", preview);
    assert_eq!(preview["isError"], true, "{preview}");
    let text = preview["text"].as_str().unwrap();
    assert!(
        text.contains("other.json") && text.contains("work.json"),
        "{text}"
    );

    let write = rpc.call("bind_hold", base);
    assert_eq!(write["isError"], true, "{write}");
    let text = write["text"].as_str().unwrap();
    assert!(
        text.contains("other.json") && text.contains("work.json"),
        "{text}"
    );
    assert_eq!(snapshot(dir.path()), before);
    assert!(!dir.path().join("work.json").exists());
}

#[test]
fn mismatched_internal_profile_name_is_rejected_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    write_json(
        &dir.path().join("renamed.json"),
        &hold_profile("editor", "m-ren", "b-ren", 4, 8),
    );
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "renamed",
        "trigger": "F",
        "hold_key": "A",
        "hold_ms": 50
    });
    for (preview, label) in [(true, "preview"), (false, "apply")] {
        let mut args = base.clone();
        args["preview"] = json!(preview);
        let refused = rpc.call("bind_hold", args);
        assert_eq!(refused["isError"], true, "{label}: {refused}");
        let text = refused["text"].as_str().unwrap();
        assert!(text.contains("renamed.json"), "{label}: {text}");
        assert!(text.contains("editor"), "{label}: {text}");
        assert!(text.contains("declares internal name"), "{label}: {text}");
    }
    assert_eq!(snapshot(dir.path()), before);
    let validated = rpc.tool_json(
        "validate",
        json!({"profiles_dir": dir.path().display().to_string()}),
    );
    assert_eq!(validated["ok"], true, "{validated}");

    let conflict = tempfile::tempdir().unwrap();
    write_json(
        &conflict.path().join("renamed.json"),
        &hold_profile("editor", "m-ren", "b-ren", 4, 8),
    );
    write_json(
        &conflict.path().join("editor.json"),
        &hold_profile("editor", "m-ed", "b-ed", 5, 5),
    );
    let before = snapshot(conflict.path());
    let base = json!({
        "profiles_dir": conflict.path().display().to_string(),
        "profile": "renamed",
        "trigger": "F",
        "hold_key": "A",
        "hold_ms": 50
    });
    let refused = rpc.call("bind_hold", base.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    let text = refused["text"].as_str().unwrap();
    assert!(
        text.contains("renamed.json") && text.contains("editor"),
        "{text}"
    );
    let mut preview = base;
    preview["preview"] = json!(true);
    let refused_preview = rpc.call("bind_hold", preview);
    assert_eq!(refused_preview["isError"], true, "{refused_preview}");
    assert_eq!(snapshot(conflict.path()), before);
}

#[test]
fn replacement_keeps_a_macro_that_another_binding_still_references() {
    let dir = tempfile::tempdir().unwrap();
    let mut profile = hold_profile("default", "m-paste", "b-paste", 71, 25);
    profile["bindings"].as_array_mut().unwrap().push(json!({
        "type": "customAction",
        "id": "b-keep",
        "macro_id": "m-paste",
        "trigger_data": {"hidCode": 62, "page": 1, "type": 2, "direction": 1},
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    }));
    write_json(&dir.path().join("default.json"), &profile);
    let mut rpc = Rpc::spawn();
    let applied = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "default",
            "trigger": "ScrollLock",
            "hold_key": "B",
            "hold_ms": 250,
            "replace": true
        }),
    );
    let kept = applied["affected_macros"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == "m-paste" && row["action"] == "keep");
    assert!(kept, "{applied}");
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("default.json")).unwrap())
            .unwrap();
    let ids: Vec<&str> = file["macros"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"m-paste"), "{ids:?}");
    assert!(ids.contains(&"hold-KEY_SCROLLLOCK"), "{ids:?}");
    assert!(unreferenced_macros(&file).is_empty());
}

#[test]
fn alias_updates_stay_idempotent_and_byte_stable() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let mut rpc = Rpc::spawn();
    let dir_text = dir.path().display().to_string();
    rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir_text,
            "profile": "default",
            "trigger": "KP4",
            "hold_key": "A",
            "hold_ms": 100
        }),
    );
    let second = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir_text,
            "profile": "default",
            "trigger": "Numpad 4",
            "hold_key": "R",
            "hold_ms": 75
        }),
    );
    assert_eq!(second["binding_id"], "trig-KEY_KP4");
    let before_repeat = snapshot(dir.path());
    let third = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir_text,
            "profile": "default",
            "trigger": "KEY_KP4",
            "hold_key": "R",
            "hold_ms": 75
        }),
    );
    assert_eq!(third["written"], true);
    assert_eq!(
        snapshot(dir.path()),
        before_repeat,
        "repeat update must be byte-identical"
    );

    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("default.json")).unwrap())
            .unwrap();
    assert_eq!(file["macros"].as_array().unwrap().len(), 4);
    assert_eq!(file["bindings"].as_array().unwrap().len(), 4);
    let macro_row = file["macros"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "hold-KEY_KP4")
        .unwrap();
    assert_eq!(macro_row["events"][0]["code"], 21);
    assert_eq!(macro_row["events"][1]["extraData"], 75);
    assert_eq!(macro_row["events"][2]["code"], 21);
    let validated = rpc.tool_json("validate", json!({"profiles_dir": dir_text}));
    assert_eq!(validated["ok"], true, "{validated}");
}

#[test]
fn directory_consistency_blocks_writes_until_neighbour_is_fixed() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    std::fs::write(dir.path().join("broken.json"), "{ not json").unwrap();
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let args = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "work",
        "trigger": "F",
        "hold_key": "A",
        "hold_ms": 50
    });
    let mut preview = args.clone();
    preview["preview"] = json!(true);
    let preview = rpc.call("bind_hold", preview);
    assert_eq!(preview["isError"], true, "{preview}");
    assert!(
        preview["text"].as_str().unwrap().contains("broken.json"),
        "{preview}"
    );
    let write = rpc.call("bind_hold", args.clone());
    assert_eq!(write["isError"], true, "{write}");
    assert!(
        write["text"].as_str().unwrap().contains("broken.json"),
        "{write}"
    );
    assert_eq!(snapshot(dir.path()), before);
    assert!(!dir.path().join("work.json").exists());

    std::fs::remove_file(dir.path().join("broken.json")).unwrap();
    let applied = rpc.tool_json("bind_hold", args);
    assert_eq!(applied["written"], true);
    assert!(dir.path().join("work.json").is_file());
}

#[test]
fn rejected_apply_on_missing_directory_creates_nothing() {
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("never-created");
    let mut rpc = Rpc::spawn();
    let refused = rpc.call(
        "bind_hold",
        json!({
            "profiles_dir": target.display().to_string(),
            "profile": "new",
            "trigger": "F",
            "hold_key": "A",
            "hold_ms": 50,
            "preview_token": "stale"
        }),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{refused}"
    );
    assert!(
        !target.exists(),
        "rejected apply must not create the directory"
    );
}

#[test]
fn stale_token_rejects_a_target_file_created_after_preview() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("sentence.json");
    let mut rpc = Rpc::spawn();
    let preview = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "sentence",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "preview": true
        }),
    );
    let token = preview["preview_token"].as_str().unwrap().to_string();
    assert!(!target.exists());
    write_json(
        &target,
        &hold_profile("sentence", "m-created", "b-created", 4, 8),
    );
    let before = snapshot(dir.path());
    let refused = rpc.call(
        "bind_hold",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "sentence",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "preview_token": token
        }),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{refused}"
    );
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn idless_binding_requires_replace_and_removes_its_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let mut profile = hold_profile("default", "m-old", "b-old", 71, 5);
    let binding = profile["bindings"][0].as_object_mut().unwrap();
    binding.remove("id");
    write_json(&dir.path().join("default.json"), &profile);
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "default",
        "trigger": "ScrollLock",
        "hold_key": "B",
        "hold_ms": 250
    });
    let refused = rpc.call("bind_hold", base.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        refused["text"]
            .as_str()
            .unwrap()
            .contains("unnamed binding"),
        "{refused}"
    );
    assert_eq!(snapshot(dir.path()), before);
    let mut replace = base;
    replace["replace"] = json!(true);
    let applied = rpc.tool_json("bind_hold", replace);
    assert_eq!(applied["written"], true);
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("default.json")).unwrap())
            .unwrap();
    assert!(unreferenced_macros(&file).is_empty(), "{file}");
    assert_eq!(file["macros"].as_array().unwrap().len(), 1);
    assert_eq!(file["macros"][0]["id"], "hold-KEY_SCROLLLOCK");
}

#[test]
fn custom_binding_with_generated_id_requires_replace_and_prunes_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let mut profile = hold_profile("default", "m-custom", "trig-KEY_SCROLLLOCK", 71, 25);
    profile["macros"][0]["events"][2]["code"] = json!(25);
    write_json(&dir.path().join("default.json"), &profile);
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "default",
        "trigger": "ScrollLock",
        "hold_key": "B",
        "hold_ms": 250
    });
    let refused = rpc.call("bind_hold", base.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    let text = refused["text"].as_str().unwrap();
    assert!(text.contains("trig-KEY_SCROLLLOCK"), "{text}");
    assert!(text.contains("m-custom"), "{text}");
    assert_eq!(snapshot(dir.path()), before);

    let mut replace = base;
    replace["replace"] = json!(true);
    let applied = rpc.tool_json("bind_hold", replace);
    let removed = applied["affected_macros"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == "m-custom" && row["action"] == "remove");
    assert!(removed, "{applied}");
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("default.json")).unwrap())
            .unwrap();
    assert!(unreferenced_macros(&file).is_empty(), "{file}");
    let ids: Vec<&str> = file["macros"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["hold-KEY_SCROLLLOCK"], "{ids:?}");
    assert_eq!(file["bindings"].as_array().unwrap().len(), 1);
}

#[test]
fn four_mcp_processes_bind_distinct_triggers_concurrently() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let jobs = [
        ("F6", "A", 100),
        ("F7", "B", 110),
        ("F8", "C", 120),
        ("F9", "D", 130),
    ];
    let handles: Vec<_> = jobs
        .into_iter()
        .map(|(trigger, hold_key, hold_ms)| {
            let profiles_dir = dir.path().display().to_string();
            std::thread::spawn(move || {
                let mut rpc = Rpc::spawn();
                rpc.call(
                    "bind_hold",
                    json!({
                        "profiles_dir": profiles_dir,
                        "profile": "default",
                        "trigger": trigger,
                        "hold_key": hold_key,
                        "hold_ms": hold_ms
                    }),
                )
            })
        })
        .collect();
    for handle in handles {
        let result = handle.join().unwrap();
        assert_eq!(result["isError"], false, "{result}");
    }
    let names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        vec!["default.json"],
        "no lock or part files left: {names:?}"
    );
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("default.json")).unwrap())
            .unwrap();
    assert_eq!(file["macros"].as_array().unwrap().len(), 7);
    assert_eq!(file["bindings"].as_array().unwrap().len(), 7);
    assert!(unreferenced_macros(&file).is_empty());
    let mut rpc = Rpc::spawn();
    let validated = rpc.tool_json(
        "validate",
        json!({"profiles_dir": dir.path().display().to_string()}),
    );
    assert_eq!(validated["ok"], true, "{validated}");
}

#[test]
fn replace_displaces_a_tap_hold_binding_on_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let profile = json!({
        "version": 1,
        "profile": {"name": "taps", "apps": []},
        "macros": [],
        "bindings": [{
            "type": "customAction",
            "id": "b-caps",
            "trigger_data": {
                "kind": "tap_hold",
                "hidCode": 57,
                "page": 1,
                "type": 2,
                "tapping_term_ms": 400,
                "tap": {"hidCode": 41, "page": 1, "type": 2},
                "hold": {"hidCode": 224, "page": 1, "type": 2}
            },
            "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
        }]
    });
    write_json(&dir.path().join("taps.json"), &profile);
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir.path().display().to_string(),
        "profile": "taps",
        "trigger": "Caps Lock",
        "hold_key": "A",
        "hold_ms": 50
    });

    let refused = rpc.call("bind_hold", base.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    let text = refused["text"].as_str().unwrap();
    assert!(text.contains("binding `b-caps`"), "{text}");
    assert!(text.contains("replace:true"), "{text}");
    assert_eq!(snapshot(dir.path()), before);

    let mut preview = base.clone();
    preview["preview"] = json!(true);
    let preview = rpc.tool_json("bind_hold", preview);
    assert_eq!(preview["requires_replace"], true, "{preview}");
    assert_eq!(preview["conflict"]["bindings"][0]["binding_id"], "b-caps");
    assert_eq!(snapshot(dir.path()), before);

    let mut apply = base;
    apply["replace"] = json!(true);
    let applied = rpc.tool_json("bind_hold", apply);
    assert_eq!(applied["written"], true);
    let finished: macro_daemon::config::ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("taps.json")).unwrap())
            .unwrap();
    finished.validate().unwrap();
    assert_eq!(finished.bindings.len(), 1);
    assert_eq!(
        finished.bindings[0].trigger_data.as_key().unwrap().hid_code,
        57
    );
}
