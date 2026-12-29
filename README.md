# macro-daemon

![Macro Editor. double-tap-f5 is selected, the delay chip reads 120 ms, the toolbar shows UNDO and REDO dimmed beside the edit tools, and the bar shows CLEAR, START, record, REVERT, and SAVE.](app/screenshots/main-window.png)

A vendor-neutral macro daemon for Linux. It replays macro semantics recovered from a commercial peripheral suite. Those are the event schema, the pacing model, the repeat rules, and the HID key-code space. Triggers come from `evdev`. Injection goes through `uinput`. The original engine is onboard-only. Every play ends in a firmware deploy, and the shipped product has no input-injection API at all. See `MACRO_SPEC.md` §B.5. This is not a port of their runtime. It is a reimplementation of their data model and timing, with the device replaced by a virtual one. The notes are in [DESIGN.md](DESIGN.md). The editor is a Rune app in the SteelSeries Macro Editor style. The engine can hold a key for 400 ms. `macro-mcp` authors that hold over stdio.

## The editor

`macro-studio` is the Rune editor. The window title is `Macro Editor`. It is a separate workspace member. The `macro_daemon` config types are the single source of truth, so a file it saves is a file the daemon reads.

The shot above is a headless render of the shipped `profiles/` directory. **double-tap-f5** is selected. The selected row is orange. The black chip in the strip reads **120 ms**. **+ NEW** sits at the bottom of the rail, and the search field sits at the top.

![MACROS rail. The search field and 5 count head the list, and double-tap-f5 is the orange selected row with its default profile name beneath.](app/screenshots/macros.png)

The rail is a list of radios, macro names, and profile names, flattened across profile files and sorted by name. The other rows are **paste-workflow**, **save-all**, **two-event-repeat**, and **wheel-burst**.

![Event chips for double-tap-f5. The black chip is a 120 ms delay.](app/screenshots/delay-chip.png)

The center holds the trigger button, the event toolbar, and one strip of chips. A key chip is teal. A delay chip is black and shows its milliseconds. The trigger button shows the binding's trigger key in the keymap's own name, for example **Trigger: Keypad 4 (press)**.

### Author a macro

**+ NEW** starts a draft. The draft lives outside the profile files, so an incomplete macro or a `hidCode: 0` binding is never written. **SAVE** refuses an incomplete draft and leaves the files unchanged. Choosing another macro or **REVERT** discards the draft; **+ NEW** keeps a draft that already has changes and asks you to finish or **REVERT** it. A draft enters the profile as soon as it has a trigger and at least one event.

1. Choose a trigger. Click the trigger button, search the keymap by name, and pick a key. **Keypad 4** is HID 92 and top-row **4** is HID 33; the picker lists them separately.
2. Add events. **+ PRESS** and **+ RELEASE** append a key press or release after you pick its key. **+ DELAY** inserts a 100 ms delay after the selected event, or at the end when no event is selected.
3. Edit timing. Click a delay or gap chip, type the milliseconds, and press Enter. The edit shifts later timestamps consistently.
4. Select, reorder, and delete. Click a chip to select it, then use **MOVE LEFT**, **MOVE RIGHT**, or **DELETE**. Moving an event in a timestamped macro carries its preceding gap; deleting keeps the other events' times.
5. Undo and redo. **UNDO** and **REDO** in the event toolbar step backward and forward through manual timeline edits for the selected macro: inserting, deleting, moving, **TRIM**, **CLEAR**, interval edits, and a kept recorded take. History is scoped per macro and per profile while the editor stays open, so switching macros keeps each macro's own stack. A new edit after an undo drops the redo branch, and **UNDO** or **REDO** dims when nothing is available. Ctrl+Z (Cmd+Z on macOS), Ctrl+Shift+Z (Cmd+Shift+Z), and Ctrl+Y or Cmd+Y redo outside text fields. Dirty state follows the saved version: undoing back to it dims **REVERT**, while undoing below it or redoing past it keeps **REVERT** active. **SAVE** and **OVERWRITE** keep history; **RELOAD**, **REVERT**, and a conflict **RELOAD** clear the loaded profile's history.

To build the Numpad 4 to E 400 ms hold without editing JSON, start with **+ NEW**: set the trigger to **Keypad 4**, **+ PRESS** E, **+ DELAY**, click the delay chip and enter `400`, **+ RELEASE** E, **START**, then **SAVE**. Reopen the profile and **START** reports `2 injected, 400 planned ms`. That readout is labeled a simulated preview: it runs through `MockInjector` and `FakeWait`, so it carries no engine or receiver timing. A zero-gap press and release works the same way: select the press and use **+ DELAY** to open a gap between press and release, even after a timestamp-only hold collapses to zero.

![The saved Numpad 4 to E 400 ms hold in Macro Editor, with the trigger reading Trigger: Keypad 4 (press), chips E press, 400 ms delay, E release, and the status line reading simulated preview of new-macro: 2 injected, 400 planned ms (MockInjector + FakeWait; engine and receiver timing not observed).](app/screenshots/editor-to-playback-400.png)

![The reopened hold after editing its delay chip to 250 ms, with the status line reading simulated preview of new-macro: 2 injected, 250 planned ms (MockInjector + FakeWait; engine and receiver timing not observed).](app/screenshots/editor-to-playback-250.png)

The scripted walkthrough in [docs/editor-to-playback.md](docs/editor-to-playback.md) reproduces these captures, validates and traces the saved profile, stops playback mid-hold, checks the stdio MCP hold, and optionally runs the Chromium receiver example.

### Find a macro

The search field at the top of the rail filters the macro list by macro name, profile name, or profile file name, with or without the `.json` extension, ignoring case. Multiple words must all appear in the same field: `wheel burst` finds `wheel-burst`, `default` lists the `default` profile's macros, and for a profile named Design Suite, `design suite` lists only that profile's macros. The header shows the visible count, for example `3 of 300`.

Click the field or press Ctrl+F (Cmd+F on macOS) to focus it. `/` also focuses it when no text field or recording take has keyboard focus; the `/` hint shows only while the field is empty and unfocused. Escape clears the query and keeps focus while the field is focused; a second Escape blurs the field. Escape also clears an active query after focus leaves the field. The clear button clears the query and returns focus to the field. A focused field has an orange outline.

An empty result shows **No macros match**, the query, and a reminder that Escape clears it. An empty library shows **No macros yet**. Filtering is only a view: it never changes the open profile, selected macro, draft, dirty state, or undo and redo history. If the selected macro is filtered out, it stays open in the center and comes back selected with the orange row when the query clears.

Recording and timeline shortcuts keep their existing ownership. Ctrl/Cmd+F does nothing while a take runs, while the key picker is open, or while an interval field is being edited. Clicking the search field during a take ends focused-window recording and keeps the captured keys, and typing in the search field never changes the macro or its history. While the search field has focus, Ctrl/Cmd+Z and Ctrl/Cmd+Y stay with its text instead of undoing the timeline; **UNDO** and **REDO** in the toolbar still work with a filter active, and the timeline shortcuts resume after the field blurs.

### Record and trim

The red record button captures physical keys typed while the editor window is focused. Click it with a macro selected, or with a draft open, to start. The stage switches to a recording panel showing **RECORDING**, the elapsed time, a pulse, a **FOCUSED WINDOW ONLY** badge, the captured key chips and pauses, and **CANCEL** and **STOP** buttons. The bottom bar switches to **RECORDING**, the elapsed time, and a red square stop button. Click either stop button to keep the take; **CANCEL** discards it and leaves the macro untouched.

Only physical keys delivered to the focused recording panel are captured. The editor installs no background keyboard hook: when recording is off, no capture handler is mounted, and captured keys are never written to a log. Switching to another window, or moving focus to another control, ends the take automatically and keeps what was captured. Recording also stops at 2 minutes or 256 key transitions. Keys still held when the take ends get release events in reverse press order, so the macro never leaves a key down. Key repeats are ignored, a release whose press happened before recording is ignored, and keys the embedded keymap does not support are skipped and counted in the panel.

Each captured press and release becomes a key event, and the measured pause between them becomes a `type:4` delay row with zero timestamps. Recording drops dead air before the first key and after the last. Key times use the input arrival time when the host provides one and otherwise the frame clock rounded to milliseconds.

![Recording panel. RECORDING with elapsed time, the focused-window-only badge, a Leftshift press chip, a 400 ms pause, a Leftshift release chip, and Cancel and Stop buttons.](app/screenshots/recording.png)

A kept take replaces the selected macro's events and marks the profile dirty, or fills the open draft. It is one undoable timeline edit: **UNDO** restores the events from before the take and **REDO** reapplies it. **CANCEL**, or a take that captures nothing, leaves the history alone; while a take runs, **UNDO** and **REDO** are out of view and unavailable. After a kept take, the editor reuses the normal path: click a delay chip to change a measured interval, click **START** to play it, and click **SAVE** to validate and write it. **TRIM** removes leading and trailing delay rows and any leading timestamp offset, so the macro starts at its first event. It is dim when there is nothing to trim.

![Bottom bar. Circle button, CLEAR, START, record, REVERT, SAVE.](app/screenshots/bottom-bar.png)

The circle button prints the profiles directory. **CLEAR** empties the selected macro's events, and is undoable like any other timeline edit. **START** plays that macro through `MockInjector` and `FakeWait` and reports a simulated preview of the injected count and planned total. The red record button starts focused-window recording; while a take runs, the bar shows **RECORDING**, the elapsed time, and a red square stop button instead of CLEAR, START, REVERT, and SAVE. **REVERT** is dim here because the workspace is clean. **SAVE** is orange.

**SAVE** validates before writing. A file the daemon would reject is never written. Before writing, SAVE compares the open profile against the version it loaded, using the same `.{name}.json.lock` and atomic replace protocol as `macro-mcp`. If another writer changed or removed the file, SAVE pauses, leaves the disk version untouched, and keeps your edits in a conflict bar: **RELOAD** loads the disk version for that profile and clears that profile's undo history, and **OVERWRITE** explicitly writes yours over it and keeps history so undo can still step below the saved version. A conflict leaves undo and redo usable on the local edits while the bar is shown; undoing back to the loaded baseline clears dirty state but the bar stays until RELOAD or OVERWRITE. A clean file whose disk version changed is blocked too, so SAVE never clobbers an external update. **REVERT** re-reads the directory and discards unsaved edits, conflicts, undo history, and any draft, the same semantics as sending the daemon `SIGHUP`.

```bash
cargo build --workspace          # builds macro-daemon, macro-mcp, and macro-studio
cargo run -p macro-studio        # opens ./profiles
cargo run -p macro-studio -- ~/my-profiles
cargo run -p macro-studio -- --validate profiles   # parse + validate + round-trip, then exit
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
  cargo run -p macro-studio --release -- --snap app/screenshots/main-window.png --scene delay --size 1080x640 --scale 2 profiles
```

Cold-start numbers for this machine are in [docs/ui-cold-start.md](docs/ui-cold-start.md).

## MCP

`macro-mcp` is a stdio server. The command is the release binary `macro-mcp`. It takes no arguments. From this repo that file is `target/release/macro-mcp`. Capy runs a literal command, with no shell.

An agent can resolve a key name, write a hold timing or an ordered key sequence, and validate the profile through the daemon's existing types. It does not inject keys. It does not rewrite the daemon.

Numpad 4 holds E for 400 ms.

The tools are `resolve_key`, `bind_hold`, `bind_sequence`, `validate`, `hold_proof`, and `saved_hold_proof`. `hold_proof` reports a synthetic engine-level hold of `KEY_E`. `saved_hold_proof` loads a saved profile and measures the stored macro's real key and events through the same engine: pass `profiles_dir`, `profile`, `macro_id`, and `iters`. The macro must have a `playOnce` `customAction` binding (the first in file order is measured), and its stored events must hold exactly one keyboard key as `[key down, delay, key up]` or timestamped `[key down, key up]`; it rejects other shapes, profiles with no play-once binding, mixed timing, and calls over 60000 ms total. Neither proof opens `/dev/uinput`.

`bind_hold` writes one key held for a duration. `bind_sequence` writes an ordered list of steps: `{"key":"E","action":"down"}` (also `up` and `tap`) or `{"delay_ms":400}`. Keys resolve through the embedded keymap by label, evdev name, alias, or HID usage, the same as `--key`; there is no command execution. A sequence is bounded to 32 steps and 60000 ms of total delay, and every pressed key must be released, so invalid, oversized, and unbalanced sequences are rejected without writing. For example, trigger `Numpad 4` with steps `LeftCtrl down`, `C tap`, `LeftCtrl up` plays a copy chord; `E down`, `delay_ms: 400`, `E up` holds E for 400 ms.

`bind_hold` and `bind_sequence` reject unknown arguments and wrong types, and share the same preview, replacement, stale-token, locking, and profile-collision checks. Add `preview:true` to see the proposed file, old binding, new events, affected macros, and a `preview_token` without writing. A conflicting binding without `replace:true` returns `requires_replace` and the replacement plan. Replacing a different binding on the same trigger requires `replace:true`, which removes the displaced binding and any macro left unreferenced; preview with `replace:true` returns a confirmable token. Passing `preview_token` back rejects the request as stale when the file or request changed since the preview. Editor SAVE and `bind_hold` share the same profile lock and atomic replace, so an editor with stale edits pauses for a conflict instead of overwriting a concurrent MCP write. The profile loader rejects two files that declare the same internal profile name and names both files.

`initialize` negotiates the MCP protocol version `2024-11-05`. The response returns `2024-11-05` when the client requests that version or an unsupported one. A client that needs another version should disconnect, as the MCP lifecycle specifies.

## Hold timing

The proof is in [docs/e2e-timing.md](docs/e2e-timing.md). The harness authors a macro of press, 400 ms delay, release, plays it through the real `Runner::execute` path, and measures the wall-clock gap between the press and the release at the injection boundary.

This table is from one release run on this machine, 2026-11-17. It is engine-level. The injector is `MockInjector` behind a timestamping wrapper. `/dev/uinput` is absent here, so this is not a device-level number. The doc shows how to run the device probe on a machine that has the node.

```
./target/release/macro-e2e --hold-ms 400 --iters 30

engine-level hold timing, target 400 ms (tolerance 10 ms on the median)
iterations: 30

      stat     hold_ms
       min     400.077
    median     400.103
       p95     400.128
       max     400.135

pass: yes (|median - 400| = 0.103 ms)
```

The same binary is what `cargo run -p macro-e2e --release -- --hold-ms 400 --iters 30` runs. The median is 0.103 ms above 400, inside the 10 ms pass line. [docs/e2e-timing.md](docs/e2e-timing.md) explains that overshoot.

The opt-in browser receiver example ([docs/browser-hold-example.md](docs/browser-hold-example.md)) sends the engine's KEY_E injector calls to headless Chromium and scores DOM keydown/keyup timestamps against the 400 ms hold: one cold attempt, then 30 warm holds. Its JSON names the plan, observed engine, and observed receiver layers, and `--delay-first-press-ms N` delays only the first press delivery so only the receiver hold shortens. It needs Chromium or Chrome and is not part of CI.

## Behavior

- **Recovered pacing.** Timestamp offsets and `type:4` delay events replay exactly as recorded. `jitter_ms` exists because a user may want it and ships at 0. The recovered format has no jitter field, and adding randomness makes replay less faithful.
- **Per-app profiles.** Profile selection follows the focused window's executable path, never a window title. Focus comes from `hyprctl`, `swaymsg`, `xdotool`, or `xprop`, tried in that order. Exact path rules outrank basename rules; ties break by profile name, then rule order. `--explain-app PATH` prints the winning rule and every lower-ranked match.
- **Hot-reload.** `SIGHUP` re-reads `daemon.json` and the profiles directory atomically, then re-evaluates the focused app without waiting for a focus change. Live fields are `profiles_dir`, `default_profile`, `jitter_ms`, `toggle_hotkey`, `focus_poll_ms`, and `debounce_ms`; changing `focus_poll_ms` wakes the focus watcher immediately. `devices` and `grab` are restart-only; the reload log names them when they differ. Any read, parse, semantic, or duplicate-name error logs and keeps the previous working config, profiles, hotkey, and selection. The daemon does not exit on a bad edit. CLI `--profiles` and `-d` overrides persist across reload. If startup read the implicit `./daemon.json`, removing it or leaving it dangling makes reload fail and retain the running settings.
- **Prompt stop.** Disabling the daemon, a `SIGHUP` reload, a profile switch, and shutdown cancel every active run, including `playOnce` and `repeatNTimes`, during waits. Held keys release in reverse order, stopped runs emit no new presses, and releasing a held trigger stops a while-pressed loop, while toggle loops finish the current pass before the gate closes. An unmatched press at normal completion remains an intentional hold. In the library, `Runner::with_cancel(CancelToken)` is the stop signal, separate from the loop gate, and `RunStats::cancelled` reports a stop.
- **Playback diagnostics.** Each timing value names its source: authored `plan`, `simulated_preview` from editor START, `observed_engine` at the injector call boundary, and `observed_receiver` from a receiver's own clock. Engine and receiver values stay separate, and a missing receiver reports `unavailable` with a null verdict instead of a pass. `--trace --execute` adds observed engine timestamps to the plan, `--trace --execute --cancel-after-ms MS` requests a stop during the run and reports the cleanup release, `--status-file` tracks live active runs and held keys with ownership, and the daemon log carries observed milliseconds, holds, and held keys. The stop barrier clears released held entries and keeps failed releases visible; a bounded background writer updates the status file without blocking injection. Observations retain up to 512 events and 512 holds with exact totals. No device-level timing is claimed on this machine.
- **Self-exclusion.** The daemon's own virtual device is excluded from trigger discovery, so a macro that emits its own trigger key cannot retrigger itself.
- **Tested without hardware.** The daemon package tests, including `macro-mcp`, run with no root and no input devices, so CI runs the suite anywhere. Run `cargo test --workspace --locked` for all workspace tests.

## Build and install

```bash
cargo build --release          # target/release/macro-daemon, macro-mcp, and macro-studio
cargo test --workspace --locked  # daemon, harness, and studio tests; no root, no devices
```

Rust 1.99 or newer for the workspace (`macro-e2e` sets `rust-version = "1.99"`). Building on Linux needs `libudev-dev`, `libxkbcommon-dev`, and `pkg-config`. Daemon dependencies are `evdev`, `uinput`, `serde`, `serde_json`, `clap`, `anyhow`, `tracing`, `tracing-subscriber`, and `signal-hook`. The `macro-studio` app adds Rune. A windowed run on Linux needs `libxkbcommon-x11-0`. A headless `--snap` run needs a Vulkan driver. On a machine with no GPU, install `mesa-vulkan-drivers` and point `VK_ICD_FILENAMES` at lavapipe. No network calls at run time. The Rune git pin is fetched at build time.

The daemon needs write on `/dev/uinput` and read on `/dev/input/event*`.

```bash
# 1. uinput module
sudo modprobe uinput
echo uinput | sudo tee /etc/modules-load.d/uinput.conf    # persist

# 2. permissions
sudo usermod -aG input "$USER"                            # then log out and back in
sudo install -m 644 packaging/60-macro-daemon.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

If `/dev/uinput` is missing or unwritable the daemon says so and names the fix. It does not panic.

```
Error: /dev/uinput does not exist.
  Load the module:        sudo modprobe uinput
  Persist it:             echo uinput | sudo tee /etc/modules-load.d/uinput.conf
  Then re-run; if it still fails the node is root-only — install the udev rule from README.
```

## Run

```bash
macro-daemon --init                # create starter daemon.json and profiles/default.json
macro-daemon --key "Numpad 4"      # look up a key's HID usage and evdev code, then exit
macro-daemon                       # uses ./daemon.json if present
macro-daemon --config /etc/macro-daemon/daemon.json
macro-daemon --list-devices        # what can be read
macro-daemon --validate            # parse configs, print bindings and both playback numberings
macro-daemon --doctor              # config validity and device readiness, exits 1 if not runnable
macro-daemon --trace default:m-f5x2   # timed plan of one macro, exits
macro-daemon --trace default:m-f5x2 --execute   # opt-in observed engine timing, exits
macro-daemon --trace default:m-f5x2 --execute --cancel-after-ms 100  # observed engine timing with a stop request mid-run
macro-daemon --status-file /tmp/macro-status.json  # live active runs and held keys
macro-daemon --explain-app /usr/bin/code  # winning profile, rule, and matches for a path
macro-daemon --dry-run             # real triggers, logged injections, no /dev/uinput writes
```

`--trace` prints the authored plan and labels it as not executed. Add `--execute` to play a `playOnce` or `repeatNTimes` macro with `RealWait` and `MockInjector` and print observed engine call-boundary timestamps, holds, and elapsed time beside the plan. Add `--cancel-after-ms MS` to `--execute` to request a stop during the run. The run reports `cancelled true`, emits only cleanup releases, and lists held keys at completion. `--json` with `--trace` prints one JSON object with separate `plan`, `engine`, and `receiver` fields; without a receiver, `receiver.status` is `unavailable` and `receiver_pass` is `null`. `--status-file PATH` tracks active runs and held keys and buttons in an atomically replaced JSON file through a bounded background writer; startup fails if the initial snapshot cannot be written, the stop barrier clears released entries, and failed releases stay visible. See [docs/playback-diagnostics.md](docs/playback-diagnostics.md) for the source layers, status shape, and receiver rules, and [docs/editor-to-playback.md](docs/editor-to-playback.md) for the cross-surface walkthrough.

`--init` creates a starter `daemon.json` and `profiles/default.json` in the current directory. The profile contains one `Keypad 4` binding (HID 92) that holds `E` for 400 ms, and `--trace default:m-hold-e` prints its plan. Pass `--config` and `--profiles` to write to other paths. Paths are relative to the current directory. The command validates the generated files through the same preflight as `--validate`. If either target exists, including a dangling symlink, or if a target directory path crosses a symlink, `--init` exits nonzero and leaves every path unchanged. It also refuses when the profiles directory is not a directory or when an existing profile would collide with the starter profile. `--init` never starts the daemon or touches input devices. After it, run `macro-daemon --validate` to inspect the generated setup, or pass `--config <path>` if the config is not `./daemon.json`.

`--validate` runs the same semantic checks as startup. Unknown fields in `daemon.json` or a profile fail with their JSON path and a suggested fix. Explicitly supported metadata (`recordingOptions`, `cloud_last_updated_at`, `is_deleted`, `is_new`, `config_id`, `os_macro_type`, `transparent_macro_data`) is kept. Chord and tap-hold triggers are validated with explicit `kind` values: invalid key types or ranges, duplicate chord keys, conflicting trigger ownership, and missing target macros fail with their JSON path. Binding-level `device` selectors are validated and their scope is printed with the binding; malformed, empty, or `/dev/input` path qualifiers fail with their JSON path. Layer fields are still rejected instead of being discarded. `toggle_hotkey` must resolve through `keymap.json`, and `grab: true` refuses any profile with `is_passthrough` bindings. Hardware readiness (`/dev/uinput`, trigger devices, focus probe) is printed separately and does not change `--validate`'s exit code, so valid files pass on a machine with no devices. With `grab: true`, the trigger check also probes the exclusive grab and releases it. `--doctor` reports config validity and device readiness, and exits 0 only when the daemon could start.

`--list-devices` prints one tab-separated line per readable input device: the evdev node for `daemon.json`'s `devices`, the device name usable as a string `device` selector, and a complete selector object for binding-level `device`. The selector matches stable evdev identity (name, unique name, physical path, vendor, product) and never the `eventN` number, which moves across reboots and replugs. Copy the name for a unique keyboard, or copy the object verbatim when two identical models need their physical port to tell them apart. Control characters in device metadata are escaped in the name column, and invalid text fields are omitted from the selector object, so every row stays copyable.

Legal trigger overlaps warn without failing validation, on stderr for `--validate`, on startup and reload logs, and in the MCP `validate` result's `warnings` array. Each warning names the profile, both binding identities (id and index), the affected keys, and the runtime outcome. Two plain-key bindings that match the same physically emitted press warn because both fire together. A chord repeated with the same key set warns because the earlier binding wins ties, so a later binding with an equal or shorter window cannot fire, and a later longer window can fire only after the earlier window closes. Nested chords warn because the longer chord wins when both complete together within their windows; a shorter chord that completes first fires and blocks the longer one until a shorter-chord key is released, and the longer chord can fire alone after the shorter window expires. Intentional or disjoint mappings do not warn: a plain binding on a chord member is deferred and suppressed when the chord fires, tap-hold target keys are injected outputs rather than triggers, shared chord modifiers without containment stay independent, and only one profile is active at a time so bindings in different profiles do not collide. Device scopes count too: same-key plain or chord bindings scoped to provably disjoint devices never meet and do not warn. A global binding plus an identical device-scoped binding on the same key also does not warn for plain keys or identical chords: the scoped binding intentionally shadows the global one on its device and fires once, while the global binding still fires on other devices. Two device-scoped bindings whose selectors could match the same device still warn when their triggers overlap, and nested chords still warn even when one is global because the shorter chord can fire and block the longer one on the scoped device. Opposite wheel directions, different pages, different key families, and input combinations physical devices never emit (such as direction `0` wheel triggers or type `13` on buttons 1 to 5) are disjoint; type `0` and type `13` mouse-button triggers overlap only on buttons 6 to 8 where the extra-button sample is emitted.

`SIGINT` and `SIGTERM` shut down cleanly. An optional hotkey in `daemon.json`, `"toggle_hotkey": "KEY_F11"`, suspends and resumes the daemon without stopping it. The event is swallowed and never reaches the macro engine. `SIGHUP` reloads `daemon.json` and profiles from disk, validating both as one atomic replacement before applying the winning app rule for the current focus. A failed reload keeps the previous working config and profiles. Suspending the daemon stops active playback before ignoring later triggers.

### Key lookup

`--key` (alias `--lookup-key`) searches the embedded keymap and exits. It does not read `daemon.json`, profiles, or input devices.

```bash
macro-daemon --key "Numpad 4"   # Keypad 4: hid=0x5c (92), page=1, evdev=KEY_KP4 (75)
macro-daemon --key 4            # 4: hid=0x21 (33), page=1, evdev=KEY_4 (5)
macro-daemon --key E            # E: hid=0x08 (8), page=1, evdev=KEY_E (18)
macro-daemon --key LeftCtrl     # LeftControl: hid=0xe0 (224), page=1, evdev=KEY_LEFTCTRL (29)
macro-daemon --key 0x42         # F9: hid=0x42 (66), page=1, evdev=KEY_F9 (67)
macro-daemon --key Ctrl         # exits 1, listing LeftControl and RightControl
```

The `hid` field shows the HID usage in hex with its decimal `hidCode` in parentheses. `Numpad` is accepted as an alias for `Keypad`, so `Numpad 4`, `Keypad 4`, `KP4`, and `KEY_KP4` resolve to the keypad key. `4` resolves to the top row. Modifier spellings such as `Left Ctrl`, `LeftControl`, `L Ctrl`, and `KEY_LEFTCTRL` resolve to the same left-side key. A query that matches several keys, such as `Ctrl` or `Shift`, lists every candidate and exits 1. A query that matches no key, including a HID usage that is not in the embedded keymap, exits 1 with the supported forms. `Return`, `Escape`, `Spacebar`, and `Keypad /` resolve by keycap label or evdev name. MCP `resolve_key`, `bind_hold`, and `bind_sequence` use the same resolver, so a name printed by `--key` works in a binding.

## Configuration

Two layers. A daemon config, and a directory of profiles.

### `daemon.json`

```json
{
  "devices": [],
  "profiles_dir": "profiles",
  "default_profile": "default",
  "jitter_ms": 0,
  "toggle_hotkey": "KEY_F11",
  "focus_poll_ms": 500,
  "debounce_ms": 5,
  "grab": false
}
```

`SIGHUP` applies `profiles_dir`, `default_profile`, `jitter_ms`, `toggle_hotkey`, `focus_poll_ms`, and `debounce_ms` live. `devices` and `grab` are restart-only; a reload logs them when the file differs and keeps the running values.

| field | meaning | reload |
|---|---|---|
| `devices` | evdev nodes to read. Empty means autodiscover readable keyboards. The daemon's own virtual device is always excluded. Otherwise an F5-emitting macro bound to F5 would retrigger itself. | restart-only |
| `profiles_dir` | directory of `*.json` profiles | live |
| `default_profile` | profile used when no per-app rule matches | live |
| `jitter_ms` | uniform ±ms around every delay. **0 means off**, which is the faithful setting. The recovered format has no jitter field. See `MACRO_SPEC.md` §A.4. | live |
| `toggle_hotkey` | `KEY_*` name from `keymap.json`, or a numeric evdev code | live |
| `focus_poll_ms` | focus poll interval for per-app rules | live |
| `debounce_ms` | per-binding re-trigger guard | live |
| `grab` | `EVIOCGRAB` the trigger devices. They stop reaching the rest of the system. Refused at startup and by `--validate` when any binding sets `is_passthrough`, because then the key cannot reach the application. | restart-only |

### `profiles/<name>.json`

Field names are the recovered ones, so a config can be diffed against real engine data. `macros[].events[]` is `{type, page, code, extraData, timestamp}`. `bindings[].trigger_data` is a plain key `{hidCode, page, type, direction}`, a typed chord, or a typed tap-hold trigger. `bindings[].playback_options_data` is `{type, num_repeat, repeat_delay}`.

```json
{
  "version": 1,
  "profile": { "name": "default", "apps": [] },
  "macros": [
    {
      "id": "m-repeat-demo",
      "name": "two-event-repeat",
      "events": [
        { "type": 2, "page": 1, "code": 4,  "extraData": 1, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 4,  "extraData": 0, "timestamp": 0 }
      ]
    }
  ],
  "bindings": [
    {
      "type": "customAction",
      "macro_id": "m-repeat-demo",
      "trigger_data": { "hidCode": 66, "page": 1, "type": 2, "direction": 1 },
      "playback_options_data": { "type": 1, "num_repeat": 3, "repeat_delay": 50 }
    }
  ]
}
```

Worked example. `ctrl+shift+v`, once, bound to F9.

`hidCode` 66 is F9, HID usage `0x42`. Modifiers are `0xE0` and `0xE1`. `V` is `0x19`.

```json
{
  "version": 1,
  "profile": { "name": "work", "apps": ["/usr/bin/code", "code"] },
  "macros": [{
    "id": "m-paste-plain",
    "name": "paste-plain",
    "events": [
      { "type": 2, "page": 1, "code": 224, "extraData": 1, "timestamp": 0 },
      { "type": 2, "page": 1, "code": 225, "extraData": 1, "timestamp": 0 },
      { "type": 2, "page": 1, "code": 25,  "extraData": 1, "timestamp": 0 },
      { "type": 2, "page": 1, "code": 25,  "extraData": 0, "timestamp": 0 },
      { "type": 2, "page": 1, "code": 225, "extraData": 0, "timestamp": 0 },
      { "type": 2, "page": 1, "code": 224, "extraData": 0, "timestamp": 0 }
    ]
  }],
  "bindings": [{
    "type": "customAction",
    "macro_id": "m-paste-plain",
    "trigger_data": { "hidCode": 66, "page": 1, "type": 2, "direction": 1 },
    "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 15 }
  }]
}
```

`apps` entries are matched against the focused process's executable path by exact path or basename equality, never a window title, following `applications.path` (`MACRO_SPEC.md` §D.4). Exact path matches outrank basename matches. Ties within a kind break by profile name, then rule order, so file order never decides. `macro-daemon --explain-app /usr/bin/code` prints the selected profile, winning rule, and every matching rule in precedence order. If no focus source is available the daemon logs once and stays on the current profile.

### Trigger kinds

Plain key triggers keep the recovered four-field shape. Typed chord and tap-hold triggers require `kind`; stray fields from another kind fail validation rather than being ignored. `"kind": "key"` is also accepted for an explicit plain trigger.

```json
{
  "type": "customAction",
  "id": "b-copy-chord",
  "macro_id": "m-e",
  "trigger_data": {
    "kind": "chord",
    "keys": [
      { "hidCode": 224, "page": 1, "type": 2 },
      { "hidCode": 25, "page": 1, "type": 2 }
    ],
    "timeout_ms": 100
  },
  "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 15 }
}
```

A chord lists 2 to 8 distinct keyboard (`type: 2`, `page: 1`) or mouse-button (`type: 0` or `13`, `page: 0`) keys and a `timeout_ms` between 1 and 1000. Trigger keys must use the physical pages the input path produces; keyboard page 12 is valid only as an injection target. Matching is order-independent: Ctrl then V and V then Ctrl both fire once when the final key goes down, provided every still-held chord key was pressed within `timeout_ms` of the earliest one. The boundary is inclusive: pressing the last key exactly `timeout_ms` after the first still completes the chord. Releasing any chord key ends the activation and cancels a partial attempt. Pressing a chord key again after release can fire again; kernel autorepeat samples are ignored, and `debounce_ms` guards each binding. When overlapping chords complete, the longest wins and ties use the earlier binding; extending a chord that already fired while its keys remain held waits until that chord breaks. Validation warns about repeated chord key sets and nested chords, naming both binding identities without failing.

A plain single-key binding on a chord member key is deferred until the chord can no longer complete. It fires strictly after the window (now > first press + `timeout_ms`), or at the key's release if earlier. If the chord fires, the plain binding is suppressed for that press. Keys that appear in no chord fire immediately, so ordinary typing and wheel triggers are not delayed. The window deadline follows the earliest currently-held chord key: releasing that key extends the deferral for keys still held. With `grab: false` the physical chord keys still reach the OS; `grab: true` takes them out of the OS path and injects only the macro output. This deferral is intentional and does not produce a validation warning.

```json
{
  "type": "customAction",
  "id": "b-caps-tap-hold",
  "trigger_data": {
    "kind": "tap_hold",
    "hidCode": 57,
    "page": 1,
    "type": 2,
    "tapping_term_ms": 400,
    "tap": { "hidCode": 41, "page": 1, "type": 2 },
    "hold": { "hidCode": 224, "page": 1, "type": 2 }
  },
  "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 15 }
}
```

A tap-hold trigger owns one keyboard or mouse-button key and a `tapping_term_ms` between 1 and 5000. `tap` and `hold` each name either a key object `{hidCode, page, type}` or a macro target `{"macro_id": "m-id"}` in the same profile. Use `type: "customAction"` and omit `macro_id` on the binding; targets are declared in `trigger_data`, and target macros run once rather than using the binding's playback options.

- Pressing the key emits nothing immediately. Releasing it before `tapping_term_ms` runs the tap target on release. Reaching the threshold while held runs the hold target at the threshold. A release sampled at or after the threshold counts as a hold. At 400 ms, 399 ms is a tap and 400 ms or 401 ms is a hold.
- A tap key target emits key down then up on release; a tap macro target runs once on release.
- A hold key target emits key down at the threshold and key up when the trigger is released. A hold macro target starts once at the threshold; releasing the trigger cancels an in-progress hold macro and releases keys it left pressed.
- Held autorepeat, repeated press samples, and repeated tap-hold cycles emit once per physical cycle and leave no keys down. Pending taps are discarded and active hold targets release on daemon stop, disable, SIGHUP reload, or profile switch.
- One tap-hold trigger per key. A tap-hold key cannot also be used by a chord or single-key binding in the same profile; validation names both bindings. Bindings with provably disjoint `device` scopes may reuse the key.

### Device-scoped bindings

A binding may opt into one source device with `device` on the binding object, next to `trigger_data`. Without it, the binding stays global across every device, as before.

```json
{
  "type": "customAction",
  "id": "b-v-on-keyboard-b",
  "macro_id": "m-b",
  "device": "Keyboard B",
  "trigger_data": { "hidCode": 25, "page": 1, "type": 2, "direction": 1 },
  "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 15 }
}
```

A string is shorthand for `{"name": "Keyboard B"}`. An object matches when every field it sets matches the source device: `name`, `uniq`, `phys`, `vendor`, and `product` (the numeric ids). The reader captures that stable identity from evdev when it opens the node; the `/dev/input/eventN` path is never used. Empty strings, wrong types, unknown fields, empty objects, and `/dev/input` paths fail validation with their JSON path. Put `device` on the binding, not inside `trigger_data` or a chord/tap-hold key. `--list-devices` prints the node, name, and a complete selector object for each device.

Device scope applies to plain, chord, and tap-hold bindings. Samples from the same physical key on two keyboards stay independent, so both can be held at once. For a device matched by a scoped binding, that binding shadows a global binding on the same key and fires once; devices outside the scope keep using the global binding. A device-scoped chord only completes from keys on its scoped device, while global chords still work across separate keyboard and mouse nodes. Validation considers scopes when checking trigger ownership: same-key tap-hold, chord, and plain conflicts remain errors when their scopes can overlap, but selectors that disagree on a field (for example different `name` or `phys` values) are disjoint and allowed. Device scoping filters the devices the daemon already reads (`devices`, `-d`, or autodiscovery); it does not open extra devices.

```text
$ macro-daemon --list-devices
/dev/input/event10	Keyboard A	{"name":"Keyboard A","phys":"usb-0000:00:14.0-1/input0","vendor":1133,"product":49948}
/dev/input/event11	Keyboard B	{"name":"Keyboard B","phys":"usb-0000:00:14.0-2/input0","vendor":1133,"product":49948}
```

### Playback types

`playback_options_data.type` on disk uses the client numbering. An onboard macro header uses the wire numbering. They differ by one. Mixing them is the silent bug. `type: 1` means play once in one table and repeat N times in the other.

| mode | client, config and DB | wire, firmware |
|---|---|---|
| playOnce | 0 | 1 |
| repeatNTimes | 1 | 2 |
| repeatWhilePressed | 2 | 3 |
| toggleRepeat | 3 | 4 |
| toggleHold | 4 | 5 |
| holdWhilePressed | no client slot | 6 |

Both are modelled by one `#[repr(u8)]` enum whose discriminants are the wire values, with `from_client`, `to_client`, `from_wire`, and `to_wire`. Unknown values are hard errors. Nothing is coerced. `--validate` prints both numbers per binding so a mismatch is visible.

## Testing

`cargo test --workspace --locked` runs the daemon package tests, including `macro-mcp`, plus the hold-timing harness and studio tests, with no root and no devices. The regression suite pins bugs found by running the daemon, not by reading the spec.

- `readme_worked_example_binds_real_keys`. The README worked example parses and resolves through the keymap, so the F9 trigger is `KEY_F9` and not `KEY_SLASH`.
- `hotkey_is_matched_in_hid_space_not_evdev_space`. The toggle hotkey resolves in HID usage space, like every other key reference.
- `synthetic_devices_are_recognised_by_name`. `ydotoold`, `wtype`, and the daemon's own virtual device are excluded from autodiscovery, so injected output cannot feed back in as input.
- `locked_injector_does_not_hold_the_device_across_a_macro`. The device lock releases between macros, so a long macro cannot block the next one.
- `gate_key_survives_a_profile_switch`. The toggle hotkey still resolves after a profile swap.
- `reload_failures_retain_previous_working_state`. Invalid daemon config, duplicate profile names, missing directories, and grab/passthrough conflicts keep the previous config, profiles, hotkey, and active selection on SIGHUP.
- `reload_reevaluates_exact_priority_while_focus_stays_fixed`. An exact path rule beats an alphabetically earlier basename rule, and reload reselects the fixed focused app so simulated input hits the new profile on the very next trigger.
- `cancel_mid_wait_interrupts_every_playback_mode_and_only_cleans_up`. A stop during a wait releases held keys and emits no later press in every playback mode. Daemon disable, reload, profile switch, shutdown, and trigger release use the same stop path.
- `chord_fires_in_both_key_orders_without_firing_the_single_key_binding`. Ctrl then V and V then Ctrl each fire the chord once, suppress the lone-key binding, and respect the inclusive window and release cancellation.
- `tap_hold_boundaries_399_taps_and_400_or_401_holds`. A 400 ms threshold taps at 399 ms and holds at 400 or 401 ms, with repeated cycles leaving no held state; hold targets release on trigger release and on lifecycle reset.

The workspace also includes the hold-timing harness and the studio tests, including Rune-driven recording, focus-loss, trim, undo/redo, and macro search tests. Run `cargo test --workspace --locked` for all of them. The hold-timing command and this machine's table are in [Hold timing](#hold-timing). The reproducible cross-surface scenario and its commands are in [docs/editor-to-playback.md](docs/editor-to-playback.md).

### Continuous integration

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) runs on every pull request on a GitHub-hosted Ubuntu 24.04 runner with a read-only `GITHUB_TOKEN`. It installs `libudev-dev`, `libxkbcommon-dev`, and `pkg-config`, installs Rust 1.99.0, and runs the locked workspace tests. It uses no secrets, input devices, or `/dev/uinput`. To reproduce the job locally:

```bash
sudo apt-get update
sudo apt-get install -y --no-install-recommends libudev-dev libxkbcommon-dev pkg-config
rustup toolchain install 1.99.0 --profile minimal --no-self-update
cargo +1.99.0 test --workspace --locked
```

## Compatibility

Comments in the source cite `MACRO_SPEC.md §X`. That file is the behavioural spec this was written against. It is not part of this repository. Every citation names the rule being implemented.

| `MACRO_SPEC.md` behaviour | implementation |
|---|---|
| §A.1 `macros` row, id, name, events, recordingOptions, is_deleted, is_new | `config::Macro` |
| §A.2 event object `{type,page,code,extraData,timestamp}` | `config::MacroEvent`, `config::EventType` |
| §A.2 `{"events": …}` column framing | `config::Macro::db_events_string`, `from_db_events_string` |
| §A.2 event to input mapping, including 255 ≡ −1 | `engine::Runner::run_once`, `engine::signed_tiny` |
| §A.4 `playback_options_data` and dual numbering | `config::PlaybackOptions`, `config::PlaybackType` |
| §A.5 `recording_options {timeout}` | `config::RecordingOptions` |
| §B.4 pacing, timestamp offsets, `type:4` delays | `engine::plan_offsets` |
| §B.4 repeat table, `num_repeat` and `repeat_delay` placement | `engine::Runner::execute` |
| §B.5 software injection, the gap the original has | `inject::UinputInjector` |
| §C.1 and §C.3 HID usage to evdev, no guessing | `keymap::Keymap`, `keymap::Keymap::resolve` |
| §C.3 unknown usage, log and skip | `engine::Runner::warn_missing` |
| §D.1 `bindings` row | `config::Binding` |
| §D.2 `trigger_data` | `config::TriggerData`, `trigger::InputSample::matches`, `resolver::TriggerResolver` |
| §D.3 binding types and transparent macros | `config::binding_types`, `main::daemon` |
| §D.4 per-app profile by executable path | `config::ProfileSet::explain_app`, `runtime::RuntimeState`, `apprule::FocusWatcher` |
| §B.3 onboard blob authoring | not implemented, out of scope |

## Spec gaps

Each item is a `TODO`-style comment in code, with the spec reference.

1. **§E.3 timestamp origin.** `engine::plan_offsets`. Absolute-from-start reading. It degrades to sequential order when all timestamps are 0, which is what the editor emits.
2. **§A.2 wheel and tilt values other than 1 and 255.** `engine::signed_tiny`. Values under 128 are positive, otherwise −1.
3. **§E.5 consumer page table.** `keymap::consumer_usage_to_evdev`. Rebuilt from the public HID consumer page. The original's numeric list lives in encrypted device descriptors.
4. **§B.1 text and OS macro expansion.** `main::daemon`. `text_macro` and `osMacroAction` bindings log a warning instead of silently doing nothing. Converting text to HID events needs a keyboard layout model that the spec does not describe.
5. **§B.4 `holdWhilePressed` and hold semantics.** `engine::Runner::execute` treats `holdWhilePressed` as a held-mode loop, the conservative reading of the one-line description.

## Troubleshooting

| symptom | cause |
|---|---|
| `no readable input devices` | not in the `input` group, or the udev rule is not applied |
| `per-application rules disabled` | no `hyprctl`, `swaymsg`, `xdotool`, or `xprop` on `PATH` |
| macro fires its own output | the daemon excludes its own device and other synthetic keyboards, `ydotoold`, `wtype`, and a name containing `uinput`, during autodiscovery. An explicit `-d` path skips that filter, so do not point it at a virtual node |
| nothing happens on Wayland with `grab: true` | grabbing removes the device from the compositor. Use `grab: false` unless you want that |

## License

MIT. See [LICENSE](LICENSE).
