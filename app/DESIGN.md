# macro-studio design notes

## Why this exists

macro-daemon today only serves people who edit `profiles/*.json` by hand. The goal is a real
desktop macro editor, in the spirit of SteelSeries GG's macro editor, built with Rune, that
talks to the existing `macro_daemon` library. The smallest change that meets the goal is one
new workspace member, `app/`, with no changes to the daemon's engine. The library stays the
single source of truth for the schema: the app never re-parses or re-serializes profile JSON
outside `macro_daemon::config` types.

## Data shape (chosen first, per model-the-domain)

Three layers, one direction of flow:

1. **`Workspace` (entity)** — owns everything. Fields:
   - `profiles: Vec<ProfileDoc>` where `ProfileDoc { file_name: String, file: ProfileFile,
     dirty: bool, baseline: ProfileFile, conflict: Option<SaveConflict> }`. A `Vec`, not a
     `BTreeMap`, so sidebar order is stable and rename is a move, not a re-insert. Sorted by
     `file_name` at load. `baseline` is the last loaded or saved version, compared
     semantically against disk before every SAVE; `conflict` records a blocked save
     (`ChangedOnDisk` or `RemovedFromDisk`) until RELOAD or OVERWRITE resolves it.
   - `open_profile: Option<String>` (file_name key into `profiles`).
   - `selected_macro: Option<String>` (macro id within the open profile).
   - `selected_event: Option<usize>` (index into the selected macro's events).
   - `draft: Option<MacroDraft>` — a new macro's trigger and events while either is missing.
     Drafts are not entries in `ProfileDoc`, so they never reach saving, validation, `START`,
     or the rail. A draft materializes into a macro plus binding once it has a trigger and at
     least one event, so no incomplete binding or `hidCode: 0` trigger is written. Starting a
     second draft keeps one that already has a trigger or events; selecting another macro,
     deleting the draft, or REVERT discards it.
   - `picker: Option<PickerKind>` and `picker_query: TextEdit` — the key picker's target
     (trigger, new press, or new release) and search text. The key list is filtered from the
     embedded keymap, keeping Keypad 4 (HID 92) and top-row 4 (HID 33) distinct.
   - `macro_filter: TextEdit` — the rail's search query. `MacroEntry` carries the profile's
     display name (falling back to the file stem), and `filter_entries` keeps entries whose
     name, profile name, or profile file name (with or without `.json`) contains every
     whitespace-separated query word in one field, case-insensitively, preserving the sorted
     order. Filtering is view-only: it never
     touches `open_profile`, selection, draft, dirty state, history, or disk. `load_dir` resets
     the query with the picker's.
   - `recording: Option<ActiveRecording>` — one active take: its target (selected macro or open
     draft), in-memory capture (key transitions, held keys, times, ignored count), displayed
     elapsed milliseconds, and next poll deadline. `recorder.rs` owns capture and take
     conversion; recording never touches disk or `persist.rs`.
   - `history: HashMap<(String, String), TimelineHistory>` — per `(file_name, macro_id)` undo
     and redo stacks of `TimelineState { events, selected_event }` snapshots, capped at 64 undo
     steps. Manual timeline mutations (insert key or delay, delete, move, trim, clear, interval
     edit, `update_event`) and a kept recorded take push the prior state and clear the redo
     branch; no-ops and errors push nothing. Drafts use the open profile's file name and the
     draft id, so materializing a draft keeps its stack. Undo and redo refuse during a take,
     commit a valid pending interval edit first, restore selection when it is still in range,
     and update `dirty` from `file != baseline`. SAVE and OVERWRITE keep history; successful
     RELOAD, REVERT/`reload`, and discarding a draft, deleted macro, or duplicate target clear
     the affected stack so stale local states cannot return after a disk load.
   - `dirty: bool`, `status: Status` (idle / error(String) / info(String) with a timestamp
     so the status bar can fade a message after a few seconds). `ProfileDoc::sync_dirty` keeps
     `dirty` equal to `file != baseline` after mutations, so an undo back to the loaded or saved
     version is clean even across multiple edits. A pending draft counts as dirty so REVERT
     stays available to discard it.
   - `dir: PathBuf` — the profiles directory the workspace was opened from.
   `Workspace::load_dir(dir)` wraps `ProfileSet::load_dir`-style loading but keeps per-file
   documents so individual saves are possible. A load error for one file skips that file and
   records the error in `status` rather than failing the whole workspace. `persist.rs` holds
   the disk side: the semantic stale check, the `.name.lock` lock shared with `macro-mcp`,
   and temp-file plus rename writes.
2. **Domain rules the UI needs, encoded once** (`schema.rs`):
   - `PlaybackType::ALL` → `(label, client_code)` table, client numbering 0..=4, so the
     playback dropdown and any other surface read the same table.
   - `event_label(MacroEvent) -> String` — one place that turns a `MacroEvent` into
     "Down A", "Up Left Ctrl", "Delay 120ms", "Wheel 255", "Button 1", "Tilt", "Extra Btn".
     Key names come from `macro_daemon::Keymap` (`load_embedded`), which is the same table
     the daemon replays with. Unknown usages render as `usage(page, code)`, mirroring the
     daemon's skip-unknown posture.
   - Structural edits over `Vec<MacroEvent>`: `append_key_event`, `insert_delay_after`,
     `delete_event`, `move_event`, `trim_events`. Sequential macros use `type:4` delay rows;
     timestamped macros shift or rewrite timestamps so later gaps stay intact. Inserting a
     delay between an adjacent zero-gap press and release works for both representations,
     including a timestamp-only hold that collapsed to all-zero timestamps. `trim_events`
     drops leading and trailing delay rows and subtracts a leading timestamp offset. When
     dropping a timestamped lead makes every timestamp zero, ignored Delay extras are cleared
     so the sequential fallback does not activate rows that were previously ignored by
     timestamp mode.
   - helpers: `macro_total_ms(events)`, `is_key_down/up`, `human_trigger(TriggerData)`.
3. **Views** render from `Workspace` and mutate it through `&mut self` methods
   (`select_profile`, `update_event`, `save_profile`, …) that keep invariants:
   selection stays valid after delete/rename, `dirty` flips on every mutation, save writes
   through `serde_json::to_string_pretty(&ProfileFile)` — the same struct the daemon reads.

No second parser anywhere: load is `serde_json::from_str::<ProfileFile>`, save is
`serde_json::to_string_pretty(&ProfileFile)`, both from the daemon's own types.

## Layout

The window title is `Macro Editor`. The view is one function of `Workspace`, not a second model.

- Left rail, titled MACROS. A header shows the visible and total macro counts, followed by a search field (`macro-search`, labelled "Search macros by name or profile") with a magnifier glyph and either a clear button or, while empty and unfocused, a `/` key hint. Rows are a radio, the macro name, and the profile name in small muted text, flattened across profile files and sorted by name. The selected row is orange with a filled dot. Selecting a row sets `open_profile` and `selected_macro` and discards any incomplete draft. Ctrl/Cmd+F or `/` focuses the search field, and the `/` hint hides while it is focused; Escape clears the query, then blurs, and clears an active query even when the field is unfocused; the orange focus-within ring marks focus. No matches shows **No macros match**, the query, and an Escape hint instead of rows; an empty library shows **No macros yet**. The list uses `instant_changes` so rows reflow at once while typing and keep their hit targets; the center and state stay untouched when the selected row is filtered out.
- Center. The macro name with its trigger button (and a DRAFT badge while drafting), then either the key picker or the event toolbar and one horizontal chip strip: key down, delay (`N ms`), key up. Key chips select their event; clicking a delay or gap chip also opens the inline interval editor. The toolbar appends presses and releases through the picker, inserts a delay after the selected event, undoes or redoes the selected macro's timeline edits with UNDO and REDO (dimmed when unavailable), moves or deletes the selected event, and trims boundary delays with TRIM when any exist. `AppSpec::on_key` maps Ctrl/Cmd+Z, Ctrl/Cmd+Shift+Z, and Ctrl/Cmd+Y to the same undo/redo path outside text fields and while no picker or take is active. While recording, the canvas is replaced by the recording panel: pulsing RECORDING header with elapsed time, FOCUSED WINDOW ONLY badge, live key and pause chips, held-key line, stats, and CANCEL and STOP buttons. When a save conflicts, a red-bordered conflict bar sits between the heading and the canvas with the file state, `RELOAD`, and `OVERWRITE`.
- Bottom bar. Gear prints the profiles directory. CLEAR empties the selected macro's events. START plays that macro through `MockInjector` and `FakeWait` and reports a simulated preview of the injected count and planned total milliseconds, stating that engine and receiver timing were not observed; it refuses an incomplete draft. Record starts and stops focused-window recording; while a take runs the bar shows RECORDING, elapsed time, and a red square Stop button instead of the idle controls. REVERT reloads the directory and discards unsaved edits, conflicts, and any draft. SAVE writes the open profile after `ProfileFile::validate`, refuses while a draft is incomplete, and pauses on a stale or missing disk version without touching disk or discarding dirty state.

## Recording

Recording is opt-in and visible. Clicking record with a macro selected or a draft open creates
`ActiveRecording` and focuses the recording panel. That panel alone mounts
`on_physical_input`, so Rune delivers physical keys only while the window and panel have focus;
when recording is off there is no handler and no capture. Keys are never logged, and a cancelled
take is dropped without touching the profile.

STOP and focus loss keep the take; CANCEL discards it. Window blur, in-window focus loss, a 2
minute timeout, and a 256 key-transition cap also end the take. A 100 ms poll wake keeps elapsed
time and the timeout advancing while the window is idle. Keys still held at take end receive
release events in reverse press order; repeats are ignored, releases without a captured press
are ignored (so keys held before clicking record cannot leave a lone release or replace the
macro), and keys outside
the embedded keymap are skipped and counted.

`recorder.rs` converts a kept take into the existing sequential shape: key events with `type:4`
delay rows between them, zero timestamps, and no leading or trailing dead air. Times use Rune's
input arrival time when the host provides it and fall back to the frame clock rounded to
milliseconds. Applying the take replaces the selected macro's events (dirty) or the draft's
events (materializing once its trigger exists), pushes one undo entry when the events changed,
and leaves history and the redo branch untouched on cancel. Interval chips, START planning,
TRIM, validation, SAVE, and stale-save checks stay on the existing path with no persistence
changes.
A fresh take is already tight, so TRIM is enabled only for boundary delays or a leading
timestamp offset. Loading or reloading the workspace, reloading the open profile, or selecting
another profile or macro invalidates an active take, and the conflict bar is hidden while
recording, so a stale take or RELOAD cannot overwrite freshly loaded disk state.

## Round-trip discipline

Every save: take the `.name.lock` shared with `macro-mcp` (owner token, identity-checked
stale takeover), compare the parsed disk profile with `baseline`, validate, serialize
`ProfileFile` to JSON text, write a temporary part file, sync, and rename it over the
target, then set `baseline` to the written file. Symlinked profiles lock the profile path so
`macro-mcp` and the editor share one lock, then resolve the target for comparison and
writing. An existing file's permission bits are restored on the temporary file before
replacement. When disk
differs semantically or the file is gone, SAVE records `SaveConflict`, keeps dirty edits in
memory, and writes nothing. `OVERWRITE` is the explicit force-save; `RELOAD` reads that one
profile from disk, clears its conflict and dirty state, and keeps other profiles' unsaved
edits. Then the test-suite equivalent of the daemon's own loader proves semantic equality:
the shipped `--validate` path (`ProfileFile::validate`) runs over every profile we write, and
a round-trip test loads, saves, reloads, and compares.

## Motion

Selection fill, selected-chip borders, and toolbar button enablement including UNDO and REDO use Rune's `motion::SNAPPY`. Purpose is state indication on controls used tens of times a day, so the motion is the token spring and nothing else. Undo and redo swap the chip strip and dirty state at once without animating the timeline. The rail list sets `instant_changes`, so typing a filter or clearing it reflows rows and search results at once while row selection fill keeps its spring; filtering is keyboard-driven and moving targets under the pointer or keyboard would be wrong. The recording header pulse is the one continuous animation: a 1.2 s opacity `Cycle` on the red dot, still at full opacity under reduced motion. Chips, toolbar buttons, the key picker, the conflict bar, search filtering, and playback do not animate on mount or exit; the picker is keyboard-initiated and the conflict bar is a blocking status notice, so both appear at once. The START simulated preview readout is data the user reads, so it appears without motion. Rune snaps spatial travel under reduced motion. The first frame does not animate.

## CLI

- `macro-studio [DIR]` — open DIR as a profiles directory (default `./profiles`).
- `macro-studio --validate [DIR]` — headless check: every `*.json` parses, validates
  (`ProfileFile::validate`), and round-trips semantically. Exit 0/1. This is what CI and
  the daemon's SIGHUP-equivalent confidence check use.

## Refresh semantics

The daemon reloads profiles in-process on SIGHUP. REVERT calls `Workspace::reload`, which re-reads the directory and drops unsaved edits, conflicts, and undo history. The conflict bar's `RELOAD` calls `Workspace::reload_open_profile`, which reloads only the open file from disk (or removes it from the workspace if it is gone), clears that profile's undo history, and leaves other profiles' dirty edits and history alone. A failed reload (unreadable or invalid disk JSON) returns false before mutating, so local edits and history stay intact. There is no IPC to the daemon.
