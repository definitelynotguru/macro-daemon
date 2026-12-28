# Browser receiver hold example (opt-in)

## Why

The opening question in [e2e-timing.md](e2e-timing.md) asks whether macro-daemon
can satisfy a website that wants a key held for 400 ms. This example makes that
question runnable end to end without hardware: the real engine plays the
Numpad 4 -> E hold macro, its KEY_E injector calls drive Chromium keydown and
keyup events, and a receiver page records the browser's own DOM event
timestamps. The page schedules nothing; scoring compares the observed DOM hold
against the requested duration.

The example is optional. `cargo test` runs only the pure scoring and page
contract tests in `e2e/tests/browser_hold.rs`; nothing in CI or the workspace
test suite launches a browser. No crate or production dependency was added: the
example uses the existing `macro-e2e` dependencies plus a small standard-library
DevTools WebSocket client.

## Files

- `e2e/examples/browser-hold.html` — receiver page. It listens for `KeyE`
  `keydown` and `keyup` on `window`, records `key`, `code`, `repeat`,
  `isTrusted`, and `event.timeStamp`, and exposes the arrays on
  `window.__browserHold`. Auto-repeat keydowns are ignored. Holds are
  `keyup.timeStamp - keydown.timeStamp`.
- `e2e/examples/browser_hold.rs` — opt-in example binary. It launches headless
  Chromium, attaches over the DevTools protocol, runs `Runner::execute` for one
  cold attempt plus warm holds, and scores the recorded DOM events.
- `e2e/src/browser.rs` — pure pairing and scoring logic, including the KEY_E
  evdev-to-DOM mapping and the 1-keydown/1-keyup validation.
- `e2e/tests/browser_hold.rs` — tests that the engine maps HID E to evdev 18,
  that malformed event sequences are rejected, that scoring and distributions
  are correct, and that the receiver page contains no page timer call.

## How to run

Requirements: Linux, a built `macro-e2e` example, and Chromium or Chrome on
`PATH` (or pass `--browser <path>` / set `MACRO_E2E_BROWSER`). The browser path
is looked up as `google-chrome`, `google-chrome-stable`, `chromium`, then
`chromium-browser`.

```bash
# one cold attempt + 30 warm holds, human-readable summary and per-hold table
cargo run -p macro-e2e --release --example browser_hold -- --hold-ms 400 --warm-holds 30

# one JSON object on stdout, plus an inspected screenshot of the receiver page
cargo run -p macro-e2e --release --example browser_hold -- \
  --hold-ms 400 --warm-holds 30 --json --snapshot /tmp/receiver.png

# override the browser binary
cargo run -p macro-e2e --release --example browser_hold -- --browser /usr/bin/google-chrome

# delay the first press delivery by 60 ms to shorten only the receiver hold
cargo run -p macro-e2e --release --example browser_hold -- \
  --hold-ms 400 --warm-holds 3 --delay-first-press-ms 60 --json
```

`--hold-ms` defaults to 400, `--warm-holds` defaults to 30, and
`--delay-first-press-ms` defaults to 0. There is always exactly one cold attempt
before the warm holds. `--warm-holds 0` is rejected. `--json` keeps stdout to
one JSON object in success and error cases; human mode prints the summary table
and exits 0 when the run completed with valid event pairs, even when the
reported timing score is outside tolerance (the same convention as `macro-e2e`).
Error codes are `invalid_arguments`, `browser_unavailable`,
`browser_bridge_failed`, `setup_failed`, `measurement_failed`,
`validation_failed`, `snapshot_failed`, and `output_failed`. An error JSON
object keeps `"pass": null` and reports `"receiver": {"status": "unavailable",
"reason": "browser_unavailable"}` or the matching code, so an unavailable
receiver is never a pass.

You can also open `e2e/examples/browser-hold.html` directly in a browser and
hold physical `E`; the page displays the DOM timestamp difference. That is a
manual receiver check only, not the scripted protocol below.

## Protocol

1. Launch headless Chromium with a fresh temporary profile and the embedded
   receiver page (`?hold=<hold_ms>`).
2. Attach to the page target over the DevTools protocol, set a 1000x720
   viewport, and wait until the page reports `document.readyState === "complete"`
   and `window.__browserHold` exists. No key event has been dispatched yet.
3. Run the first hold through `macro_daemon::engine::Runner::execute` with
   `RealWait` and `PlayOnce`. This is the single **cold** attempt.
4. Immediately run the configured number of **warm** holds (30 by default) on
   the same page and connection, with no rest delay and no other key events.
5. Read `window.__browserHold.events`, require exactly one trusted, non-repeat
   `KeyE` keydown/keyup pair per hold in order, compute each DOM hold, split
   sample 0 (cold) from samples 1.. (warm), and score against the requested
   hold.

The reporting tolerance is 10 ms, matching the existing hold harness. `pass`
means the warm median is within 10 ms of the requested hold; the output also
reports per-hold error, how many holds are within tolerance, the distribution,
and the cold attempt separately.

### What is measured

The JSON output names three separate layers under `timing_layers`: `plan`
(authored hold), `engine` (`observed_engine` at the injector call boundary),
and `receiver` (`observed_receiver` from DOM timestamps). `pass_basis` is
`observed receiver warm median browser hold within tolerance`; the engine hold
is reported separately and is not substituted for the receiver value.

- **Plan:** the authored press, delay, release with `hold_ms` as its delay.
- **Engine hold:** wall-clock time between `Injector::key` call entry for press
  and call entry for release, measured in the harness (`Instant`). This is the
  same injector boundary as `macro-e2e`. It is observed engine timing, not
  device timing.
- **Browser hold:** `keyup.timeStamp - keydown.timeStamp` from the DOM events
  recorded by the receiver page. Chromium stamps `event.timeStamp` as a
  DOMHighResTimeStamp relative to the page time origin; values in these runs
  carry 0.1 ms resolution, which is browser clock resolution, not hardware
  precision. The page has no timer and does not schedule the hold.
- **Bridge delta:** browser hold minus engine hold. This is a difference of two
  duration measurements, not a clock comparison between browser and harness. It
  reflects delivery asymmetry across the CDP bridge, like the separate-process
  receiver algebra in `MACR-11` (`receiver = engine + release delivery - press
  delivery`).
- **Command round trips:** time for each `Input.dispatchKeyEvent` command to
  send and receive its DevTools protocol response. An event timestamp is
  stamped at DOM dispatch, before the command response returns, so command
  round-trip time is context for the bridge, not a direct delivery measurement.

`--delay-first-press-ms N` sleeps inside the first press call after the harness
stamps its call entry and before sending keydown. A delayed first press raises
the press delivery delay and shortens the browser hold. The engine hold stays
the value between press and release call entries.

## Results from one release run

Date: 2026-12-29. Machine: Linux x86_64, 4 vCPUs, load average 0.86 at start.
Browser: Google Chrome 159.0.8154.112, user agent `HeadlessChrome/159.0.0.0`.
Release example at the merged branch head, default protocol: 1 cold attempt +
30 warm holds, requested 400 ms, tolerance ±10 ms.

| group | n | within ±10 ms | browser hold ms (min / median / p95 / max) | error ms (min / median / p95 / max) | engine hold ms (min / median / p95 / max) | bridge delta ms (min / median / p95 / max) |
| --- | ---: | ---: | --- | --- | --- | --- |
| cold | 1 | 1/1 | 400.4 / 400.4 / 400.4 / 400.4 | +0.4 / +0.4 / +0.4 / +0.4 | 400.162 / 400.162 / 400.162 / 400.162 | +0.238 / +0.238 / +0.238 / +0.238 |
| warm | 30 | 30/30 | 400.2 / 400.7 / 401.2 / 401.2 | +0.2 / +0.7 / +1.2 / +1.2 | 400.177 / 400.58 / 400.983 / 401.036 | −0.083 / +0.165 / +0.271 / +0.311 |

DevTools command round trips in that run: press command median 2.417 ms
(min 1.739, max 3.246), release command median 1.011 ms (min 0.744, max 1.539).
Cold press/release commands were 1.068/1.521 ms. All 62 recorded DOM events
were alternating `keydown`/`keyup` events with `key: "e"`, `code: "KeyE"`,
`isTrusted: true`, and `repeat: false`; all 31 holds (cold and warm) were within
±10 ms of 400 ms. `pass` was true: warm median error +0.7 ms.

A second release run of the same command gave cold 400.5 ms (error +0.5 ms) and
warm browser holds 400.2 / 400.8 / 401.3 / 401.3 ms (min / median / p95 / max),
30/30 within ±10 ms, engine median 400.605 ms. A third human-mode run gave cold
400.4 ms (error +0.4 ms), warm browser holds 400.3 / 400.9 / 401.2 / 401.2 ms,
30/30 within ±10 ms, engine median 400.791 ms. Warm median browser hold across
the three runs was 400.7, 400.8, and 400.9 ms.

The page's own summary covers all 31 holds it observed (cold and warm together;
in the canonical run: 31 holds, min 400.2 ms, max 401.2 ms, 31/31 within ±10 ms
of target). Cold versus warm separation is done by the harness.

### Delayed delivery and unavailable receiver checks

On 2026-12-29 on the same 4-vCPU Linux machine, Chrome 159 headless, release
example at the final branch head, `--hold-ms 400 --warm-holds 30 --json`
reported warm browser hold median 400.7 ms (min 400.1, max 402.0, 30/30 within
±10 ms), warm engine hold median 400.482 ms, cold engine 400.588 ms and
browser 397.8 ms, and `pass: true` on the receiver warm median.

With `--delay-first-press-ms 60 --warm-holds 3`, the cold hold reported engine
400.911 ms and browser 340.8 ms. The bridge delta was -60.111 ms and the error
against 400 ms was -59.2 ms. The engine value stayed near 400 ms; only the
receiver measurement shortened. Warm holds returned to 400.2 ms median because
the flag delays only the first press.

With `--browser /definitely/missing/chrome --json`, the example exited 1 and
printed:

```json
{"binary":"browser-hold-example","error":{"code":"browser_unavailable","message":"browser binary not found: /definitely/missing/chrome"},"ok":false,"pass":null,"receiver":{"reason":"browser_unavailable","status":"unavailable"}}
```

There are no engine or receiver hold numbers and no pass in that object.

### Reading the numbers

The warm browser hold sits slightly above the requested 400 ms (median +0.7 ms,
range +0.2 to +1.2 ms) and closely tracks the engine hold (median 400.58 ms,
range 400.177 to 401.036 ms). The engine's deadline scheduler truncates elapsed
time to whole milliseconds and wakes from `RealWait` slightly late, which
accounts for the sub-millisecond to ~1 ms overshoot at the injector boundary.
The bridge delta is small and mostly positive in the warm group (median
+0.165 ms, range −0.083 to +0.311 ms), consistent with release delivery being
slightly later relative to press delivery in DOM timestamp terms. The single
cold attempt was 400.4 ms (error +0.4 ms, bridge delta +0.238 ms); its press
and release commands were 1.068 and 1.521 ms. Cold attempts across the three
runs were 400.4 to 400.5 ms, close to the warm median, so this data does not
show a systematic cold-start penalty; one sample is not a distribution.

## Bridge limitations

- **Synthetic browser input, not a keyboard.** The bridge sends
  `Input.dispatchKeyEvent` over a loopback DevTools WebSocket to headless
  Chromium. Chromium turns those into trusted DOM `keydown`/`keyup` events, but
  this path bypasses evdev/uinput, a physical keyboard, kernel input handling,
  window focus and the compositor/display stack. These numbers are a DOM event
  timestamp boundary, not a measurement of physical hardware precision or of
  end-to-end desktop input latency.
- **Trigger path not exercised.** No `/dev/input` trigger device is used. The
  engine plays the E hold macro bound to Numpad 4 (HID usage 8 -> KEY_E, evdev
  18); the Numpad 4 trigger matching path is not part of this example.
- **Single bridge mapping.** Only evdev 18 (KEY_E) is mapped. Any other key
  code returns an error instead of injecting a different DOM event. The
  receiver ignores repeat keydowns, and validation rejects repeat or untrusted
  events.
- **Cold is one observation, fixed order.** The protocol runs one cold attempt
  first, then 30 warm holds, without load variation, interleaving, or restarts.
  Cold-versus-warm is descriptive for this run order, not a controlled warm-up
  study; the single cold sample is not a distribution.
- **Environment-specific.** Results depend on the Chromium build, headless
  mode, OS, and machine state. The pure tests guarantee the page has no timer
  and the scoring rejects malformed sequences, but the browser run itself is
  opt-in and requires a local Chromium/Chrome.

## Evidence

The canonical JSON output, human output, repeat run, and inspected screenshot
are in the `MACR-23` handoff bundle:
`/home/user/.capy/drive/captain-marco/handoffs/MACR-23/`. The layered output,
delayed first press run, and unavailable receiver run are in
`/home/user/.capy/drive/captain-marco/handoffs/MACR-32/`.
