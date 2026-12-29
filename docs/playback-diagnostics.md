# Playback diagnostics

## Why

A macro leaves four separate records. None is a substitute for another.

| source | what it records | surfaces |
| --- | --- | --- |
| `plan` | authored offsets and total duration from stored events. Nothing ran. | `--trace`, `timing_layers.plan` in the browser example |
| `simulated_preview` | `MockInjector` plus `FakeWait`: injected event count and plan total. No wall clock. | editor START |
| `observed_engine` | wall-clock time at the injector call boundary during a real `Runner::execute` run | `--trace --execute`, daemon status file, daemon logs, `engine_hold_ms` in the browser example |
| `observed_receiver` | timestamps recorded by a receiver on its own clock | DOM `event.timeStamp` values and `browser_hold_ms` in the browser example |

The engine value and receiver value stay separate. For a hold,
`receiver = engine + release_delivery - press_delivery`. A delayed first press
shortens the receiver value and leaves the engine value unchanged.

An unavailable receiver is explicit:
`{"status":"unavailable","reason":"..."}`. A receiver verdict is `None` when no
receiver sample exists, so an unavailable measurement is never a pass. When
samples exist, `receiver_verdict` passes only when every sample is within the
requested tolerance.

No device-level number is reported here. This machine has no `/dev/uinput` and
no `/dev/input`. Engine observations use `MockInjector` and report the engine
call boundary, not device readback. The browser receiver is a DOM timestamp
boundary in headless Chromium, not evdev, OS focus, or physical hardware.

## CLI

### Plan only

`--trace PROFILE:MACRO` prints the authored plan and does not execute anything.

```bash
macro-daemon --profiles profiles --trace trace-demo:m-repeat-demo
```

```text
macro `two-event-repeat` (m-repeat-demo) from profile `trace-demo`
playback: repeatNTimes  client#1 wire#2  num_repeat=3 repeat_delay=50ms
measurement: plan only (authored offsets; not executed)

plan (authored offsets; not a measurement):
  +    0ms  run1  type=2 page=1 code=0x04 extra=1 -> KEY_A (30) down
  +    0ms  run1  type=2 page=1 code=0x04 extra=0 -> KEY_A (30) up
  +    0ms  [repeat_delay 50ms]
  +   50ms  run2  type=2 page=1 code=0x04 extra=1 -> KEY_A (30) down
  ...
runs=3  single_run_ms=0  total_ms=100

receiver: unavailable (no receiver attached; this command observes the engine call boundary only)
receiver_pass: not evaluated (no receiver measurement)
```

### Observed engine run

`--trace PROFILE:MACRO --execute` is the opt-in execution path. It plays
`playOnce` and `repeatNTimes` macros with `RealWait` and a `MockInjector`, and
prints both records. Gate-driven modes (`repeatWhilePressed`, `toggleRepeat`,
`toggleHold`, `holdWhilePressed`) need a trigger, so `--execute` rejects them and
leaves their plan available through `--trace`.

```bash
macro-daemon --profiles DIR --trace diag:hold-KEY_KP4 --execute
```

Measured on 2026-12-29 at this branch on a 4-vCPU Linux machine, 400 ms hold:

```text
macro `hold KEY_E for 400 ms` (hold-KEY_KP4) from profile `diag`
playback: playOnce  client#0 wire#1  num_repeat=1 repeat_delay=15ms
measurement: plan + observed engine (wall clock at Injector call boundary; MockInjector, not /dev/uinput or a receiver)

plan (authored offsets; not a measurement):
  +    0ms  run1  type=2 page=1 code=0x08 extra=1 -> KEY_E (18) down
  +  400ms  run1  type=4 page=0 code=0x00 extra=400 -> sleep 400ms
  +  400ms  run1  type=2 page=1 code=0x08 extra=0 -> KEY_E (18) up

runs=1  single_run_ms=400  total_ms=400

observed engine (wall clock at Injector call boundary; MockInjector, not /dev/uinput):
  run1 event 0 (macro event 0, planned +0ms) observed +0.000ms  KEY_E (18) down
  run1 event 1 (macro event 2, planned +400ms) observed +400.113ms  KEY_E (18) up
  hold KEY_E (18): observed 400.113 ms (planned 400 ms)
  total elapsed 400.143 ms, iterations 1, injected 2, skipped 0, cancelled false
  held keys at completion: none

receiver: unavailable (no receiver attached; this command observes the engine call boundary only)
receiver_pass: not evaluated (no receiver measurement)
```

Use `--json` with `--trace` to print one object. A plan object has
`"ok":true`, `"source":"plan"`, `"engine":null`, and `"injector":null`. An
execution object has `"ok":true`, `"source":"observed_engine"`, and an `engine`
object with `boundary`, `events`, `events_total`, `holds`, `holds_total`,
`elapsed_ms`, `cleanup_release_ms`, `iterations`, `injected`, `skipped`,
`cancelled`, `held_at_end`, and `source`. `cleanup_release_ms` is the first
cleanup release time measured from run start, or null when no cleanup release
was emitted. Both carry `"receiver":{"status":"unavailable",...}` and
`"receiver_pass":null`. A validation or execution error with `--json` prints
one `{"ok":false,"error":"..."}` object on stdout and exits nonzero. In JSON
mode, engine warnings go to stderr, so stdout stays one JSON object.
`--execute` and `--json` require `--trace`.

### Stop a run mid-playback

Add `--cancel-after-ms MS` to `--trace --execute` to request a stop while the
macro runs. The stop uses the same `CancelToken` as daemon disable, reload,
profile switch, and shutdown. The option requires `--trace` and `--execute`. If
the macro finishes before the requested stop time, the run completes normally.

Measured on 2026-12-29 on a 4-vCPU Linux machine against a saved 250 ms hold
from [editor-to-playback.md](editor-to-playback.md), requesting a stop after
100 ms:

```text
stop request: +100ms (cancels waits and releases held inputs)
...
observed engine (wall clock at Injector call boundary; MockInjector, not /dev/uinput):
  run1 event 0 (macro event 0, planned +0ms) observed +0.002ms  KEY_E (18) down
  run1 event 1 (cleanup release) observed +100.230ms  KEY_E (18) up
  stop request observed at +100.176ms
  cleanup release latency 0.054ms after stop request
  hold KEY_E (18): observed 100.228 ms
  total elapsed 100.357 ms, iterations 0, injected 1, skipped 0, cancelled true
  held keys at completion: none
```

The JSON object carries `"cancel_after_ms":100`, the observed time of the stop
request (`"cancel_requested_ms"`), `"cleanup_latency_ms"`, and the same engine
observation. `cancel_requested_ms` and the engine's `cleanup_release_ms` are
both measured from run start; `cleanup_latency_ms` is `cleanup_release_ms` minus
`cancel_requested_ms`. Event `observed_ms` values are measured from the start of
their iteration, so use the run-relative fields when a stop lands in a later
repeat iteration. The stop request runs on a timer thread, so
`cancel_requested_ms` includes timer wake jitter; `cleanup_latency_ms` is the
release response after `cancel()` runs. If the macro finishes before the timer
fires, the run completes normally with `cancelled` false; a timer that fires
after completion does not set `cancel_requested_ms` or `cleanup_latency_ms`. A
cleanup release has `"plan_index":null` and `"planned_offset_ms":null`; its
completed hold has `"planned_hold_ms":null`. `injected` counts only plan
events, so it is 1 for a hold stopped before its release. The run emits no new
press after the stop and `held_at_end` is empty when every cleanup release
succeeds.

A completed observation retains up to 512 observed events and 512 completed
holds; `events_total` and `holds_total` keep the exact counts, and `injected`,
`iterations`, and `skipped` remain aggregate counters. A long looping macro
cannot grow diagnostics memory without bound.

### Live active runs and held keys

Add `--status-file PATH` to a daemon run. Startup writes the initial file
synchronously and fails the daemon if it cannot. While running, a bounded
background writer replaces the file atomically with the newest snapshot after
run start, injected events, run finish, and stop barriers. Filesystem I/O never
runs between an injector call and its sync, and never holds the monitor lock;
bursts coalesce to the latest state. The destination must be a regular file, not
a symlink or directory. The shape below shows a run holding KEY_A (evdev 30)
for a 300 ms plan; values are illustrative.

```json
{
  "active_runs": [
    {
      "run_id": 1,
      "label": "status-hold",
      "binding_key": "b-status",
      "playback": "playOnce",
      "elapsed_ms": 41.203,
      "planned_ms": 300,
      "iteration": 1,
      "injected": 1,
      "held_inputs": [{"kind": "key", "evdev": 30}]
    }
  ],
  "held_inputs": [
    {
      "input": {"kind": "key", "evdev": 30},
      "owner_runs": [1],
      "intentional": false,
      "held_ms": 40.912
    }
  ]
}
```

When idle the object is `{"active_runs":[],"held_inputs":[]}`.
`owner_runs` lists every active run that pressed an input still down, so
release by one run keeps the entry while another run still owns it. A press
left down at normal completion stays visible with `"intentional": true` and an
empty `owner_runs` list until a later release or stop barrier clears it. The
stop barrier used by cancellation, daemon disable, reload, profile switch, and
shutdown marks cancelled runs stopping and clears released held entries through
`RunMonitor::settle_held` after `SharedInjector::release_all`. The next snapshot
reports no active runs for the stopped work, and workers still record their
cancelled observations. An input whose key-up fails stays listed as an
intentional hold, because it is still physically down; a closed run cannot
report that failed release as emitted, so no cleanup release event is recorded
for it and `held_at_end` keeps the stuck input. A stale cleanup release from a
stopping run also cannot drop a barrier-kept failed hold, while a real release
from a new run clears the key normally. Once a later real release clears a
failed hold through `release_inputs`, that input is no longer marked failed, so
the stopping run's cleanup release is recorded in its observation instead of
being dropped. Shutdown writes a final synchronous snapshot after the barrier.

The same observation feeds the `macro finished` log fields `planned_ms`,
`observed_ms`, `observed_holds`, and `held_at_end`; `planned_ms` is the
`TimingPlan.total_ms` value for the run. The monitor keeps the last 32 finished
observations in memory, each with retained histories capped at 512 events and
512 holds and exact totals.

## Receiver values in the browser example

The browser example in [browser-hold-example.md](browser-hold-example.md)
reuses the landed Chromium receiver. Its JSON output names the layers under
`timing_layers`:

- `plan`: authored hold duration.
- `engine`: `observed_engine` at the `Injector::key` call boundary in the
  harness. This is `engine_hold_ms` per sample.
- `receiver`: `observed_receiver` from DOM `keydown` and `keyup`
  `event.timeStamp` values in headless Chromium. This is `browser_hold_ms` per
  sample.

`pass` is scored on the observed receiver warm median and `pass_basis` states
that. `bridge_delta_ms` is the receiver value minus the engine value.

`--delay-first-press-ms N` sleeps N ms inside the first press call before
sending the DevTools keydown. On 2026-12-29 with `--hold-ms 400
--warm-holds 3 --delay-first-press-ms 60`, the cold hold reported engine
400.551 ms and browser 340.6 ms, bridge delta -59.951 ms. Warm holds returned to
about 401 ms because only the first press was delayed. The engine value stayed
the same.

When the browser is unavailable, `--json` exits 1 with an object whose `pass`
is `null`, `receiver.status` is `unavailable`, and `error.code` is
`browser_unavailable`. No engine or receiver hold number is reported.

`macro-e2e --json` keeps `level: "engine"` and now includes `pass_basis:
"engine-level median hold; no device readback is scored"` and `device_level`:

- `{"status":"not_requested"}` when `--device` is absent.
- `{"status":"unavailable","reason":"..."}` when `--device` was requested and
  the node is missing or not writable.
- `{"status":"injected_without_readback",...}` when the device probe ran; no
  device timing sample is claimed.

`macro-daemon --trace --execute` and the browser example keep different
measurements in different fields. Neither fills an absent receiver with an
engine value.

## Limits

- Engine numbers are wall-clock call-boundary timings with a mock injector.
  They are not `/dev/uinput` or kernel input timing. The browser numbers are DOM
  event timestamps over a loopback DevTools bridge. They are not hardware
  timing.
- The status file is a local diagnostic file, not an IPC channel. It reflects
  one daemon process; another process reads the last atomic write. A slow
  writer coalesces updates; readers see the newest completed snapshot, not an
  event-by-event log.
- Runtime status-write failures log a warning and do not abort playback or
  block injection. Startup fails if the initial snapshot cannot be written.
- An observation retains at most 512 events and 512 holds with exact totals;
  `--trace --execute` on a huge macro shows the retained prefix and totals.
- Hold-target macro runs feed the same monitor and logs. Direct tap-hold target
  keys held by the trigger resolver are not Runner runs and are not included in
  the status snapshot.
- `--trace --execute` rejects looping playback modes because there is no
  trigger in a one-shot trace.
- Receiver samples are optional and only exist when a receiver recorded them.
  `receiver_verdict` returns `None` for unavailable or empty receiver timing
  and never treats it as a pass.
