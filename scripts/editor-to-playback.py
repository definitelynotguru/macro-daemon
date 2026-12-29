#!/usr/bin/env python3
"""Run the editor-to-playback proof across Rune, the daemon, stdio MCP, and Chromium."""

import argparse
import hashlib
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
STAGE_DIR = HERE / "editor-to-playback"
VULKAN_ICD = "/usr/share/vulkan/icd.d/lvp_icd.json"
PROFILE_FILE = "empty.json"
PROFILE_NAME = "empty"
TOLERANCE_MS = 10.0
KEY_E = 18
HID_E = 8
OUT_MARKER = ".editor-to-playback-out"


class CheckFailure(Exception):
    pass


def require(condition, message):
    if not condition:
        raise CheckFailure(message)


def is_within(path, root):
    try:
        path.relative_to(root)
        return True
    except ValueError:
        return False


def run_cmd(cmd, *, env=None, timeout=120):
    return subprocess.run(
        [str(part) for part in cmd],
        env=env,
        text=True,
        capture_output=True,
        timeout=timeout,
    )


def record_logs(logs_dir, label, cmd, proc):
    text = (
        f"$ {shlex.join(str(part) for part in cmd)}\n"
        f"exit={proc.returncode}\n"
        f"--- stdout ---\n{proc.stdout}"
        f"\n--- stderr ---\n{proc.stderr}"
    )
    (logs_dir / f"{label}.txt").write_text(text)


def checked(cmd, label, logs_dir, *, env=None, timeout=120):
    proc = run_cmd(cmd, env=env, timeout=timeout)
    record_logs(logs_dir, label, cmd, proc)
    require(
        proc.returncode == 0,
        f"{label} exited {proc.returncode}: {proc.stderr.strip() or proc.stdout.strip()}",
    )
    return proc


def parse_one_json(stdout, label):
    lines = [line for line in stdout.splitlines() if line.strip()]
    require(
        len(lines) == 1,
        f"{label} must print one JSON object, got {len(lines)} lines: {stdout[:600]}",
    )
    return json.loads(lines[0])


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def reset_dir(path):
    if path.exists():
        shutil.rmtree(path)
    path.mkdir(parents=True)


def remove_file(path):
    if path.exists():
        path.unlink()


def tree_element(tree, key):
    return next(
        (
            element
            for element in tree.get("elements", [])
            if element.get("key") == key and not element.get("exiting")
        ),
        None,
    )


def tree_texts(tree):
    return [
        element["text"]
        for element in tree.get("elements", [])
        if not element.get("exiting") and isinstance(element.get("text"), str)
    ]


def rune_env():
    env = os.environ.copy()
    if Path(VULKAN_ICD).is_file():
        env.setdefault("VK_ICD_FILENAMES", VULKAN_ICD)
    return env


def check_hold_profile(profile, delay_ms, profile_name=PROFILE_NAME):
    require(profile["profile"]["name"] == profile_name, f"unexpected profile name: {profile['profile']}")
    require(len(profile["macros"]) == 1, f"expected one macro: {profile['macros']}")
    require(len(profile["bindings"]) == 1, f"expected one binding: {profile['bindings']}")
    macro = profile["macros"][0]
    expected_events = [
        {"type": 2, "page": 1, "code": HID_E, "extraData": 1, "timestamp": 0},
        {"type": 4, "page": 0, "code": 0, "extraData": delay_ms, "timestamp": 0},
        {"type": 2, "page": 1, "code": HID_E, "extraData": 0, "timestamp": 0},
    ]
    require(macro["events"] == expected_events, f"saved events differ: {macro['events']}")
    binding = profile["bindings"][0]
    require(binding["type"] == "customAction", f"unexpected binding type: {binding}")
    require(binding["macro_id"] == macro["id"], f"binding macro_id differs: {binding}")
    require(
        binding["trigger_data"] == {"hidCode": 92, "page": 1, "type": 2, "direction": 1},
        f"trigger is not Keypad 4 press: {binding['trigger_data']}",
    )
    require(
        binding["playback_options_data"]
        == {"type": 0, "num_repeat": 1, "repeat_delay": 15},
        f"playback is not playOnce: {binding['playback_options_data']}",
    )
    return macro, binding


def check_rune_tree(tree, macro_id, delay_ms):
    require(tree.get("title") == "Macro Editor", f"unexpected window title: {tree.get('title')}")
    row = tree_element(tree, f"row/{PROFILE_FILE}/{macro_id}")
    require(row is not None, f"selected macro row missing for {macro_id}")
    require(
        row.get("fill", "").lower().startswith("#ff6a00"),
        f"selected macro row is not orange: {row}",
    )
    trigger = tree_element(tree, "trigger")
    require(trigger is not None, "trigger button missing")
    require(
        trigger.get("label") == "Trigger: Keypad 4 (press)",
        f"trigger label differs: {trigger.get('label')}",
    )
    delay = tree_element(tree, "delay-1")
    require(delay is not None, "delay chip missing")
    require(
        delay.get("label") == f"Edit interval {delay_ms} ms",
        f"delay chip label differs: {delay.get('label')}",
    )
    key_press = tree_element(tree, "key-0")
    key_release = tree_element(tree, "key-2")
    require(key_press is not None and key_press.get("label") == "Select event 0: E press",
            f"press chip differs: {key_press}")
    require(key_release is not None and key_release.get("label") == "Select event 2: E release",
            f"release chip differs: {key_release}")
    texts = tree_texts(tree)
    expected_preview = (
        f"simulated preview of new-macro: 2 injected, {delay_ms} planned ms "
        "(MockInjector + FakeWait; engine and receiver timing not observed)"
    )
    require(any(expected_preview in text for text in texts), f"preview line missing: {texts}")
    other_delay = 400 if delay_ms == 250 else 250
    require(
        not any(f"{other_delay} planned ms" in text for text in texts),
        f"stale {other_delay} ms preview remains: {texts}",
    )
    return expected_preview


def run_rune(stage_name, script_name, profiles_dir, trees_dir, snaps_dir, logs_dir, args):
    tree_path = trees_dir / f"{stage_name}.json"
    snap_path = snaps_dir / f"{stage_name}.png"
    cmd = [
        args.studio,
        "--script",
        STAGE_DIR / script_name,
        "--tree",
        tree_path,
        "--snap",
        snap_path,
        "--size",
        "1080x640",
        "--scale",
        str(args.scale),
        profiles_dir,
    ]
    checked(cmd, f"rune-{stage_name}", logs_dir, env=rune_env())
    require(snap_path.is_file() and snap_path.stat().st_size > 8000, f"Rune capture is missing or tiny: {snap_path}")
    return json.loads(tree_path.read_text()), tree_path, snap_path


def stage_rune_create(out, args):
    profiles_dir = out / "profiles"
    trees_dir = out / "trees"
    snaps_dir = out / "snaps"
    logs_dir = out / "logs"
    reset_dir(profiles_dir)
    shutil.copyfile(STAGE_DIR / "empty-profile.json", profiles_dir / PROFILE_FILE)

    tree, tree_path, snap_path = run_rune(
        "create-400ms", "create-400ms.json", profiles_dir, trees_dir, snaps_dir, logs_dir, args
    )
    profile_path = profiles_dir / PROFILE_FILE
    profile = json.loads(profile_path.read_text())
    macro, _ = check_hold_profile(profile, 400)
    preview = check_rune_tree(tree, macro["id"], 400)
    return {
        "macro_id": macro["id"],
        "events": macro["events"],
        "preview": preview,
        "profile": str(profile_path),
        "profile_sha256": sha256(profile_path),
        "tree": str(tree_path),
        "snapshot": str(snap_path),
    }


def stage_rune_reopen_edit(out, args, create_result):
    profiles_dir = out / "profiles"
    profile_path = profiles_dir / PROFILE_FILE
    before = sha256(profile_path)
    tree, tree_path, snap_path = run_rune(
        "edit-250ms", "reopen-edit-250ms.json", profiles_dir, out / "trees", out / "snaps", out / "logs", args
    )
    after = sha256(profile_path)
    require(after != before, "editing the delay to 250 ms did not change the profile file")
    profile = json.loads(profile_path.read_text())
    macro, _ = check_hold_profile(profile, 250)
    require(macro["id"] == create_result["macro_id"], "reopen changed the macro id")
    preview = check_rune_tree(tree, macro["id"], 250)
    return {
        "macro_id": macro["id"],
        "events": macro["events"],
        "preview": preview,
        "profile_sha256_before": before,
        "profile_sha256_after": after,
        "tree": str(tree_path),
        "snapshot": str(snap_path),
    }


def stage_validate(out, args, macro_id):
    profiles_dir = out / "profiles"
    logs_dir = out / "logs"
    studio = checked([args.studio, "--validate", profiles_dir], "studio-validate", logs_dir)
    require("OK   empty.json" in studio.stdout, f"macro-studio validation output differs: {studio.stdout}")
    daemon = checked(
        [args.daemon, "--profiles", profiles_dir, "--validate"], "daemon-validate", logs_dir
    )
    require("trigger hid=0x5c page=1 type=2 dir=1" in daemon.stdout, f"daemon trigger line differs: {daemon.stdout}")
    require(
        "playback=playOnce (client 0 / wire 1) repeats=1 delay=15ms" in daemon.stdout,
        f"daemon playback line differs: {daemon.stdout}",
    )
    require(macro_id in out.joinpath("profiles", PROFILE_FILE).read_text(), "macro id missing from saved file")
    return {
        "studio": "OK empty.json",
        "daemon_trigger": "hid=0x5c page=1 type=2 dir=1",
        "daemon_playback": "playOnce (client 0 / wire 1)",
        "profiles_dir": str(profiles_dir),
    }


def stage_trace_plan(out, args, macro_id):
    spec = f"{PROFILE_NAME}:{macro_id}"
    profiles_dir = out / "profiles"
    logs_dir = out / "logs"
    human = checked(
        [args.daemon, "--profiles", profiles_dir, "--trace", spec], "trace-plan", logs_dir
    )
    text = human.stdout
    require("measurement: plan only (authored offsets; not executed)" in text, f"plan label missing: {text}")
    require("KEY_E (18) down" in text, text)
    require("sleep 250ms" in text, text)
    require("KEY_E (18) up" in text, text)
    require("runs=1  single_run_ms=250  total_ms=250" in text, text)
    require("receiver: unavailable" in text, text)
    require("receiver_pass: not evaluated" in text, text)
    require("observed engine" not in text, text)

    json_out = checked(
        [args.daemon, "--profiles", profiles_dir, "--trace", spec, "--json"], "trace-plan-json", logs_dir
    )
    parsed = parse_one_json(json_out.stdout, "trace plan json")
    require(parsed["source"] == "plan", f"source is not plan: {parsed}")
    require(parsed["engine"] is None, f"plan trace must not carry engine: {parsed}")
    require(parsed["injector"] is None, f"plan trace must not carry an injector: {parsed}")
    require(parsed["cancel_after_ms"] is None, f"plan trace must not carry cancel_after_ms: {parsed}")
    require(parsed["plan"]["event_offsets_ms"] == [0, 250, 250], f"offsets differ: {parsed}")
    require(parsed["plan"]["single_run_ms"] == 250, parsed)
    require(parsed["plan"]["runs"] == 1, parsed)
    require(parsed["plan"]["total_ms"] == 250, parsed)
    require(parsed["receiver"]["status"] == "unavailable", parsed)
    require(parsed["receiver_pass"] is None, parsed)
    return {
        "spec": spec,
        "source": parsed["source"],
        "event_offsets_ms": parsed["plan"]["event_offsets_ms"],
        "total_ms": parsed["plan"]["total_ms"],
        "receiver": parsed["receiver"]["status"],
        "receiver_pass": parsed["receiver_pass"],
    }


def stage_trace_execute(out, args, macro_id):
    spec = f"{PROFILE_NAME}:{macro_id}"
    profiles_dir = out / "profiles"
    logs_dir = out / "logs"
    human = checked(
        [args.daemon, "--profiles", profiles_dir, "--trace", spec, "--execute"],
        "trace-execute",
        logs_dir,
    )
    text = human.stdout
    require("observed engine" in text, text)
    require("hold KEY_E (18): observed " in text, text)
    require("held keys at completion: none" in text, text)
    require("cancelled false" in text, text)
    require("receiver: unavailable" in text, text)

    json_out = checked(
        [args.daemon, "--profiles", profiles_dir, "--trace", spec, "--execute", "--json"],
        "trace-execute-json",
        logs_dir,
    )
    parsed = parse_one_json(json_out.stdout, "trace execute json")
    require(parsed["source"] == "observed_engine", parsed)
    require(parsed["cancel_after_ms"] is None, parsed)
    require("mock (engine call boundary; not /dev/uinput)" in parsed["injector"], parsed)
    engine = parsed["engine"]
    require(engine["source"] == "observed_engine", engine)
    require("not device readback" in engine["boundary"], engine)
    require(engine["cancelled"] is False, engine)
    require(engine["error"] is None, engine)
    require(engine["planned_ms"] == 250, engine)
    require(engine["injected"] == 2, engine)
    require(engine["skipped"] == 0, engine)
    require(engine["held_at_end"] == [], engine)
    require(engine["events_total"] == 2, engine)
    require(engine["holds_total"] == 1, engine)
    events = engine["events"]
    require(events[0]["plan_index"] == 0 and events[0]["planned_offset_ms"] == 0, events[0])
    require(events[0]["action"] == {"kind": "key", "evdev": KEY_E, "pressed": True}, events[0])
    require(events[1]["plan_index"] == 2 and events[1]["planned_offset_ms"] == 250, events[1])
    require(events[1]["action"] == {"kind": "key", "evdev": KEY_E, "pressed": False}, events[1])
    hold = engine["holds"][0]
    require(hold["input"] == {"kind": "key", "evdev": KEY_E}, hold)
    require(hold["planned_hold_ms"] == 250.0, hold)
    hold_ms = hold["duration_ms"]
    require(abs(hold_ms - 250.0) <= TOLERANCE_MS, f"observed hold {hold_ms} ms outside {TOLERANCE_MS} ms of 250 ms")
    require(parsed["receiver"]["status"] == "unavailable", parsed)
    require(parsed["receiver_pass"] is None, parsed)
    return {
        "spec": spec,
        "source": parsed["source"],
        "planned_ms": engine["planned_ms"],
        "observed_hold_ms": hold_ms,
        "observed_release_ms": events[1]["observed_ms"],
        "elapsed_ms": engine["elapsed_ms"],
        "cancelled": engine["cancelled"],
        "held_at_end": engine["held_at_end"],
        "receiver": parsed["receiver"]["status"],
        "receiver_pass": parsed["receiver_pass"],
    }


def stage_stop_mid_playback(out, args, macro_id):
    spec = f"{PROFILE_NAME}:{macro_id}"
    profiles_dir = out / "profiles"
    logs_dir = out / "logs"
    cancel_ms = args.stop_after_ms
    human = checked(
        [
            args.daemon,
            "--profiles",
            profiles_dir,
            "--trace",
            spec,
            "--execute",
            "--cancel-after-ms",
            str(cancel_ms),
        ],
        "trace-stop-human",
        logs_dir,
    )
    text = human.stdout
    require(f"stop request: +{cancel_ms}ms" in text, text)
    require("(cleanup release)" in text, text)
    require("stop request observed at +" in text, text)
    require("cleanup release latency " in text, text)
    require("cancelled true" in text, text)
    require("held keys at completion: none" in text, text)

    json_out = checked(
        [
            args.daemon,
            "--profiles",
            profiles_dir,
            "--trace",
            spec,
            "--execute",
            "--cancel-after-ms",
            str(cancel_ms),
            "--json",
        ],
        "trace-stop-json",
        logs_dir,
    )
    parsed = parse_one_json(json_out.stdout, "trace stop json")
    require(parsed["source"] == "observed_engine", parsed)
    require(parsed["cancel_after_ms"] == cancel_ms, parsed)
    requested_ms = parsed["cancel_requested_ms"]
    latency_ms = parsed["cleanup_latency_ms"]
    require(isinstance(requested_ms, (int, float)), f"stop request time missing: {parsed}")
    require(isinstance(latency_ms, (int, float)), f"cleanup latency missing: {parsed}")
    require(
        cancel_ms - 5 <= requested_ms < (cancel_ms + 250) / 2,
        f"stop request fired at +{requested_ms} ms for a {cancel_ms} ms request",
    )
    require(
        0.0 <= latency_ms <= TOLERANCE_MS,
        f"cleanup release latency {latency_ms} ms exceeds {TOLERANCE_MS} ms after the stop request",
    )
    engine = parsed["engine"]
    require(engine["cancelled"] is True, engine)
    require(engine["error"] is None, engine)
    require(engine["planned_ms"] == 250, engine)
    require(engine["injected"] == 1, f"only the initial press may run before stop: {engine}")
    require(engine["held_at_end"] == [], f"stuck inputs at stop: {engine['held_at_end']}")
    require(engine["events_total"] == 2, engine)
    events = engine["events"]
    require(len(events) == 2, events)
    require(events[0]["plan_index"] == 0 and events[0]["planned_offset_ms"] == 0, events[0])
    require(events[0]["action"] == {"kind": "key", "evdev": KEY_E, "pressed": True}, events[0])
    require(events[1]["plan_index"] is None and events[1]["planned_offset_ms"] is None, events[1])
    require(events[1]["action"] == {"kind": "key", "evdev": KEY_E, "pressed": False}, events[1])
    cleanup_ms = events[1]["observed_ms"]
    cleanup_run_ms = engine["cleanup_release_ms"]
    require(isinstance(cleanup_run_ms, (int, float)), f"run-relative cleanup release missing: {engine}")
    require(
        cleanup_ms < (cancel_ms + 250) / 2,
        f"cleanup release at +{cleanup_ms} ms did not stop the 250 ms hold after a {cancel_ms} ms request",
    )
    require(
        cleanup_run_ms < (cancel_ms + 250) / 2,
        f"run-relative cleanup release at +{cleanup_run_ms} ms did not stop the hold after a {cancel_ms} ms request",
    )
    require(
        abs((cleanup_run_ms - requested_ms) - latency_ms) <= 0.01,
        f"cleanup latency field {latency_ms} does not match run-relative {cleanup_run_ms} - requested {requested_ms}",
    )
    require(not any(event["action"].get("pressed") for event in events[1:]), "new press after stop")
    require(engine["holds_total"] == 1, engine)
    hold = engine["holds"][0]
    require(hold["input"] == {"kind": "key", "evdev": KEY_E}, hold)
    require(hold["planned_hold_ms"] is None, hold)
    require(hold["duration_ms"] < (cancel_ms + 250) / 2, hold)
    require(parsed["receiver"]["status"] == "unavailable", parsed)
    require(parsed["receiver_pass"] is None, parsed)
    return {
        "spec": spec,
        "cancel_after_ms": cancel_ms,
        "cancel_requested_ms": requested_ms,
        "cleanup_release_observed_ms": cleanup_ms,
        "cleanup_release_ms": cleanup_run_ms,
        "cleanup_latency_ms": latency_ms,
        "observed_hold_ms": hold["duration_ms"],
        "elapsed_ms": engine["elapsed_ms"],
        "injected": engine["injected"],
        "events_total": engine["events_total"],
        "cancelled": engine["cancelled"],
        "after_cancel_presses": 0,
        "held_at_end": engine["held_at_end"],
        "source": parsed["source"],
    }


def mcp_request(rpc, transcript, method, params, request_id):
    message = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}
    rpc.stdin.write(json.dumps(message) + "\n")
    rpc.stdin.flush()
    line = rpc.stdout.readline()
    require(line.strip() != "", f"macro-mcp closed stdout while waiting for {method}")
    response = json.loads(line)
    transcript.append({"request": message, "response": response})
    require(response.get("id") == request_id, f"macro-mcp response id differs: {response}")
    return response


def mcp_tool(rpc, transcript, request_id, name, arguments):
    response = mcp_request(rpc, transcript, "tools/call", {"name": name, "arguments": arguments}, request_id)
    require("error" not in response, f"MCP {name} returned RPC error: {response}")
    result = response["result"]
    text = result["content"][0]["text"]
    require(result.get("isError") is False, f"MCP {name} failed: {text}")
    return json.loads(text)


def stage_mcp_hold(out, args):
    mcp_dir = out / "mcp-profiles"
    logs_dir = out / "logs"
    reset_dir(mcp_dir)
    transcript = []
    proc = subprocess.Popen(
        [str(args.mcp)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    try:
        init = mcp_request(
            proc,
            transcript,
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "editor-to-playback", "version": "1"},
            },
            1,
        )
        require(init["result"]["protocolVersion"] == "2024-11-05", init)
        require(init["result"]["serverInfo"]["name"] == "macro-daemon-mcp", init)
        proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        proc.stdin.flush()

        listed = mcp_request(proc, transcript, "tools/list", {}, 2)
        names = [tool["name"] for tool in listed["result"]["tools"]]
        for expected in ("resolve_key", "bind_hold", "validate", "saved_hold_proof"):
            require(expected in names, f"MCP tool {expected} missing: {names}")

        numpad = mcp_tool(proc, transcript, 3, "resolve_key", {"name": "Numpad 4"})
        require(numpad["hid_usage"] == 92 and numpad["page"] == 1, numpad)
        require(numpad["evdev_name"] == "KEY_KP4" and numpad["evdev"] == 75, numpad)
        e_key = mcp_tool(proc, transcript, 4, "resolve_key", {"name": "E"})
        require(e_key["hid_usage"] == HID_E and e_key["evdev"] == KEY_E, e_key)

        bound = mcp_tool(
            proc,
            transcript,
            5,
            "bind_hold",
            {
                "profiles_dir": str(mcp_dir),
                "profile": "mcp-proof",
                "trigger": "Numpad 4",
                "hold_key": "E",
                "hold_ms": 400,
            },
        )
        expected_events = [
            {"type": 2, "page": 1, "code": HID_E, "extraData": 1, "timestamp": 0},
            {"type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0},
            {"type": 2, "page": 1, "code": HID_E, "extraData": 0, "timestamp": 0},
        ]
        require(bound["written"] is True and bound["preview"] is False, bound)
        require(bound["macro_id"] == "hold-KEY_KP4", bound)
        require(bound["binding_id"] == "trig-KEY_KP4", bound)
        require(bound["trigger"]["hid_usage"] == 92, bound)
        require(bound["hold_key"]["evdev"] == KEY_E, bound)
        require(bound["new_events"] == expected_events, bound)
        require(bound["new_binding"]["trigger_data"] == {"hidCode": 92, "page": 1, "type": 2, "direction": 1}, bound)
        require(Path(bound["path"]) == mcp_dir / "mcp-proof.json", bound)

        saved_path = mcp_dir / "mcp-proof.json"
        saved = json.loads(saved_path.read_text())
        check_hold_profile(saved, 400, "mcp-proof")

        studio = checked([args.studio, "--validate", mcp_dir], "mcp-studio-validate", logs_dir)
        require("OK   mcp-proof.json" in studio.stdout, studio.stdout)
        daemon = checked(
            [args.daemon, "--profiles", mcp_dir, "--validate"], "mcp-daemon-validate", logs_dir
        )
        require("trigger hid=0x5c page=1 type=2 dir=1" in daemon.stdout, daemon.stdout)

        trace = checked(
            [args.daemon, "--profiles", mcp_dir, "--trace", "mcp-proof:hold-KEY_KP4", "--json"],
            "mcp-daemon-trace",
            logs_dir,
        )
        plan = parse_one_json(trace.stdout, "MCP trace plan")
        require(plan["source"] == "plan" and plan["plan"]["total_ms"] == 400, plan)
        require(plan["plan"]["event_offsets_ms"] == [0, 400, 400], plan)

        proof = mcp_tool(
            proc,
            transcript,
            6,
            "saved_hold_proof",
            {
                "profiles_dir": str(mcp_dir),
                "profile": "mcp-proof",
                "macro_id": "hold-KEY_KP4",
                "iters": 5,
            },
        )
        require(proof["source"] == "saved_profile", proof)
        require(proof["level"] == "engine", proof)
        require(proof["hold_ms_target"] == 400, proof)
        require(proof["iters"] == 5 and len(proof["samples_ms"]) == 5, proof)
        require(proof["shape"] == "key_down_delay_key_up", proof)
        require(proof["hold_key"]["evdev"] == KEY_E, proof)
        require(proof["stored_events"] == expected_events, proof)
        require(proof["within_10ms"] is True, proof)
        require(abs(proof["median_ms"] - 400.0) <= TOLERANCE_MS, proof)
        require("not a device" in proof["note"], proof)
        (logs_dir / "mcp-saved-hold-proof.json").write_text(json.dumps(proof, indent=2) + "\n")
    finally:
        try:
            proc.stdin.close()
        except Exception:
            pass
        try:
            exit_code = proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
            exit_code = -9
        stderr = proc.stderr.read() if proc.stderr else ""
        (logs_dir / "mcp-transcript.jsonl").write_text(
            "".join(json.dumps(entry) + "\n" for entry in transcript)
        )
        (logs_dir / "mcp-stderr.txt").write_text(stderr)
    require(exit_code == 0, f"macro-mcp exited {exit_code}: {stderr}")
    return {
        "protocol_version": "2024-11-05",
        "macro_id": "hold-KEY_KP4",
        "trigger": "Numpad 4 (HID 92, KEY_KP4)",
        "hold_key": "E (HID 8, KEY_E 18)",
        "hold_ms": 400,
        "saved_hold_proof": {
            "source": proof["source"],
            "level": proof["level"],
            "iters": proof["iters"],
            "min_ms": proof["min_ms"],
            "median_ms": proof["median_ms"],
            "max_ms": proof["max_ms"],
            "within_10ms": proof["within_10ms"],
            "note": proof["note"],
        },
        "plan_total_ms": plan["plan"]["total_ms"],
        "profile": str(saved_path),
    }


def stage_browser(out, args):
    logs_dir = out / "logs"
    snaps_dir = out / "snaps"
    if not args.browser:
        return {"status": "skipped", "reason": "--browser not set"}
    snapshot = snaps_dir / "receiver-400ms.png"
    cmd = [
        args.browser_example,
        "--hold-ms",
        "400",
        "--warm-holds",
        str(args.browser_holds),
        "--json",
        "--snapshot",
        snapshot,
    ]
    if args.browser_binary:
        cmd.extend(["--browser", args.browser_binary])
    proc = checked(cmd, "browser-hold", logs_dir, timeout=180)
    parsed = parse_one_json(proc.stdout, "browser hold")
    (logs_dir / "browser-hold.json").write_text(json.dumps(parsed, indent=2) + "\n")
    require(parsed["ok"] is True and parsed["pass"] is True, parsed)
    layers = parsed["timing_layers"]
    require(layers["plan"]["source"] == "plan", layers)
    require(layers["engine"]["source"] == "observed_engine", layers)
    require(layers["receiver"]["source"] == "observed_receiver", layers)
    require("not evdev/uinput" in parsed["measurement_boundary"], parsed["measurement_boundary"])
    require(parsed["protocol"]["cold_attempts"] == 1, parsed["protocol"])
    require(parsed["protocol"]["warm_holds"] == args.browser_holds, parsed["protocol"])
    cold = parsed["cold"]
    warm = parsed["warm"]
    require(cold["count"] == 1, cold)
    require(warm["count"] == args.browser_holds, warm)
    require(warm["within_tolerance"] == args.browser_holds, warm)
    require(abs(warm["browser_hold_ms"]["median"] - 400.0) <= TOLERANCE_MS, warm)
    require(snapshot.is_file() and snapshot.stat().st_size > 8000, f"receiver snapshot missing or tiny: {snapshot}")
    require(snapshot.read_bytes().startswith(b"\x89PNG"), f"receiver snapshot is not a PNG: {snapshot}")

    def summary(group):
        return {
            "count": group["count"],
            "within_tolerance": group["within_tolerance"],
            "browser_hold_ms": group["browser_hold_ms"],
            "engine_hold_ms": group["engine_hold_ms"],
            "error_ms": group["error_ms"],
            "bridge_delta_ms": group["bridge_delta_ms"],
        }

    return {
        "status": "ran",
        "pass": parsed["pass"],
        "pass_basis": parsed["pass_basis"],
        "tolerance_ms": parsed["tolerance_ms"],
        "timing_layers": {
            "plan": layers["plan"]["source"],
            "engine": layers["engine"]["source"],
            "receiver": layers["receiver"]["source"],
        },
        "cold": summary(cold),
        "warm": summary(warm),
        "browser": parsed["browser"],
        "measurement_boundary": parsed["measurement_boundary"],
        "snapshot": str(snapshot),
        "log": str(logs_dir / "browser-hold.json"),
    }


def default_binary(repo, name):
    return repo / "target" / "debug" / name


def git_head(repo):
    try:
        proc = run_cmd(["git", "-C", repo, "rev-parse", "HEAD"], timeout=5)
        return proc.stdout.strip() if proc.returncode == 0 else None
    except OSError:
        return None


def parse_args():
    parser = argparse.ArgumentParser(
        description="Run the editor-to-playback proof on Rune, daemon, stdio MCP, and Chromium."
    )
    parser.add_argument(
        "--out",
        default=str(REPO / "target" / "editor-to-playback"),
        help="scratch output directory (default: target/editor-to-playback)",
    )
    parser.add_argument("--scale", default="1", help="Rune capture scale (default: 1)")
    parser.add_argument("--studio", default=str(default_binary(REPO, "macro-studio")))
    parser.add_argument("--daemon", default=str(default_binary(REPO, "macro-daemon")))
    parser.add_argument("--mcp", default=str(default_binary(REPO, "macro-mcp")))
    parser.add_argument(
        "--stop-after-ms",
        type=int,
        default=100,
        help="stop request time for the 250 ms hold (default: 100)",
    )
    parser.add_argument("--browser", action="store_true", help="also run the Chromium receiver example")
    parser.add_argument(
        "--browser-example",
        default=str(REPO / "target" / "release" / "examples" / "browser_hold"),
    )
    parser.add_argument("--browser-binary", help="pass a Chrome or Chromium binary to the example")
    parser.add_argument("--browser-holds", type=int, default=30)
    return parser.parse_args()


def main():
    args = parse_args()
    out = Path(args.out).resolve()
    summary = {"ok": True, "out": str(out), "git_head": git_head(REPO)}
    prepared = False
    try:
        target_root = (REPO / "target").resolve()
        temp_root = Path(tempfile.gettempdir()).resolve()
        require(
            any(is_within(out, root) and out != root for root in (target_root, temp_root)),
            f"--out must be a directory under {target_root} or {temp_root}: {out}",
        )
        if out.exists():
            require(out.is_dir(), f"--out exists and is not a directory: {out}")
            require(
                (out / OUT_MARKER).is_file(),
                f"refusing to reuse existing directory without {OUT_MARKER}: {out}",
            )
            prepared = True
        (args.daemon, args.mcp, args.studio) = Path(args.daemon), Path(args.mcp), Path(args.studio)
        args.browser_example = Path(args.browser_example)
        for binary, hint in (
            (args.studio, "cargo build --workspace --locked"),
            (args.daemon, "cargo build --workspace --locked"),
            (args.mcp, "cargo build --workspace --locked"),
        ):
            require(binary.is_file(), f"missing binary {binary}; run: {hint}")
        if args.browser:
            require(
                args.browser_example.is_file(),
                f"missing browser example {args.browser_example}; run: cargo build -p macro-e2e --release --example browser_hold --locked",
            )
        require(args.browser_holds >= 1, "--browser-holds must be at least 1")
        require(args.stop_after_ms > 0 and args.stop_after_ms < 240, "--stop-after-ms must be from 1 to 239")
        if not out.exists():
            out.mkdir(parents=True, exist_ok=False)
            (out / OUT_MARKER).write_text("editor-to-playback scenario output\n")
            prepared = True
        for path in (
            out / "profiles",
            out / "mcp-profiles",
            out / "trees",
            out / "snaps",
            out / "logs",
        ):
            reset_dir(path)
        remove_file(out / "summary.json")

        create = stage_rune_create(out, args)
        summary["rune_create_400ms"] = create
        print(f"ok: Rune created Numpad 4 -> E 400 ms and saved {create['macro_id']}")

        edit = stage_rune_reopen_edit(out, args, create)
        summary["rune_reopen_edit_250ms"] = edit
        print("ok: reopened, edited the delay to 250 ms, saved, and rendered the simulated preview")

        validate = stage_validate(out, args, create["macro_id"])
        summary["validate"] = validate
        print("ok: macro-studio and macro-daemon validate the edited profile")

        plan = stage_trace_plan(out, args, create["macro_id"])
        summary["trace_plan"] = plan
        print("ok: plan trace shows E down, sleep 250 ms, E up (plan only)")

        execute = stage_trace_execute(out, args, create["macro_id"])
        summary["trace_execute_250ms"] = execute
        print(
            f"ok: observed engine hold {execute['observed_hold_ms']:.3f} ms of 250 ms "
            "(injector call boundary, MockInjector)"
        )

        stop = stage_stop_mid_playback(out, args, create["macro_id"])
        summary["stop_mid_playback"] = stop
        print(
            f"ok: stop requested at +{stop['cancel_requested_ms']:.3f} ms released KEY_E at "
            f"+{stop['cleanup_release_ms']:.3f} ms (latency {stop['cleanup_latency_ms']:.3f} ms); "
            "no new press; held_at_end empty"
        )

        mcp = stage_mcp_hold(out, args)
        summary["mcp_stdio_hold_400ms"] = mcp
        proof = mcp["saved_hold_proof"]
        print(
            f"ok: stdio MCP bind_hold and saved_hold_proof median {proof['median_ms']:.3f} ms "
            f"over {proof['iters']} runs (engine-level)"
        )

        browser = stage_browser(out, args)
        summary["browser_dom_receiver_400ms"] = browser
        if browser["status"] == "ran":
            warm = browser["warm"]
            print(
                f"ok: Chromium DOM warm median {warm['browser_hold_ms']['median']:.1f} ms, "
                f"{warm['within_tolerance']}/{warm['count']} within 10 ms, pass={browser['pass']}"
            )
        else:
            print(f"skipped: Chromium receiver example ({browser['reason']})")

        (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(f"summary: {out / 'summary.json'}")
        print(f"captures: {out / 'snaps'}")
    except Exception as error:
        summary["ok"] = False
        summary["error"] = str(error)
        if prepared:
            try:
                (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
            except OSError:
                pass
        print(f"FAIL: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
