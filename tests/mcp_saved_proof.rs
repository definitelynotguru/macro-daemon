//! Saved-profile timing proof through real stdio MCP, using stored events and stored keys.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};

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
                "clientInfo": {"name": "saved-proof-test", "version": "0"}
            }),
        );
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05", "{init}");
        assert_eq!(init["result"]["serverInfo"]["name"], "macro-daemon-mcp");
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

fn key_event(code: u16, pressed: bool, timestamp: u32) -> Value {
    json!({
        "type": 2,
        "page": 1,
        "code": code,
        "extraData": if pressed { 1 } else { 0 },
        "timestamp": timestamp
    })
}

fn delay_event(ms: u32) -> Value {
    json!({"type": 4, "page": 0, "code": 0, "extraData": ms, "timestamp": 0})
}

fn binding(id: &str, macro_id: &str, trigger_hid: u16, playback: u8) -> Value {
    json!({
        "type": "customAction",
        "id": id,
        "macro_id": macro_id,
        "trigger_data": {"hidCode": trigger_hid, "page": 1, "type": 2, "direction": 1},
        "playback_options_data": {"type": playback, "num_repeat": 2, "repeat_delay": 10}
    })
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = samples.len();
    if n % 2 == 1 {
        samples[n / 2]
    } else {
        (samples[n / 2 - 1] + samples[n / 2]) / 2.0
    }
}

#[test]
fn saved_profile_proof_measures_another_stored_key_through_stdio() {
    let dir = tempfile::tempdir().unwrap();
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
        .find(|tool| tool["name"] == "saved_hold_proof")
        .unwrap()["inputSchema"]
        .clone();
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["required"],
        json!(["profiles_dir", "profile", "macro_id", "iters"])
    );
    assert_eq!(schema["properties"]["iters"]["minimum"], 1);
    assert_eq!(schema["properties"]["iters"]["maximum"], 30);

    let written = rpc.tool_json(
        "bind_hold",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "sentence",
            "trigger": "Numpad 4",
            "hold_key": "B",
            "hold_ms": 120
        }),
    );
    assert_eq!(written["macro_id"], "hold-KEY_KP4");
    assert_eq!(written["binding_id"], "trig-KEY_KP4");
    assert_eq!(written["hold_key"]["evdev_name"], "KEY_B");
    let before = snapshot(dir.path());
    let macro_id = written["macro_id"].as_str().unwrap();

    let proof = rpc.tool_json(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "sentence",
            "macro_id": macro_id,
            "iters": 3
        }),
    );
    assert_eq!(snapshot(dir.path()), before, "proof must not write files");
    assert_eq!(proof["source"], "saved_profile");
    assert_eq!(proof["level"], "engine");
    assert_eq!(proof["profile"], "sentence");
    assert_eq!(proof["macro_id"], macro_id);
    assert_eq!(proof["macro_name"], "hold KEY_B for 120 ms");
    assert_eq!(proof["binding_id"], "trig-KEY_KP4");
    assert_eq!(proof["shape"], "key_down_delay_key_up");
    assert_eq!(proof["hold_key"]["evdev_name"], "KEY_B");
    assert_eq!(proof["hold_key"]["page"], 1);
    assert_eq!(proof["hold_key"]["hid_usage"], 5);
    assert_eq!(proof["hold_key"]["evdev"], 48);
    assert_eq!(proof["hold_ms_target"], 120);
    assert_eq!(proof["iters"], 3);
    assert_eq!(proof["within_10ms"], true, "{proof}");
    let note = proof["note"].as_str().unwrap();
    assert!(note.contains("KEY_B"), "{note}");
    assert!(note.contains("saved profile `sentence`"), "{note}");
    assert!(!note.contains("KEY_E"), "{note}");
    let samples: Vec<f64> = proof["samples_ms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .collect();
    assert_eq!(samples.len(), 3);
    assert!((median(samples) - 120.0).abs() <= 10.0, "median {proof}");

    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("sentence.json")).unwrap())
            .unwrap();
    assert_eq!(
        proof["stored_events"], file["macros"][0]["events"],
        "proof must report the exact stored events"
    );
    assert_eq!(proof["stored_events"][0]["code"], 5);
    assert_eq!(proof["stored_events"][1]["extraData"], 120);
    assert_eq!(proof["stored_events"][2]["code"], 5);
    assert_eq!(proof["stored_events"][2]["extraData"], 0);

    let synthetic = rpc.tool_json("hold_proof", json!({"hold_ms": 20, "iters": 1}));
    assert_eq!(synthetic["source"], "synthetic");
    assert!(synthetic["note"].as_str().unwrap().contains("KEY_E"));
    assert!(synthetic.get("hold_key").is_none(), "{synthetic}");
    assert!(synthetic.get("stored_events").is_none(), "{synthetic}");

    let validated = rpc.tool_json(
        "validate",
        json!({"profiles_dir": dir.path().display().to_string()}),
    );
    assert_eq!(validated["ok"], true, "{validated}");
    let validate = Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .arg("--profiles")
        .arg(dir.path())
        .arg("--validate")
        .output()
        .expect("macro-daemon --validate runs");
    assert!(validate.status.success(), "{validate:?}");
}

#[test]
fn saved_proof_accepts_timestamps_and_rejects_unsupported_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let profile = json!({
        "version": 1,
        "profile": {"name": "shapes", "apps": []},
        "macros": [
            {"id": "m-ts", "name": "timed hold", "events": [key_event(5, true, 0), key_event(5, false, 80)]},
            {"id": "m-chord", "name": "chord", "events": [
                key_event(4, true, 0), delay_event(10), key_event(4, false, 0),
                key_event(5, true, 0), delay_event(10), key_event(5, false, 0)
            ]},
            {"id": "m-mismatch", "name": "mismatch", "events": [
                key_event(5, true, 0), delay_event(20), key_event(6, false, 0)
            ]},
            {"id": "m-mouse", "name": "wheel", "events": [
                {"type": 1, "page": 0, "code": 0, "extraData": 1, "timestamp": 0}
            ]},
            {"id": "m-mixed", "name": "mixed", "events": [
                key_event(5, true, 1), delay_event(20), key_event(5, false, 21)
            ]},
            {"id": "m-repeat", "name": "repeat", "events": [
                key_event(5, true, 0), delay_event(20), key_event(5, false, 0)
            ]},
            {"id": "m-unbound", "name": "unbound", "events": [
                key_event(5, true, 0), delay_event(20), key_event(5, false, 0)
            ]},
            {"id": "m-too-long", "name": "too long", "events": [
                key_event(5, true, 0), delay_event(60_001), key_event(5, false, 0)
            ]},
            {"id": "m-budget", "name": "budget", "events": [
                key_event(5, true, 0), delay_event(5_000), key_event(5, false, 0)
            ]},
            {"id": "m-zero-ts", "name": "zero timestamps", "events": [
                key_event(5, true, 0), key_event(5, false, 0)
            ]},
            {"id": "m-deleted", "name": "deleted", "is_deleted": 1, "events": [
                key_event(5, true, 0), delay_event(20), key_event(5, false, 0)
            ]}
        ],
        "bindings": [
            binding("b-ts", "m-ts", 62, 0),
            binding("b-chord", "m-chord", 63, 0),
            binding("b-mismatch", "m-mismatch", 64, 0),
            binding("b-mouse", "m-mouse", 65, 0),
            binding("b-mixed", "m-mixed", 66, 0),
            binding("b-repeat", "m-repeat", 67, 1),
            binding("b-too-long", "m-too-long", 68, 0),
            binding("b-budget", "m-budget", 69, 0),
            binding("b-zero-ts", "m-zero-ts", 70, 0),
            binding("b-deleted", "m-deleted", 71, 0)
        ]
    });
    std::fs::write(
        dir.path().join("shapes.json"),
        format!("{}\n", serde_json::to_string_pretty(&profile).unwrap()),
    )
    .unwrap();
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let dir_text = dir.path().display().to_string();

    let timestamped = rpc.tool_json(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "shapes",
            "macro_id": "m-ts",
            "iters": 2
        }),
    );
    assert_eq!(timestamped["source"], "saved_profile");
    assert_eq!(timestamped["shape"], "timestamped_key_down_key_up");
    assert_eq!(timestamped["hold_key"]["evdev_name"], "KEY_B");
    assert_eq!(timestamped["hold_key"]["evdev"], 48);
    assert_eq!(timestamped["hold_ms_target"], 80);
    assert_eq!(timestamped["within_10ms"], true, "{timestamped}");
    assert_eq!(timestamped["stored_events"], profile["macros"][0]["events"]);

    let rejections = [
        ("m-chord", 1, "unsupported macro shape"),
        (
            "m-mismatch",
            1,
            "releases page 1 code 0x06 after pressing page 1 code 0x05",
        ),
        (
            "m-mouse",
            1,
            "only keyboard key press, delay, and keyboard key release",
        ),
        ("m-mixed", 1, "mixes timestamps with delay events"),
        ("m-repeat", 1, "playback `repeatNTimes`"),
        ("m-unbound", 1, "not referenced by a binding"),
        ("m-too-long", 1, "above the 60000 ms limit"),
        ("m-budget", 13, "exceeds the bounded limit"),
        ("m-zero-ts", 1, "unsupported macro shape"),
        ("m-deleted", 1, "marked deleted (is_deleted=1)"),
        ("m-missing", 1, "no macro `m-missing`"),
    ];
    for (macro_id, iters, needle) in rejections {
        let rejected = rpc.call(
            "saved_hold_proof",
            json!({
                "profiles_dir": dir_text,
                "profile": "shapes",
                "macro_id": macro_id,
                "iters": iters
            }),
        );
        assert_eq!(rejected["isError"], true, "{macro_id}: {rejected}");
        let text = rejected["text"].as_str().unwrap();
        assert!(
            text.contains(needle),
            "{macro_id}: expected `{needle}` in {text}"
        );
    }
    let missing_profile = rpc.call(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "nope",
            "macro_id": "m-ts",
            "iters": 1
        }),
    );
    assert_eq!(missing_profile["isError"], true);
    assert!(
        missing_profile["text"]
            .as_str()
            .unwrap()
            .contains("no profile named `nope`"),
        "{missing_profile}"
    );

    let base = json!({
        "profiles_dir": dir_text,
        "profile": "shapes",
        "macro_id": "m-ts",
        "iters": 1
    });
    let mut with_key = base.clone();
    with_key["key"] = json!("B");
    let unknown = rpc.call("saved_hold_proof", with_key);
    assert_eq!(unknown["isError"], true);
    assert!(
        unknown["text"].as_str().unwrap().contains("key"),
        "{unknown}"
    );
    let mut string_iters = base.clone();
    string_iters["iters"] = json!("2");
    let bad_type = rpc.call("saved_hold_proof", string_iters);
    assert_eq!(bad_type["isError"], true);
    assert!(
        bad_type["text"].as_str().unwrap().contains("iters"),
        "{bad_type}"
    );
    for iters in [0, 31] {
        let mut out_of_range = base.clone();
        out_of_range["iters"] = json!(iters);
        let rejected = rpc.call("saved_hold_proof", out_of_range);
        assert_eq!(rejected["isError"], true, "{iters}: {rejected}");
        assert!(
            rejected["text"].as_str().unwrap().contains("iters"),
            "{iters}: {rejected}"
        );
    }
    assert_eq!(
        snapshot(dir.path()),
        before,
        "proof calls must leave profile files byte-identical"
    );
}

#[test]
fn saved_proof_measures_consumer_key_and_rejects_unmapped_usage() {
    let dir = tempfile::tempdir().unwrap();
    let consumer_event = |pressed: bool| {
        json!({
            "type": 2,
            "page": 12,
            "code": 205,
            "extraData": if pressed { 1 } else { 0 },
            "timestamp": 0
        })
    };
    let profile = json!({
        "version": 1,
        "profile": {"name": "consumer", "apps": []},
        "macros": [
            {"id": "m-playpause", "name": "hold playpause", "events": [
                consumer_event(true), delay_event(30), consumer_event(false)
            ]},
            {"id": "m-unmapped", "name": "unmapped consumer", "events": [
                {"type": 2, "page": 12, "code": 4095, "extraData": 1, "timestamp": 0},
                delay_event(30),
                {"type": 2, "page": 12, "code": 4095, "extraData": 0, "timestamp": 0}
            ]}
        ],
        "bindings": [
            binding("b-playpause", "m-playpause", 62, 0),
            binding("b-unmapped", "m-unmapped", 63, 0)
        ]
    });
    std::fs::write(
        dir.path().join("consumer.json"),
        format!("{}\n", serde_json::to_string_pretty(&profile).unwrap()),
    )
    .unwrap();
    let mut rpc = Rpc::spawn();
    let dir_text = dir.path().display().to_string();
    let proof = rpc.tool_json(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "consumer",
            "macro_id": "m-playpause",
            "iters": 1
        }),
    );
    assert_eq!(proof["source"], "saved_profile");
    assert_eq!(proof["hold_key"]["evdev_name"], "CONSUMER_0x00CD");
    assert_eq!(proof["hold_key"]["page"], 12);
    assert_eq!(proof["hold_key"]["hid_usage"], 205);
    assert_eq!(proof["hold_key"]["evdev"], 164);
    assert_eq!(proof["hold_ms_target"], 30);
    assert_eq!(proof["within_10ms"], true, "{proof}");
    assert_eq!(proof["stored_events"], profile["macros"][0]["events"]);

    let rejected = rpc.call(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "consumer",
            "macro_id": "m-unmapped",
            "iters": 1
        }),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
    assert!(
        rejected["text"]
            .as_str()
            .unwrap()
            .contains("unmapped consumer usage"),
        "{rejected}"
    );
}

#[test]
fn saved_proof_selects_a_play_once_binding_for_shared_macro() {
    let dir = tempfile::tempdir().unwrap();
    let hold_events = || {
        json!([
            key_event(5, true, 0),
            delay_event(20),
            key_event(5, false, 0)
        ])
    };
    let profile = json!({
        "version": 1,
        "profile": {"name": "multi", "apps": []},
        "macros": [
            {"id": "m-mixed", "name": "mixed bindings", "events": hold_events()},
            {"id": "m-double", "name": "double bindings", "events": hold_events()},
            {"id": "m-repeat", "name": "repeat only", "events": hold_events()}
        ],
        "bindings": [
            binding("b-once", "m-mixed", 62, 0),
            binding("b-repeat", "m-mixed", 63, 1),
            binding("b-first", "m-double", 64, 0),
            binding("b-second", "m-double", 65, 0),
            binding("b-other-repeat", "m-repeat", 66, 1)
        ]
    });
    std::fs::write(
        dir.path().join("multi.json"),
        format!("{}\n", serde_json::to_string_pretty(&profile).unwrap()),
    )
    .unwrap();
    let mut rpc = Rpc::spawn();
    let dir_text = dir.path().display().to_string();
    let shared = rpc.tool_json(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "multi",
            "macro_id": "m-mixed",
            "iters": 1
        }),
    );
    assert_eq!(shared["binding_id"], "b-once");
    assert_eq!(shared["hold_key"]["evdev_name"], "KEY_B");
    assert_eq!(shared["hold_ms_target"], 20);
    assert_eq!(shared["within_10ms"], true, "{shared}");

    let double = rpc.tool_json(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "multi",
            "macro_id": "m-double",
            "iters": 1
        }),
    );
    assert_eq!(double["binding_id"], "b-first");
    assert_eq!(double["hold_key"]["evdev_name"], "KEY_B");
    assert_eq!(double["hold_ms_target"], 20);
    assert_eq!(double["within_10ms"], true, "{double}");

    let rejected = rpc.call(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir_text,
            "profile": "multi",
            "macro_id": "m-repeat",
            "iters": 1
        }),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
    let text = rejected["text"].as_str().unwrap();
    assert!(text.contains("no playOnce customAction binding"), "{text}");
    assert!(text.contains("repeatNTimes"), "{text}");
}

#[test]
fn saved_proof_rejects_duplicate_profile_names_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    for (file, macro_id) in [("a.json", "m-a"), ("b.json", "m-b")] {
        let profile = json!({
            "version": 1,
            "profile": {"name": "shared", "apps": []},
            "macros": [{
                "id": macro_id,
                "name": "hold",
                "events": [key_event(5, true, 0), delay_event(20), key_event(5, false, 0)]
            }],
            "bindings": [binding("b-shared", macro_id, 62, 0)]
        });
        std::fs::write(
            dir.path().join(file),
            format!("{}\n", serde_json::to_string_pretty(&profile).unwrap()),
        )
        .unwrap();
    }
    let before = snapshot(dir.path());
    let mut rpc = Rpc::spawn();
    let rejected = rpc.call(
        "saved_hold_proof",
        json!({
            "profiles_dir": dir.path().display().to_string(),
            "profile": "shared",
            "macro_id": "m-a",
            "iters": 1
        }),
    );
    assert_eq!(rejected["isError"], true, "{rejected}");
    let text = rejected["text"].as_str().unwrap();
    assert!(text.contains("duplicate profile name `shared`"), "{text}");
    assert!(text.contains("a.json"), "{text}");
    assert!(text.contains("b.json"), "{text}");
    assert_eq!(snapshot(dir.path()), before);
}
