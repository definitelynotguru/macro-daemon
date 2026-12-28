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
   - `dirty: bool`, `status: Status` (idle / error(String) / info(String) with a timestamp
     so the status bar can fade a message after a few seconds). A pending draft counts as
     dirty so REVERT stays available to discard it.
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
     `delete_event`, `move_event`. Sequential macros use `type:4` delay rows; timestamped
     macros shift or rewrite timestamps so later gaps stay intact. Inserting a delay between
     an adjacent zero-gap press and release works for both representations, including a
     timestamp-only hold that collapsed to all-zero timestamps.
   - helpers: `macro_total_ms(events)`, `is_key_down/up`, `human_trigger(TriggerData)`.
3. **Views** render from `Workspace` and mutate it through `&mut self` methods
   (`select_profile`, `update_event`, `save_profile`, …) that keep invariants:
   selection stays valid after delete/rename, `dirty` flips on every mutation, save writes
   through `serde_json::to_string_pretty(&ProfileFile)` — the same struct the daemon reads.

No second parser anywhere: load is `serde_json::from_str::<ProfileFile>`, save is
`serde_json::to_string_pretty(&ProfileFile)`, both from the daemon's own types.

## Layout

The window title is `Macro Editor`. The view is one function of `Workspace`, not a second model.

- Left rail, titled MACROS. Rows are a radio and the macro name, flattened across profile files and sorted by name. The selected row is orange with a filled dot. Selecting a row sets `open_profile` and `selected_macro` and discards any incomplete draft.
- Center. The macro name with its trigger button (and a DRAFT badge while drafting), then either the key picker or the event toolbar and one horizontal chip strip: key down, delay (`N ms`), key up. Key chips select their event; clicking a delay or gap chip also opens the inline interval editor. The toolbar appends presses and releases through the picker, inserts a delay after the selected event, and moves or deletes the selected event. When a save conflicts, a red-bordered conflict bar sits between the heading and the canvas with the file state, `RELOAD`, and `OVERWRITE`.
- Bottom bar. Gear prints the profiles directory. CLEAR empties the selected macro's events. START plays that macro through `MockInjector` and `FakeWait` and reports a simulated preview of the injected count and planned total milliseconds, stating that engine and receiver timing were not observed; it refuses an incomplete draft. Record does not write events. REVERT reloads the directory and discards unsaved edits, conflicts, and any draft. SAVE writes the open profile after `ProfileFile::validate`, refuses while a draft is incomplete, and pauses on a stale or missing disk version without touching disk or discarding dirty state.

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

Selection fill and selected-chip borders use Rune's `motion::SNAPPY`. Purpose is state indication on controls used tens of times a day, so the motion is the token spring and nothing else. Chips, toolbar buttons, the key picker, the conflict bar, and playback do not animate on mount or exit; the picker is keyboard-initiated and the conflict bar is a blocking status notice, so both appear at once. The START simulated preview readout is data the user reads, so it appears without motion. Rune snaps spatial travel under reduced motion. The first frame does not animate.

## CLI

- `macro-studio [DIR]` — open DIR as a profiles directory (default `./profiles`).
- `macro-studio --validate [DIR]` — headless check: every `*.json` parses, validates
  (`ProfileFile::validate`), and round-trips semantically. Exit 0/1. This is what CI and
  the daemon's SIGHUP-equivalent confidence check use.

## Refresh semantics

The daemon reloads profiles in-process on SIGHUP. REVERT calls `Workspace::reload`, which re-reads the directory and drops unsaved edits and conflicts. The conflict bar's `RELOAD` calls `Workspace::reload_open_profile`, which reloads only the open file from disk (or removes it from the workspace if it is gone) and leaves other profiles' dirty edits alone. There is no IPC to the daemon.
