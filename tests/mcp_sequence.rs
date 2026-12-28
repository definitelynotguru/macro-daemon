//! Ordered named-key sequence authoring through real stdio MCP: preview, replace, validation,
//! on-disk reload, daemon trace, and bounded/unbalanced rejections.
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
                "clientInfo": {"name": "sequence-test", "version": "0"}
            }),
        );
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05", "{init}");
        rpc.notify("notifications/initialized");
        rpc
    }

    fn notify(&mut self, method: &str) {
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "method": method})
        )
        .unwrap();
        self.stdin.flush().unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        writeln!(
            self.stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        self.stdin.flush().unwrap();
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

fn stdout_text(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn assert_ordered(haystack: &str, needles: &[&str]) {
    let mut last = 0;
    for needle in needles {
        let position = haystack
            .find(needle)
            .unwrap_or_else(|| panic!("missing `{needle}` in trace:\n{haystack}"));
        assert!(
            position >= last,
            "`{needle}` is out of order in trace:\n{haystack}"
        );
        last = position + needle.len();
    }
}

#[test]
fn sequence_hold_and_multi_key_chord_validate_trace_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let dir_text = dir.path().display().to_string();
    let mut rpc = Rpc::spawn();

    let listed = rpc.request("tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "resolve_key",
            "bind_hold",
            "bind_sequence",
            "validate",
            "hold_proof",
            "saved_hold_proof"
        ]
    );
    let schema = tools
        .iter()
        .find(|tool| tool["name"] == "bind_sequence")
        .unwrap()["inputSchema"]
        .clone();
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["required"],
        json!(["profiles_dir", "profile", "trigger", "steps"])
    );
    assert_eq!(schema["properties"]["steps"]["type"], "array");
    assert_eq!(schema["properties"]["steps"]["minItems"], 1);
    assert_eq!(schema["properties"]["steps"]["maxItems"], 32);
    let variants = schema["properties"]["steps"]["items"]["oneOf"]
        .as_array()
        .unwrap();
    assert_eq!(variants.len(), 2, "{schema}");
    assert_eq!(
        variants[0]["properties"]["action"]["enum"],
        json!(["down", "up", "tap"])
    );
    assert_eq!(variants[1]["properties"]["delay_ms"]["maximum"], 60000);
    assert_eq!(variants[1]["additionalProperties"], false);
    for arg in ["replace", "preview"] {
        assert_eq!(schema["properties"][arg]["type"], "boolean");
    }
    assert_eq!(schema["properties"]["preview_token"]["type"], "string");
    assert!(schema["properties"].get("steps").is_some(), "{schema}");
    assert!(schema["properties"].get("command").is_none(), "{schema}");

    let hold_steps = json!([
        {"key": "E", "action": "down"},
        {"delay_ms": 400},
        {"key": "E", "action": "up"}
    ]);
    let hold_args = json!({
        "profiles_dir": dir_text,
        "profile": "sentence",
        "trigger": "Numpad 4",
        "steps": hold_steps
    });
    let mut preview_args = hold_args.clone();
    preview_args["preview"] = json!(true);
    let preview = rpc.tool_json("bind_sequence", preview_args);
    assert!(
        snapshot(dir.path()).is_empty(),
        "preview must not create files or directories"
    );
    assert!(!dir.path().join("sentence.json").exists());
    assert_eq!(preview["preview"], true);
    assert_eq!(preview["written"], false);
    assert_eq!(preview["file_exists"], false);
    assert_eq!(
        preview["path"],
        dir.path().join("sentence.json").display().to_string()
    );
    assert_eq!(preview["profile"], "sentence");
    assert_eq!(preview["binding_id"], "trig-KEY_KP4");
    assert_eq!(preview["macro_id"], "seq-KEY_KP4");
    assert_eq!(preview["trigger"]["evdev_name"], "KEY_KP4");
    assert_eq!(preview["trigger"]["hid_usage"], 92);
    assert_eq!(preview["event_count"], 3);
    assert_eq!(preview["total_delay_ms"], 400);
    assert_eq!(
        preview["new_macro"]["name"],
        "sequence KEY_E down, delay 400 ms, KEY_E up"
    );
    assert_eq!(
        preview["new_binding"]["playback_options_data"]["type"], 0,
        "sequence bindings are playOnce"
    );
    assert_eq!(preview["old_binding"], Value::Null);
    assert_eq!(preview["steps"][0]["action"], "down");
    assert_eq!(preview["steps"][0]["key"]["evdev_name"], "KEY_E");
    assert_eq!(preview["steps"][0]["key"]["hid_usage"], 8);
    assert_eq!(
        preview["steps"][1],
        json!({"action": "delay", "delay_ms": 400})
    );
    assert_eq!(preview["steps"][2]["action"], "up");
    let expected_hold_events = json!([
        {"type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0},
        {"type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0},
        {"type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0}
    ]);
    assert_eq!(preview["new_events"], expected_hold_events);
    let token = preview["preview_token"].as_str().expect("preview token");
    assert!(token.len() >= 16, "{token}");

    let mut apply_args = hold_args.clone();
    apply_args["preview"] = json!(false);
    apply_args["preview_token"] = json!(token);
    let written = rpc.tool_json("bind_sequence", apply_args);
    assert_eq!(written["preview"], false);
    assert_eq!(written["written"], true);
    assert_eq!(written["new_events"], expected_hold_events);
    assert_eq!(written["macro_id"], "seq-KEY_KP4");
    assert_eq!(written["binding_id"], "trig-KEY_KP4");
    assert!(written.get("preview_token").is_none(), "{written}");

    let path = dir.path().join("sentence.json");
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(on_disk["profile"]["name"], "sentence");
    assert_eq!(on_disk["macros"].as_array().unwrap().len(), 1);
    assert_eq!(on_disk["macros"][0]["id"], "seq-KEY_KP4");
    assert_eq!(on_disk["macros"][0]["events"], expected_hold_events);
    assert_eq!(on_disk["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(on_disk["bindings"][0]["id"], "trig-KEY_KP4");
    assert_eq!(on_disk["bindings"][0]["macro_id"], "seq-KEY_KP4");
    assert_eq!(on_disk["bindings"][0]["type"], "customAction");
    assert_eq!(
        on_disk["bindings"][0]["trigger_data"],
        json!({"hidCode": 92, "page": 1, "type": 2, "direction": 1})
    );
    assert_eq!(on_disk["bindings"][0]["playback_options_data"]["type"], 0);

    let validated = rpc.tool_json("validate", json!({"profiles_dir": dir_text}));
    assert_eq!(validated["ok"], true, "{validated}");
    assert_eq!(
        validated["profiles"],
        json!([{"name": "sentence", "macros": 1, "bindings": 1}])
    );
    let validate = cli_profiles(dir.path(), &["--validate"]);
    assert!(validate.status.success(), "{validate:?}");

    let trace = cli_profiles(dir.path(), &["--trace", "sentence:seq-KEY_KP4"]);
    assert!(trace.status.success(), "{trace:?}");
    let trace_out = stdout_text(&trace);
    assert!(
        trace_out.contains(
            "macro `sequence KEY_E down, delay 400 ms, KEY_E up` (seq-KEY_KP4) from profile `sentence`"
        ),
        "{trace_out}"
    );
    assert_ordered(
        &trace_out,
        &[
            "type=2 page=1 code=0x08 extra=1 -> KEY_E (18) down",
            "type=4 page=0 code=0x00 extra=400 -> sleep 400ms",
            "type=2 page=1 code=0x08 extra=0 -> KEY_E (18) up",
        ],
    );
    assert!(
        trace_out.contains("runs=1  single_run_ms=400"),
        "{trace_out}"
    );

    let reloaded_set = ProfileSet::load_dir(dir.path()).unwrap();
    let reloaded = reloaded_set.profiles.get("sentence").unwrap();
    assert_eq!(reloaded.macros.len(), 1);
    assert_eq!(reloaded.macros[0].id, "seq-KEY_KP4");
    assert_eq!(
        serde_json::to_value(&reloaded.macros[0].events).unwrap(),
        expected_hold_events
    );
    assert_eq!(reloaded.bindings.len(), 1);
    assert_eq!(reloaded.bindings[0].id.as_deref(), Some("trig-KEY_KP4"));

    let before_proof = snapshot(dir.path());
    let proof = rpc.tool_json(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "sentence",
            "macro_id": "seq-KEY_KP4",
            "iters": 1
        }),
    );
    assert_eq!(
        snapshot(dir.path()),
        before_proof,
        "saved_hold_proof must not write files"
    );
    assert_eq!(proof["source"], "saved_profile");
    assert_eq!(proof["macro_id"], "seq-KEY_KP4");
    assert_eq!(proof["hold_key"]["evdev_name"], "KEY_E");
    assert_eq!(proof["hold_ms_target"], 400);
    assert_eq!(proof["within_10ms"], true, "{proof}");
    assert_eq!(proof["stored_events"], expected_hold_events);

    let chord_steps = json!([
        {"key": "LeftCtrl", "action": "down"},
        {"key": "C", "action": "down"},
        {"delay_ms": 40},
        {"key": "C", "action": "up"},
        {"key": "LeftCtrl", "action": "up"}
    ]);
    let chord = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "sentence",
            "trigger": "F6",
            "steps": chord_steps
        }),
    );
    assert_eq!(chord["binding_id"], "trig-KEY_F6");
    assert_eq!(chord["macro_id"], "seq-KEY_F6");
    assert_eq!(chord["event_count"], 5);
    assert_eq!(chord["total_delay_ms"], 40);
    assert_eq!(
        chord["new_macro"]["name"],
        "sequence KEY_LEFTCTRL down, KEY_C down, delay 40 ms, KEY_C up, KEY_LEFTCTRL up"
    );
    let expected_chord_events = json!([
        {"type": 2, "page": 1, "code": 224, "extraData": 1, "timestamp": 0},
        {"type": 2, "page": 1, "code": 6, "extraData": 1, "timestamp": 0},
        {"type": 4, "page": 0, "code": 0, "extraData": 40, "timestamp": 0},
        {"type": 2, "page": 1, "code": 6, "extraData": 0, "timestamp": 0},
        {"type": 2, "page": 1, "code": 224, "extraData": 0, "timestamp": 0}
    ]);
    assert_eq!(chord["new_events"], expected_chord_events);
    assert_eq!(chord["steps"][0]["key"]["evdev_name"], "KEY_LEFTCTRL");
    assert_eq!(chord["steps"][1]["key"]["evdev_name"], "KEY_C");

    let validated = rpc.tool_json("validate", json!({"profiles_dir": dir_text}));
    assert_eq!(validated["ok"], true, "{validated}");
    assert_eq!(
        validated["profiles"],
        json!([{"name": "sentence", "macros": 2, "bindings": 2}])
    );
    let chord_trace = cli_profiles(dir.path(), &["--trace", "sentence:seq-KEY_F6"]);
    assert!(chord_trace.status.success(), "{chord_trace:?}");
    let chord_out = stdout_text(&chord_trace);
    assert_ordered(
        &chord_out,
        &[
            "type=2 page=1 code=0xe0 extra=1 -> KEY_LEFTCTRL (29) down",
            "type=2 page=1 code=0x06 extra=1 -> KEY_C (46) down",
            "type=4 page=0 code=0x00 extra=40 -> sleep 40ms",
            "type=2 page=1 code=0x06 extra=0 -> KEY_C (46) up",
            "type=2 page=1 code=0xe0 extra=0 -> KEY_LEFTCTRL (29) up",
        ],
    );
    assert!(
        chord_out.contains("runs=1  single_run_ms=40"),
        "{chord_out}"
    );

    let reloaded_set = ProfileSet::load_dir(dir.path()).unwrap();
    let reloaded = reloaded_set.profiles.get("sentence").unwrap();
    let chord_macro = reloaded
        .macros
        .iter()
        .find(|row| row.id == "seq-KEY_F6")
        .unwrap();
    assert_eq!(
        serde_json::to_value(&chord_macro.events).unwrap(),
        expected_chord_events
    );
    let chord_trace_again = cli_profiles(dir.path(), &["--trace", "sentence:seq-KEY_F6"]);
    assert!(chord_trace_again.status.success());

    let rejected_chord_proof = rpc.call(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "sentence",
            "macro_id": "seq-KEY_F6",
            "iters": 1
        }),
    );
    assert_eq!(rejected_chord_proof["isError"], true);
    let proof_error = rejected_chord_proof["text"].as_str().unwrap();
    assert!(
        proof_error.contains("unsupported macro shape"),
        "{proof_error}"
    );

    let tap_steps = json!([
        {"key": "A", "action": "tap"},
        {"delay_ms": 25},
        {"key": "B", "action": "down"},
        {"delay_ms": 10},
        {"key": "B", "action": "up"}
    ]);
    let sequence = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "sentence",
            "trigger": "F7",
            "steps": tap_steps
        }),
    );
    assert_eq!(sequence["macro_id"], "seq-KEY_F7");
    assert_eq!(sequence["event_count"], 6);
    assert_eq!(sequence["total_delay_ms"], 35);
    assert_eq!(
        sequence["new_macro"]["name"],
        "sequence KEY_A tap, delay 25 ms, KEY_B down, delay 10 ms, KEY_B up"
    );
    let expected_sequence_events = json!([
        {"type": 2, "page": 1, "code": 4, "extraData": 1, "timestamp": 0},
        {"type": 2, "page": 1, "code": 4, "extraData": 0, "timestamp": 0},
        {"type": 4, "page": 0, "code": 0, "extraData": 25, "timestamp": 0},
        {"type": 2, "page": 1, "code": 5, "extraData": 1, "timestamp": 0},
        {"type": 4, "page": 0, "code": 0, "extraData": 10, "timestamp": 0},
        {"type": 2, "page": 1, "code": 5, "extraData": 0, "timestamp": 0}
    ]);
    assert_eq!(sequence["new_events"], expected_sequence_events);
    let sequence_trace = cli_profiles(dir.path(), &["--trace", "sentence:seq-KEY_F7"]);
    assert!(sequence_trace.status.success(), "{sequence_trace:?}");
    let sequence_out = stdout_text(&sequence_trace);
    assert_ordered(
        &sequence_out,
        &[
            "type=2 page=1 code=0x04 extra=1 -> KEY_A (30) down",
            "type=2 page=1 code=0x04 extra=0 -> KEY_A (30) up",
            "type=4 page=0 code=0x00 extra=25 -> sleep 25ms",
            "type=2 page=1 code=0x05 extra=1 -> KEY_B (48) down",
            "type=4 page=0 code=0x00 extra=10 -> sleep 10ms",
            "type=2 page=1 code=0x05 extra=0 -> KEY_B (48) up",
        ],
    );
    assert!(
        sequence_out.contains("runs=1  single_run_ms=35"),
        "{sequence_out}"
    );

    let alias = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "sentence",
            "trigger": "F8",
            "steps": [
                {"key": "KP4", "action": "down"},
                {"key": "Numpad 4", "action": "up"}
            ]
        }),
    );
    assert_eq!(
        alias["new_events"],
        json!([
            {"type": 2, "page": 1, "code": 92, "extraData": 1, "timestamp": 0},
            {"type": 2, "page": 1, "code": 92, "extraData": 0, "timestamp": 0}
        ])
    );
    let alias_trace = cli_profiles(dir.path(), &["--trace", "sentence:seq-KEY_F8"]);
    assert!(alias_trace.status.success(), "{alias_trace:?}");
    assert_ordered(
        &stdout_text(&alias_trace),
        &[
            "type=2 page=1 code=0x5c extra=1 -> KEY_KP4 (75) down",
            "type=2 page=1 code=0x5c extra=0 -> KEY_KP4 (75) up",
        ],
    );

    let validated = rpc.tool_json("validate", json!({"profiles_dir": dir_text}));
    assert_eq!(validated["ok"], true, "{validated}");
    let validate = cli_profiles(dir.path(), &["--validate"]);
    assert!(validate.status.success(), "{validate:?}");
}

#[test]
fn sequence_accepts_exact_step_and_delay_limits() {
    let dir = tempfile::tempdir().unwrap();
    let mut rpc = Rpc::spawn();
    let mut steps: Vec<Value> = (0..29)
        .map(|_| json!({"key": "A", "action": "tap"}))
        .collect();
    steps.push(json!({"key": "E", "action": "down"}));
    steps.push(json!({"delay_ms": 60000}));
    steps.push(json!({"key": "E", "action": "up"}));
    assert_eq!(steps.len(), 32);

    let written = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "limits",
            "trigger": "F6",
            "steps": steps
        }),
    );
    assert_eq!(written["written"], true);
    assert_eq!(written["event_count"], 61);
    assert_eq!(written["total_delay_ms"], 60000);
    let events = written["new_events"].as_array().unwrap();
    assert_eq!(events.len(), 61);
    assert_eq!(events[58]["code"], 8);
    assert_eq!(events[58]["extraData"], 1);
    assert_eq!(events[59]["type"], 4);
    assert_eq!(events[59]["extraData"], 60000);
    assert_eq!(events[60]["code"], 8);
    assert_eq!(events[60]["extraData"], 0);
    let validated = rpc.tool_json(
        "validate",
        json!({"profiles_dir": dir.path().display().to_string()}),
    );
    assert_eq!(validated["ok"], true, "{validated}");
}

#[test]
fn invalid_and_unbalanced_sequences_never_write() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let before = snapshot(dir.path());
    let dir_text = dir.path().display().to_string();
    let mut rpc = Rpc::spawn();

    let too_many: Vec<Value> = (0..33)
        .map(|_| json!({"key": "A", "action": "tap"}))
        .collect();
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "steps not an array",
            json!("E down"),
            "must be an array of step objects",
        ),
        ("empty steps", json!([]), "at least 1 step"),
        (
            "too many steps",
            json!(too_many),
            "at most 32 steps, got 33",
        ),
        (
            "non-object step",
            json!(["E down"]),
            "steps[0] must be an object",
        ),
        (
            "command field",
            json!([{"key": "A", "action": "tap", "command": "sh -c id"}]),
            "unknown field `command`",
        ),
        (
            "delay and key together",
            json!([{"key": "A", "action": "down", "delay_ms": 10}]),
            "not both",
        ),
        (
            "missing action",
            json!([{"key": "A"}]),
            "must have `key` and `action`",
        ),
        (
            "missing key",
            json!([{"action": "tap"}]),
            "must have `key` and `action`",
        ),
        (
            "key wrong type",
            json!([{"key": 7, "action": "tap"}]),
            "steps[0].key must be a string",
        ),
        (
            "empty key",
            json!([{"key": "  ", "action": "tap"}]),
            "steps[0].key must not be empty",
        ),
        (
            "unknown action",
            json!([{"key": "A", "action": "press"}]),
            "action must be `down`, `up`, or `tap`",
        ),
        (
            "action wrong type",
            json!([{"key": "A", "action": 1}]),
            "action must be `down`, `up`, or `tap`",
        ),
        (
            "string delay",
            json!([{"delay_ms": "400"}]),
            "delay_ms must be an integer from 0 to 60000",
        ),
        (
            "negative delay",
            json!([{"delay_ms": -1}]),
            "delay_ms must be an integer from 0 to 60000",
        ),
        (
            "fractional delay",
            json!([{"delay_ms": 1.5}]),
            "delay_ms must be an integer from 0 to 60000",
        ),
        (
            "delay above per-step bound",
            json!([{"delay_ms": 60001}]),
            "delay_ms must be from 0 to 60000, got 60001",
        ),
        (
            "total delay above bound",
            json!([
                {"key": "E", "action": "down"},
                {"delay_ms": 30001},
                {"delay_ms": 30001},
                {"key": "E", "action": "up"}
            ]),
            "total delay exceeds the bounded limit of 60000 ms",
        ),
        (
            "delay-only sequence",
            json!([{"delay_ms": 100}]),
            "at least one key step",
        ),
        (
            "unknown key",
            json!([{"key": "NotAKey", "action": "tap"}]),
            "steps[0].key `NotAKey`: unknown key `NotAKey`",
        ),
        (
            "release without press",
            json!([{"key": "A", "action": "up"}]),
            "releases KEY_A without a matching press",
        ),
        (
            "press left open",
            json!([{"key": "E", "action": "down"}, {"delay_ms": 400}]),
            "KEY_E still pressed at the end",
        ),
        (
            "double press",
            json!([
                {"key": "A", "action": "down"},
                {"key": "A", "action": "down"},
                {"key": "A", "action": "up"},
                {"key": "A", "action": "up"}
            ]),
            "presses KEY_A while it is already pressed",
        ),
        (
            "tap while pressed",
            json!([
                {"key": "A", "action": "down"},
                {"key": "A", "action": "tap"},
                {"key": "A", "action": "up"}
            ]),
            "taps KEY_A while it is already pressed",
        ),
        (
            "chord left open",
            json!([
                {"key": "LeftCtrl", "action": "down"},
                {"key": "C", "action": "tap"}
            ]),
            "KEY_LEFTCTRL still pressed at the end",
        ),
    ];

    for (label, steps, needle) in &cases {
        for preview in [false, true] {
            let result = rpc.call(
                "bind_sequence",
                json!({
                    "profiles_dir": dir_text,
                    "profile": "default",
                    "trigger": "ScrollLock",
                    "steps": steps,
                    "replace": true,
                    "preview": preview
                }),
            );
            assert_eq!(
                result["isError"], true,
                "{label} preview={preview}: {result}"
            );
            let text = result["text"].as_str().unwrap();
            assert!(
                text.contains(needle),
                "{label} preview={preview}: expected `{needle}` in {text}"
            );
            assert_eq!(
                snapshot(dir.path()),
                before,
                "{label} preview={preview} must not write"
            );
        }
    }

    for (label, arguments, needle) in [
        (
            "unknown argument",
            json!({
                "profiles_dir": dir_text,
                "profile": "default",
                "trigger": "F6",
                "steps": [{"key": "A", "action": "tap"}],
                "command": "id"
            }),
            "unknown argument `command`",
        ),
        (
            "replace wrong type",
            json!({
                "profiles_dir": dir_text,
                "profile": "default",
                "trigger": "F6",
                "steps": [{"key": "A", "action": "tap"}],
                "replace": "yes"
            }),
            "`replace` must be a boolean",
        ),
        (
            "preview wrong type",
            json!({
                "profiles_dir": dir_text,
                "profile": "default",
                "trigger": "F6",
                "steps": [{"key": "A", "action": "tap"}],
                "preview": 1
            }),
            "`preview` must be a boolean",
        ),
        (
            "preview_token wrong type",
            json!({
                "profiles_dir": dir_text,
                "profile": "default",
                "trigger": "F6",
                "steps": [{"key": "A", "action": "tap"}],
                "preview_token": 5
            }),
            "`preview_token` must be a string",
        ),
        (
            "missing steps",
            json!({
                "profiles_dir": dir_text,
                "profile": "default",
                "trigger": "F6"
            }),
            "bind_sequence requires argument `steps`",
        ),
    ] {
        let result = rpc.call("bind_sequence", arguments);
        assert_eq!(result["isError"], true, "{label}: {result}");
        let text = result["text"].as_str().unwrap();
        assert!(
            text.contains(needle),
            "{label}: expected `{needle}` in {text}"
        );
        assert_eq!(snapshot(dir.path()), before, "{label} must not write");
    }

    let parent = tempfile::tempdir().unwrap();
    let missing = parent.path().join("never-created");
    for (label, steps) in [
        ("parse error", json!([{"key": "NotAKey", "action": "tap"}])),
        ("unbalanced", json!([{"key": "E", "action": "down"}])),
    ] {
        let refused = rpc.call(
            "bind_sequence",
            json!({
                "profiles_dir": missing.display().to_string(),
                "profile": "new",
                "trigger": "F",
                "steps": steps
            }),
        );
        assert_eq!(refused["isError"], true, "{label}: {refused}");
        assert!(
            !missing.exists(),
            "{label}: rejected sequence must not create the directory"
        );
        assert!(snapshot(parent.path()).is_empty(), "{label}");
    }

    assert_eq!(
        snapshot(dir.path()),
        before,
        "no invalid sequence may write profiles, locks, or part files"
    );
}

#[test]
fn sequence_preview_replace_stale_and_profile_collisions_never_write() {
    let dir = tempfile::tempdir().unwrap();
    copy_default(dir.path());
    let before = snapshot(dir.path());
    let dir_text = dir.path().display().to_string();
    let mut rpc = Rpc::spawn();
    let base = json!({
        "profiles_dir": dir_text,
        "profile": "default",
        "trigger": "ScrollLock",
        "steps": [{"key": "A", "action": "tap"}]
    });

    let refused = rpc.call("bind_sequence", base.clone());
    assert_eq!(refused["isError"], true, "{refused}");
    let text = refused["text"].as_str().unwrap();
    assert!(text.contains("b-paste"), "{text}");
    assert!(text.contains("m-paste"), "{text}");
    assert!(text.contains("replace:true"), "{text}");
    assert!(text.contains("preview:true"), "{text}");
    assert_eq!(snapshot(dir.path()), before);

    let mut preview_conflict_args = base.clone();
    preview_conflict_args["preview"] = json!(true);
    let preview_conflict = rpc.tool_json("bind_sequence", preview_conflict_args);
    assert_eq!(snapshot(dir.path()), before);
    assert_eq!(preview_conflict["preview"], true);
    assert_eq!(preview_conflict["written"], false);
    assert_eq!(preview_conflict["requires_replace"], true);
    assert_eq!(preview_conflict["conflict"]["requires_replace"], true);
    assert_eq!(
        preview_conflict["conflict"]["bindings"][0],
        json!({"binding_id": "b-paste", "macro_id": "m-paste"})
    );
    assert_eq!(preview_conflict["old_binding"]["id"], "b-paste");
    assert_eq!(preview_conflict["old_binding"]["macro_id"], "m-paste");
    assert_eq!(preview_conflict["new_events"].as_array().unwrap().len(), 2);
    assert_eq!(preview_conflict["new_events"][0]["code"], 4);
    assert_eq!(preview_conflict["new_events"][0]["extraData"], 1);
    assert_eq!(preview_conflict["new_events"][1]["extraData"], 0);
    assert!(
        preview_conflict["affected_macros"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == "m-paste" && row["action"] == "remove"),
        "{preview_conflict}"
    );
    assert!(preview_conflict.get("preview_token").is_none());
    assert!(
        preview_conflict["proposed_file"]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|binding| binding["id"] != "b-paste"),
        "{preview_conflict}"
    );

    let mut replace_args = base.clone();
    replace_args["replace"] = json!(true);
    let mut preview_args = replace_args.clone();
    preview_args["preview"] = json!(true);
    let preview = rpc.tool_json("bind_sequence", preview_args.clone());
    assert_eq!(snapshot(dir.path()), before);
    assert_eq!(preview["requires_replace"], false);
    assert_eq!(preview["old_binding"]["id"], "b-paste");
    let token = preview["preview_token"].as_str().unwrap().to_string();

    let path = dir.path().join("default.json");
    let mut mutated_file: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    mutated_file["macros"][1]["events"][3]["extraData"] = json!(999);
    write_json(&path, &mutated_file);
    let mutated = snapshot(dir.path());
    let mut stale_apply = replace_args.clone();
    stale_apply["preview_token"] = json!(token);
    let stale = rpc.call("bind_sequence", stale_apply);
    assert_eq!(stale["isError"], true, "{stale}");
    assert!(
        stale["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{stale}"
    );
    assert_eq!(snapshot(dir.path()), mutated, "stale token must not write");

    let preview = rpc.tool_json("bind_sequence", preview_args.clone());
    let fresh_token = preview["preview_token"].as_str().unwrap().to_string();
    let before_changed_request = snapshot(dir.path());
    for (label, mutate) in [
        (
            "steps changed",
            json!([
                {"key": "A", "action": "down"},
                {"delay_ms": 10},
                {"key": "A", "action": "up"}
            ]),
        ),
        ("trigger changed", json!("F6")),
    ] {
        let mut changed = replace_args.clone();
        if label == "steps changed" {
            changed["steps"] = mutate;
        } else {
            changed["trigger"] = mutate;
        }
        changed["preview_token"] = json!(fresh_token);
        let stale_request = rpc.call("bind_sequence", changed);
        assert_eq!(stale_request["isError"], true, "{label}: {stale_request}");
        assert!(
            stale_request["text"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("stale"),
            "{label}: {stale_request}"
        );
        assert_eq!(
            snapshot(dir.path()),
            before_changed_request,
            "{label} must not write"
        );
    }
    let mut changed_replace = replace_args.clone();
    changed_replace["replace"] = json!(false);
    changed_replace["preview_token"] = json!(fresh_token);
    let stale_replace = rpc.call("bind_sequence", changed_replace);
    assert_eq!(stale_replace["isError"], true, "{stale_replace}");
    assert!(
        stale_replace["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{stale_replace}"
    );
    assert_eq!(snapshot(dir.path()), before_changed_request);

    let preview = rpc.tool_json("bind_sequence", preview_args);
    let fresh_token = preview["preview_token"].as_str().unwrap().to_string();
    let mut apply = replace_args.clone();
    apply["preview_token"] = json!(fresh_token);
    let applied = rpc.tool_json("bind_sequence", apply);
    assert_eq!(applied["preview"], false);
    assert_eq!(applied["written"], true);
    assert_eq!(applied["replaces_bindings"], json!(["b-paste"]));
    assert_eq!(applied["removed_macros"], json!(["m-paste"]));

    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(file["macros"].as_array().unwrap().len(), 3, "{file}");
    assert_eq!(file["bindings"].as_array().unwrap().len(), 3, "{file}");
    assert!(unreferenced_macros(&file).is_empty(), "{file}");
    assert!(file["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|binding| binding["id"] != "b-paste"));
    let sequence_binding = file["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|binding| binding["id"] == "trig-KEY_SCROLLLOCK")
        .expect("new sequence binding");
    assert_eq!(sequence_binding["macro_id"], "seq-KEY_SCROLLLOCK");
    let sequence_macro = file["macros"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "seq-KEY_SCROLLLOCK")
        .expect("new sequence macro");
    assert_eq!(
        sequence_macro["events"],
        json!([
            {"type": 2, "page": 1, "code": 4, "extraData": 1, "timestamp": 0},
            {"type": 2, "page": 1, "code": 4, "extraData": 0, "timestamp": 0}
        ])
    );
    let validated = rpc.tool_json("validate", json!({"profiles_dir": dir_text}));
    assert_eq!(validated["ok"], true, "{validated}");
    let trace = cli_profiles(dir.path(), &["--trace", "default:seq-KEY_SCROLLLOCK"]);
    assert!(trace.status.success(), "{trace:?}");
    assert_ordered(
        &stdout_text(&trace),
        &[
            "type=2 page=1 code=0x04 extra=1 -> KEY_A (30) down",
            "type=2 page=1 code=0x04 extra=0 -> KEY_A (30) up",
        ],
    );

    let alias_steps = json!([
        {"key": "E", "action": "down"},
        {"delay_ms": 100},
        {"key": "E", "action": "up"}
    ]);
    let first = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "KP4",
            "steps": alias_steps
        }),
    );
    assert_eq!(first["binding_id"], "trig-KEY_KP4");
    assert_eq!(first["macro_id"], "seq-KEY_KP4");
    let after_first = snapshot(dir.path());
    let second = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "Numpad 4",
            "steps": alias_steps
        }),
    );
    assert_eq!(second["written"], true);
    assert_eq!(
        snapshot(dir.path()),
        after_first,
        "alias repeat must be byte-identical"
    );
    let updated = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "KEY_KP4",
            "steps": [
                {"key": "E", "action": "down"},
                {"delay_ms": 250},
                {"key": "E", "action": "up"}
            ]
        }),
    );
    assert_eq!(updated["written"], true);
    assert_eq!(updated["new_events"][1]["extraData"], 250);

    let seq_before_hold = snapshot(dir.path());
    let hold_conflict = rpc.call(
        "bind_hold",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400
        }),
    );
    assert_eq!(hold_conflict["isError"], true, "{hold_conflict}");
    let text = hold_conflict["text"].as_str().unwrap();
    assert!(text.contains("trig-KEY_KP4"), "{text}");
    assert!(text.contains("seq-KEY_KP4"), "{text}");
    assert_eq!(snapshot(dir.path()), seq_before_hold);
    let hold_written = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "Numpad 4",
            "hold_key": "E",
            "hold_ms": 400,
            "replace": true
        }),
    );
    assert_eq!(hold_written["removed_macros"], json!(["seq-KEY_KP4"]));
    let seq_file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("seqalias.json")).unwrap())
            .unwrap();
    assert_eq!(seq_file["macros"].as_array().unwrap().len(), 1);
    assert_eq!(seq_file["macros"][0]["id"], "hold-KEY_KP4");
    assert_eq!(seq_file["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(seq_file["bindings"][0]["id"], "trig-KEY_KP4");
    assert!(unreferenced_macros(&seq_file).is_empty());

    let before_sequence_again = snapshot(dir.path());
    let sequence_conflict = rpc.call(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "Numpad 4",
            "steps": [{"key": "B", "action": "tap"}]
        }),
    );
    assert_eq!(sequence_conflict["isError"], true, "{sequence_conflict}");
    let text = sequence_conflict["text"].as_str().unwrap();
    assert!(text.contains("trig-KEY_KP4"), "{text}");
    assert!(text.contains("hold-KEY_KP4"), "{text}");
    assert_eq!(snapshot(dir.path()), before_sequence_again);
    let sequence_again = rpc.tool_json(
        "bind_sequence",
        json!({
            "profiles_dir": dir_text,
            "profile": "seqalias",
            "trigger": "Numpad 4",
            "steps": [{"key": "B", "action": "tap"}],
            "replace": true
        }),
    );
    assert_eq!(sequence_again["removed_macros"], json!(["hold-KEY_KP4"]));
    let seq_file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("seqalias.json")).unwrap())
            .unwrap();
    assert_eq!(seq_file["macros"].as_array().unwrap().len(), 1);
    assert_eq!(seq_file["macros"][0]["id"], "seq-KEY_KP4");
    assert_eq!(seq_file["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(seq_file["bindings"][0]["id"], "trig-KEY_KP4");
    assert_eq!(seq_file["bindings"][0]["macro_id"], "seq-KEY_KP4");
    assert!(unreferenced_macros(&seq_file).is_empty());

    let parent = tempfile::tempdir().unwrap();
    let missing = parent.path().join("never-created");
    let refused_missing = rpc.call(
        "bind_sequence",
        json!({
            "profiles_dir": missing.display().to_string(),
            "profile": "new",
            "trigger": "F",
            "steps": [{"key": "A", "action": "tap"}],
            "preview_token": "stale"
        }),
    );
    assert_eq!(refused_missing["isError"], true, "{refused_missing}");
    assert!(
        refused_missing["text"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("stale"),
        "{refused_missing}"
    );
    assert!(
        !missing.exists(),
        "rejected apply must not create the directory"
    );

    let dup = tempfile::tempdir().unwrap();
    write_json(
        &dup.path().join("a.json"),
        &hold_profile("shared", "m-a", "b-a", 4, 8),
    );
    write_json(
        &dup.path().join("b.json"),
        &hold_profile("shared", "m-b", "b-b", 5, 5),
    );
    let dup_before = snapshot(dup.path());
    for preview in [true, false] {
        let rejected = rpc.call(
            "bind_sequence",
            json!({
                "profiles_dir": dup.path().display().to_string(),
                "profile": "a",
                "trigger": "F6",
                "steps": [{"key": "A", "action": "tap"}],
                "preview": preview
            }),
        );
        assert_eq!(rejected["isError"], true, "{rejected}");
        let text = rejected["text"].as_str().unwrap();
        assert!(text.contains("a.json") && text.contains("b.json"), "{text}");
        assert!(text.contains("duplicate profile name `shared`"), "{text}");
    }
    assert_eq!(snapshot(dup.path()), dup_before);

    let mismatch = tempfile::tempdir().unwrap();
    write_json(
        &mismatch.path().join("renamed.json"),
        &hold_profile("editor", "m-ren", "b-ren", 4, 8),
    );
    let mismatch_before = snapshot(mismatch.path());
    for preview in [true, false] {
        let rejected = rpc.call(
            "bind_sequence",
            json!({
                "profiles_dir": mismatch.path().display().to_string(),
                "profile": "renamed",
                "trigger": "F6",
                "steps": [{"key": "A", "action": "tap"}],
                "preview": preview
            }),
        );
        assert_eq!(rejected["isError"], true, "{rejected}");
        let text = rejected["text"].as_str().unwrap();
        assert!(text.contains("renamed.json"), "{text}");
        assert!(text.contains("editor"), "{text}");
        assert!(text.contains("declares internal name"), "{text}");
    }
    assert_eq!(snapshot(mismatch.path()), mismatch_before);

    let broken = tempfile::tempdir().unwrap();
    copy_default(broken.path());
    std::fs::write(broken.path().join("broken.json"), "{ not json").unwrap();
    let broken_before = snapshot(broken.path());
    for preview in [true, false] {
        let rejected = rpc.call(
            "bind_sequence",
            json!({
                "profiles_dir": broken.path().display().to_string(),
                "profile": "work",
                "trigger": "F",
                "steps": [{"key": "A", "action": "tap"}],
                "preview": preview
            }),
        );
        assert_eq!(rejected["isError"], true, "{rejected}");
        assert!(
            rejected["text"].as_str().unwrap().contains("broken.json"),
            "{rejected}"
        );
    }
    assert_eq!(snapshot(broken.path()), broken_before);
    assert!(!broken.path().join("work.json").exists());
}
