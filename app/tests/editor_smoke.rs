use std::path::PathBuf;

use macro_studio::editor::{select_opening, view};
use macro_studio::workspace::{Status, Workspace};
use macro_daemon::config::{
    binding_types, Binding, EventType, Macro, MacroEvent, PlaybackOptions, ProfileFile,
    TriggerData,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

#[test]
fn opening_selection_keeps_a_profile_load_error() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("good.json"), include_str!("../../profiles/default.json")).unwrap();
    std::fs::write(dir.join("bad.json"), "{not json").unwrap();
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    select_opening(&mut ws);
    assert!(
        matches!(ws.status, Status::Error(_)),
        "auto-select must not hide a profile that failed to load"
    );
}

#[test]
fn opening_frame_selects_a_macro_and_shows_a_delay_chip() {
    let mut ws = Workspace::new();
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../profiles");
    ws.load_dir(&dir);
    select_opening(&mut ws);

    let env = Env { system_dark: true, scale: 1.0 };
    let mut rt = Runtime::new(ws, view, (1080.0, 640.0), env);
    rt.frame(0.0);

    let elements = rt.elements();
    let delay = elements.iter().find(|el| {
        el.text
            .as_deref()
            .is_some_and(|text| text.ends_with(" ms") && text.chars().next().is_some_and(|c| c.is_ascii_digit()))
    });
    assert!(delay.is_some(), "opening frame must show a millisecond delay chip");

    let selected = elements.iter().find(|el| {
        el.key.as_deref().is_some_and(|key| key.starts_with("row/"))
            && el.fill.r > el.fill.g
            && el.fill.r > el.fill.b
    });
    assert!(selected.is_some(), "a macro row must be filled orange");
    assert!(
        elements.iter().any(|el| el.text.as_deref() == Some("MACROS")),
        "the rail must be titled MACROS"
    );
    assert!(
        elements.iter().any(|el| el.text.as_deref() == Some("SAVE")),
        "SAVE must be on the bottom bar"
    );
}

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

fn temp_profiles(events: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hold.json"), hold_profile(events)).unwrap();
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
        .find(|e| e.key.as_deref() == Some(key))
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
        .find(|e| e.key.as_deref() == Some(key))
    else {
        return Vec::new();
    };
    let [x, y, w, h] = box_el.rect;
    rt.elements()
        .into_iter()
        .filter(|e| {
            let [ex, ey, ew, eh] = e.rect;
            ex >= x - 0.5
                && ey >= y - 0.5
                && ex + ew <= x + w + 0.5
                && ey + eh <= y + h + 0.5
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

const SEQ_EVENTS: &str = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
"#;

const MIXED_EVENTS: &str = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 4, "page": 0, "code": 0, "extraData": 400, "timestamp": 400 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 400 },
        { "type": 2, "page": 1, "code": 4, "extraData": 1, "timestamp": 450 },
        { "type": 2, "page": 1, "code": 4, "extraData": 0, "timestamp": 500 }
"#;

const GAP_EVENTS: &str = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 400 },
        { "type": 2, "page": 1, "code": 4, "extraData": 1, "timestamp": 450 },
        { "type": 2, "page": 1, "code": 4, "extraData": 0, "timestamp": 500 }
"#;

#[test]
fn delay_chip_edit_400_to_250_in_rune_saves_reloads_and_plays() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "400 ms"));

    click(&mut rt, "delay-1");
    let (text, focused) = textbox(&rt, "delay-1-input").expect("click opens an editable field");
    assert_eq!(text, "400");
    assert!(focused, "the interval field takes focus");

    type_text(&mut rt, "250");
    assert_eq!(textbox(&rt, "delay-1-input").unwrap().0, "250");
    press_key(&mut rt, Key::Enter);
    assert!(rt.state.interval_edit.is_none());
    assert!(rt.state.dirty());
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "250 ms"));
    assert!(textbox(&rt, "delay-1-input").is_none());

    click(&mut rt, "start");
    assert!(status_text(&rt).contains("250 planned ms"), "{}", status_text(&rt));
    assert!(
        status_text(&rt).contains("simulated preview of hold-e-numpad4: 2 injected, 250 planned ms"),
        "{}",
        status_text(&rt)
    );
    assert!(
        status_text(&rt).contains("engine and receiver timing not observed"),
        "{}",
        status_text(&rt)
    );
    assert!(
        rt.elements().iter().any(|el| el
            .text
            .as_deref()
            .is_some_and(|text| text.contains("simulated preview of hold-e-numpad4"))),
        "the editor must render the simulated preview readout"
    );
    click(&mut rt, "save");
    assert!(status_text(&rt).contains("Saved"), "{}", status_text(&rt));

    let saved = std::fs::read_to_string(dir.join("hold.json")).unwrap();
    let parsed: macro_daemon::config::ProfileFile = serde_json::from_str(&saved).unwrap();
    parsed.validate().unwrap();
    let events = &parsed.macro_by_id("m-hold").unwrap().events;
    assert_eq!(events[1].extra_data, 250);
    assert!(events.iter().all(|e| e.timestamp == 0));

    let mut reopened = runtime_for(&dir);
    assert!(texts_under(&reopened, "delay-1").iter().any(|t| t == "250 ms"));
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("250 planned ms"),
        "{}",
        status_text(&reopened)
    );

    click(&mut reopened, "delay-1");
    type_text(&mut reopened, "250");
    press_key(&mut reopened, Key::Enter);
    assert!(!reopened.state.dirty(), "same value must not mark the profile dirty");
    assert_eq!(std::fs::read_to_string(dir.join("hold.json")).unwrap(), saved);
}

#[test]
fn interval_field_handles_invalid_input_escape_and_blur_in_rune() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);

    click(&mut rt, "delay-1");
    type_text(&mut rt, "abc");
    press_key(&mut rt, Key::Enter);
    assert!(textbox(&rt, "delay-1-input").is_some(), "invalid text keeps editing");
    assert!(matches!(rt.state.status, Status::Error(_)));
    assert!(!rt.state.dirty());
    press_key(&mut rt, Key::Escape);
    assert!(rt.state.interval_edit.is_none());
    assert!(!rt.state.dirty());
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "400 ms"));

    click(&mut rt, "delay-1");
    type_text(&mut rt, "180");
    let canvas = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("canvas"))
        .unwrap()
        .rect;
    click_at(&mut rt, (canvas[0] + canvas[2] - 12.0, canvas[1] + canvas[3] - 12.0));
    rt.frame(0.05);
    assert!(rt.state.interval_edit.is_none(), "blur commits and closes the field");
    assert!(rt.state.dirty());
    assert_eq!(rt.state.selected().unwrap().events[1].extra_data, 180);
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "180 ms"));

    click(&mut rt, "delay-1");
    type_text(&mut rt, "200");
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("200 planned ms"),
        "{}",
        status_text(&rt)
    );
    assert!(rt.state.interval_edit.is_none());
}

#[test]
fn implicit_timestamp_gaps_are_editable_in_rune_and_keep_later_spacing() {
    let (_tmp, dir) = temp_profiles(GAP_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(
        rt.elements().iter().all(|e| e.key.as_deref() != Some("delay-1")),
        "a recorded shape has no explicit delay event"
    );
    assert!(texts_under(&rt, "gap-1").iter().any(|t| t == "400 ms"));
    assert!(texts_under(&rt, "gap-2").iter().any(|t| t == "50 ms"));
    assert!(texts_under(&rt, "gap-3").iter().any(|t| t == "50 ms"));

    click(&mut rt, "gap-1");
    let (text, focused) = textbox(&rt, "gap-1-input").expect("gap chip opens an editable field");
    assert_eq!(text, "400");
    assert!(focused);
    type_text(&mut rt, "250");
    press_key(&mut rt, Key::Enter);
    let timestamps: Vec<u32> = rt
        .state
        .selected()
        .unwrap()
        .events
        .iter()
        .map(|e| e.timestamp)
        .collect();
    assert_eq!(timestamps, vec![0, 250, 300, 350]);
    assert!(texts_under(&rt, "gap-2").iter().any(|t| t == "50 ms"));
    assert!(texts_under(&rt, "gap-3").iter().any(|t| t == "50 ms"));

    click(&mut rt, "start");
    assert!(status_text(&rt).contains("350 planned ms"), "{}", status_text(&rt));
    click(&mut rt, "save");
    let saved: macro_daemon::config::ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let events = &saved.macro_by_id("m-hold").unwrap().events;
    assert_eq!(
        events.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 250, 300, 350]
    );
    assert!(events.iter().all(|e| e.event_type != EventType::Delay));

    let mut reopened = runtime_for(&dir);
    assert!(texts_under(&reopened, "gap-1").iter().any(|t| t == "250 ms"));
    assert!(texts_under(&reopened, "gap-2").iter().any(|t| t == "50 ms"));
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("350 planned ms"),
        "{}",
        status_text(&reopened)
    );

    click(&mut reopened, "gap-1");
    type_text(&mut reopened, "250");
    press_key(&mut reopened, Key::Enter);
    assert!(!reopened.state.dirty(), "same value leaks no dirty flag");
}

#[test]
fn timestamped_delay_chip_edit_changes_plan_and_keeps_later_gaps() {
    let (_tmp, dir) = temp_profiles(MIXED_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "400 ms"));
    assert!(texts_under(&rt, "gap-3").iter().any(|t| t == "50 ms"));
    assert!(texts_under(&rt, "gap-4").iter().any(|t| t == "50 ms"));

    click(&mut rt, "delay-1");
    assert_eq!(textbox(&rt, "delay-1-input").unwrap().0, "400");
    type_text(&mut rt, "250");
    press_key(&mut rt, Key::Enter);
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 250, 250, 300, 350]
    );
    assert_eq!(events[1].extra_data, 250);
    assert!(texts_under(&rt, "gap-3").iter().any(|t| t == "50 ms"));
    assert!(texts_under(&rt, "gap-4").iter().any(|t| t == "50 ms"));

    click(&mut rt, "start");
    assert!(status_text(&rt).contains("350 planned ms"), "{}", status_text(&rt));
    click(&mut rt, "save");
    let saved: macro_daemon::config::ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let events = &saved.macro_by_id("m-hold").unwrap().events;
    assert_eq!(
        events.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 250, 250, 300, 350]
    );
    assert_eq!(events[1].extra_data, 250);

    let mut reopened = runtime_for(&dir);
    assert!(texts_under(&reopened, "delay-1").iter().any(|t| t == "250 ms"));
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("350 planned ms"),
        "{}",
        status_text(&reopened)
    );
}

#[test]
fn zeroed_implicit_gap_keeps_edit_control_in_rune() {
    let (_tmp, dir) = temp_profiles(GAP_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(texts_under(&rt, "gap-1").iter().any(|t| t == "400 ms"));

    click(&mut rt, "gap-1");
    type_text(&mut rt, "0");
    press_key(&mut rt, Key::Enter);
    let timestamps: Vec<u32> = rt
        .state
        .selected()
        .unwrap()
        .events
        .iter()
        .map(|e| e.timestamp)
        .collect();
    assert_eq!(timestamps, vec![0, 0, 50, 100]);
    assert!(texts_under(&rt, "gap-1").iter().any(|t| t == "0 ms"));
    assert!(texts_under(&rt, "gap-2").iter().any(|t| t == "50 ms"));
    assert!(texts_under(&rt, "gap-3").iter().any(|t| t == "50 ms"));

    click(&mut rt, "gap-1");
    type_text(&mut rt, "400");
    press_key(&mut rt, Key::Enter);
    let timestamps: Vec<u32> = rt
        .state
        .selected()
        .unwrap()
        .events
        .iter()
        .map(|e| e.timestamp)
        .collect();
    assert_eq!(timestamps, vec![0, 400, 450, 500]);
    assert!(texts_under(&rt, "gap-2").iter().any(|t| t == "50 ms"));
    assert!(texts_under(&rt, "gap-3").iter().any(|t| t == "50 ms"));
}

const EMPTY_PROFILE: &str = r#"{
  "version": 1,
  "profile": { "name": "empty", "apps": [] },
  "macros": [],
  "bindings": []
}"#;

fn empty_profiles() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("empty.json"), EMPTY_PROFILE).unwrap();
    (tmp, dir)
}

fn open_picker(rt: &mut Runtime<Workspace>, button_key: &str) {
    click(rt, button_key);
    assert!(rt.state.picker.is_some(), "picker opens from {button_key}");
    let (_, focused) = textbox(rt, "picker-input").expect("picker search field mounts");
    assert!(focused, "picker search takes focus");
}

fn pick_key(rt: &mut Runtime<Workspace>, button_key: &str, query: &str, code: u16) {
    open_picker(rt, button_key);
    type_text(rt, query);
    assert_eq!(textbox(rt, "picker-input").unwrap().0, query);
    let option_key = format!("key-option-{code}");
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.key.as_deref() == Some(option_key.as_str())),
        "filtered picker must list {option_key}"
    );
    click(rt, &option_key);
    assert!(rt.state.picker.is_none(), "choosing a key closes the picker");
}

#[test]
fn full_ui_flow_builds_numpad4_e_hold_without_json() {
    let (_tmp, dir) = empty_profiles();
    let original = std::fs::read_to_string(dir.join("empty.json")).unwrap();
    let mut rt = runtime_for(&dir);

    click(&mut rt, "new");
    assert!(rt.state.selected_draft().is_some());
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("DRAFT")),
        "draft is visibly marked"
    );
    click(&mut rt, "save");
    assert!(
        status_text(&rt).contains("draft is incomplete"),
        "{}",
        status_text(&rt)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("empty.json")).unwrap(),
        original,
        "incomplete draft never reaches the profile file"
    );

    open_picker(&mut rt, "trigger");
    type_text(&mut rt, "keypad 4");
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|element| element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("key-option-")))
            .count(),
        1,
        "keypad 4 query narrows to one key"
    );
    assert!(rt
        .elements()
        .iter()
        .any(|element| element.key.as_deref() == Some("key-option-92")));
    click(&mut rt, "key-option-92");
    assert!(rt.state.picker.is_none());
    assert_eq!(
        rt.state.selected_trigger().unwrap().as_key().unwrap().hid_code,
        92,
        "Keypad 4 is HID 92"
    );
    assert!(
        texts_under(&rt, "trigger")
            .iter()
            .any(|text| text == "Trigger: Keypad 4 (press)"),
        "{:?}",
        texts_under(&rt, "trigger")
    );

    pick_key(&mut rt, "add-press", "e", 8);
    assert!(
        rt.state.selected_draft().is_none(),
        "trigger plus one event materializes the macro"
    );
    assert_eq!(rt.state.selected().unwrap().events, vec![MacroEvent::key(8, true)]);
    assert!(texts_under(&rt, "key-0").iter().any(|text| text == "E"));

    click(&mut rt, "add-delay");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "100 ms"));
    click(&mut rt, "delay-1");
    assert_eq!(textbox(&rt, "delay-1-input").unwrap().0, "100");
    type_text(&mut rt, "400");
    press_key(&mut rt, Key::Enter);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));

    pick_key(&mut rt, "add-release", "e", 8);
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

    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "save");
    assert!(status_text(&rt).contains("Saved"), "{}", status_text(&rt));

    let saved_text = std::fs::read_to_string(dir.join("empty.json")).unwrap();
    let saved: macro_daemon::config::ProfileFile = serde_json::from_str(&saved_text).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macros.len(), 1);
    assert_eq!(saved.bindings.len(), 1);
    let binding = &saved.bindings[0];
    assert_eq!(
        binding.trigger_data,
        macro_daemon::config::TriggerData::key(92)
    );
    assert_ne!(binding.trigger_data.as_key().unwrap().hid_code, 0);
    assert_eq!(binding.playback_options_data, macro_daemon::config::PlaybackOptions::default());
    assert_eq!(
        saved.macros[0].events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ]
    );

    let mut reopened = runtime_for(&dir);
    assert!(
        texts_under(&reopened, "trigger")
            .iter()
            .any(|text| text == "Trigger: Keypad 4 (press)"),
        "{:?}",
        texts_under(&reopened, "trigger")
    );
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&reopened)
    );
}

#[test]
fn top_row_4_trigger_is_not_keypad_4_in_rune() {
    let (_tmp, dir) = empty_profiles();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "new");
    open_picker(&mut rt, "trigger");
    type_text(&mut rt, "4");
    let options: Vec<String> = rt
        .elements()
        .iter()
        .filter_map(|element| element.key.clone())
        .filter(|key| key.starts_with("key-option-"))
        .collect();
    assert!(options.iter().any(|key| key == "key-option-33"));
    assert!(options.iter().any(|key| key == "key-option-92"));
    click(&mut rt, "key-option-33");
    assert_eq!(rt.state.selected_trigger().unwrap().as_key().unwrap().hid_code, 33);
    let trigger_text = texts_under(&rt, "trigger");
    assert!(trigger_text.iter().any(|text| text == "Trigger: 4 (press)"), "{trigger_text:?}");
    assert!(!trigger_text.iter().any(|text| text.contains("Keypad")));

    pick_key(&mut rt, "add-press", "e", 8);
    pick_key(&mut rt, "add-release", "e", 8);
    click(&mut rt, "save");
    let saved: macro_daemon::config::ProfileFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("empty.json")).unwrap(),
    )
    .unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.bindings[0].trigger_data.as_key().unwrap().hid_code, 33);
    assert_ne!(saved.bindings[0].trigger_data.as_key().unwrap().hid_code, 92);
}

#[test]
fn picker_escape_and_cancel_close_without_changing_the_trigger() {
    let (_tmp, dir) = empty_profiles();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "new");
    pick_key(&mut rt, "trigger", "keypad 4", 92);
    open_picker(&mut rt, "trigger");
    type_text(&mut rt, "e");
    press_key(&mut rt, Key::Escape);
    assert!(rt.state.picker.is_none());
    assert_eq!(rt.state.selected_trigger().unwrap().as_key().unwrap().hid_code, 92);

    open_picker(&mut rt, "trigger");
    type_text(&mut rt, "f5");
    click(&mut rt, "picker-cancel");
    assert!(rt.state.picker.is_none());
    assert_eq!(rt.state.selected_trigger().unwrap().as_key().unwrap().hid_code, 92);
    assert!(rt.state.profiles.iter().all(|doc| !doc.dirty));
    assert_eq!(
        std::fs::read_to_string(dir.join("empty.json")).unwrap(),
        EMPTY_PROFILE,
        "cancelling a picker leaves the profile file untouched"
    );
}

const ZERO_GAP_EVENTS: &str = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
"#;

const TIMESTAMP_HOLD_EVENTS: &str = r#"
        { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
        { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 400 }
"#;

#[test]
fn adjacent_zero_gap_press_release_accepts_delay_in_rune() {
    let (_tmp, dir) = temp_profiles(ZERO_GAP_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(rt
        .elements()
        .iter()
        .all(|element| !element.key.as_deref().is_some_and(|key| key.starts_with("delay-"))));

    click(&mut rt, "key-0");
    assert_eq!(rt.state.selected_event, Some(0));
    click(&mut rt, "add-delay");
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(100),
            MacroEvent::key(8, false),
        ]
    );
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "100 ms"));
    click(&mut rt, "delay-1");
    assert_eq!(textbox(&rt, "delay-1-input").unwrap().0, "100");
    type_text(&mut rt, "400");
    press_key(&mut rt, Key::Enter);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));

    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "save");
    let saved: macro_daemon::config::ProfileFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("hold.json")).unwrap(),
    )
    .unwrap();
    saved.validate().unwrap();
    let events = &saved.macro_by_id("m-hold").unwrap().events;
    assert_eq!(events[1].extra_data, 400);
    assert!(events.iter().all(|event| event.timestamp == 0));

    let mut reopened = runtime_for(&dir);
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&reopened)
    );
}

#[test]
fn timestamp_only_hold_zeroed_then_delay_inserted_in_rune() {
    let (_tmp, dir) = temp_profiles(TIMESTAMP_HOLD_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(texts_under(&rt, "gap-1").iter().any(|text| text == "400 ms"));

    click(&mut rt, "gap-1");
    type_text(&mut rt, "0");
    press_key(&mut rt, Key::Enter);
    assert_eq!(rt.state.selected().unwrap().events[0].timestamp, 0);
    assert_eq!(rt.state.selected().unwrap().events[1].timestamp, 0);
    assert!(
        rt.elements()
            .iter()
            .filter(|element| !element.exiting)
            .all(|element| !element.key.as_deref().is_some_and(|key| key.starts_with("gap-") || key.starts_with("delay-"))),
        "collapsed timestamp-only hold has no interval chip"
    );
    click(&mut rt, "save");

    let mut reopened = runtime_for(&dir);
    click(&mut reopened, "key-0");
    click(&mut reopened, "add-delay");
    assert!(texts_under(&reopened, "delay-1").iter().any(|text| text == "100 ms"));
    click(&mut reopened, "delay-1");
    type_text(&mut reopened, "400");
    press_key(&mut reopened, Key::Enter);
    assert!(texts_under(&reopened, "delay-1").iter().any(|text| text == "400 ms"));
    click(&mut reopened, "start");
    assert!(
        status_text(&reopened).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&reopened)
    );
    click(&mut reopened, "save");

    let saved: macro_daemon::config::ProfileFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("hold.json")).unwrap(),
    )
    .unwrap();
    saved.validate().unwrap();
    let events = &saved.macro_by_id("m-hold").unwrap().events;
    assert_eq!(events.len(), 3);
    assert_eq!(events[1].event_type, EventType::Delay);
    assert_eq!(events[1].extra_data, 400);
    assert!(events.iter().all(|event| event.timestamp == 0));

    let mut final_open = runtime_for(&dir);
    click(&mut final_open, "start");
    assert!(
        status_text(&final_open).contains("2 injected, 400 planned ms"),
        "{}",
        status_text(&final_open)
    );
}

#[test]
fn select_move_and_delete_events_in_rune() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(texts_under(&rt, "key-0").iter().any(|text| text == "E"));
    click(&mut rt, "key-0");
    assert_eq!(rt.state.selected_event, Some(0));
    click(&mut rt, "move-right");
    assert_eq!(rt.state.selected_event, Some(1));
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(events[0].event_type, EventType::Delay);
    assert_eq!(events[1], MacroEvent::key(8, true));
    assert_eq!(events[2], MacroEvent::key(8, false));
    assert!(texts_under(&rt, "delay-0").iter().any(|text| text == "400 ms"));

    click(&mut rt, "move-left");
    assert_eq!(rt.state.selected_event, Some(0));
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ]
    );
    click(&mut rt, "delete-event");
    assert_eq!(rt.state.selected_event, Some(0));
    let events = rt.state.selected().unwrap().events.clone();
    assert_eq!(events, vec![MacroEvent::delay(400), MacroEvent::key(8, false)]);
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("400 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "save");
    let saved: macro_daemon::config::ProfileFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("hold.json")).unwrap(),
    )
    .unwrap();
    saved.validate().unwrap();
    assert_eq!(
        saved.macro_by_id("m-hold").unwrap().events,
        vec![MacroEvent::delay(400), MacroEvent::key(8, false)]
    );
}

#[test]
fn revert_with_draft_keeps_open_profile_and_file_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.json"), hold_profile(SEQ_EVENTS)).unwrap();
    let b_profile = hold_profile(ZERO_GAP_EVENTS)
        .replace("m-hold", "m-b")
        .replace("b-hold", "b-b")
        .replace("hold-e-numpad4", "b-macro");
    std::fs::write(dir.join("b.json"), b_profile).unwrap();
    let before_a = std::fs::read_to_string(dir.join("a.json")).unwrap();
    let before_b = std::fs::read_to_string(dir.join("b.json")).unwrap();

    let mut rt = runtime_for(&dir);
    assert_eq!(rt.state.open_profile.as_deref(), Some("a.json"));
    rt.state.select_profile("b.json");
    rt.state.select_macro("m-b");
    rt.frame(0.05);
    click(&mut rt, "new");
    let draft_id = rt.state.selected_draft().unwrap().id.clone();
    pick_key(&mut rt, "add-press", "e", 8);
    click(&mut rt, "new");
    assert_eq!(
        rt.state.selected_draft().unwrap().id,
        draft_id,
        "a second NEW keeps a draft that already has events"
    );
    assert!(status_text(&rt).contains("draft has changes"));

    click(&mut rt, "revert");
    assert!(rt.state.draft.is_none());
    assert_eq!(rt.state.open_profile.as_deref(), Some("b.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-b"));
    assert_eq!(std::fs::read_to_string(dir.join("a.json")).unwrap(), before_a);
    assert_eq!(std::fs::read_to_string(dir.join("b.json")).unwrap(), before_b);
}

#[test]
fn timestamped_hold_delay_insert_keeps_original_gap_in_rune() {
    let (_tmp, dir) = temp_profiles(TIMESTAMP_HOLD_EVENTS);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "key-0");
    click(&mut rt, "add-delay");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "100 ms"));
    assert!(texts_under(&rt, "gap-2").iter().any(|text| text == "400 ms"));
    click(&mut rt, "delay-1");
    type_text(&mut rt, "200");
    press_key(&mut rt, Key::Enter);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "200 ms"));
    assert!(texts_under(&rt, "gap-2").iter().any(|text| text == "400 ms"));
    click(&mut rt, "start");
    assert!(
        status_text(&rt).contains("2 injected, 600 planned ms"),
        "{}",
        status_text(&rt)
    );
    click(&mut rt, "save");
    let saved: macro_daemon::config::ProfileFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("hold.json")).unwrap(),
    )
    .unwrap();
    saved.validate().unwrap();
    let events = &saved.macro_by_id("m-hold").unwrap().events;
    assert_eq!(
        events.iter().map(|event| event.timestamp).collect::<Vec<_>>(),
        vec![0, 200, 600]
    );
}

fn add_external_hold(dir: &std::path::Path) {
    let path = dir.join("hold.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut file: ProfileFile = serde_json::from_str(&text).unwrap();
    file.macros.push(Macro {
        id: "hold-KEY_F5".to_string(),
        name: "hold KEY_F5 for 400 ms".to_string(),
        events: vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(400),
            MacroEvent::key(8, false),
        ],
        recording_options: None,
        cloud_last_updated_at: String::new(),
        is_deleted: 0,
        is_new: 0,
    });
    file.bindings.push(Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some("trig-KEY_F5".to_string()),
        config_id: None,
        macro_id: Some("hold-KEY_F5".to_string()),
        trigger_data: TriggerData::key(64),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    });
    file.validate().unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap()).unwrap();
}

fn edit_delay_to_250(rt: &mut Runtime<Workspace>) {
    click(rt, "delay-1");
    type_text(rt, "250");
    press_key(rt, Key::Enter);
    assert!(texts_under(rt, "delay-1").iter().any(|t| t == "250 ms"));
    assert!(rt.state.dirty());
}

#[test]
fn stale_save_shows_conflict_bar_and_reload_recovers() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    edit_delay_to_250(&mut rt);

    add_external_hold(&dir);
    let external_bytes = std::fs::read(dir.join("hold.json")).unwrap();

    click(&mut rt, "save");
    assert!(
        status_text(&rt).contains("changed on disk"),
        "{}",
        status_text(&rt)
    );
    assert!(rt.state.dirty(), "the conflict preserves the dirty state");
    assert_eq!(std::fs::read(dir.join("hold.json")).unwrap(), external_bytes);
    assert_eq!(rt.state.selected().unwrap().events[1].extra_data, 250);

    assert!(rt.elements().iter().any(|el| el.key.as_deref() == Some("conflict")));
    assert!(rt
        .elements()
        .iter()
        .any(|el| el.text.as_deref() == Some("CHANGED ON DISK")));
    assert!(texts_under(&rt, "conflict")
        .iter()
        .any(|t| t.contains("Your edits are still here")));
    assert!(texts_under(&rt, "conflict-reload")
        .iter()
        .any(|t| t == "RELOAD"));
    assert!(texts_under(&rt, "conflict-overwrite")
        .iter()
        .any(|t| t == "OVERWRITE"));

    click(&mut rt, "conflict-reload");
    assert!(rt.state.save_conflict().is_none());
    assert!(!rt.state.dirty());
    assert!(rt
        .elements()
        .iter()
        .all(|el| el.exiting || el.key.as_deref() != Some("conflict")));
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "400 ms"));
    assert!(status_text(&rt).contains("Reloaded"), "{}", status_text(&rt));
    assert!(rt
        .state
        .open()
        .unwrap()
        .file
        .macro_by_id("hold-KEY_F5")
        .is_some());
    assert!(rt.state.entries().iter().any(|entry| entry.id == "hold-KEY_F5"));
}

#[test]
fn conflict_overwrite_saves_local_edits_over_external_version() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    edit_delay_to_250(&mut rt);
    add_external_hold(&dir);
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some());

    click(&mut rt, "conflict-overwrite");
    assert!(rt.state.save_conflict().is_none());
    assert!(!rt.state.dirty());
    assert!(status_text(&rt).contains("Saved"), "{}", status_text(&rt));
    assert!(texts_under(&rt, "delay-1").iter().any(|t| t == "250 ms"));
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macro_by_id("m-hold").unwrap().events[1].extra_data, 250);
    assert!(saved.macro_by_id("hold-KEY_F5").is_none());

    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_none());
    assert!(status_text(&rt).contains("Saved"), "{}", status_text(&rt));
}

#[test]
fn clean_save_does_not_clobber_external_update() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    assert!(!rt.state.dirty());
    add_external_hold(&dir);
    let external_bytes = std::fs::read(dir.join("hold.json")).unwrap();

    click(&mut rt, "save");
    assert!(
        status_text(&rt).contains("changed on disk"),
        "{}",
        status_text(&rt)
    );
    assert_eq!(std::fs::read(dir.join("hold.json")).unwrap(), external_bytes);
    assert!(rt.state.save_conflict().is_some());

    click(&mut rt, "conflict-reload");
    assert!(rt.state.save_conflict().is_none());
    assert!(rt.state.entries().iter().any(|entry| entry.id == "hold-KEY_F5"));
}

#[test]
fn removed_profile_conflict_title_and_overwrite_recovery() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    edit_delay_to_250(&mut rt);
    std::fs::remove_file(dir.join("hold.json")).unwrap();

    click(&mut rt, "save");
    assert!(
        status_text(&rt).contains("removed from disk"),
        "{}",
        status_text(&rt)
    );
    assert!(rt
        .elements()
        .iter()
        .any(|el| el.text.as_deref() == Some("REMOVED ON DISK")));
    assert!(rt.state.dirty());
    assert!(!dir.join("hold.json").exists());

    click(&mut rt, "conflict-overwrite");
    assert!(rt.state.save_conflict().is_none());
    assert!(!rt.state.dirty());
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-hold").unwrap().events[1].extra_data, 250);
}

fn multi_profile(profile_name: &str, entries: &[(&str, &str, u16)]) -> String {
    let macros: Vec<serde_json::Value> = entries
        .iter()
        .map(|(id, name, _)| {
            serde_json::json!({
                "id": id,
                "name": name,
                "events": [
                    { "type": 2, "page": 1, "code": 8, "extraData": 1, "timestamp": 0 },
                    { "type": 2, "page": 1, "code": 8, "extraData": 0, "timestamp": 0 }
                ]
            })
        })
        .collect();
    let bindings: Vec<serde_json::Value> = entries
        .iter()
        .map(|(id, _, trigger)| {
            serde_json::json!({
                "type": "customAction",
                "id": format!("b-{id}"),
                "macro_id": id,
                "trigger_data": { "hidCode": trigger, "page": 1, "type": 2, "direction": 1 },
                "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 15 }
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({
        "version": 1,
        "profile": { "name": profile_name, "apps": [] },
        "macros": macros,
        "bindings": bindings
    }))
    .unwrap()
}

fn two_profiles() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("a.json"),
        multi_profile("a", &[("m-alpha", "alpha", 64), ("m-zeta", "zeta", 65)]),
    )
    .unwrap();
    std::fs::write(
        dir.join("b.json"),
        multi_profile("b", &[("m-beta", "beta", 66)]),
    )
    .unwrap();
    (tmp, dir)
}

#[test]
fn revert_clears_a_clean_profile_conflict() {
    let (_tmp, dir) = temp_profiles(SEQ_EVENTS);
    let mut rt = runtime_for(&dir);
    add_external_hold(&dir);
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some());
    assert!(!rt.state.dirty());

    click(&mut rt, "revert");
    assert!(rt.state.save_conflict().is_none());
    assert!(rt
        .elements()
        .iter()
        .all(|el| el.exiting || el.key.as_deref() != Some("conflict")));
    assert_eq!(status_text(&rt), "reverted");
}

#[test]
fn reload_after_macro_removal_keeps_profile_and_confirmation() {
    let (_tmp, dir) = two_profiles();
    let mut rt = runtime_for(&dir);
    assert_eq!(rt.state.open_profile.as_deref(), Some("a.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-alpha"));

    std::fs::write(
        dir.join("a.json"),
        multi_profile("a", &[("m-zeta", "zeta", 65)]),
    )
    .unwrap();
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some());

    click(&mut rt, "conflict-reload");
    assert!(rt.state.save_conflict().is_none());
    assert_eq!(rt.state.open_profile.as_deref(), Some("a.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-zeta"));
    assert_eq!(status_text(&rt), "Reloaded a.json from disk");
}

#[test]
fn revert_clears_a_conflict_recorded_on_another_profile() {
    let (_tmp, dir) = two_profiles();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "row/b.json/m-beta");
    assert_eq!(rt.state.open_profile.as_deref(), Some("b.json"));
    let external = multi_profile("b", &[("m-beta", "beta", 66), ("m-gamma", "gamma", 67)]);
    std::fs::write(dir.join("b.json"), external).unwrap();
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some());
    assert!(!rt.state.dirty());

    click(&mut rt, "row/a.json/m-alpha");
    assert!(rt.state.save_conflict().is_none());
    assert!(rt.state.has_conflicts());
    click(&mut rt, "revert");
    assert!(!rt.state.has_conflicts());
    assert_eq!(status_text(&rt), "reverted");
}
