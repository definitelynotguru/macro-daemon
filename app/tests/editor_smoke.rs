use std::path::PathBuf;

use macro_studio::editor::{select_opening, view};
use macro_studio::workspace::{Status, Workspace};
use macro_daemon::config::EventType;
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
