//! CLI diagnostics: plan trace, observed engine trace, JSON layers, and status file.
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn profile_json() -> String {
    json!({
        "version": 1,
        "profile": { "name": "diag", "apps": [] },
        "macros": [
            {
                "id": "m-hold",
                "name": "hold-e",
                "events": [
                    { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 100, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
                ]
            },
            {
                "id": "m-stop",
                "name": "long-hold-e",
                "events": [
                    { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 500, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
                ]
            },
            {
                "id": "m-tail",
                "name": "tail-delay-e",
                "events": [
                    { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 20, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 300, "timestamp": 0 }
                ]
            },
            {
                "id": "m-repeat",
                "name": "repeat-a",
                "events": [
                    { "type": 2, "page": 1, "code": 4, "extraData": 1, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 40, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 4, "extraData": 0, "timestamp": 0 }
                ]
            },
            {
                "id": "m-loop",
                "name": "loop-e",
                "events": [
                    { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 100, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
                ]
            },
            {
                "id": "m-mixed",
                "name": "mixed-timing",
                "events": [
                    { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
                    { "type": 4, "page": 0, "code": 0, "extraData": 500, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 10 }
                ]
            }
        ],
        "bindings": [
            {
                "type": "customAction",
                "id": "b-hold",
                "macro_id": "m-hold",
                "trigger_data": { "hidCode": 92, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 0 }
            },
            {
                "type": "customAction",
                "id": "b-stop",
                "macro_id": "m-stop",
                "trigger_data": { "hidCode": 96, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 0 }
            },
            {
                "type": "customAction",
                "id": "b-tail",
                "macro_id": "m-tail",
                "trigger_data": { "hidCode": 97, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 0 }
            },
            {
                "type": "customAction",
                "id": "b-repeat",
                "macro_id": "m-repeat",
                "trigger_data": { "hidCode": 93, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 1, "num_repeat": 2, "repeat_delay": 30 }
            },
            {
                "type": "customAction",
                "id": "b-loop",
                "macro_id": "m-loop",
                "trigger_data": { "hidCode": 94, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 2, "num_repeat": 1, "repeat_delay": 0 }
            },
            {
                "type": "customAction",
                "id": "b-mixed",
                "macro_id": "m-mixed",
                "trigger_data": { "hidCode": 95, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 0 }
            }
        ]
    })
    .to_string()
}

fn profiles_dir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("diag.json"), profile_json()).unwrap();
    tmp
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .arg("--profiles")
        .arg(dir)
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

fn parse_one_json(output: &Output) -> Value {
    let text = stdout(output);
    let lines: Vec<&str> = text.trim().split('\n').collect();
    assert_eq!(lines.len(), 1, "stdout must be one JSON object: {text:?}");
    serde_json::from_str(lines[0]).expect("stdout is valid JSON")
}

#[test]
fn trace_is_labeled_as_a_plan_with_unavailable_receiver() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(&dir, &["--trace", "diag:m-hold"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(
        text.contains("measurement: plan only (authored offsets; not executed)"),
        "{text}"
    );
    assert!(
        text.contains("plan (authored offsets; not a measurement):"),
        "{text}"
    );
    assert!(text.contains("KEY_E (18) down"), "{text}");
    assert!(text.contains("sleep 100ms"), "{text}");
    assert!(text.contains("KEY_E (18) up"), "{text}");
    assert!(
        text.contains("runs=1  single_run_ms=100  total_ms=100"),
        "{text}"
    );
    assert!(
        text.contains("receiver: unavailable (no receiver attached"),
        "{text}"
    );
    assert!(
        text.contains("receiver_pass: not evaluated (no receiver measurement)"),
        "{text}"
    );
    assert!(!text.contains("observed +"), "{text}");
    assert!(!text.contains("observed engine"), "{text}");

    let json_out = cli(&dir, &["--trace", "diag:m-hold", "--json"]);
    assert!(json_out.status.success(), "{json_out:?}");
    let parsed = parse_one_json(&json_out);
    assert_eq!(parsed["profile"], "diag");
    assert_eq!(parsed["macro_id"], "m-hold");
    assert_eq!(parsed["macro_name"], "hold-e");
    assert_eq!(parsed["playback"], "playOnce");
    assert_eq!(parsed["source"], "plan");
    assert_eq!(parsed["plan"]["single_run_ms"], 100);
    assert_eq!(parsed["plan"]["runs"], 1);
    assert_eq!(parsed["plan"]["total_ms"], 100);
    assert_eq!(parsed["plan"]["event_offsets_ms"], json!([0, 100, 100]));
    assert!(parsed["engine"].is_null(), "{parsed}");
    assert!(parsed["injector"].is_null(), "{parsed}");
    assert_eq!(parsed["receiver"]["status"], "unavailable");
    assert!(parsed["receiver"]["reason"]
        .as_str()
        .unwrap()
        .contains("no receiver attached"));
    assert!(parsed.get("receiver_pass").is_some());
    assert!(parsed["receiver_pass"].is_null(), "{parsed}");
}

#[test]
fn trace_execute_reports_observed_engine_times_and_keeps_receiver_unavailable() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(&dir, &["--trace", "diag:m-hold", "--execute"]);
    assert!(out.status.success(), "{out:?}");
    let text = stdout(&out);
    assert!(
        text.contains("measurement: plan + observed engine (wall clock at Injector call boundary; MockInjector, not /dev/uinput or a receiver)"),
        "{text}"
    );
    assert!(
        text.contains("observed engine (wall clock at Injector call boundary; MockInjector, not /dev/uinput):"),
        "{text}"
    );
    assert!(text.contains("macro event 0, planned +0ms"), "{text}");
    assert!(text.contains("observed +"), "{text}");
    assert!(text.contains("KEY_E (18) down"), "{text}");
    assert!(text.contains("KEY_E (18) up"), "{text}");
    assert!(text.contains("hold KEY_E (18): observed "), "{text}");
    assert!(text.contains("(planned 100 ms)"), "{text}");
    assert!(text.contains("held keys at completion: none"), "{text}");
    assert!(
        text.contains("receiver: unavailable (no receiver attached"),
        "{text}"
    );
    assert!(
        text.contains("receiver_pass: not evaluated (no receiver measurement)"),
        "{text}"
    );

    let json_out = cli(&dir, &["--trace", "diag:m-hold", "--execute", "--json"]);
    assert!(json_out.status.success(), "{json_out:?}");
    let parsed = parse_one_json(&json_out);
    assert_eq!(parsed["source"], "observed_engine");
    assert!(parsed["injector"]
        .as_str()
        .unwrap()
        .contains("mock (engine call boundary; not /dev/uinput)"));
    let engine = &parsed["engine"];
    assert_eq!(engine["source"], "observed_engine");
    assert!(engine["boundary"]
        .as_str()
        .unwrap()
        .contains("not device readback"));
    assert_eq!(engine["planned_ms"], 100);
    assert_eq!(engine["iterations"], 1);
    assert_eq!(engine["injected"], 2);
    assert_eq!(engine["skipped"], 0);
    assert_eq!(engine["cancelled"], false);
    assert!(engine["error"].is_null());
    assert_eq!(engine["held_at_end"], json!([]));
    assert_eq!(engine["events"].as_array().unwrap().len(), 2);
    assert_eq!(engine["events"][0]["plan_index"], 0);
    assert_eq!(engine["events"][0]["planned_offset_ms"], 0);
    assert_eq!(
        engine["events"][0]["action"],
        json!({"kind": "key", "evdev": 18, "pressed": true})
    );
    assert_eq!(engine["events"][1]["plan_index"], 2);
    assert_eq!(engine["events"][1]["planned_offset_ms"], 100);
    assert_eq!(
        engine["events"][1]["action"],
        json!({"kind": "key", "evdev": 18, "pressed": false})
    );
    let press_ms = engine["events"][0]["observed_ms"].as_f64().unwrap();
    let release_ms = engine["events"][1]["observed_ms"].as_f64().unwrap();
    assert!(press_ms >= 0.0, "{press_ms}");
    assert!(release_ms > press_ms, "{press_ms} {release_ms}");
    assert_eq!(engine["holds"].as_array().unwrap().len(), 1);
    let hold = &engine["holds"][0];
    assert_eq!(hold["input"], json!({"kind": "key", "evdev": 18}));
    assert_eq!(hold["planned_hold_ms"], 100.0);
    let duration_ms = hold["duration_ms"].as_f64().unwrap();
    assert!(
        duration_ms >= 85.0,
        "observed hold must wait at least near the 100 ms plan: {hold}"
    );
    assert!(engine["elapsed_ms"].as_f64().unwrap() >= duration_ms);
    assert_eq!(parsed["receiver"]["status"], "unavailable");
    assert!(parsed["receiver_pass"].is_null(), "{parsed}");
}

#[test]
fn trace_execute_cancels_mid_hold_and_reports_only_cleanup_release() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(
        &dir,
        &[
            "--trace",
            "diag:m-stop",
            "--execute",
            "--cancel-after-ms",
            "50",
            "--json",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let parsed = parse_one_json(&out);
    assert_eq!(parsed["source"], "observed_engine");
    assert_eq!(parsed["cancel_after_ms"], 50);
    let requested_ms = parsed["cancel_requested_ms"].as_f64().unwrap();
    assert!(
        (20.0..450.0).contains(&requested_ms),
        "stop request must occur during the 500 ms wait: {requested_ms}"
    );
    let latency_ms = parsed["cleanup_latency_ms"].as_f64().unwrap();
    assert!(
        (0.0..200.0).contains(&latency_ms),
        "cleanup release must follow promptly: {latency_ms}"
    );
    let engine = &parsed["engine"];
    assert_eq!(engine["cancelled"], true, "{engine}");
    assert!(engine["error"].is_null(), "{engine}");
    assert_eq!(engine["planned_ms"], 500);
    assert_eq!(
        engine["injected"], 1,
        "only the initial press may be injected: {engine}"
    );
    assert_eq!(engine["held_at_end"], json!([]));
    assert_eq!(engine["events_total"], 2);
    let events = engine["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["plan_index"], 0);
    assert_eq!(
        events[0]["action"],
        json!({"kind": "key", "evdev": 18, "pressed": true})
    );
    assert_eq!(events[1]["plan_index"], Value::Null);
    assert_eq!(events[1]["planned_offset_ms"], Value::Null);
    assert_eq!(
        events[1]["action"],
        json!({"kind": "key", "evdev": 18, "pressed": false})
    );
    let cleanup_ms = events[1]["observed_ms"].as_f64().unwrap();
    assert!(
        cleanup_ms < 450.0,
        "stop must interrupt the 500 ms wait: {cleanup_ms}"
    );
    assert_eq!(engine["holds"].as_array().unwrap().len(), 1);
    let hold = &engine["holds"][0];
    assert_eq!(hold["input"], json!({"kind": "key", "evdev": 18}));
    assert!(hold["planned_hold_ms"].is_null(), "{hold}");
    assert!(hold["duration_ms"].as_f64().unwrap() < 450.0, "{hold}");
    assert_eq!(parsed["receiver"]["status"], "unavailable");
    assert!(parsed["receiver_pass"].is_null());

    let human = cli(
        &dir,
        &[
            "--trace",
            "diag:m-stop",
            "--execute",
            "--cancel-after-ms",
            "50",
        ],
    );
    assert!(human.status.success(), "{human:?}");
    let text = stdout(&human);
    assert!(text.contains("stop request: +50ms"), "{text}");
    assert!(text.contains("cleanup release"), "{text}");
    assert!(text.contains("stop request observed at +"), "{text}");
    assert!(text.contains("cleanup release latency "), "{text}");
    assert!(text.contains("cancelled true"), "{text}");
    assert!(text.contains("held keys at completion: none"), "{text}");
}

#[test]
fn trace_execute_cancel_while_nothing_held_leaves_cleanup_latency_null() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(
        &dir,
        &[
            "--trace",
            "diag:m-tail",
            "--execute",
            "--cancel-after-ms",
            "100",
            "--json",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let parsed = parse_one_json(&out);
    assert_eq!(parsed["source"], "observed_engine");
    assert_eq!(parsed["cancel_after_ms"], 100);
    let requested_ms = parsed["cancel_requested_ms"].as_f64().unwrap();
    assert!(
        (50.0..300.0).contains(&requested_ms),
        "stop request must occur during the trailing 300 ms wait: {requested_ms}"
    );
    assert!(parsed["cleanup_latency_ms"].is_null(), "{parsed}");
    let engine = &parsed["engine"];
    assert_eq!(engine["cancelled"], true, "{engine}");
    assert!(engine["cleanup_release_ms"].is_null(), "{engine}");
    assert_eq!(engine["planned_ms"], 320);
    assert_eq!(engine["injected"], 2, "{engine}");
    assert_eq!(engine["events_total"], 2, "{engine}");
    assert_eq!(engine["held_at_end"], json!([]));
    let events = engine["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event["plan_index"].is_u64()));
    assert_eq!(engine["holds_total"], 1);
    let hold = &engine["holds"][0];
    assert_eq!(hold["planned_hold_ms"], 20.0, "{hold}");

    let human = cli(
        &dir,
        &[
            "--trace",
            "diag:m-tail",
            "--execute",
            "--cancel-after-ms",
            "100",
        ],
    );
    assert!(human.status.success(), "{human:?}");
    let text = stdout(&human);
    assert!(text.contains("stop request: +100ms"), "{text}");
    assert!(text.contains("stop request observed at +"), "{text}");
    assert!(
        !text.contains("cleanup release latency"),
        "no cleanup release means no latency line: {text}"
    );
    assert!(text.contains("cancelled true"), "{text}");
    assert!(text.contains("held keys at completion: none"), "{text}");
}

#[test]
fn trace_execute_cancel_reports_run_relative_cleanup_latency_in_a_later_repeat() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(
        &dir,
        &[
            "--trace",
            "diag:m-repeat",
            "--execute",
            "--cancel-after-ms",
            "90",
            "--json",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let parsed = parse_one_json(&out);
    assert_eq!(parsed["source"], "observed_engine");
    assert_eq!(parsed["cancel_after_ms"], 90);
    let requested_ms = parsed["cancel_requested_ms"].as_f64().unwrap();
    assert!(
        (80.0..140.0).contains(&requested_ms),
        "stop request must occur during the second 40 ms hold: {requested_ms}"
    );
    let engine = &parsed["engine"];
    assert_eq!(engine["cancelled"], true, "{engine}");
    assert_eq!(engine["planned_ms"], 110);
    assert_eq!(engine["injected"], 3, "{engine}");
    assert_eq!(engine["events_total"], 4, "{engine}");
    assert_eq!(engine["holds_total"], 2, "{engine}");
    assert_eq!(engine["held_at_end"], json!([]));
    let cleanup_run_ms = engine["cleanup_release_ms"].as_f64().unwrap();
    assert!(
        cleanup_run_ms >= requested_ms - 0.001,
        "cleanup release at +{cleanup_run_ms} ms must follow the +{requested_ms} ms request"
    );
    let latency_ms = parsed["cleanup_latency_ms"].as_f64().unwrap();
    assert!(
        (0.0..50.0).contains(&latency_ms),
        "cleanup release must follow promptly: {latency_ms}"
    );
    assert!(
        ((cleanup_run_ms - requested_ms) - latency_ms).abs() <= 0.01,
        "latency {latency_ms} must use run-relative cleanup release {cleanup_run_ms} minus request {requested_ms}"
    );
    let events = engine["events"].as_array().unwrap();
    assert_eq!(events.len(), 4, "{events:?}");
    assert_eq!(events[3]["plan_index"], Value::Null);
    assert_eq!(events[3]["planned_offset_ms"], Value::Null);
    assert_eq!(
        events[3]["action"],
        json!({"kind": "key", "evdev": 30, "pressed": false})
    );
    let cleanup_event_ms = events[3]["observed_ms"].as_f64().unwrap();
    assert!(
        cleanup_event_ms < 45.0,
        "cleanup event stays on the second iteration clock: {cleanup_event_ms}"
    );
    let holds = engine["holds"].as_array().unwrap();
    assert_eq!(holds.len(), 2);
    assert!(holds[1]["planned_hold_ms"].is_null(), "{holds:?}");
    assert_eq!(parsed["receiver"]["status"], "unavailable");
}

#[test]
fn trace_execute_completed_run_ignores_late_cancel_timer() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(
        &dir,
        &[
            "--trace",
            "diag:m-hold",
            "--execute",
            "--cancel-after-ms",
            "1000",
            "--json",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let parsed = parse_one_json(&out);
    let engine = &parsed["engine"];
    assert_eq!(engine["cancelled"], false, "{engine}");
    assert_eq!(engine["injected"], 2, "{engine}");
    assert!(engine["cleanup_release_ms"].is_null(), "{engine}");
    assert!(parsed["cancel_requested_ms"].is_null(), "{parsed}");
    assert!(parsed["cleanup_latency_ms"].is_null(), "{parsed}");
}

#[test]
fn trace_execute_refuses_gate_driven_playback_modes() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(&dir, &["--trace", "diag:m-loop", "--execute"]);
    assert!(
        !out.status.success(),
        "looping playback cannot execute without a gate"
    );
    let errors = stderr(&out);
    assert!(
        errors.contains("--execute supports playOnce and repeatNTimes only"),
        "{errors}"
    );
    assert!(errors.contains("repeatWhilePressed"), "{errors}");
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));

    let plan = cli(&dir, &["--trace", "diag:m-loop"]);
    assert!(plan.status.success(), "{plan:?}");
    assert!(
        stdout(&plan).contains("measurement: plan only (authored offsets; not executed)"),
        "{}",
        stdout(&plan)
    );
}

#[test]
fn trace_execute_reports_each_repeat_iteration_and_hold() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(&dir, &["--trace", "diag:m-repeat", "--execute", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let parsed = parse_one_json(&out);
    assert_eq!(parsed["plan"]["runs"], 2);
    assert_eq!(parsed["plan"]["single_run_ms"], 40);
    assert_eq!(parsed["plan"]["repeat_delay_ms"], 30);
    assert_eq!(parsed["plan"]["total_ms"], 110);
    let engine = &parsed["engine"];
    assert_eq!(engine["iterations"], 2);
    assert_eq!(engine["injected"], 4);
    let events = engine["events"].as_array().unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events
            .iter()
            .map(|event| event["iteration"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        vec![1, 1, 2, 2]
    );
    let holds = engine["holds"].as_array().unwrap();
    assert_eq!(holds.len(), 2);
    for hold in holds {
        assert_eq!(hold["input"], json!({"kind": "key", "evdev": 30}));
        assert_eq!(hold["planned_hold_ms"], 40.0);
        let duration = hold["duration_ms"].as_f64().unwrap();
        assert!(duration >= 35.0, "{hold}");
    }
    assert!(engine["elapsed_ms"].as_f64().unwrap() >= 90.0, "{engine}");
    assert_eq!(parsed["receiver"]["status"], "unavailable");
    assert!(parsed["receiver_pass"].is_null());
}

#[test]
fn flag_validation_requires_trace_for_execute_and_json() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");

    let execute = cli(&dir, &["--execute"]);
    assert!(!execute.status.success());
    assert!(
        stderr(&execute).contains("--execute requires --trace PROFILE:MACRO"),
        "{}",
        stderr(&execute)
    );

    let json_out = cli(&dir, &["--json"]);
    assert!(!json_out.status.success());
    assert!(
        stderr(&json_out).contains("--json requires --trace PROFILE:MACRO"),
        "{}",
        stderr(&json_out)
    );

    let status = tmp.path().join("status.json");
    let combined = cli(
        &dir,
        &[
            "--trace",
            "diag:m-hold",
            "--status-file",
            status.to_str().unwrap(),
        ],
    );
    assert!(!combined.status.success());
    assert!(
        stderr(&combined).contains("--status-file cannot be combined with --trace"),
        "{}",
        stderr(&combined)
    );
    assert!(
        !status.exists(),
        "rejected flags must not create a status file"
    );

    let cancel_plan = cli(&dir, &["--trace", "diag:m-hold", "--cancel-after-ms", "30"]);
    assert!(!cancel_plan.status.success());
    assert!(
        stderr(&cancel_plan).contains("--cancel-after-ms requires --trace PROFILE:MACRO --execute"),
        "{}",
        stderr(&cancel_plan)
    );
    let cancel_bare = cli(&dir, &["--cancel-after-ms", "30"]);
    assert!(!cancel_bare.status.success());
    assert!(
        stderr(&cancel_bare).contains("--cancel-after-ms requires --trace PROFILE:MACRO --execute"),
        "{}",
        stderr(&cancel_bare)
    );
}

#[test]
fn dry_run_daemon_creates_empty_status_snapshot() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let status = tmp.path().join("state").join("diagnostics.json");
    let out = cli(
        &dir,
        &["--dry-run", "--status-file", status.to_str().unwrap()],
    );
    assert!(out.status.success(), "{out:?}");
    let text = std::fs::read_to_string(&status).expect("status file written");
    let parsed: Value = serde_json::from_str(&text).expect("status file is JSON");
    assert_eq!(parsed, json!({"active_runs": [], "held_inputs": []}));
    assert_eq!(
        std::fs::read_dir(status.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .count(),
        1,
        "atomic status write leaves no temp file behind"
    );
}

#[test]
fn trace_execute_json_keeps_engine_warnings_on_stderr_and_stdout_one_object() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let out = cli(&dir, &["--trace", "diag:m-mixed", "--execute", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let parsed = parse_one_json(&out);
    assert_eq!(parsed["ok"], true, "{parsed}");
    assert_eq!(parsed["source"], "observed_engine");
    assert_eq!(parsed["plan"]["event_offsets_ms"], json!([0, 0, 10]));
    let text = stderr(&out);
    assert!(
        text.contains("mixes absolute timestamps with delay events"),
        "engine warning must stay on stderr: {text}"
    );
}

#[test]
fn trace_json_errors_emit_one_json_object_and_nonzero_exit() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");

    let looping = cli(&dir, &["--trace", "diag:m-loop", "--execute", "--json"]);
    assert!(!looping.status.success());
    let parsed = parse_one_json(&looping);
    assert_eq!(parsed["ok"], false, "{parsed}");
    assert!(parsed["error"]
        .as_str()
        .unwrap()
        .contains("--execute supports playOnce and repeatNTimes only"));

    let missing = cli(&dir, &["--trace", "diag:missing", "--json"]);
    assert!(!missing.status.success());
    let parsed = parse_one_json(&missing);
    assert_eq!(parsed["ok"], false, "{parsed}");
    assert!(parsed["error"]
        .as_str()
        .unwrap()
        .contains("no macro `missing`"));
}

#[test]
fn unwritable_status_parent_fails_daemon_startup() {
    let tmp = profiles_dir();
    let dir = tmp.path().join("profiles");
    let blocker = tmp.path().join("blocker");
    std::fs::write(&blocker, "not a directory").unwrap();
    let status = blocker.join("status.json");
    let out = cli(
        &dir,
        &["--dry-run", "--status-file", status.to_str().unwrap()],
    );
    assert!(!out.status.success(), "{out:?}");
    assert!(
        stderr(&out).contains("writing initial diagnostics status file"),
        "{}",
        stderr(&out)
    );
}
