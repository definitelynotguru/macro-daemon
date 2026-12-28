use std::path::{Path, PathBuf};

use macro_daemon::config::{
    binding_types, Binding, Macro, MacroEvent, PlaybackOptions, ProfileFile, ProfileMeta,
    TriggerData,
};
use macro_studio::editor::{handle_shortcut, select_opening, view};
use macro_studio::workspace::{Status, Workspace};
use rune::{Env, Key, KeyEvent, Mods, PhysicalInput, PhysicalKeyCode, Runtime};

fn press(code: u16) -> MacroEvent {
    MacroEvent::key(code, true)
}

fn release(code: u16) -> MacroEvent {
    MacroEvent::key(code, false)
}

fn delay(ms: u32) -> MacroEvent {
    MacroEvent::delay(ms)
}

fn hold(ms: u32) -> Vec<MacroEvent> {
    vec![press(8), delay(ms), release(8)]
}

fn macro_def(id: &str, name: &str, events: Vec<MacroEvent>) -> Macro {
    Macro {
        id: id.to_string(),
        name: name.to_string(),
        events,
        recording_options: None,
        cloud_last_updated_at: String::new(),
        is_deleted: 0,
        is_new: 0,
    }
}

fn binding_for(macro_id: &str, hid: u16) -> Binding {
    Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some(format!("b-{macro_id}")),
        config_id: None,
        macro_id: Some(macro_id.to_string()),
        trigger_data: TriggerData::key(hid),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    }
}

fn profile(name: &str, entries: Vec<(Macro, u16)>) -> ProfileFile {
    let mut macros = Vec::new();
    let mut bindings = Vec::new();
    for (macro_def, hid) in entries {
        bindings.push(binding_for(&macro_def.id, hid));
        macros.push(macro_def);
    }
    ProfileFile {
        version: 1,
        profile: ProfileMeta {
            name: name.to_string(),
            apps: Vec::new(),
        },
        macros,
        bindings,
    }
}

fn write_profile(dir: &Path, file_name: &str, file: &ProfileFile) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(file_name),
        serde_json::to_string_pretty(file).unwrap(),
    )
    .unwrap();
}

fn single_fixture(events: Vec<MacroEvent>) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let file = profile("fixture", vec![(macro_def("m-hold", "hold-e-numpad4", events), 92)]);
    write_profile(&dir, "hold.json", &file);
    (tmp, dir)
}

fn two_macro_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let file = profile(
        "fixture",
        vec![
            (macro_def("m-a", "hold-a", hold(400)), 92),
            (macro_def("m-b", "hold-b", hold(600)), 93),
        ],
    );
    write_profile(&dir, "hold.json", &file);
    (tmp, dir)
}

fn empty_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "empty.json", &profile("empty", Vec::new()));
    (tmp, dir)
}

fn load_workspace(dir: &Path) -> Workspace {
    let mut ws = Workspace::new();
    ws.load_dir(dir);
    ws.select_entry("hold.json", "m-hold");
    ws
}

fn rt_status(rt: &Runtime<Workspace>) -> String {
    status_text(&rt.state)
}

fn status_text(ws: &Workspace) -> String {
    match &ws.status {
        Status::Info(text) | Status::Error(text) => text.clone(),
        Status::Idle => String::new(),
    }
}

fn runtime_for(dir: &Path) -> Runtime<Workspace> {
    let mut ws = Workspace::new();
    ws.load_dir(dir);
    select_opening(&mut ws);
    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(ws, view, (1080.0, 640.0), env);
    rt.poll = Some(macro_studio::workspace::poll_interval_edit);
    rt.on_key = Some(handle_shortcut);
    rt.frame(0.0);
    rt
}

fn has_key(rt: &Runtime<Workspace>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn opacity(rt: &Runtime<Workspace>, key: &str) -> f32 {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("missing element {key}"))
        .opacity
}

fn settled_opacity(rt: &mut Runtime<Workspace>, key: &str) -> f32 {
    rt.frame(0.4);
    opacity(rt, key)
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

fn primary_mods() -> Mods {
    Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    }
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

fn send_key(rt: &mut Runtime<Workspace>, code: PhysicalKeyCode, pressed: bool, dt: f64) {
    rt.physical_input(PhysicalInput::Key {
        key: code,
        mods: Mods::default(),
        pressed,
        repeat: false,
    });
    rt.frame(dt);
}

fn edit_delay_via_ui(rt: &mut Runtime<Workspace>, value: &str) {
    click(rt, "delay-1");
    type_text(rt, value);
    press_key(rt, Key::Enter);
    assert!(
        texts_under(rt, "delay-1")
            .iter()
            .any(|text| text == &format!("{value} ms")),
        "{:?}",
        texts_under(rt, "delay-1")
    );
}

fn pick_key(rt: &mut Runtime<Workspace>, button_key: &str, query: &str, code: u16) {
    click(rt, button_key);
    assert!(rt.state.picker.is_some(), "picker opens from {button_key}");
    type_text(rt, query);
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
fn workspace_undo_redo_interval_edit_tracks_dirty_from_baseline() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut ws = load_workspace(&dir);
    assert!(!ws.dirty());
    assert!(!ws.can_undo());
    assert!(!ws.can_redo());

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "400".to_string();
    assert!(ws.commit_interval_edit());
    assert!(!ws.can_undo(), "same value is not an edit");
    assert!(!ws.dirty());

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "250".to_string();
    assert!(ws.commit_interval_edit());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.dirty());
    assert!(ws.can_undo());
    assert!(!ws.can_redo());

    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(!ws.dirty(), "undo back to the baseline is clean");
    assert!(!ws.can_undo());
    assert!(ws.can_redo());
    assert_eq!(status_text(&ws), "undid last edit");

    assert!(ws.redo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.dirty());
    assert!(ws.can_undo());
    assert!(!ws.can_redo());
    assert_eq!(status_text(&ws), "redid last edit");

    assert!(ws.undo_selected());
    assert!(ws.set_interval_ms("m-hold", 1, 300).unwrap());
    assert_eq!(ws.selected().unwrap().events, hold(300));
    assert!(!ws.can_redo(), "a new edit clears the redo branch");
    assert!(ws.dirty());
    assert!(!ws.redo_selected());
    assert_eq!(status_text(&ws), "nothing to redo");
    assert_eq!(ws.selected().unwrap().events, hold(300));

    ws.update_event("m-hold", 1, |e| e.extra_data = 350);
    assert_eq!(ws.selected().unwrap().events, hold(350));
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(300));
    ws.update_event("m-hold", 1, |e| e.extra_data = 350);
    assert_eq!(ws.selected().unwrap().events, hold(350), "same value is a no-op");
    ws.undo_selected();
    assert_eq!(ws.selected().unwrap().events, hold(300));
}

#[test]
fn workspace_undo_history_is_scoped_per_macro_and_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(
        &dir,
        "a.json",
        &profile(
            "profile-a",
            vec![
                (macro_def("m-a", "hold-a", hold(400)), 92),
                (macro_def("m-b", "hold-b", hold(600)), 93),
            ],
        ),
    );
    write_profile(
        &dir,
        "b.json",
        &profile(
            "profile-b",
            vec![(macro_def("m-a", "other-hold-a", hold(900)), 94)],
        ),
    );
    let mut ws = Workspace::new();
    ws.load_dir(&dir);

    ws.select_entry("a.json", "m-a");
    assert!(ws.set_interval_ms("m-a", 1, 250).unwrap());
    assert!(ws.dirty());
    ws.select_entry("a.json", "m-b");
    assert!(!ws.can_undo(), "m-a history does not leak into m-b");
    assert!(!ws.undo_selected());
    assert!(ws.set_interval_ms("m-b", 1, 300).unwrap());
    ws.select_entry("b.json", "m-a");
    assert!(
        !ws.can_undo(),
        "same macro id in another profile has its own history"
    );
    assert!(ws.set_interval_ms("m-a", 1, 700).unwrap());

    ws.select_entry("a.json", "m-a");
    assert!(ws.can_undo());
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(ws.dirty(), "other macros still differ from baseline");

    ws.select_entry("b.json", "m-a");
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(900));
    assert!(ws.dirty(), "a.json is still dirty");

    ws.select_entry("a.json", "m-b");
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(600));
    assert!(!ws.dirty(), "all profiles back at baseline");
}

#[test]
fn workspace_undo_covers_insert_move_delete_trim_update_and_clear() {
    let initial = vec![
        delay(300),
        press(8),
        delay(400),
        release(8),
        delay(500),
    ];
    let (_tmp, dir) = single_fixture(initial.clone());
    let mut ws = load_workspace(&dir);
    let mut snapshots: Vec<Vec<MacroEvent>> = vec![initial.clone()];

    let mut record = |ws: &Workspace| {
        let state = ws.selected().unwrap().events.clone();
        assert_ne!(&state, snapshots.last().unwrap(), "edit must change state");
        snapshots.push(state);
    };

    assert!(ws.insert_key(9, true));
    record(&ws);
    assert!(ws.insert_delay());
    record(&ws);
    ws.select_event(0);
    assert!(ws.move_selected_event(1));
    record(&ws);
    ws.select_event(0);
    assert!(ws.delete_selected_event());
    record(&ws);
    ws.update_event("m-hold", 0, |e| e.extra_data = 150);
    record(&ws);
    assert!(ws.trim_selected());
    record(&ws);
    ws.clear_selected_events();
    record(&ws);
    assert!(ws.selected().unwrap().events.is_empty());
    assert!(ws.dirty());

    for index in (0..snapshots.len() - 1).rev() {
        assert!(ws.undo_selected(), "undo step {index}");
        assert_eq!(
            ws.selected().unwrap().events,
            snapshots[index],
            "events at step {index}"
        );
        assert!(ws
            .selected_event
            .is_none_or(|selected| selected < snapshots[index].len()));
    }
    assert_eq!(ws.selected().unwrap().events, initial);
    assert!(!ws.dirty(), "all edits undone restores clean baseline");
    assert!(!ws.can_undo());
    assert!(ws.can_redo());
    assert!(!ws.undo_selected());
    assert_eq!(status_text(&ws), "nothing to undo");

    for (index, snapshot) in snapshots.iter().enumerate().skip(1) {
        assert!(ws.redo_selected(), "redo step {index}");
        assert_eq!(ws.selected().unwrap().events, *snapshot, "redo events {index}");
        assert!(ws
            .selected_event
            .is_none_or(|selected| selected < snapshot.len()));
    }
    assert!(ws.dirty());
    assert!(!ws.can_redo());
    assert!(!ws.redo_selected());
    assert_eq!(status_text(&ws), "nothing to redo");
}

#[test]
fn workspace_undo_restores_event_selection() {
    let initial = vec![
        delay(300),
        press(8),
        delay(400),
        release(8),
        delay(500),
    ];
    let (_tmp, dir) = single_fixture(initial.clone());
    let mut ws = load_workspace(&dir);

    ws.select_event(2);
    assert!(ws.move_selected_event(-1));
    assert_eq!(ws.selected_event, Some(1));
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, initial);
    assert_eq!(ws.selected_event, Some(2), "undo restores the pre-move selection");
    assert!(ws.redo_selected());
    assert_eq!(ws.selected_event, Some(1));
    assert!(ws.undo_selected());

    ws.select_event(3);
    assert!(ws.delete_selected_event());
    assert_eq!(ws.selected_event, Some(3));
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, initial);
    assert_eq!(ws.selected_event, Some(3));

    ws.select_event(2);
    assert!(ws.trim_selected());
    assert_eq!(ws.selected_event, None);
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, initial);
    assert_eq!(ws.selected_event, Some(2));
}

#[test]
fn workspace_save_keeps_history_and_reload_clears_it() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut ws = load_workspace(&dir);
    assert!(ws.set_interval_ms("m-hold", 1, 250).unwrap());
    ws.save_open_profile().unwrap();
    assert!(!ws.dirty());
    assert!(ws.can_undo());

    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(ws.dirty(), "undo below the saved version is dirty");
    assert!(ws.can_redo());
    ws.save_open_profile().unwrap();
    assert!(!ws.dirty());
    assert!(ws.can_redo());
    assert!(ws.redo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.dirty());

    assert!(ws.reload_open_profile());
    assert!(!ws.dirty());
    assert!(!ws.can_undo());
    assert!(!ws.can_redo());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(!ws.undo_selected());
    assert!(!ws.redo_selected());

    assert!(ws.set_interval_ms("m-hold", 1, 300).unwrap());
    assert!(ws.can_undo());
    ws.reload();
    ws.select_entry("hold.json", "m-hold");
    assert!(!ws.can_undo());
    assert!(!ws.can_redo());
    assert!(!ws.dirty());
    assert_eq!(ws.selected().unwrap().events, hold(400));
}

#[test]
fn workspace_conflict_preserves_history_and_recovery_paths_are_clear() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut ws = load_workspace(&dir);
    assert!(ws.set_interval_ms("m-hold", 1, 250).unwrap());
    let external = std::fs::read_to_string(dir.join("hold.json"))
        .unwrap()
        .replace("400", "300");
    std::fs::write(dir.join("hold.json"), &external).unwrap();
    let err = ws.save_open_profile().unwrap_err();
    assert!(err.to_string().contains("changed on disk"), "{err:#}");
    assert!(ws.save_conflict().is_some());
    assert!(ws.dirty());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.can_undo());

    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(
        !ws.dirty(),
        "undoing to baseline clears dirty while the conflict stays"
    );
    assert!(ws.save_conflict().is_some());
    assert!(ws.can_redo());
    assert!(ws.redo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.dirty());

    ws.overwrite_open_profile().unwrap();
    assert!(ws.save_conflict().is_none());
    assert!(!ws.dirty());
    assert!(ws.can_undo());
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(ws.dirty(), "overwrite saved 250; undoing to 400 is unsaved");
    assert!(ws.can_redo());

    let (_tmp2, dir2) = single_fixture(hold(400));
    let mut ws2 = load_workspace(&dir2);
    assert!(ws2.set_interval_ms("m-hold", 1, 250).unwrap());
    let external = std::fs::read_to_string(dir2.join("hold.json"))
        .unwrap()
        .replace("400", "350");
    std::fs::write(dir2.join("hold.json"), &external).unwrap();
    assert!(ws2.save_open_profile().is_err());
    assert!(ws2.save_conflict().is_some());
    assert!(ws2.reload_open_profile());
    assert!(ws2.save_conflict().is_none());
    assert!(!ws2.dirty());
    assert!(!ws2.can_undo());
    assert!(!ws2.can_redo());
    assert_eq!(ws2.selected().unwrap().events, hold(350));
    assert!(!ws2.undo_selected());

    let (_tmp3, dir3) = single_fixture(hold(400));
    let mut ws3 = load_workspace(&dir3);
    assert!(ws3.set_interval_ms("m-hold", 1, 250).unwrap());
    std::fs::write(dir3.join("hold.json"), "{bad").unwrap();
    assert!(!ws3.reload_open_profile());
    assert!(ws3.dirty());
    assert!(ws3.can_undo());
    assert!(ws3.undo_selected());
    assert_eq!(ws3.selected().unwrap().events, hold(400));
    assert!(!ws3.dirty());
}

#[test]
fn workspace_duplicate_and_delete_do_not_share_history() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut ws = load_workspace(&dir);
    assert!(ws.set_interval_ms("m-hold", 1, 250).unwrap());
    ws.duplicate_macro("m-hold", "m-copy".to_string());
    assert_eq!(ws.selected_macro.as_deref(), Some("m-copy"));
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(!ws.can_undo(), "the copy starts with fresh history");
    assert!(!ws.undo_selected());

    ws.select_macro("m-hold");
    assert!(ws.can_undo());
    ws.delete_macro("m-hold");
    ws.select_macro("m-copy");
    ws.duplicate_macro("m-copy", "m-hold".to_string());
    assert_eq!(ws.selected_macro.as_deref(), Some("m-hold"));
    assert!(
        !ws.can_undo(),
        "a reused macro id does not inherit deleted history"
    );
}

#[test]
fn workspace_draft_timeline_edits_undo_redo_across_materialization() {
    let (_tmp, dir) = empty_fixture();
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    assert!(ws.new_draft());
    assert!(!ws.can_undo());
    assert!(ws.insert_key(8, true));
    assert!(ws.insert_delay());
    assert_eq!(
        ws.selected_draft().unwrap().events,
        vec![press(8), delay(100)]
    );
    assert!(ws.can_undo());
    assert!(ws.undo_selected());
    assert_eq!(ws.selected_draft().unwrap().events, vec![press(8)]);
    assert!(ws.undo_selected());
    assert_eq!(ws.selected_draft().unwrap().events, Vec::<MacroEvent>::new());
    assert!(!ws.can_undo());
    assert!(ws.can_redo());
    assert!(ws.redo_selected());
    assert!(ws.redo_selected());
    assert_eq!(
        ws.selected_draft().unwrap().events,
        vec![press(8), delay(100)]
    );

    assert!(ws.choose_trigger(92));
    assert!(ws.draft.is_none());
    let macro_id = ws.selected_macro.clone().unwrap();
    assert_eq!(ws.selected().unwrap().events, vec![press(8), delay(100)]);
    assert!(ws.can_undo());
    ws.clear_selected_events();
    assert!(ws.selected().unwrap().events.is_empty());
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, vec![press(8), delay(100)]);
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, vec![press(8)]);
    assert!(ws.redo_selected());
    assert_eq!(ws.selected().unwrap().events, vec![press(8), delay(100)]);
    ws.save_open_profile().unwrap();
    assert!(!ws.dirty());

    assert!(ws.new_draft());
    assert!(ws.insert_key(8, true));
    assert!(ws.can_undo());
    ws.select_macro(&macro_id);
    assert!(ws.draft.is_none());
    assert!(ws.new_draft());
    assert!(
        !ws.can_undo(),
        "a fresh draft after a discarded one starts without history"
    );
}

#[test]
fn rune_undo_redo_controls_restore_edits_clear_save_and_reload() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut rt = runtime_for(&dir);
    assert!(has_key(&rt, "undo"));
    assert!(has_key(&rt, "redo"));
    assert!(settled_opacity(&mut rt, "undo") < 0.9);
    assert!(settled_opacity(&mut rt, "redo") < 0.9);

    edit_delay_via_ui(&mut rt, "250");
    assert!(rt.state.dirty());
    assert!(settled_opacity(&mut rt, "undo") > 0.9);
    assert!(settled_opacity(&mut rt, "redo") < 0.9);

    click(&mut rt, "undo");
    assert_eq!(rt_status(&rt), "undid last edit");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));
    assert!(!rt.state.dirty(), "undo to baseline clears dirty");
    assert!(settled_opacity(&mut rt, "undo") < 0.9);
    assert!(settled_opacity(&mut rt, "redo") > 0.9);

    click(&mut rt, "undo");
    assert_eq!(
        rt_status(&rt),
        "undid last edit",
        "disabled UNDO ignores clicks"
    );
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));

    click(&mut rt, "redo");
    assert_eq!(rt_status(&rt), "redid last edit");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "250 ms"));
    assert!(rt.state.dirty());

    click(&mut rt, "clear");
    assert!(rt.state.selected().unwrap().events.is_empty());
    assert!(rt.state.dirty());
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "250 ms"));
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    click(&mut rt, "redo");
    click(&mut rt, "redo");
    assert!(rt.state.selected().unwrap().events.is_empty());
    assert!(rt.state.dirty());
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(250));

    click(&mut rt, "start");
    assert!(
        rt_status(&rt).contains("2 injected, 250 planned ms"),
        "{}",
        rt_status(&rt)
    );
    click(&mut rt, "save");
    assert!(
        rt_status(&rt).contains("Saved hold.json"),
        "{}",
        rt_status(&rt)
    );
    let saved: ProfileFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("hold.json")).unwrap(),
    )
    .unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macro_by_id("m-hold").unwrap().events, hold(250));

    click(&mut rt, "undo");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));
    assert!(rt.state.dirty(), "undo past the saved version is dirty");
    click(&mut rt, "redo");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "250 ms"));
    assert!(!rt.state.dirty(), "redo back to the saved baseline is clean");

    let mut reopened = runtime_for(&dir);
    assert!(texts_under(&reopened, "delay-1").iter().any(|text| text == "250 ms"));
    assert!(!reopened.state.dirty());
    assert!(!reopened.state.can_undo());
    assert!(!reopened.state.can_redo());
    assert!(settled_opacity(&mut reopened, "undo") < 0.9);
    assert!(settled_opacity(&mut reopened, "redo") < 0.9);
    click(&mut reopened, "start");
    assert!(
        rt_status(&reopened).contains("2 injected, 250 planned ms"),
        "{}",
        rt_status(&reopened)
    );
}

#[test]
fn rune_undo_history_is_scoped_per_macro_with_clear() {
    let (_tmp, dir) = two_macro_fixture();
    let mut rt = runtime_for(&dir);
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-a"));
    edit_delay_via_ui(&mut rt, "250");

    click(&mut rt, "row/hold.json/m-b");
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-b"));
    assert!(
        settled_opacity(&mut rt, "undo") < 0.9,
        "m-a history is not offered on m-b"
    );
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "600 ms"));
    click(&mut rt, "clear");
    assert!(rt.state.selected().unwrap().events.is_empty());
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(600));
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "600 ms"));

    click(&mut rt, "row/hold.json/m-a");
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-a"));
    assert!(settled_opacity(&mut rt, "undo") > 0.9);
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty(), "both macros are back at baseline");
}

#[test]
fn rune_keyboard_shortcuts_undo_and_redo_when_not_typing() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut rt = runtime_for(&dir);
    edit_delay_via_ui(&mut rt, "250");
    assert!(rt.state.dirty());

    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));
    assert!(!rt.state.dirty());
    assert_eq!(rt_status(&rt), "undid last edit");

    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: Mods {
            shift: true,
            ..primary_mods()
        },
    });
    rt.frame(0.05);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "250 ms"));
    assert!(rt.state.dirty());
    assert_eq!(rt_status(&rt), "redid last edit");

    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));
    rt.key(KeyEvent {
        key: Key::Command('y'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "250 ms"));
    assert!(rt.state.dirty());

    click(&mut rt, "clear");
    assert!(rt.state.selected().unwrap().events.is_empty());
    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert_eq!(rt.state.selected().unwrap().events, hold(250));

    click(&mut rt, "key-0");
    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert_eq!(
        rt.state.selected().unwrap().events,
        hold(400),
        "shortcut works while a focusable chip has focus"
    );

    click(&mut rt, "delay-1");
    type_text(&mut rt, "300");
    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert_eq!(
        rt.state.selected().unwrap().events,
        hold(400),
        "shortcut does not undo the timeline while typing in a field"
    );
    assert!(
        rt.state.interval_edit.is_some(),
        "the focused interval field keeps its own undo"
    );
    assert_ne!(rt_status(&rt), "undid last edit");
    assert!(!rt.state.dirty());
    press_key(&mut rt, Key::Escape);
    assert!(rt.state.interval_edit.is_none());
    click(&mut rt, "redo");
    assert_eq!(
        rt.state.selected().unwrap().events,
        hold(250),
        "the pre-existing redo entry is preserved, not replaced by the typed value"
    );

    click(&mut rt, "delay-1");
    type_text(&mut rt, "abc");
    rt.key(KeyEvent {
        key: Key::Command('z'),
        mods: primary_mods(),
    });
    rt.frame(0.05);
    assert!(rt.state.interval_edit.is_some());
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    press_key(&mut rt, Key::Escape);
    assert!(rt.state.interval_edit.is_none());
}

#[test]
fn workspace_undo_commits_pending_interval_edit_then_undoes_it() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut ws = load_workspace(&dir);
    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "250".to_string();
    assert!(ws.undo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(400));
    assert!(!ws.dirty());
    assert!(ws.interval_edit.is_none());
    assert!(ws.can_redo());
    assert!(ws.redo_selected());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.dirty());
    assert!(ws.can_undo());

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "abc".to_string();
    assert!(!ws.undo_selected());
    assert!(ws.interval_edit.is_some());
    assert_eq!(ws.selected().unwrap().events, hold(250));
    assert!(ws.dirty());
    assert!(ws.can_undo());
    assert!(!ws.can_redo());
}

#[test]
fn workspace_undo_history_is_bounded() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut ws = load_workspace(&dir);
    for ms in 401..=470 {
        assert!(ws.set_interval_ms("m-hold", 1, ms).unwrap());
    }
    let mut undone = 0;
    while ws.undo_selected() {
        undone += 1;
    }
    assert_eq!(undone, 64, "history keeps the latest 64 undo steps");
    assert_eq!(ws.selected().unwrap().events, hold(406));
    assert!(ws.dirty());
    assert!(!ws.can_undo());
    assert!(ws.can_redo());
}

#[test]
fn rune_recorded_take_is_undoable_and_conflict_reload_clears_history() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut rt = runtime_for(&dir);
    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    assert!(!rt.state.can_undo(), "undo is unavailable during a take");
    assert!(!has_key(&rt, "undo"));
    assert!(!has_key(&rt, "redo"));

    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.25);
    click(&mut rt, "stop-recording");
    assert!(rt.state.recording.is_none());
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());
    assert!(has_key(&rt, "undo"));

    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty(), "undoing the take restores the clean baseline");
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));
    assert!(rt.state.can_redo());
    click(&mut rt, "redo");
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "250 ms"));

    let external = std::fs::read_to_string(dir.join("hold.json"))
        .unwrap()
        .replace("400", "300");
    std::fs::write(dir.join("hold.json"), &external).unwrap();
    click(&mut rt, "save");
    assert!(rt.state.save_conflict().is_some(), "{}", rt_status(&rt));
    assert!(rt.state.can_undo());
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    assert!(
        rt.state.save_conflict().is_some(),
        "conflict stays until RELOAD or OVERWRITE"
    );
    click(&mut rt, "conflict-reload");
    assert!(rt.state.save_conflict().is_none());
    assert!(!rt.state.dirty());
    assert!(!rt.state.can_undo());
    assert!(!rt.state.can_redo());
    assert_eq!(rt.state.selected().unwrap().events, hold(300));
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "300 ms"));
}

#[test]
fn rune_cancelled_recording_keeps_history_and_redo_intact() {
    let (_tmp, dir) = single_fixture(hold(400));
    let mut rt = runtime_for(&dir);
    edit_delay_via_ui(&mut rt, "250");
    click(&mut rt, "undo");
    assert!(rt.state.can_redo());

    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.3);
    click(&mut rt, "record-cancel");
    assert!(rt.state.recording.is_none());
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    assert!(
        rt.state.can_redo(),
        "cancel leaves history and the redo branch alone"
    );
    assert!(texts_under(&rt, "delay-1").iter().any(|text| text == "400 ms"));
    click(&mut rt, "redo");
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
}

#[test]
fn rune_draft_take_undo_restores_draft_events_and_redo_after_materialize() {
    let (_tmp, dir) = empty_fixture();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "new");
    pick_key(&mut rt, "add-press", "e", 8);
    assert!(rt.state.draft.is_some());
    assert_eq!(rt.state.draft.as_ref().unwrap().events, vec![press(8)]);

    click(&mut rt, "record");
    send_key(&mut rt, PhysicalKeyCode::KeyF, true, 0.0);
    send_key(&mut rt, PhysicalKeyCode::KeyF, false, 0.2);
    click(&mut rt, "stop-recording");
    let take = vec![press(9), delay(200), release(9)];
    assert_eq!(rt.state.draft.as_ref().unwrap().events, take);
    assert!(rt.state.can_undo());
    click(&mut rt, "undo");
    assert_eq!(rt.state.draft.as_ref().unwrap().events, vec![press(8)]);
    click(&mut rt, "redo");
    assert_eq!(rt.state.draft.as_ref().unwrap().events, take);

    click(&mut rt, "trigger");
    type_text(&mut rt, "keypad 4");
    click(&mut rt, "key-option-92");
    assert!(rt.state.draft.is_none());
    assert_eq!(rt.state.selected().unwrap().events, take);
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, vec![press(8)]);
    click(&mut rt, "redo");
    assert_eq!(rt.state.selected().unwrap().events, take);
}

#[test]
fn rune_trim_and_move_are_undoable_from_the_toolbar() {
    let events = vec![
        delay(300),
        press(8),
        delay(400),
        release(8),
    ];
    let (_tmp, dir) = single_fixture(events);
    let mut rt = runtime_for(&dir);
    click(&mut rt, "trim");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert_eq!(rt_status(&rt), "trimmed boundary delays");
    assert!(rt.state.dirty());

    click(&mut rt, "key-0");
    click(&mut rt, "move-right");
    assert_eq!(rt.state.selected().unwrap().events[0], delay(400));
    click(&mut rt, "delete-event");
    assert_eq!(rt.state.selected().unwrap().events.len(), 2);

    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events.len(), 3);
    assert_eq!(rt.state.selected().unwrap().events[1], press(8));
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    click(&mut rt, "undo");
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![delay(300), press(8), delay(400), release(8)]
    );
    assert!(!rt.state.dirty());
    assert!(settled_opacity(&mut rt, "undo") < 0.9);
}
