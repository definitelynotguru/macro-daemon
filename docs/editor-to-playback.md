# Editor to playback proof

This guide runs one workflow across every macro-daemon surface without editing macro JSON and without hardware. Rune creates a Numpad 4 to E 400 ms hold from a blank profile, saves it, reopens it, edits the delay to 250 ms, and saves again. The daemon validates and traces the saved profile, plays it with observed engine timing, and stops playback during the hold. A separate profile checks the same Numpad 4 hold over stdio MCP, and an optional Chromium example measures the 400 ms hold as DOM key events.

## What each layer measures

| Layer | Surface | Source label | Boundary |
| --- | --- | --- | --- |
| Rune START preview | Macro Editor | `simulated_preview` | `MockInjector` and `FakeWait`. Reports injected count and planned milliseconds only. It has no wall clock and cannot be stopped mid-wait. |
| Plan trace | `macro-daemon --trace` | `plan` | Authored offsets from stored events. Nothing runs. |
| Observed engine | `macro-daemon --trace --execute` | `observed_engine` | Wall clock at the `Injector::key` call boundary with `MockInjector`. Not `/dev/uinput` and not a receiver. |
| Stop mid-playback | `macro-daemon --trace --execute --cancel-after-ms MS` | `observed_engine` | The same injector boundary with a `CancelToken` stop request during the wait. Reports cleanup releases and held inputs at completion. |
| Stdio MCP hold | `macro-mcp` `bind_hold` and `saved_hold_proof` | engine-level | MCP writes the saved profile and runs the stored events through `Runner` with a clocked mock injector. |
| Browser receiver | `browser_hold` example | `observed_receiver` | DOM `keydown` and `keyup` `event.timeStamp` in headless Chromium over a loopback DevTools WebSocket. Not evdev, OS focus, or physical hardware. |

This machine has no `/dev/uinput` and no `/dev/input`. No value in this guide is device-level.

## Run the scenario

You need Linux, Rust 1.99, Python 3, `libudev-dev`, `libxkbcommon-dev`, `pkg-config`, and Mesa Vulkan with lavapipe for headless Rune captures. The browser step also needs Chromium or Chrome.

```bash
cargo build --workspace --locked
python3 scripts/editor-to-playback.py --out target/editor-to-playback
```

The first command builds `macro-studio`, `macro-daemon`, and `macro-mcp`. The second runs the Rune, daemon, and stdio MCP steps. It writes `summary.json`, saved profiles, Rune element trees, Rune captures, and command logs under `target/editor-to-playback`. It exits 0 only when every check passes.

To include the Chromium receiver example, build it and pass `--browser`:

```bash
cargo build -p macro-e2e --release --example browser_hold --locked
python3 scripts/editor-to-playback.py --out target/editor-to-playback --browser
```

The scenario writes only under the repository's `target/` directory or the system temp directory. It creates a new `--out` directory, or reuses an existing one that contains its `.editor-to-playback-out` marker; it refuses other paths before replacing anything. It validates binaries and arguments before touching the output directory. Each run replaces the profiles, logs, trees, snaps, and summary under `--out`. The script does not modify repository files. Pass `--studio`, `--daemon`, `--mcp`, or `--browser-example` to use other binaries, and `--stop-after-ms` (1 to 239) to change the stop request time for the 250 ms hold. Timings quoted in this guide come from one recorded run; reruns vary with scheduler jitter and timer wake latency, and `summary.json` records each run.

The scenario uses three files in `scripts/editor-to-playback/`: `empty-profile.json` is a blank profile, `create-400ms.json` drives the Rune controls that author and save the 400 ms hold, and `reopen-edit-250ms.json` drives the reopened editor to change the delay to 250 ms and save.

## Create the hold in Rune

Copy the blank profile to a scratch directory and replay the Rune input script:

```bash
mkdir -p /tmp/editor-proof/profiles
cp scripts/editor-to-playback/empty-profile.json /tmp/editor-proof/profiles/empty.json
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
  target/debug/macro-studio \
  --script scripts/editor-to-playback/create-400ms.json \
  --tree /tmp/editor-proof/create-tree.json \
  --snap /tmp/editor-proof/create.png \
  --size 1080x640 --scale 1 /tmp/editor-proof/profiles
```

The script clicks **+ NEW**, tries **SAVE** on the incomplete draft, opens the trigger picker, searches `keypad 4`, picks Keypad 4 (HID 92), adds an E press, adds a delay, edits the delay chip to `400`, adds an E release, clicks **START**, clicks **SAVE**, and clicks **START** again. The tree contains `Trigger: Keypad 4 (press)`, chips `Select event 0: E press`, `Edit interval 400 ms`, and `Select event 2: E release`, and the status line reads `simulated preview of new-macro: 2 injected, 400 planned ms (MockInjector + FakeWait; engine and receiver timing not observed)`.

![Macro Editor after creating and saving the Numpad 4 to E 400 ms hold. The trigger reads Trigger: Keypad 4 (press), the chips show E press, 400 ms, E release, and the status line reports a simulated preview of 2 injected, 400 planned ms.](../app/screenshots/editor-to-playback-400.png)

The saved `empty.json` has one macro with events `[E down, delay 400, E up]`, all timestamps 0, and one binding with `trigger_data: {"hidCode": 92, "page": 1, "type": 2, "direction": 1}` and playOnce playback.

## Reopen and edit to 250 ms

Run a fresh `macro-studio` process on the same profile directory:

```bash
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
  target/debug/macro-studio \
  --script scripts/editor-to-playback/reopen-edit-250ms.json \
  --tree /tmp/editor-proof/edit-tree.json \
  --snap /tmp/editor-proof/edit.png \
  --size 1080x640 --scale 1 /tmp/editor-proof/profiles
```

The script clicks the delay chip, types `250`, presses Enter, clicks **START**, clicks **SAVE**, and clicks **START** again. The reopened editor shows `Edit interval 250 ms`, the saved file has delay `extraData: 250` with all timestamps 0, and the status line reads `simulated preview of new-macro: 2 injected, 250 planned ms (MockInjector + FakeWait; engine and receiver timing not observed)`.

![Macro Editor after reopening the saved hold and editing the delay to 250 ms. The delay chip reads 250 ms and the status line reports a simulated preview of 2 injected, 250 planned ms.](../app/screenshots/editor-to-playback-250.png)

## Validate and trace

```bash
target/debug/macro-studio --validate /tmp/editor-proof/profiles
target/debug/macro-daemon --profiles /tmp/editor-proof/profiles --validate

id=$(python3 -c 'import json; print(json.load(open("/tmp/editor-proof/profiles/empty.json"))["macros"][0]["id"])')
target/debug/macro-daemon --profiles /tmp/editor-proof/profiles --trace "empty:$id"
target/debug/macro-daemon --profiles /tmp/editor-proof/profiles --trace "empty:$id" --execute
```

`macro-studio --validate` prints `OK   empty.json`. `macro-daemon --validate` prints the binding with `trigger hid=0x5c page=1 type=2 dir=1` and `playback=playOnce (client 0 / wire 1)`.

The plan trace prints `measurement: plan only (authored offsets; not executed)`, events at +0 ms E down, +250 ms sleep 250 ms, and +250 ms E up, and `runs=1  single_run_ms=250  total_ms=250`. Its `receiver` is `unavailable` and `receiver_pass` is null.

The `--execute` trace prints the same plan beside observed engine values. On this machine the observed hold was 250.138 ms for the 250 ms plan, the release was observed at +250.140 ms, total elapsed was 250.226 ms, `cancelled false`, and `held keys at completion: none`.

## Stop mid-playback

Add `--cancel-after-ms 100` to the executed trace:

```bash
target/debug/macro-daemon --profiles /tmp/editor-proof/profiles --trace "empty:$id" --execute --cancel-after-ms 100
```

The stop request uses the same `CancelToken` as daemon disable, reload, profile switch, and shutdown. The timer thread runs `CancelToken::cancel` on its own schedule, so the observed request time can include timer wake jitter. JSON reports both clocks separately: `cancel_requested_ms` and engine `cleanup_release_ms` are measured from run start, matching the engine's `elapsed_ms`, while each event's `observed_ms` is measured from its iteration start. `cleanup_latency_ms` is `cleanup_release_ms` minus `cancel_requested_ms`, so a stop that lands in a later repeat iteration still reports the release response rather than that iteration's clock. In the recorded run the engine pressed KEY_E at +0.002 ms, released it in a cleanup release at +100.230 ms, observed the stop request at +100.176 ms with 0.054 ms cleanup latency, and finished with:

```text
  hold KEY_E (18): observed 100.228 ms
  total elapsed 100.357 ms, iterations 0, injected 1, skipped 0, cancelled true
  held keys at completion: none
```

`injected` counts only plan events, so it is 1 for this stopped hold. The JSON output has `cancel_after_ms: 100`, two observed events (the press and one cleanup release), and `held_at_end: []`. The cleanup release is not a new press. The hold record has `planned_hold_ms: null` because the planned release never ran. If a macro finishes before the requested stop time, the run completes normally; a timer that fires after completion does not mark the run cancelled or report a cleanup latency.

Rune **START** has no stop control because it is a simulated preview with `FakeWait`; the stop check runs on the daemon engine path that real playback uses.

## Check the stdio MCP hold

The scenario spawns `macro-mcp` over real stdio, sends `initialize`, `tools/list`, `resolve_key` for `Numpad 4` and `E`, `bind_hold` for `Numpad 4` holding `E` for 400 ms, validates the written profile, traces its plan, and sends `saved_hold_proof` with 5 iterations. The request and response transcript is `target/editor-to-playback/logs/mcp-transcript.jsonl`.

In the recorded run `bind_hold` wrote `mcp-proof.json` with binding `trig-KEY_KP4`, trigger HID 92 (`KEY_KP4`, evdev 75), and events `[E down, delay 400, E up]`. `saved_hold_proof` reported `source: "saved_profile"`, `level: "engine"`, 5 samples from 400.107 to 400.174 ms, median 400.128 ms, and `within_10ms: true`. The note states that the hold runs through `Runner` and is not a device.

## Run the Chromium receiver example

The browser example authors its own Numpad 4 to E 400 ms hold and plays it through `Runner::execute`; it does not read the Rune-saved profile. It forwards the engine's KEY_E injector calls to headless Chromium and scores the DOM event timestamps. See [browser-hold-example.md](browser-hold-example.md) for the protocol and flags.

```bash
cargo build -p macro-e2e --release --example browser_hold --locked
target/release/examples/browser_hold --hold-ms 400 --warm-holds 30 --json --snapshot /tmp/editor-proof/receiver.png
```

In the recorded run on Chrome 159 headless, the cold attempt held 400.6 ms in the DOM (engine 400.329 ms, bridge delta +0.271 ms). The 30 warm holds were 400.3 min, 400.8 median, 401.3 p95, and 401.4 max ms in the DOM; errors were +0.3 min, +0.8 median, and +1.4 max ms; engine holds were 400.18 min, 400.741 median, and 401.098 max ms; bridge deltas were -0.059 min, +0.144 median, and +0.406 max ms. All 30 warm holds were within ±10 ms, and `pass` was true on the receiver warm median. The page has no timer and does not schedule the hold.

## Recorded results

These are the recorded values from one scenario run on 2026-12-29 on a 4-vCPU Linux machine, with no `/dev/uinput` and no `/dev/input`.

| Check | Observed | Source |
| --- | --- | --- |
| Rune create preview | 2 injected, 400 planned ms | `simulated_preview` |
| Rune reopen and edit preview | 2 injected, 250 planned ms; saved delay 250 ms | `simulated_preview` |
| Validation | studio OK, daemon trigger `hid=0x5c`, playOnce | file validity |
| Plan trace | offsets `[0, 250, 250]`, total 250 ms | `plan` |
| Observed engine trace | hold 250.138 ms, release +250.140 ms, held_at_end empty | `observed_engine` |
| Stop mid-playback | request +100.176 ms, cleanup release +100.230 ms, latency 0.054 ms, hold 100.228 ms, 1 press, 1 cleanup release, cancelled true, held_at_end empty | `observed_engine` |
| Stdio MCP hold | saved Numpad 4 to E 400 ms; 5-run median 400.128 ms (400.107 to 400.174) | engine-level |
| Chromium DOM receiver | 30/30 warm holds within ±10 ms; warm median 400.8 ms; cold 400.6 ms | `observed_receiver` |

Values vary by fractions of a millisecond between runs. The scenario checks the behavior and labels every value with its source.

## Workspace tests

```bash
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

The workspace tests cover the daemon, the hold-timing harness, and the studio. They run without root, input devices, `/dev/uinput`, or a browser. The headless Rune captures and the Chromium receiver example are opt-in commands, not part of CI.

## Files

- `scripts/editor-to-playback.py` runs the cross-surface scenario.
- `scripts/editor-to-playback/create-400ms.json` drives the Rune create and save flow.
- `scripts/editor-to-playback/reopen-edit-250ms.json` drives the Rune reopen and edit flow.
- `scripts/editor-to-playback/empty-profile.json` is the blank profile fixture.
- `app/screenshots/editor-to-playback-400.png` is the captured 400 ms hold.
- `app/screenshots/editor-to-playback-250.png` is the captured 250 ms hold after reopen.
