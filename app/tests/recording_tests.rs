use std::path::PathBuf;
use std::time::{Duration, Instant};

use macro_daemon::config::{EventType, MacroEvent, ProfileFile};
use macro_studio::editor::{select_opening, view};
use macro_studio::recorder::{Capture, MAX_RECORD_MS, PushOutcome, RecordTarget};
use macro_studio::schema::{can_trim_events, effective_gap_ms, trim_events};
use macro_studio::workspace::{Status, Workspace};
use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, PhysicalKeyCode, Runtime, Tx};

const SEQ_EVENTS: &str = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
"#;

const EMPTY_PROFILE: &str = r#"{
  "version": 1,
  "profile": { "name": "empty", "apps": [] },
  "macros": [],
  "bindings": []
}"#;

fn hold_profile(events: &str) -> String {
    format!(
        r#"{{
  "version": 1,
  "profile": {{ "name": "fixture", "apps": [] }},
  "macros": [
    {{
      "id": "m-hold",
      "name": "hold-e-numpad4",
      "events": [ {events} ]
    }}
  ],
  "bindings": [
    {{
      "type": "customAction",
      "id": "b-hold",
      "macro_id": "m-hold",
      "trigger_data": {{ "hidCode": 92, "page": 1, "type": 2, "direction": 1 }},
      "playback_options_data": {{ "type": 0, "num_repeat": 1, "repeat_delay": 15 }}
    }}
  ]
}}"#
    )
}

fn fixture(events: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hold.json"), hold_profile(events)).unwrap();
    (tmp, dir)
}

fn empty_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("empty.json"), EMPTY_PROFILE).unwrap();
    (tmp, dir)
}

fn runtime_for(dir: &std::path::Path) -> Runtime<Workspace> {
    let mut ws = Workspace::new();
    ws.load_dir(dir);
    select_opening(&mut ws);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(ws, view, (1080.0, 640.0), env);
    rt.poll = Some(macro_studio::workspace::poll_interval_edit);
    rt.frame(0.0);
    rt
}

fn center(rt: &Runtime<Workspace>, key: &str) -> (f32, f32) {
    let r = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing element {key}"))
        .rect;
    (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
}

fn click_at(rt: &mut Runtime<Workspace>, (x, y): (f32, f32)) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
}

fn click(rt: &mut Runtime<Workspace>, key: &str) {
    let at = center(rt, key);
    click_at(rt, at);
}

fn type_text(rt: &mut Runtime<Workspace>, text: &str) {
    for c in text.chars() {
        rt.key(KeyEvent {
            key: Key::Text(c.to_string()),
            mods: Mods::default(),
        });
        rt.frame(0.01);
    }
}

fn press_key(rt: &mut Runtime<Workspace>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(0.05);
}

fn texts_under(rt: &Runtime<Workspace>, key: &str) -> Vec<String> {
    let Some(box_el) = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    else {
        return Vec::new();
    };
    let [x, y, w, h] = box_el.rect;
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter(|e| {
            let [ex, ey, ew, eh] = e.rect;
            ex >= x - 0.5 && ey >= y - 0.5 && ex + ew <= x + w + 0.5 && ey + eh <= y + h + 0.5
        })
        .filter_map(|e| e.text)
        .collect()
}

fn textbox(rt: &Runtime<Workspace>, key: &str) -> Option<(String, bool)> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && e.role == "textbox" && !e.exiting)
        .map(|e| (e.text.unwrap_or_default(), e.focused))
}

fn status_text(rt: &Runtime<Workspace>) -> String {
    match &rt.state.status {
        Status::Info(t) | Status::Error(t) => t.clone(),
        Status::Idle => String::new(),
    }
}

fn has_key(rt: &Runtime<Workspace>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn physical(code: PhysicalKeyCode, pressed: bool, repeat: bool) -> PhysicalInput {
    PhysicalInput::Key {
        key: code,
        mods: Mods::default(),
        pressed,
        repeat,
    }
}

fn send_key(rt: &mut Runtime<Workspace>, code: PhysicalKeyCode, pressed: bool, dt: f64) {
    rt.physical_input(physical(code, pressed, false));
    rt.frame(dt);
}

fn load_workspace(dir: &std::path::Path) -> Workspace {
    let mut ws = Workspace::new();
    ws.load_dir(dir);
    select_opening(&mut ws);
    ws
}

#[test]
fn records_held_key_edits_interval_saves_reloads_and_plays() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);

    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    assert!(
        status_text(&rt).contains("recording: focused window only"),
        "{}",
        status_text(&rt)
    );
    assert_eq!(
        rt.state.recording.as_ref().map(|r| r.target.clone()),
        Some(RecordTarget::Macro {
            file_name: "hold.json".to_string(),
            macro_id: "m-hold".to_string(),
        })
    );
    assert!(has_key(&rt, "record-panel"));
    assert_eq!(
        texts_under(&rt, "record-scope"),
        vec!["FOCUSED WINDOW ONLY"]
    );
    assert!(
        texts_under(&rt, "record-preview")
            .iter()
            .any(|t| t == "Waiting for keys...")
    );
    let stop_button = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("record") && !e.exiting)
        .expect("bottom bar record button stays mounted");
    assert_eq!(stop_button.label.as_deref(), Some("Stop"));
    assert!(has_key(&rt, "record-cancel"));
    assert!(has_key(&rt, "stop-recording"));
    assert!(has_key(&rt, "record-pulse"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("RECORDING"))
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("focused window · 0.00 s"))
    );

    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    assert!(texts_under(&rt, "record-key-0").iter().any(|t| t == "E"));
    let preview_chip = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("record-key-0") && !e.exiting)
        .expect("captured key chip");
    assert!(
        preview_chip.rect[2] < 200.0,
        "a single preview chip keeps its natural width, got {}",
        preview_chip.rect[2]
    );
    assert!(
        texts_under(&rt, "record-held")
            .iter()
            .any(|t| t.contains("E"))
    );
    assert!(status_text(&rt).contains("recording: E press captured (1 event)"));

    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.4);
    assert!(
        texts_under(&rt, "record-gap-1")
            .iter()
            .any(|t| t == "400 ms")
    );
    assert!(texts_under(&rt, "record-key-1").iter().any(|t| t == "E"));
    assert!(!has_key(&rt, "record-held"));
    assert!(status_text(&rt).contains("recording: E release captured (2 events)"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("0.40 s"))
    );

    click(&mut rt, "stop-recording");
    assert!(rt.state.recording.is_none());
    assert!(!has_key(&rt, "record-panel"));
    assert!(status_text(&rt).contains(
        "recorded 2 key events into hold-e-numpad4, 400 planned ms; edit intervals or TRIM before saving"
    ));
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(
        events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ]
    );
    assert!(events.iter().all(|event| event.timestamp == 0));
    assert!(rt.state.dirty());
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "400 ms"));

    click(&mut rt, "delay-1");
    let (text, focused) =
        textbox(&rt, "delay-1-input").expect("captured interval opens an editable field");
    assert_eq!(text, "400");
    assert!(focused);
    type_text(&mut rt, "250");
    press_key(&mut rt, Key::Enter);
    assert!(textbox(&rt, "delay-1-input").is_none());
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "250 ms"));

    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 250 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "save");
    assert!(
        status_text(&rt).contains("Saved hold.json"),
        "{}",
        status_text(&rt)
    );

    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let events = &saved.macro_by_id("m-hold").unwrap().events;
    assert_eq!(
        events,
        &vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(8, false),
        ]
    );
    assert!(events.iter().all(|event| event.timestamp == 0));

    let mut reopened = runtime_for(&dir);
    assert!(
        texts_under(&reopened, "delay-1")
            .iter()
            .any(|t| t == "250 ms")
    );
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("2 injected, 250 planned ms"),
        "{}",
        status_text(&reopened)
    );
}

#[test]
fn cancel_discards_take_and_leaves_macro_and_file_unchanged() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let before = std::fs::read_to_string(dir.join("hold.json")).unwrap();
    let original = load_workspace(&dir).selected().unwrap().events.clone();
    let mut rt = runtime_for(&dir);

    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    rt.frame(0.3);
    assert!(
        texts_under(&rt, "record-held")
            .iter()
            .any(|t| t.contains("E"))
    );
    click(&mut rt, "record-cancel");
    assert!(rt.state.recording.is_none());
    assert!(!has_key(&rt, "record-panel"));
    assert_eq!(
        status_text(&rt),
        "recording cancelled; 1 captured key event discarded"
    );
    assert_eq!(rt.state.selected().unwrap().events, original);
    assert!(!rt.state.dirty());
    assert_eq!(
        std::fs::read_to_string(dir.join("hold.json")).unwrap(),
        before
    );

    rt.frame(0.5);
    click(&mut rt, "record");
    click(&mut rt, "record-cancel");
    assert_eq!(status_text(&rt), "recording cancelled; macro unchanged");
    assert_eq!(rt.state.selected().unwrap().events, original);
    assert!(!rt.state.dirty());
}

#[test]
fn focus_loss_finishes_take_and_releases_held_keys() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    rt.frame(0.25);
    send_key(&mut rt, PhysicalKeyCode::KeyF, true, 0.0);
    rt.frame(0.1);
    assert!(
        texts_under(&rt, "record-held")
            .iter()
            .any(|t| t.contains("E") && t.contains("F"))
    );

    rt.window_focus(false);
    rt.frame(0.05);
    assert!(rt.state.recording.is_none());
    assert!(!has_key(&rt, "record-panel"));
    let status = status_text(&rt);
    assert!(
        status.starts_with("recording stopped (focus lost): recorded 4 key events"),
        "{status}"
    );
    assert!(status.contains("released 2 held keys"), "{status}");
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(
        events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(9, true),
            MacroEvent::delay(150),
            MacroEvent::key(9, false),
            MacroEvent::key(8, false),
        ]
    );
    assert!(events.iter().all(|event| event.timestamp == 0));
    assert!(rt.state.dirty());

    rt.physical_input(physical(PhysicalKeyCode::KeyE, true, false));
    rt.frame(0.05);
    assert_eq!(
        rt.state.selected().unwrap().events,
        events,
        "keys after focus loss must not be captured"
    );
}

#[test]
fn moving_focus_inside_the_window_also_finishes_the_take() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    rt.frame(0.2);
    let row_key = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|key| key.starts_with("row/")) && !e.exiting)
        .expect("rail row")
        .key
        .unwrap();
    assert!(rt.state.recording.is_some());
    click(&mut rt, &row_key);
    assert!(rt.state.recording.is_none());
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(
        events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(8, false),
        ]
    );
    assert!(
        status_text(&rt).contains("released 1 held key"),
        "{}",
        status_text(&rt)
    );
}

#[test]
fn repeats_and_unsupported_keys_do_not_enter_the_take() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    assert_eq!(rt.state.recording.as_ref().unwrap().capture.key_count(), 1);

    rt.physical_input(physical(PhysicalKeyCode::KeyE, true, true));
    rt.frame(0.1);
    assert_eq!(
        rt.state.recording.as_ref().unwrap().capture.key_count(),
        1,
        "key repeats are not captured"
    );

    send_key(&mut rt, PhysicalKeyCode::F13, true, 0.0);
    assert_eq!(rt.state.recording.as_ref().unwrap().capture.key_count(), 1);
    assert_eq!(rt.state.recording.as_ref().unwrap().capture.ignored(), 1);
    assert!(status_text(&rt).contains("unsupported key ignored"));
    assert!(
        texts_under(&rt, "record-footer")
            .iter()
            .any(|t| t == "1 unsupported key event ignored")
    );

    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.3);
    click(&mut rt, "stop-recording");
    let status = status_text(&rt);
    assert!(status.contains("recorded 2 key events"), "{status}");
    assert!(status.contains("ignored 1 unsupported key"), "{status}");
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ]
    );
}

#[test]
fn reload_invalidates_active_recording_without_overwriting_loaded_state() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let external = hold_profile(SEQ_EVENTS).replace("400", "300");
    let mut rt = runtime_for(&dir);
    std::fs::write(dir.join("hold.json"), &external).unwrap();
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some());

    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("conflict") && !e.exiting),
        "conflict bar is hidden while recording"
    );
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.2);

    assert!(rt.state.reload_open_profile());
    rt.frame(0.05);
    assert!(rt.state.recording.is_none());
    assert!(rt.state.save_conflict().is_none());
    assert!(!rt.state.dirty());
    let loaded = vec![
        MacroEvent::key(8, true),
        MacroEvent::delay(300),
        MacroEvent::key(8, false),
    ];
    assert_eq!(rt.state.selected().unwrap().events, loaded);

    rt.window_focus(false);
    rt.frame(0.05);
    assert_eq!(
        rt.state.selected().unwrap().events,
        loaded,
        "focus loss after reload must not apply the discarded take"
    );
    assert!(!rt.state.dirty());
    assert_eq!(
        std::fs::read_to_string(dir.join("hold.json")).unwrap(),
        external
    );

    rt.window_focus(true);
    rt.frame(0.5);
    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.2);
    rt.state.reload();
    rt.frame(0.05);
    assert!(rt.state.recording.is_none());
    assert!(!rt.state.dirty());
    let macro_def = rt
        .state
        .profiles
        .iter()
        .find_map(|doc| doc.file.macro_by_id("m-hold"))
        .unwrap();
    assert_eq!(macro_def.events, loaded);
    assert_eq!(
        std::fs::read_to_string(dir.join("hold.json")).unwrap(),
        external
    );
}

#[test]
fn recorded_take_respects_stale_save_conflict_and_overwrite() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.25);
    click(&mut rt, "stop-recording");
    assert!(rt.state.dirty());

    let external = hold_profile(SEQ_EVENTS).replace("400", "300");
    std::fs::write(dir.join("hold.json"), &external).unwrap();
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some(), "{}", status_text(&rt));
    assert_eq!(
        std::fs::read_to_string(dir.join("hold.json")).unwrap(),
        external
    );
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(8, false),
        ]
    );

    click(&mut rt, "conflict-overwrite");
    assert!(rt.state.save_conflict().is_none());
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        saved.macro_by_id("m-hold").unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(8, false),
        ]
    );
}

#[test]
fn stray_release_without_a_captured_press_is_ignored() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let original = load_workspace(&dir).selected().unwrap().events.clone();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.15);
    let active = rt.state.recording.as_ref().expect("recording stays active");
    assert_eq!(active.capture.key_count(), 0);
    assert!(
        status_text(&rt).contains("E release ignored (press was not captured)"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "stop-recording");
    assert_eq!(status_text(&rt), "nothing captured");
    assert_eq!(rt.state.selected().unwrap().events, original);
    assert!(!rt.state.dirty());

    rt.frame(0.5);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    send_key(&mut rt, PhysicalKeyCode::KeyF, false, 0.05);
    assert_eq!(rt.state.recording.as_ref().unwrap().capture.key_count(), 1);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.2);
    click(&mut rt, "stop-recording");
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(8, false),
        ]
    );
}

#[test]
fn physical_keys_outside_recording_are_not_captured() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let original = load_workspace(&dir).selected().unwrap().events.clone();
    let mut rt = runtime_for(&dir);
    assert_eq!(status_text(&rt), "");

    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.05);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.15);
    assert!(rt.state.recording.is_none());
    assert_eq!(status_text(&rt), "", "idle keys do not change status");
    assert!(!rt.state.dirty());
    assert_eq!(rt.state.selected().unwrap().events, original);

    click(&mut rt, "record");
    let active = rt.state.recording.as_ref().expect("recording starts");
    assert_eq!(
        active.capture.key_count(),
        0,
        "idle keys never enter a take"
    );
    assert!(
        texts_under(&rt, "record-preview")
            .iter()
            .any(|t| t == "Waiting for keys...")
    );
    click(&mut rt, "record-cancel");
    assert_eq!(rt.state.selected().unwrap().events, original);
}

#[test]
fn stop_button_releases_a_held_key_without_focus_loss() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    rt.frame(0.2);
    assert!(
        texts_under(&rt, "record-held")
            .iter()
            .any(|t| t.contains("E"))
    );
    click(&mut rt, "stop-recording");
    assert!(rt.state.recording.is_none());
    let status = status_text(&rt);
    assert!(
        status.starts_with("recorded 2 key events into hold-e-numpad4, 250 planned ms"),
        "{status}"
    );
    assert!(status.contains("released 1 held key"), "{status}");
    assert!(!status.contains("focus lost"), "{status}");
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(250),
            MacroEvent::key(8, false),
        ]
    );
}

#[test]
fn stop_with_nothing_captured_leaves_macro_clean() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let original = load_workspace(&dir).selected().unwrap().events.clone();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    rt.frame(0.25);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("0.25 s")),
        "elapsed time advances while idle"
    );
    let first_deadline = rt.state.recording.as_ref().unwrap().next_poll_at;
    rt.frame(0.25);
    assert!(
        rt.state.recording.as_ref().unwrap().next_poll_at > first_deadline,
        "idle recording keeps scheduling the next elapsed-time update"
    );
    click(&mut rt, "stop-recording");
    assert!(!rt.state.dirty());
    assert_eq!(rt.state.selected().unwrap().events, original);
    assert_eq!(status_text(&rt), "nothing captured");
}

#[test]
fn recording_into_a_draft_then_completing_trigger_materializes_and_saves() {
    let (_tmp, dir) = empty_fixture();
    let mut rt = runtime_for(&dir);

    click(&mut rt, "record");
    assert!(rt.state.recording.is_none());
    assert_eq!(status_text(&rt), "select a macro before recording");

    click(&mut rt, "new");
    assert!(rt.state.selected_draft().is_some());
    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.3);
    click(&mut rt, "record");
    assert!(
        rt.state.recording.is_none(),
        "bottom record button stops the take"
    );
    let status = status_text(&rt);
    assert!(
        status.contains("recorded 2 key events into new-macro, 300 planned ms"),
        "{status}"
    );
    assert!(
        status.contains("choose a trigger for the draft"),
        "{status}"
    );
    assert!(
        rt.state.draft.is_some(),
        "incomplete draft waits for a trigger"
    );
    assert_eq!(
        rt.state.draft.as_ref().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(300),
            MacroEvent::key(8, false),
        ]
    );
    assert!(!rt.state.profiles.iter().any(|doc| doc.dirty));

    click(&mut rt, "trigger");
    type_text(&mut rt, "keypad 4");
    click(&mut rt, "key-option-92");
    assert!(
        rt.state.draft.is_none(),
        "trigger completes and materializes the draft"
    );
    assert!(rt.state.dirty());
    let macro_def = rt
        .state
        .open()
        .unwrap()
        .file
        .macros
        .iter()
        .find(|m| m.name == "new-macro")
        .expect("recorded draft is now a macro");
    assert_eq!(
        macro_def.events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(300),
            MacroEvent::key(8, false),
        ]
    );

    click(&mut rt, "save");
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("empty.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let saved_macro = saved.macros.iter().find(|m| m.name == "new-macro").unwrap();
    assert_eq!(
        saved_macro.events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(300),
            MacroEvent::key(8, false),
        ]
    );
    assert_eq!(saved.bindings.len(), 1);
    assert_eq!(
        saved.bindings[0].macro_id.as_deref(),
        Some(saved_macro.id.as_str())
    );
    assert_eq!(
        saved.bindings[0]
            .trigger_data
            .as_key()
            .expect("saved trigger is a plain key")
            .hid_code,
        92
    );
}

#[test]
fn trim_removes_boundary_delays_and_disables_when_nothing_remains() {
    let events = r#"
        { "type": 4, "page": 0, "code": 0, "extraData": 300, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 },
        { "type": 4, "page": 0, "code": 0, "extraData": 500, "timestamp": 0 }
    "#;
    let (_tmp, dir) = fixture(events);
    let mut rt = runtime_for(&dir);
    assert!(rt.state.can_trim_selected());
    let trim_button = |rt: &Runtime<Workspace>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("trim") && !e.exiting)
            .expect("TRIM tool")
    };
    assert_eq!(trim_button(&rt).opacity, 1.0);

    click(&mut rt, "trim");
    assert_eq!(status_text(&rt), "trimmed boundary delays");
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ]
    );
    assert!(rt.state.dirty());
    assert_eq!(rt.state.selected_event, None);
    assert!(!rt.state.can_trim_selected());
    assert!(
        trim_button(&rt).opacity < 1.0,
        "TRIM disables once the take is tight"
    );

    click(&mut rt, "trim");
    assert_eq!(
        status_text(&rt),
        "trimmed boundary delays",
        "disabled TRIM ignores clicks"
    );

    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "save");
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        saved.macro_by_id("m-hold").unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ]
    );
}

#[test]
fn trim_removes_leading_timestamp_offset() {
    let events = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 120 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 520 }
    "#;
    let (_tmp, dir) = fixture(events);
    let mut rt = runtime_for(&dir);
    assert!(rt.state.can_trim_selected());
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 520 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "trim");
    assert_eq!(status_text(&rt), "trimmed boundary delays");
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(events[0].timestamp, 0);
    assert_eq!(events[1].timestamp, 400);
    assert!(!rt.state.can_trim_selected());
    assert!(rt.state.dirty());
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&rt)
    );
}

#[test]
fn trim_timestamped_mixed_timing_does_not_enable_ignored_delay() {
    let events = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 100 },
        { "type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 100 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 100 }
    "#;
    let (_tmp, dir) = fixture(events);
    let mut rt = runtime_for(&dir);
    assert_eq!(
        effective_gap_ms(&rt.state.selected().unwrap().events, 2),
        Some(0)
    );
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 100 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "trim");
    assert_eq!(status_text(&rt), "trimmed boundary delays");
    let events = rt.state.selected().unwrap().events.clone();
    assert!(events.iter().all(|event| event.timestamp == 0));
    assert_eq!(events[1].event_type, EventType::Delay);
    assert_eq!(
        events[1].extra_data, 0,
        "falling back to sequential timing must not activate ignored delay rows"
    );
    assert_eq!(effective_gap_ms(&events, 2), Some(0));
    assert!(rt.state.dirty());
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 0 planned ms"),
        "{}",
        status_text(&rt)
    );
}

#[test]
fn trim_boundary_delay_holding_the_only_timestamp_clears_inner_delay() {
    let events = r#"
        { "type": 4, "page": 0, "code": 0, "extraData": 100, "timestamp": 50 },
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
    "#;
    let (_tmp, dir) = fixture(events);
    let mut rt = runtime_for(&dir);
    assert!(rt.state.can_trim_selected());
    assert_eq!(
        effective_gap_ms(&rt.state.selected().unwrap().events, 3),
        Some(0)
    );
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 0 planned ms"),
        "{}",
        status_text(&rt)
    );

    click(&mut rt, "trim");
    assert_eq!(status_text(&rt), "trimmed boundary delays");
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(events.len(), 3);
    assert!(events.iter().all(|event| event.timestamp == 0));
    assert_eq!(events[1].event_type, EventType::Delay);
    assert_eq!(events[1].extra_data, 0);
    assert_eq!(effective_gap_ms(&events, 2), Some(0));
    assert!(rt.state.dirty());
    assert!(!rt.state.can_trim_selected());
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 0 planned ms"),
        "{}",
        status_text(&rt)
    );
}

#[test]
fn trim_helpers_only_touch_leading_and_trailing_dead_air() {
    let mut empty = Vec::new();
    assert!(!trim_events(&mut empty));
    let mut delays_only = vec![MacroEvent::delay(100), MacroEvent::delay(200)];
    assert!(!trim_events(&mut delays_only));
    assert_eq!(
        delays_only,
        vec![MacroEvent::delay(100), MacroEvent::delay(200)]
    );

    let mut tight = vec![
        MacroEvent::key(8, true),
        MacroEvent::delay(400),
        MacroEvent::key(8, false),
    ];
    let copy = tight.clone();
    assert!(!can_trim_events(&tight));
    assert!(!trim_events(&mut tight));
    assert_eq!(tight, copy);

    let mut leading_delay = MacroEvent::delay(100);
    leading_delay.timestamp = 50;
    let mut drop_lead = vec![
        leading_delay,
        MacroEvent::key(8, true),
        MacroEvent::delay(400),
        MacroEvent::key(8, false),
    ];
    assert!(trim_events(&mut drop_lead));
    assert_eq!(drop_lead.len(), 3);
    assert_eq!(drop_lead[1].extra_data, 0);
    assert_eq!(effective_gap_ms(&drop_lead, 2), Some(0));

    let mut trailing_delay = MacroEvent::delay(100);
    trailing_delay.timestamp = 50;
    let mut drop_trail = vec![
        MacroEvent::key(8, true),
        MacroEvent::delay(400),
        MacroEvent::key(8, false),
        trailing_delay,
    ];
    assert!(trim_events(&mut drop_trail));
    assert_eq!(drop_trail.len(), 3);
    assert_eq!(drop_trail[1].extra_data, 0);
    assert_eq!(effective_gap_ms(&drop_trail, 2), Some(0));

    let mut press = MacroEvent::key(8, true);
    press.timestamp = 100;
    let mut delay = MacroEvent::delay(400);
    delay.timestamp = 100;
    let mut release = MacroEvent::key(8, false);
    release.timestamp = 100;
    let mut mixed = vec![press, delay, release];
    assert!(can_trim_events(&mixed));
    assert!(trim_events(&mut mixed));
    assert!(mixed.iter().all(|event| event.timestamp == 0));
    assert_eq!(mixed[1].event_type, EventType::Delay);
    assert_eq!(mixed[1].extra_data, 0);
    assert_eq!(effective_gap_ms(&mixed, 2), Some(0));
    assert!(!can_trim_events(&mixed));

    let mut first = MacroEvent::key(8, true);
    first.timestamp = 120;
    let mut second = MacroEvent::key(8, false);
    second.timestamp = 520;
    let mut timestamped = vec![first, second];
    assert!(can_trim_events(&timestamped));
    assert!(trim_events(&mut timestamped));
    assert_eq!(
        timestamped.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 400]
    );
    assert!(!can_trim_events(&timestamped));
}

#[test]
fn poll_recording_times_out_and_releases_held_keys() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut ws = load_workspace(&dir);
    let mut tx = Tx::default();
    assert!(ws.start_recording(&mut tx));
    let capture = Capture::new(-(MAX_RECORD_MS as f64) / 1000.0, None);
    {
        let active = ws.recording.as_mut().unwrap();
        active.capture = capture;
        active.capture.push_key(8, true, 0);
    }
    assert!(ws.poll_recording(&mut tx));
    assert!(ws.recording.is_none());
    let status = match &ws.status {
        Status::Info(t) | Status::Error(t) => t.clone(),
        Status::Idle => String::new(),
    };
    assert!(
        status.starts_with("recording stopped (2 min limit): recorded 2 key events"),
        "{status}"
    );
    assert!(status.contains("120000 planned ms"), "{status}");
    assert!(status.contains("released 1 held key"), "{status}");
    assert_eq!(
        ws.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(120_000),
            MacroEvent::key(8, false),
        ]
    );
}

#[test]
fn event_cap_stops_recording_without_leaving_keys_held() {
    let (_tmp, dir) = fixture(SEQ_EVENTS);
    let mut ws = load_workspace(&dir);
    let mut tx = Tx::default();
    assert!(ws.start_recording(&mut tx));
    for index in 0..256 {
        let pressed = index % 2 == 0;
        assert!(
            ws.record_physical_input(&physical(PhysicalKeyCode::KeyE, pressed, false), &mut tx)
        );
    }
    assert!(ws.recording.is_some(), "256 captured transitions still fit");
    assert!(ws.record_physical_input(&physical(PhysicalKeyCode::KeyF, true, false), &mut tx));
    assert!(
        ws.recording.is_none(),
        "the 257th transition stops the take"
    );
    let status = match &ws.status {
        Status::Info(t) | Status::Error(t) => t.clone(),
        Status::Idle => String::new(),
    };
    assert!(
        status.starts_with("recording stopped (event limit): recorded 256 key events"),
        "{status}"
    );
    assert!(status.contains("0 planned ms"), "{status}");
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events.len(), 256);
    assert!(
        events
            .iter()
            .all(|event| event.event_type != EventType::Delay)
    );
    assert_eq!(events.first(), Some(&MacroEvent::key(8, true)));
    assert_eq!(events.last(), Some(&MacroEvent::key(8, false)));
}

#[test]
fn capture_uses_arrival_time_and_drops_dead_air() {
    let origin = Instant::now();
    let mut live = Capture::new(0.0, Some(origin));
    assert_eq!(live.push_key(9, false, 10), PushOutcome::Ignored);
    assert_eq!(live.key_count(), 0);
    assert_eq!(
        live.sample_ms(99.0, Some(origin + Duration::from_millis(250))),
        250,
        "arrival time wins over the frame clock"
    );
    live.push_key(8, true, 500);
    live.push_key(8, false, 900);
    assert_eq!(live.span_ms(), 400);
    let take = live.finalize(5_000);
    assert_eq!(take.key_events, 2);
    assert_eq!(take.planned_ms, 400);
    assert_eq!(take.synthesized_releases, 0);
    assert_eq!(
        take.events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ],
        "leading wait before the first key and trailing wait after the last are not recorded"
    );

    let fallback = Capture::new(2.0, None);
    assert_eq!(
        fallback.sample_ms(2.25, None),
        250,
        "frame clock fallback rounds to ms"
    );

    let mut held = Capture::new(0.0, None);
    held.push_key(8, true, 100);
    held.push_key(9, true, 200);
    let take = held.finalize(500);
    assert_eq!(take.synthesized_releases, 2);
    assert_eq!(take.planned_ms, 400);
    assert_eq!(
        take.events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(100),
            MacroEvent::key(9, true),
            MacroEvent::delay(300),
            MacroEvent::key(9, false),
            MacroEvent::key(8, false),
        ],
        "held keys release in reverse press order at take end"
    );
}
