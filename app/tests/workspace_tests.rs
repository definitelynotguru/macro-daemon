use std::path::Path;

use macro_daemon::config::{
    binding_types, Binding, EventType, Macro, MacroEvent, PlaybackOptions, PlaybackType,
    ProfileFile, ProfileMeta, TriggerData,
};
use macro_daemon::engine::plan_offsets;
use macro_studio::keymenu::key_choices;
use macro_studio::schema::{
    append_key_event, delete_event, direction_label, effective_gap_ms, event_label, human_trigger,
    insert_delay_after, key_name, macro_total_ms, move_event, new_macro_id, parse_interval_ms,
    IntervalError, DEFAULT_DELAY_MS, MAX_INTERVAL_MS, PLAYBACK_TABLE,
};
use macro_studio::workspace::{PickerKind, SaveConflictKind, Status, Workspace};

fn status_text(ws: &Workspace) -> String {
    match &ws.status {
        Status::Info(text) | Status::Error(text) => text.clone(),
        Status::Idle => String::new(),
    }
}

fn sample_file() -> ProfileFile {
    ProfileFile {
        version: 1,
        profile: ProfileMeta {
            name: "sample".to_string(),
            apps: vec!["/usr/bin/foo".to_string()],
        },
        macros: vec![
            Macro {
                id: "m-1".to_string(),
                name: "ctrl-c".to_string(),
                events: vec![
                    MacroEvent::key(224, true),
                    MacroEvent::key(6, true),
                    MacroEvent::delay(120),
                    MacroEvent::key(6, false),
                    MacroEvent::key(224, false),
                ],
                recording_options: None,
                cloud_last_updated_at: String::new(),
                is_deleted: 0,
                is_new: 0,
            },
            Macro {
                id: "m-2".to_string(),
                name: "wheel".to_string(),
                events: vec![MacroEvent::new(EventType::MouseWheel, 0, 0, 255)],
                recording_options: None,
                cloud_last_updated_at: String::new(),
                is_deleted: 0,
                is_new: 0,
            },
        ],
        bindings: vec![Binding {
            binding_type: binding_types::CUSTOM_ACTION.to_string(),
            id: Some("b-1".to_string()),
            config_id: None,
            macro_id: Some("m-1".to_string()),
            trigger_data: TriggerData::key(62),
            device: None,
            playback_options_data: PlaybackOptions {
                playback_type: PlaybackType::RepeatNTimes,
                num_repeat: 3,
                repeat_delay: 40,
                direction: -1,
            },
            os_macro_type: String::new(),
            transparent_macro_data: None,
            is_passthrough: false,
        }],
    }
}

fn write_profile(dir: &Path, file_name: &str, file: &ProfileFile) {
    std::fs::create_dir_all(dir).unwrap();
    let text = serde_json::to_string_pretty(file).unwrap();
    std::fs::write(dir.join(file_name), text).unwrap();
}

#[test]
fn round_trip_through_load_and_save() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    assert!(matches!(ws.status, Status::Idle));
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    ws.select_event(2);
    assert_eq!(ws.selected_event, Some(2));

    ws.save_open_profile().unwrap();
    assert!(!ws.dirty());

    let saved = std::fs::read_to_string(dir.join("sample.json")).unwrap();
    let reloaded: ProfileFile = serde_json::from_str(&saved).unwrap();
    reloaded.validate().unwrap();
    let a = serde_json::to_value(sample_file()).unwrap();
    let b = serde_json::to_value(&reloaded).unwrap();
    assert_eq!(a, b, "saved profile must be semantically identical");
}

#[test]
fn delete_selected_macro_clears_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    ws.select_event(1);

    ws.delete_macro("m-1");
    assert_eq!(ws.selected_macro, None);
    assert_eq!(ws.selected_event, None);
    assert!(ws.dirty());

    ws.select_macro("m-2");
    ws.select_macro("missing");
    assert_eq!(ws.selected_macro, Some("m-2".to_string()));
}

#[test]
fn duplicate_selects_the_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");

    ws.duplicate_macro("m-1", new_macro_id());
    let doc = ws.open().unwrap();
    assert_eq!(doc.file.macros.len(), 3);
    let copy = doc.file.macros.last().unwrap();
    assert_eq!(copy.name, "ctrl-c copy");
    assert_eq!(ws.selected_macro.as_deref(), Some(copy.id.as_str()));
    let binding = doc
        .file
        .bindings
        .iter()
        .find(|b| b.macro_id.as_deref() == Some(copy.id.as_str()))
        .expect("duplicate keeps a binding copy");
    assert_eq!(binding.trigger_data, TriggerData::key(62));
    assert_eq!(binding.playback_options_data.num_repeat, 3);
}

#[test]
fn new_draft_stays_out_of_profile_until_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    let before = std::fs::read_to_string(dir.join("sample.json")).unwrap();

    assert!(ws.new_draft());
    let id = ws.selected_draft().unwrap().id.clone();
    assert!(ws.dirty());
    assert_eq!(ws.selected_macro.as_deref(), Some(id.as_str()));
    assert_eq!(ws.open().unwrap().file.macros.len(), 2, "draft is not a profile macro");
    assert_eq!(ws.open().unwrap().file.bindings.len(), 1, "draft has no binding yet");
    assert!(ws.entries().iter().all(|entry| entry.id != id));
    assert!(ws.save_open_profile().is_err(), "incomplete draft blocks save");
    assert_eq!(std::fs::read_to_string(dir.join("sample.json")).unwrap(), before);
    ws.play_selected();
    assert!(matches!(ws.status, Status::Error(_)), "draft cannot run");
    assert_eq!(ws.open().unwrap().file.macros.len(), 2);

    assert!(ws.choose_trigger(92));
    assert!(ws.selected_draft().is_some(), "trigger alone is not complete");
    assert!(ws.selected_binding().is_none());
    assert!(ws.insert_key(8, true));
    assert!(ws.selected_draft().is_none(), "trigger + event materialize the draft");
    let doc = ws.open().unwrap();
    let m = doc.file.macro_by_id(&id).unwrap();
    assert_eq!(m.name, "new-macro");
    assert_eq!(m.events, vec![MacroEvent::key(8, true)]);
    let b = doc
        .file
        .bindings
        .iter()
        .find(|b| b.macro_id.as_deref() == Some(id.as_str()))
        .unwrap();
    assert_eq!(b.binding_type, binding_types::CUSTOM_ACTION);
    assert_eq!(b.trigger_data, TriggerData::key(92));
    assert_eq!(b.playback_options_data, PlaybackOptions::default());
    assert!(ws.entries().iter().any(|entry| entry.id == id));
    doc.file.validate().unwrap();

    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        saved
            .bindings
            .iter()
            .find(|b| b.macro_id.as_deref() == Some(id.as_str()))
            .unwrap()
            .trigger_data
            .as_key()
            .unwrap()
            .hid_code,
        92
    );
}

#[test]
fn draft_with_events_needs_trigger_and_does_not_save() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    let before = std::fs::read_to_string(dir.join("sample.json")).unwrap();

    assert!(ws.new_draft());
    let id = ws.selected_draft().unwrap().id.clone();
    assert!(ws.insert_key(8, true));
    assert!(ws.insert_delay());
    assert_eq!(ws.selected_draft().unwrap().events.len(), 2);
    assert_eq!(ws.set_interval_ms(&id, 1, 400), Ok(true));
    assert!(ws.selected_draft().unwrap().events[1].extra_data == 400);
    assert_eq!(ws.open().unwrap().file.macros.len(), 2, "still only sample macros");
    assert!(ws.save_open_profile().is_err());
    assert_eq!(std::fs::read_to_string(dir.join("sample.json")).unwrap(), before);

    assert!(ws.choose_trigger(33));
    assert!(ws.selected_draft().is_none());
    let macro_def = ws.selected().unwrap();
    assert_eq!(macro_def.events.len(), 2);
    assert_eq!(macro_def.events[1].extra_data, 400);
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    let binding = saved
        .bindings
        .iter()
        .find(|b| b.macro_id.as_deref() == Some(id.as_str()))
        .unwrap();
    assert_eq!(
        binding.trigger_data.as_key().unwrap().hid_code,
        33,
        "top-row 4, not Keypad 4"
    );
}

#[test]
fn draft_is_discarded_by_selection_delete_and_new_draft() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");

    assert!(ws.new_draft());
    assert!(ws.insert_key(8, true));
    ws.select_macro("m-1");
    assert!(ws.draft.is_none());
    assert_eq!(ws.selected_macro.as_deref(), Some("m-1"));

    assert!(ws.new_draft());
    let id = ws.selected_draft().unwrap().id.clone();
    assert!(ws.insert_key(8, false));
    ws.delete_macro(&id);
    assert!(ws.draft.is_none());
    assert_eq!(ws.selected_macro, None);

    assert!(ws.new_draft());
    let id = ws.selected_draft().unwrap().id.clone();
    assert!(ws.insert_key(8, true));
    assert!(!ws.new_draft(), "a draft with events is not silently replaced");
    assert_eq!(ws.selected_draft().unwrap().id, id);
    assert_eq!(ws.selected_draft().unwrap().events, vec![MacroEvent::key(8, true)]);
    assert!(status_text(&ws).contains("draft has changes"));
}

#[test]
fn clearing_a_draft_event_keeps_draft_out_of_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");

    assert!(ws.new_draft());
    assert!(ws.insert_key(8, false));
    ws.clear_selected_events();
    assert!(ws.selected_draft().unwrap().events.is_empty());
    assert_eq!(ws.open().unwrap().file.macros.len(), 2);
    assert_eq!(ws.open().unwrap().file.bindings.len(), 1);
    assert!(ws.save_open_profile().is_err());
}

#[test]
fn playback_field_enablement_mirrors_uses_predicates() {
    for entry in &PLAYBACK_TABLE {
        let pt = PlaybackType::from_client(entry.code).unwrap();
        let wants_repeat = pt == PlaybackType::RepeatNTimes;
        let wants_delay = matches!(
            pt,
            PlaybackType::RepeatNTimes
                | PlaybackType::RepeatWhilePressed
                | PlaybackType::ToggleRepeat
        );
        assert_eq!(pt.uses_num_repeat(), wants_repeat, "{}", entry.label);
        assert_eq!(pt.uses_repeat_delay(), wants_delay, "{}", entry.label);
    }
}

#[test]
fn event_labels_use_keymap_names() {
    let keymap = macro_daemon::keymap::Keymap::load_embedded().unwrap();
    let ctrl_down = MacroEvent::new(EventType::KeyboardKey, 1, 224, 1);
    assert_eq!(event_label(&ctrl_down, &keymap), "v Left Ctrl");
    let ctrl_up = MacroEvent::new(EventType::KeyboardKey, 1, 224, 0);
    assert_eq!(event_label(&ctrl_up, &keymap), "^ Left Ctrl");
    let f5_down = MacroEvent::new(EventType::KeyboardKey, 1, 62, 1);
    assert_eq!(event_label(&f5_down, &keymap), "v F5");
    let delay = MacroEvent::delay(120);
    assert_eq!(event_label(&delay, &keymap), "120ms");
    let unknown = MacroEvent::new(EventType::KeyboardKey, 1, 0xFE, 1);
    assert_eq!(event_label(&unknown, &keymap), "v usage(1,254)");
    assert_eq!(macro_total_ms(&[delay, ctrl_down]), 120);
}

#[test]
fn human_trigger_names_and_direction() {
    let keymap = macro_daemon::keymap::Keymap::load_embedded().unwrap();
    let press = TriggerData::key(62);
    assert_eq!(human_trigger(&press, &keymap), "F5 (press)");
    let mut release = press;
    release.as_key_mut().unwrap().direction = -1;
    assert_eq!(human_trigger(&release, &keymap), "F5 (release)");
    let unknown = TriggerData::Key(macro_daemon::config::TriggerKey {
        hid_code: 234,
        page: 1,
        trigger_type: 2,
        direction: 1,
    });
    assert_eq!(human_trigger(&unknown, &keymap), "usage(1,234) (press)");
    let chord: TriggerData = serde_json::from_str(
        r#"{"kind":"chord","keys":[{"hidCode":224,"page":1,"type":2},{"hidCode":25,"page":1,"type":2}],"timeout_ms":50}"#,
    )
    .unwrap();
    assert_eq!(human_trigger(&chord, &keymap), "Left Ctrl + V (chord 50ms)");
    let tap_hold: TriggerData = serde_json::from_str(
        r#"{"kind":"tap_hold","hidCode":57,"page":1,"type":2,"tapping_term_ms":400,"tap":{"hidCode":41,"page":1,"type":2},"hold":{"hidCode":224,"page":1,"type":2}}"#,
    )
    .unwrap();
    assert_eq!(human_trigger(&tap_hold, &keymap), "Caps Lock (tap-hold 400ms)");
    assert_eq!(direction_label(1), "forward");
    assert_eq!(direction_label(-1), "reverse");
    assert_eq!(key_name(1, 224, &keymap), "Left Ctrl");
}

#[test]
fn app_rules_add_remove_and_save() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");

    ws.add_app_rule("/usr/bin/bar".to_string());
    assert!(ws.dirty());
    ws.add_app_rule("".to_string());
    let doc = ws.open().unwrap();
    assert_eq!(doc.file.profile.apps.len(), 2);
    ws.remove_app_rule(0);
    let doc = ws.open().unwrap();
    assert_eq!(doc.file.profile.apps, vec!["/usr/bin/bar".to_string()]);
    ws.save_open_profile().unwrap();
    let text = std::fs::read_to_string(dir.join("sample.json")).unwrap();
    let reloaded: ProfileFile = serde_json::from_str(&text).unwrap();
    assert_eq!(reloaded.profile.apps, vec!["/usr/bin/bar".to_string()]);
}

#[test]
fn save_refuses_invalid_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    let doc = ws.open_mut().unwrap();
    doc.file.bindings[0].macro_id = Some("m-gone".to_string());
    assert!(ws.save_open_profile().is_err());
    assert!(
        dir.join("sample.json").exists(),
        "file stays untouched on disk"
    );
}

#[test]
fn reload_discards_edits_and_keeps_open_profile() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    ws.delete_macro("m-1");
    assert!(ws.dirty());

    ws.reload();
    assert!(!ws.dirty());
    assert_eq!(ws.open_profile.as_deref(), Some("sample.json"));
    let doc = ws.open().unwrap();
    assert_eq!(doc.file.macros.len(), 2, "edits discarded, disk state back");
    assert_eq!(ws.selected_macro, None);
}

#[test]
fn load_reports_error_per_file_without_failing_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "good.json", &sample_file());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bad.json"), "{not json").unwrap();

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    assert_eq!(ws.profiles.len(), 1);
    assert!(matches!(ws.status, Status::Error(_)));
}

#[test]
fn saving_one_profile_keeps_other_profiles_dirty() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "a.json", &sample_file());
    let mut other = sample_file();
    other.profile.name = "other".to_string();
    write_profile(&dir, "b.json", &other);

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("a.json");
    ws.select_macro("m-1");
    ws.delete_macro("m-1");
    assert!(ws.dirty(), "workspace is dirty while a is edited");

    ws.select_profile("b.json");
    assert!(ws.dirty(), "switching profiles must not clear a's edits");
    assert!(ws.save_open_profile().is_ok(), "b saves");
    assert!(
        ws.dirty(),
        "a is still unsaved after saving b; the flag must not be global"
    );

    ws.select_profile("a.json");
    assert!(ws.dirty(), "returning to a shows it as unsaved");
    assert!(ws.save_open_profile().is_ok());
    assert!(!ws.dirty(), "saving the last dirty profile clears the flag");
}

#[test]
fn key_choices_match_keymap_names() {
    let keymap = macro_daemon::keymap::Keymap::load_embedded().unwrap();
    for (code, label) in macro_studio::keymenu::KEY_CHOICES {
        if code == 0 {
            continue;
        }
        let key = keymap
            .lookup(macro_studio::keymenu::KEY_PAGE, code)
            .unwrap_or_else(|| panic!("usage {code} missing from keymap"));
        let name = key.name.trim_start_matches("KEY_").to_string();
        let normalized = name
            .replace("LEFTCTRL", "L CTRL")
            .replace("LEFTALT", "L ALT")
            .replace("LEFTSHIFT", "L SHIFT");
        assert!(
            label.eq_ignore_ascii_case(&normalized),
            "label {label} does not match keymap name {name} for usage {code}"
        );
    }
}

#[test]
fn no_op_mutations_do_not_mark_dirty() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    assert!(!ws.dirty());

    ws.set_playback("missing-macro", |p| p.num_repeat = 9);
    ws.set_trigger("missing-macro", |t| {
        t.as_key_mut().unwrap().hid_code = 99;
    });
    ws.update_event("m-1", 99, |e| e.extra_data = 1);
    ws.update_event("missing-macro", 0, |e| e.extra_data = 1);
    ws.delete_macro("missing-macro");
    assert!(
        !ws.dirty(),
        "mutations that changed nothing must not flag unsaved"
    );

    ws.delete_macro("m-1");
    assert!(ws.dirty(), "deleting a real macro flags unsaved");
}

#[test]
fn duplicate_macro_ids_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");

    assert!(ws.new_draft());
    let first_draft = ws.selected_draft().unwrap().id.clone();
    assert!(ws.new_draft());
    let second_draft = ws.selected_draft().unwrap().id.clone();
    assert_ne!(first_draft, second_draft, "drafts get fresh ids");
    assert_eq!(
        ws.open()
            .unwrap()
            .file
            .macros
            .iter()
            .filter(|m| m.id == "m-1")
            .count(),
        1,
        "creating drafts never mutates the profile"
    );
    ws.select_macro("m-1");
    ws.duplicate_macro("m-1", "m-2".to_string());
    ws.duplicate_macro("m-1", "m-2".to_string());
    assert_eq!(
        ws.open()
            .unwrap()
            .file
            .macros
            .iter()
            .filter(|m| m.id == "m-2")
            .count(),
        1,
        "duplicate_macro must reject a colliding new id"
    );
    assert!(ws.open().unwrap().file.validate().is_ok());
}

#[test]
fn headless_validate_accepts_good_and_rejects_corrupt_profiles() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "good.json", &sample_file());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("corrupt.json"), "{not json").unwrap();

    assert!(macro_studio::main_module::validate_one(&dir.join("good.json")).is_ok());
    assert!(macro_studio::main_module::validate_one(&dir.join("corrupt.json")).is_err());
    assert_eq!(macro_studio::main_module::run_validate(&dir), 1);

    std::fs::remove_file(dir.join("corrupt.json")).unwrap();
    assert_eq!(macro_studio::main_module::run_validate(&dir), 0);
}

#[test]
fn entries_sort_names_and_skip_deleted_macros() {
    let mut file = sample_file();
    file.macros[0].name = "beta".to_string();
    file.macros.push(Macro {
        id: "m-gone".to_string(),
        name: "ALPHA".to_string(),
        events: Vec::new(),
        recording_options: None,
        cloud_last_updated_at: String::new(),
        is_deleted: 1,
        is_new: 0,
    });
    file.macros.push(Macro {
        id: "m-alpha".to_string(),
        name: "ALPHA".to_string(),
        events: Vec::new(),
        recording_options: None,
        cloud_last_updated_at: String::new(),
        is_deleted: 0,
        is_new: 0,
    });
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "z.json", &file);
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    let names: Vec<_> = ws.entries().into_iter().map(|e| e.name).collect::<Vec<_>>();
    assert_eq!(names, ["ALPHA", "beta", "wheel"]);
    assert!(ws.entries().iter().all(|e| e.id != "m-gone"));
}

#[test]
fn clear_selected_events_persists_on_save() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.clear_selected_events();
    assert!(matches!(ws.status, Status::Error(_)));
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    ws.clear_selected_events();
    assert!(ws.selected().unwrap().events.is_empty());
    assert!(ws.dirty());
    assert!(ws.selected_event.is_none());
    assert!(matches!(ws.status, Status::Info(_)));
    ws.save_open_profile().unwrap();
    ws.reload();
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    assert!(ws.selected().unwrap().events.is_empty());
    ws.clear_selected_events();
    assert!(matches!(ws.status, Status::Info(_)));
}

#[test]
fn validate_rejects_an_empty_or_missing_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    assert_eq!(macro_studio::main_module::run_validate(&empty), 1);
    assert_eq!(
        macro_studio::main_module::run_validate(&tmp.path().join("missing")),
        1
    );
}

#[test]
fn start_plays_the_selected_macro_through_mock_injector() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    ws.play_selected();
    let Status::Info(text) = &ws.status else {
        panic!("expected a simulated preview report, got {:?}", ws.status);
    };
    assert!(text.contains("simulated preview of ctrl-c"), "{text}");
    assert!(text.contains("MockInjector + FakeWait"), "{text}");
    assert!(text.contains("injected"), "{text}");
    assert!(text.contains("planned ms"), "{text}");
    assert!(
        text.contains("engine and receiver timing not observed"),
        "{text}"
    );
    assert!(!text.contains("/dev/uinput"), "{text}");
}

#[test]
fn unknown_behavior_field_is_rejected_on_load_and_validate() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    let mut value = serde_json::to_value(sample_file()).unwrap();
    value["bindings"][0]["chord"] = serde_json::json!({"keys": [224, 25]});
    let path = dir.join("chord.json");
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    assert_eq!(
        ws.profiles.len(),
        0,
        "profile with unsupported fields must not load"
    );
    let Status::Error(text) = &ws.status else {
        panic!("expected load error, got {:?}", ws.status);
    };
    assert!(text.contains("bindings[0].chord"), "{text}");
    assert!(
        text.contains("move multi-key chords under trigger_data"),
        "{text}"
    );

    let err = macro_studio::main_module::validate_one(&path).unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("bindings[0].chord"), "{text}");
    assert_eq!(macro_studio::main_module::run_validate(&dir), 1);
}

#[test]
fn metadata_profile_loads_saves_and_keeps_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    let mut value = serde_json::to_value(sample_file()).unwrap();
    value["profile"]["apps"] = serde_json::json!(["/usr/bin/code"]);
    value["macros"][0]["recordingOptions"] = serde_json::json!({"timeout": 120});
    value["macros"][0]["cloud_last_updated_at"] = serde_json::json!("2026-01-01T00:00:00Z");
    value["macros"][0]["is_new"] = serde_json::json!(1);
    value["bindings"][0]["config_id"] = serde_json::json!("cfg-1");
    value["bindings"][0]["os_macro_type"] = serde_json::json!("none");
    value["bindings"][0]["is_passthrough"] = serde_json::json!(true);
    let path = dir.join("sample.json");
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    assert!(matches!(ws.status, Status::Idle), "{:?}", ws.status);
    ws.select_profile("sample.json");
    ws.save_open_profile().unwrap();

    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["profile"]["apps"][0], "/usr/bin/code");
    assert_eq!(saved["macros"][0]["recordingOptions"]["timeout"], 120);
    assert_eq!(
        saved["macros"][0]["cloud_last_updated_at"],
        "2026-01-01T00:00:00Z"
    );
    assert_eq!(saved["macros"][0]["is_new"], 1);
    assert_eq!(saved["bindings"][0]["config_id"], "cfg-1");
    assert_eq!(saved["bindings"][0]["os_macro_type"], "none");
    assert_eq!(saved["bindings"][0]["is_passthrough"], true);
    macro_studio::main_module::validate_one(&path).unwrap();
}

#[test]
fn save_rejects_semantic_error_with_field_path() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    let path = dir.join("sample.json");
    let before = std::fs::read(&path).unwrap();
    ws.open_mut().unwrap().file.bindings[0].macro_id = Some("m-gone".to_string());

    let err = ws.save_open_profile().unwrap_err();
    let text = format!("{err:#}");
    assert!(text.contains("bindings[0].macro_id"), "{text}");
    assert!(text.contains("references missing macro `m-gone`"), "{text}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "file stays untouched"
    );
}

fn single_macro_file(events: Vec<MacroEvent>) -> ProfileFile {
    ProfileFile {
        version: 1,
        profile: ProfileMeta {
            name: "fixture".to_string(),
            apps: Vec::new(),
        },
        macros: vec![Macro {
            id: "m-1".to_string(),
            name: "hold".to_string(),
            events,
            recording_options: None,
            cloud_last_updated_at: String::new(),
            is_deleted: 0,
            is_new: 0,
        }],
        bindings: vec![Binding {
            binding_type: binding_types::CUSTOM_ACTION.to_string(),
            id: Some("b-1".to_string()),
            config_id: None,
            macro_id: Some("m-1".to_string()),
            trigger_data: TriggerData::key(92),
            device: None,
            playback_options_data: PlaybackOptions::default(),
            os_macro_type: String::new(),
            transparent_macro_data: None,
            is_passthrough: false,
        }],
    }
}

fn stamped(mut event: MacroEvent, timestamp: u32) -> MacroEvent {
    event.timestamp = timestamp;
    event
}

fn hold_events() -> Vec<MacroEvent> {
    vec![
        MacroEvent::key(8, true),
        MacroEvent::delay(400),
        MacroEvent::key(8, false),
    ]
}

fn loaded(dir: &Path) -> Workspace {
    let mut ws = Workspace::new();
    ws.load_dir(dir);
    ws.select_profile("hold.json");
    ws.select_macro("m-1");
    ws
}

#[test]
fn interval_edit_sequential_sets_delay_and_same_value_stays_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(hold_events()));
    let mut ws = loaded(&dir);
    assert!(!ws.dirty());

    assert_eq!(ws.set_interval_ms("m-1", 1, 400), Ok(false));
    assert!(!ws.dirty(), "entering the same interval must not dirty");

    assert_eq!(ws.set_interval_ms("m-1", 1, 250), Ok(true));
    assert!(ws.dirty());
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events[1].extra_data, 250);
    assert_eq!(plan_offsets(&events), vec![0, 250, 250]);
    assert!(events.iter().all(|e| e.timestamp == 0));

    ws.save_open_profile().unwrap();
    let text = std::fs::read_to_string(dir.join("hold.json")).unwrap();
    let saved: ProfileFile = serde_json::from_str(&text).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        plan_offsets(&saved.macro_by_id("m-1").unwrap().events),
        vec![0, 250, 250]
    );

    let mut reopened = loaded(&dir);
    assert_eq!(
        plan_offsets(&reopened.selected().unwrap().events),
        vec![0, 250, 250]
    );
    assert_eq!(reopened.set_interval_ms("m-1", 1, 250), Ok(false));
    assert!(!reopened.dirty());
}

#[test]
fn timestamped_hold_edit_shifts_offsets_and_keeps_later_gaps() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::delay(400), 400),
        stamped(MacroEvent::key(8, false), 400),
        stamped(MacroEvent::key(4, true), 450),
        stamped(MacroEvent::key(4, false), 500),
    ];
    assert_eq!(effective_gap_ms(&events, 1), Some(400));
    assert_eq!(effective_gap_ms(&events, 3), Some(50));
    assert_eq!(effective_gap_ms(&events, 4), Some(50));

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    assert_eq!(ws.set_interval_ms("m-1", 1, 400), Ok(false));
    assert!(!ws.dirty());

    assert_eq!(ws.set_interval_ms("m-1", 1, 250), Ok(true));
    assert!(ws.dirty());
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 250, 250, 300, 350]
    );
    assert_eq!(events[1].extra_data, 250);
    assert_eq!(plan_offsets(&events), vec![0, 250, 250, 300, 350]);
    assert_eq!(plan_offsets(&events)[2], 250, "E releases at 250 ms");

    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let saved_events = &saved.macro_by_id("m-1").unwrap().events;
    assert!(saved_events.iter().any(|e| e.timestamp > 0), "timestamps stay");
    assert_eq!(plan_offsets(saved_events), vec![0, 250, 250, 300, 350]);
    assert_eq!(plan_offsets(saved_events)[3] - plan_offsets(saved_events)[2], 50);
    assert_eq!(plan_offsets(saved_events)[4] - plan_offsets(saved_events)[3], 50);

    let mut reopened = loaded(&dir);
    assert_eq!(
        plan_offsets(&reopened.selected().unwrap().events),
        vec![0, 250, 250, 300, 350]
    );
    assert_eq!(reopened.set_interval_ms("m-1", 1, 250), Ok(false));
    assert!(!reopened.dirty());
}

#[test]
fn implicit_timestamp_gap_is_effective_and_editable() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::key(8, false), 400),
        stamped(MacroEvent::key(4, true), 450),
        stamped(MacroEvent::key(4, false), 500),
    ];
    assert_eq!(effective_gap_ms(&events, 0), Some(0));
    assert_eq!(effective_gap_ms(&events, 1), Some(400));
    assert_eq!(effective_gap_ms(&events, 2), Some(50));
    assert_eq!(effective_gap_ms(&events, 3), Some(50));

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    assert_eq!(ws.set_interval_ms("m-1", 1, 400), Ok(false));
    assert!(!ws.dirty());

    assert_eq!(ws.set_interval_ms("m-1", 1, 250), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 250, 300, 350]
    );
    assert_eq!(plan_offsets(&events)[1], 250);
    assert_eq!(plan_offsets(&events)[2] - plan_offsets(&events)[1], 50);
    assert_eq!(plan_offsets(&events)[3] - plan_offsets(&events)[2], 50);

    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        plan_offsets(&saved.macro_by_id("m-1").unwrap().events),
        vec![0, 250, 300, 350]
    );

    let mut reopened = loaded(&dir);
    assert_eq!(plan_offsets(&reopened.selected().unwrap().events), vec![0, 250, 300, 350]);
    assert_eq!(reopened.set_interval_ms("m-1", 2, 80), Ok(true));
    let events = reopened.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|e| e.timestamp).collect::<Vec<_>>(),
        vec![0, 250, 330, 380]
    );
    assert_eq!(plan_offsets(&events)[2], 330);
    assert_eq!(plan_offsets(&events)[3] - plan_offsets(&events)[2], 50);
}

#[test]
fn interval_edits_reject_bad_values_without_mutation() {
    assert_eq!(parse_interval_ms("250"), Ok(250));
    assert_eq!(parse_interval_ms(" 250 "), Ok(250));
    assert_eq!(parse_interval_ms("0"), Ok(0));
    assert_eq!(parse_interval_ms(&MAX_INTERVAL_MS.to_string()), Ok(MAX_INTERVAL_MS));
    assert_eq!(parse_interval_ms(""), Err(IntervalError::NotANumber));
    assert_eq!(parse_interval_ms("-1"), Err(IntervalError::NotANumber));
    assert_eq!(parse_interval_ms("25 0"), Err(IntervalError::NotANumber));
    assert_eq!(
        parse_interval_ms(&(MAX_INTERVAL_MS + 1).to_string()),
        Err(IntervalError::OutOfRange)
    );

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(hold_events()));
    let mut ws = loaded(&dir);
    assert_eq!(
        ws.set_interval_ms("m-1", 1, MAX_INTERVAL_MS + 1),
        Err(IntervalError::OutOfRange)
    );
    assert_eq!(ws.set_interval_ms("m-1", 1, 250), Ok(true));
    ws.reload();
    ws.select_profile("hold.json");
    ws.select_macro("m-1");
    assert!(!ws.dirty());
    assert_eq!(ws.set_interval_ms("m-1", 0, 250), Err(IntervalError::NotEditable));
    assert_eq!(ws.set_interval_ms("m-1", 99, 250), Err(IntervalError::MissingEvent));
    assert_eq!(ws.set_interval_ms("missing", 1, 250), Err(IntervalError::MissingMacro));
    assert!(!ws.dirty());

    let near_max = vec![
        stamped(MacroEvent::key(8, true), u32::MAX - 1000),
        stamped(MacroEvent::delay(400), u32::MAX - 600),
        stamped(MacroEvent::key(8, false), u32::MAX - 600),
    ];
    write_profile(&dir, "edge.json", &single_macro_file(near_max));
    ws.reload();
    ws.select_profile("edge.json");
    ws.select_macro("m-1");
    assert_eq!(
        ws.set_interval_ms("m-1", 1, 3_600_000),
        Err(IntervalError::TimestampOverflow)
    );
    assert!(!ws.dirty());
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events[1].timestamp, u32::MAX - 600);
    assert_eq!(events[1].extra_data, 400);
}

#[test]
fn interval_editor_text_handles_noop_invalid_cancel_and_blur() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(hold_events()));
    let mut ws = loaded(&dir);

    assert!(ws.begin_interval_edit(1));
    assert_eq!(ws.interval_draft.text, "400");
    assert_eq!((ws.interval_draft.anchor, ws.interval_draft.focus), (0, 3));
    assert!(ws.interval_draft.focused);
    ws.interval_draft.text = "400".to_string();
    assert!(ws.commit_interval_edit());
    assert!(ws.interval_edit.is_none());
    assert!(!ws.dirty(), "same value through the editor stays clean");
    assert!(matches!(ws.status, Status::Info(_)));

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "abc".to_string();
    assert!(!ws.commit_interval_edit());
    assert!(ws.interval_edit.is_some(), "invalid text keeps the editor open");
    assert!(matches!(ws.status, Status::Error(_)));
    assert!(!ws.dirty());
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 400);

    ws.interval_draft.text = "250".to_string();
    assert!(ws.commit_interval_edit());
    assert!(ws.dirty());
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 250);

    ws.save_open_profile().unwrap();
    assert!(!ws.dirty());
    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "999".to_string();
    ws.cancel_interval_edit();
    assert!(ws.interval_edit.is_none());
    assert!(!ws.dirty());
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 250);

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "abc".to_string();
    ws.interval_draft.focused = false;
    assert!(ws.commit_interval_on_blur());
    assert!(ws.interval_edit.is_none(), "invalid text is discarded on blur");
    assert!(!ws.dirty());
    assert!(matches!(ws.status, Status::Error(_)));
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 250);

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "300".to_string();
    ws.interval_draft.focused = false;
    assert!(ws.commit_interval_on_blur());
    assert!(ws.interval_edit.is_none());
    assert!(ws.dirty());
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 300);

    assert!(!ws.begin_interval_edit(0));
}

#[test]
fn update_event_same_value_does_not_mark_dirty() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(hold_events()));
    let mut ws = loaded(&dir);
    ws.update_event("m-1", 1, |e| e.extra_data = 400);
    assert!(!ws.dirty(), "same value update is a no-op");
    ws.update_event("m-1", 1, |e| e.extra_data = 401);
    assert!(ws.dirty());
}

#[test]
fn start_commits_pending_interval_edit_before_playing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(hold_events()));
    let mut ws = loaded(&dir);
    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "250".to_string();
    ws.play_selected();
    let Status::Info(text) = &ws.status else {
        panic!("expected planned-ms report, got {:?}", ws.status);
    };
    assert!(text.contains("250 planned ms"), "{text}");
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 250);
}

#[test]
fn timestamped_edit_to_zero_clears_ignored_delay_extras() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::key(8, false), 400),
        stamped(MacroEvent::delay(500), 400),
        stamped(MacroEvent::key(4, true), 400),
    ];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    assert_eq!(ws.set_interval_ms("m-1", 1, 0), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert!(events.iter().all(|e| e.timestamp == 0));
    assert_eq!(events[2].extra_data, 0);
    assert_eq!(plan_offsets(&events), vec![0, 0, 0, 0]);
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        plan_offsets(&saved.macro_by_id("m-1").unwrap().events),
        vec![0, 0, 0, 0]
    );
}

#[test]
fn descending_timestamp_same_value_is_clean_and_edit_makes_gap_real() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::key(8, false), 400),
        stamped(MacroEvent::delay(500), 200),
        stamped(MacroEvent::key(4, true), 200),
    ];
    assert_eq!(effective_gap_ms(&events, 2), Some(0));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    let original = ws.selected().unwrap().events.clone();
    assert_eq!(ws.set_interval_ms("m-1", 2, 0), Ok(false));
    assert!(!ws.dirty());
    assert_eq!(ws.selected().unwrap().events, original);

    assert_eq!(ws.set_interval_ms("m-1", 2, 25), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events[2].timestamp, 425);
    assert_eq!(events[3].timestamp, 425);
    assert_eq!(plan_offsets(&events), vec![0, 400, 425, 425]);
    assert_eq!(effective_gap_ms(&events, 2), Some(25));
}

#[test]
fn oversized_existing_interval_opens_and_confirms_unchanged() {
    let events = vec![
        MacroEvent::key(8, true),
        MacroEvent::delay(5_000_000),
        MacroEvent::key(8, false),
    ];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    assert!(ws.begin_interval_edit(1));
    assert_eq!(ws.interval_draft.text, "5000000");
    assert!(ws.commit_interval_edit());
    assert!(!ws.dirty());
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 5_000_000);
    assert!(matches!(ws.status, Status::Info(_)));

    assert!(ws.begin_interval_edit(1));
    ws.interval_draft.text = "250".to_string();
    assert!(ws.commit_interval_edit());
    assert!(ws.dirty());
    assert_eq!(ws.selected().unwrap().events[1].extra_data, 250);
}

#[test]
fn zeroing_implicit_gap_clears_redundant_delay_at_zero_timestamp() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::delay(400), 0),
        stamped(MacroEvent::key(8, false), 400),
    ];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    assert_eq!(effective_gap_ms(&ws.selected().unwrap().events, 2), Some(400));
    assert_eq!(ws.set_interval_ms("m-1", 2, 0), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert!(events.iter().all(|e| e.timestamp == 0));
    assert_eq!(events[1].extra_data, 0);
    assert_eq!(plan_offsets(&events), vec![0, 0, 0]);
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(
        plan_offsets(&saved.macro_by_id("m-1").unwrap().events),
        vec![0, 0, 0]
    );
}

#[test]
fn key_picker_separates_keypad_4_from_top_row_4() {
    let keymap = macro_daemon::keymap::Keymap::load_embedded().unwrap();
    let all = key_choices(&keymap, "");
    let keypad4 = all.iter().find(|choice| choice.code == 92).unwrap();
    assert_eq!(keypad4.label, "Keypad 4");
    let top4 = all.iter().find(|choice| choice.code == 33).unwrap();
    assert_eq!(top4.label, "4");
    assert_eq!(all.iter().find(|choice| choice.code == 8).unwrap().label, "E");

    let filtered = key_choices(&keymap, "keypad 4");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].code, 92);
    assert_eq!(key_choices(&keymap, "numpad 4")[0].code, 92);

    let four = key_choices(&keymap, "4");
    assert_eq!(four[0].code, 33, "exact top-row 4 ranks first");
    assert!(four.iter().any(|choice| choice.code == 92));
    let e = key_choices(&keymap, "e");
    assert_eq!(e[0].code, 8, "exact E ranks first");
}

#[test]
fn trigger_picker_updates_existing_binding_and_noop_stays_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");

    assert!(ws.begin_picker(PickerKind::Trigger));
    assert!(ws.choose_key(92));
    assert!(ws.picker.is_none());
    assert!(ws.dirty());
    let binding = ws.selected_binding().unwrap();
    assert_eq!(
        binding.trigger_data,
        TriggerData::key(92)
    );
    assert!(status_text(&ws).contains("Keypad 4 (press)"));
    ws.save_open_profile().unwrap();
    assert!(!ws.dirty());
    assert!(ws.choose_trigger(92));
    assert!(!ws.dirty(), "picking the same trigger stays clean");
    assert_eq!(
        serde_json::from_str::<ProfileFile>(
            &std::fs::read_to_string(dir.join("sample.json")).unwrap()
        )
        .unwrap()
        .bindings[0]
            .trigger_data
            .as_key()
            .unwrap()
            .hid_code,
        92
    );
}

#[test]
fn insert_delay_between_adjacent_zero_gap_press_release_is_editable() {
    let events = vec![MacroEvent::key(8, true), MacroEvent::key(8, false)];
    assert_eq!(plan_offsets(&events), vec![0, 0]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    assert!(!ws.dirty());

    ws.select_event(0);
    assert!(ws.insert_delay());
    assert!(ws.dirty());
    assert_eq!(ws.selected_event, Some(1));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0], MacroEvent::key(8, true));
    assert_eq!(events[1], MacroEvent::delay(DEFAULT_DELAY_MS));
    assert_eq!(events[2], MacroEvent::key(8, false));
    assert_eq!(events[1].timestamp, 0);
    assert_eq!(
        plan_offsets(&events),
        vec![0, DEFAULT_DELAY_MS as u64, DEFAULT_DELAY_MS as u64]
    );

    assert_eq!(ws.set_interval_ms("m-1", 1, 400), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events[1].extra_data, 400);
    assert_eq!(plan_offsets(&events), vec![0, 400, 400]);
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let saved_events = &saved.macro_by_id("m-1").unwrap().events;
    assert_eq!(saved_events[1].extra_data, 400);
    assert!(saved_events.iter().all(|event| event.timestamp == 0));
    assert_eq!(plan_offsets(saved_events), vec![0, 400, 400]);
}

#[test]
fn timestamp_only_hold_zeroed_to_zero_gap_accepts_inserted_delay() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::key(8, false), 400),
    ];
    assert_eq!(effective_gap_ms(&events, 1), Some(400));
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);

    assert_eq!(ws.set_interval_ms("m-1", 1, 0), Ok(true));
    let collapsed = ws.selected().unwrap().events.clone();
    assert!(collapsed.iter().all(|event| event.timestamp == 0));
    assert!(collapsed
        .iter()
        .all(|event| event.event_type != EventType::Delay));
    ws.save_open_profile().unwrap();

    let mut reopened = loaded(&dir);
    assert_eq!(plan_offsets(&reopened.selected().unwrap().events), vec![0, 0]);
    reopened.select_event(0);
    assert!(reopened.insert_delay());
    assert_eq!(
        reopened.selected().unwrap().events,
        vec![
            MacroEvent::key(8, true),
            MacroEvent::delay(DEFAULT_DELAY_MS),
            MacroEvent::key(8, false),
        ]
    );
    assert_eq!(reopened.set_interval_ms("m-1", 1, 400), Ok(true));
    let events = reopened.selected().unwrap().events.clone();
    assert_eq!(plan_offsets(&events), vec![0, 400, 400]);
    assert!(events.iter().all(|event| event.timestamp == 0));
    reopened.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let saved_events = &saved.macro_by_id("m-1").unwrap().events;
    assert_eq!(saved_events[1].extra_data, 400);
    assert!(saved_events.iter().all(|event| event.timestamp == 0));
    assert_eq!(plan_offsets(saved_events), vec![0, 400, 400]);
}

#[test]
fn insert_delay_into_timestamped_zero_gap_shifts_later_events() {
    let events = vec![
        stamped(MacroEvent::key(4, true), 0),
        stamped(MacroEvent::key(8, true), 50),
        stamped(MacroEvent::key(8, false), 50),
        stamped(MacroEvent::key(4, false), 600),
    ];
    assert_eq!(plan_offsets(&events), vec![0, 50, 50, 600]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    ws.select_event(1);
    assert!(ws.insert_delay());
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|event| event.timestamp).collect::<Vec<_>>(),
        vec![0, 50, 150, 150, 700]
    );
    assert_eq!(events[2].event_type, EventType::Delay);
    assert_eq!(events[2].extra_data, DEFAULT_DELAY_MS);
    assert_eq!(plan_offsets(&events)[3] - plan_offsets(&events)[1], 100);
    assert_eq!(plan_offsets(&events)[4] - plan_offsets(&events)[3], 550);

    assert_eq!(ws.set_interval_ms("m-1", 2, 400), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|event| event.timestamp).collect::<Vec<_>>(),
        vec![0, 50, 450, 450, 1000]
    );
    assert_eq!(events[2].extra_data, 400);
    assert_eq!(plan_offsets(&events)[3] - plan_offsets(&events)[1], 400);
    assert_eq!(plan_offsets(&events)[4] - plan_offsets(&events)[3], 550);
}

#[test]
fn move_event_reorders_sequential_and_timestamped_events() {
    let mut events = hold_events();
    assert_eq!(move_event(&mut events, 0, 1), Ok(Some(1)));
    assert_eq!(events[0].event_type, EventType::Delay);
    assert_eq!(events[1], MacroEvent::key(8, true));
    assert_eq!(events[2], MacroEvent::key(8, false));
    assert!(events.iter().all(|event| event.timestamp == 0));
    assert_eq!(move_event(&mut events, 0, -1), Ok(None));
    assert_eq!(
        move_event(&mut events, 3, -1),
        Err(IntervalError::MissingEvent)
    );

    let mut timestamped = vec![
        stamped(MacroEvent::key(8, true), 0),
        stamped(MacroEvent::key(8, false), 400),
        stamped(MacroEvent::key(4, true), 450),
    ];
    assert_eq!(move_event(&mut timestamped, 2, -1), Ok(Some(1)));
    assert_eq!(
        timestamped
            .iter()
            .map(|event| event.timestamp)
            .collect::<Vec<_>>(),
        vec![0, 50, 450]
    );
    assert_eq!(timestamped[1].code, 4);
    assert_eq!(timestamped[2].code, 8);
    assert_eq!(timestamped[2].extra_data, 0);
    assert_eq!(plan_offsets(&timestamped), vec![0, 50, 450]);
}

#[test]
fn move_event_reorders_timestamped_delay_rows() {
    let mut events = vec![
        stamped(MacroEvent::key(8, true), 0),
        stamped(MacroEvent::delay(100), 100),
        stamped(MacroEvent::key(8, false), 100),
    ];
    assert_eq!(plan_offsets(&events), vec![0, 100, 100]);

    let mut left = events.clone();
    assert_eq!(move_event(&mut left, 1, -1), Ok(Some(0)));
    assert_eq!(left[0], stamped(MacroEvent::delay(100), 100));
    assert_eq!(left[1], stamped(MacroEvent::key(8, true), 100));
    assert_eq!(left[2], stamped(MacroEvent::key(8, false), 100));
    assert_eq!(plan_offsets(&left), vec![100, 100, 100]);

    assert_eq!(move_event(&mut events, 1, 1), Ok(Some(2)));
    assert_eq!(events[0], MacroEvent::key(8, true));
    assert_eq!(events[0].timestamp, 0);
    assert_eq!(events[1], MacroEvent::key(8, false));
    assert_eq!(events[1].timestamp, 0);
    assert_eq!(events[2], stamped(MacroEvent::delay(100), 100));
    assert_eq!(plan_offsets(&events), vec![0, 0, 100]);
    assert_eq!(plan_offsets(&events)[2], plan_offsets(&left)[0]);
}

#[test]
fn delete_event_preserves_other_timestamps_and_collapses_cleanly() {
    let mut events = vec![
        stamped(MacroEvent::key(4, true), 0),
        stamped(MacroEvent::key(8, true), 50),
        stamped(MacroEvent::key(8, false), 50),
        stamped(MacroEvent::key(4, false), 600),
    ];
    assert_eq!(delete_event(&mut events, 1), Ok(()));
    assert_eq!(
        events.iter().map(|event| event.timestamp).collect::<Vec<_>>(),
        vec![0, 50, 600]
    );
    assert_eq!(plan_offsets(&events), vec![0, 50, 600]);

    let mut collapsing = vec![
        stamped(MacroEvent::delay(500), 0),
        MacroEvent::key(8, true),
        stamped(MacroEvent::key(4, false), 400),
    ];
    assert_eq!(delete_event(&mut collapsing, 2), Ok(()));
    assert!(collapsing.iter().all(|event| event.timestamp == 0));
    assert_eq!(collapsing[0].extra_data, 0);
    assert_eq!(plan_offsets(&collapsing), vec![0, 0]);
    assert_eq!(delete_event(&mut collapsing, 5), Err(IntervalError::MissingEvent));
}

#[test]
fn append_key_event_places_timestamped_events_at_the_end() {
    let mut events = vec![stamped(MacroEvent::key(8, true), 0), stamped(MacroEvent::key(8, false), 400)];
    assert_eq!(append_key_event(&mut events, 4, true), 2);
    assert_eq!(events[2], stamped(MacroEvent::key(4, true), 400));
    let mut sequential = hold_events();
    assert_eq!(append_key_event(&mut sequential, 4, false), 3);
    assert_eq!(sequential[3], MacroEvent::key(4, false));
    assert_eq!(sequential[3].timestamp, 0);
}

#[test]
fn append_key_event_after_trailing_delay_uses_end_offset() {
    let mut events = vec![
        stamped(MacroEvent::key(8, true), 0),
        stamped(MacroEvent::delay(100), 100),
    ];
    assert_eq!(plan_offsets(&events), vec![0, 100]);
    assert_eq!(append_key_event(&mut events, 4, true), 2);
    assert_eq!(events[2], stamped(MacroEvent::key(4, true), 100));
    assert_eq!(plan_offsets(&events), vec![0, 100, 100]);
}

#[test]
fn trigger_picker_resets_direction_when_reassigning_a_binding() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let mut file = sample_file();
    file.bindings[0]
        .trigger_data
        .as_key_mut()
        .unwrap()
        .direction = -1;
    write_profile(&dir, "sample.json", &file);
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");

    assert!(ws.choose_trigger(92));
    let binding = ws.selected_binding().unwrap();
    assert_eq!(binding.trigger_data, TriggerData::key(92));
    assert_eq!(binding.trigger_data.as_key().unwrap().direction, 1);
    assert!(status_text(&ws).contains("Keypad 4 (press)"));
}

#[test]
fn insert_delay_overflow_leaves_events_unchanged() {
    let mut events = vec![
        stamped(MacroEvent::key(8, true), u32::MAX - 10),
        stamped(MacroEvent::key(8, false), u32::MAX - 10),
    ];
    let original = events.clone();
    assert_eq!(
        insert_delay_after(&mut events, Some(0), 100),
        Err(IntervalError::TimestampOverflow)
    );
    assert_eq!(events, original);
}

#[test]
fn workspace_move_and_delete_selected_events_update_order() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(hold_events()));
    let mut ws = loaded(&dir);

    assert!(!ws.delete_selected_event());
    assert!(matches!(ws.status, Status::Error(_)), "no selection is an error");
    assert!(!ws.dirty());

    ws.select_event(0);
    assert!(ws.move_selected_event(1));
    assert_eq!(ws.selected_event, Some(1));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events[0].event_type, EventType::Delay);
    assert_eq!(events[1], MacroEvent::key(8, true));
    assert!(ws.dirty());
    assert!(status_text(&ws).contains("moved event right"));

    assert!(ws.move_selected_event(-1));
    assert_eq!(ws.selected_event, Some(0));
    assert_eq!(ws.selected().unwrap().events, hold_events());

    assert!(ws.delete_selected_event());
    assert_eq!(ws.selected_event, Some(0));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], MacroEvent::delay(400));
    assert_eq!(events[1], MacroEvent::key(8, false));
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events.len(), 2);

    ws.select_event(1);
    assert!(!ws.move_selected_event(1), "last event cannot move right");
    assert!(status_text(&ws).contains("already at the right end"));
    ws.select_event(0);
    assert!(!ws.move_selected_event(-1), "first event cannot move left");
}

#[test]
fn unknown_trigger_or_event_usage_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");

    assert!(!ws.choose_trigger(0), "zero usage is not a real trigger");
    assert_eq!(ws.selected_binding().unwrap().trigger_data.as_key().unwrap().hid_code, 62);
    assert!(!ws.dirty());
    assert!(matches!(ws.status, Status::Error(_)));

    assert!(ws.new_draft());
    assert!(!ws.choose_trigger(0));
    assert!(!ws.insert_key(0, true));
    assert_eq!(ws.selected_draft().unwrap().trigger, None);
    assert!(ws.selected_draft().unwrap().events.is_empty());
}

#[test]
fn insert_delay_into_timestamped_hold_preserves_following_gap() {
    let events = vec![
        MacroEvent::key(8, true),
        stamped(MacroEvent::key(8, false), 400),
    ];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "hold.json", &single_macro_file(events));
    let mut ws = loaded(&dir);
    ws.select_event(0);
    assert!(ws.insert_delay());
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|event| event.timestamp).collect::<Vec<_>>(),
        vec![0, 100, 500]
    );
    assert_eq!(events[1].event_type, EventType::Delay);
    assert_eq!(events[1].extra_data, DEFAULT_DELAY_MS);
    assert_eq!(effective_gap_ms(&events, 1), Some(100));
    assert_eq!(effective_gap_ms(&events, 2), Some(400));
    assert_eq!(plan_offsets(&events), vec![0, 100, 500]);

    assert_eq!(ws.set_interval_ms("m-1", 1, 200), Ok(true));
    let events = ws.selected().unwrap().events.clone();
    assert_eq!(
        events.iter().map(|event| event.timestamp).collect::<Vec<_>>(),
        vec![0, 200, 600]
    );
    assert_eq!(events[1].extra_data, 200);
    assert_eq!(effective_gap_ms(&events, 1), Some(200));
    assert_eq!(effective_gap_ms(&events, 2), Some(400));
    assert_eq!(plan_offsets(&events), vec![0, 200, 600]);
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("hold.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    let saved_events = &saved.macro_by_id("m-1").unwrap().events;
    assert_eq!(plan_offsets(saved_events), vec![0, 200, 600]);
}

#[test]
fn trigger_picker_only_mutates_the_displayed_custom_action_binding() {
    let mut file = sample_file();
    let transparent = Binding {
        binding_type: binding_types::TRANSPARENT_MACRO.to_string(),
        id: Some("transparent-m-1".to_string()),
        config_id: None,
        macro_id: Some("m-1".to_string()),
        trigger_data: TriggerData::key(30),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    };
    file.bindings.insert(0, transparent);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &file);
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    assert_eq!(ws.selected_binding().unwrap().trigger_data.as_key().unwrap().hid_code, 62);

    assert!(ws.choose_trigger(92));
    let bindings = &ws.open().unwrap().file.bindings;
    assert_eq!(bindings[0].trigger_data.as_key().unwrap().hid_code, 30, "transparent binding is untouched");
    assert_eq!(bindings[1].trigger_data.as_key().unwrap().hid_code, 92, "customAction binding updates");
    assert_eq!(ws.selected_binding().unwrap().trigger_data.as_key().unwrap().hid_code, 92);
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert_eq!(saved.bindings[0].trigger_data.as_key().unwrap().hid_code, 30);
    assert_eq!(saved.bindings[1].trigger_data.as_key().unwrap().hid_code, 92);
}

fn external_add_hold(dir: &Path, file_name: &str, trigger_hid: u16, macro_id: &str) {
    let path = dir.join(file_name);
    let lock_path = dir.join(format!(".{file_name}.lock"));
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let mut file: ProfileFile = serde_json::from_str(&text).unwrap();
    file.macros.push(Macro {
        id: macro_id.to_string(),
        name: format!("hold {macro_id}"),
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
        id: Some(format!("trig-{macro_id}")),
        config_id: None,
        macro_id: Some(macro_id.to_string()),
        trigger_data: TriggerData::key(trigger_hid),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    });
    file.validate().unwrap();
    let tmp = dir.join(format!(".{file_name}.{}.part", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(&file).unwrap()).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    drop(lock);
    let _ = std::fs::remove_file(&lock_path);
}

fn open_sample() -> (tempfile::TempDir, std::path::PathBuf, Workspace) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    (tmp, dir, ws)
}

#[test]
fn stale_save_is_blocked_preserving_dirty_edits_and_external_update() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    assert!(ws.dirty());

    external_add_hold(&dir, "sample.json", 64, "hold-KEY_F5");
    let disk_after_external = std::fs::read(dir.join("sample.json")).unwrap();

    let err = ws.save_open_profile().unwrap_err();
    assert!(err.to_string().contains("changed on disk"), "{err:#}");
    assert_eq!(
        std::fs::read(dir.join("sample.json")).unwrap(),
        disk_after_external,
        "failed save must leave the external update untouched"
    );
    assert!(ws.dirty(), "local edits stay dirty after a conflict");
    assert_eq!(
        ws.selected().unwrap().events[2].extra_data,
        250,
        "local edit stays in memory"
    );
    let conflict = ws.save_conflict().expect("conflict shown for the open profile");
    assert_eq!(conflict.kind, SaveConflictKind::ChangedOnDisk);
    assert_eq!(conflict.file_name, "sample.json");
    assert!(status_text(&ws).contains("changed on disk"));
    let disk: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert!(disk.macro_by_id("hold-KEY_F5").is_some());
    assert_eq!(disk.macro_by_id("m-1").unwrap().events[2].extra_data, 120);
}

#[test]
fn clean_save_blocks_when_disk_changed_so_external_update_is_not_clobbered() {
    let (_tmp, dir, mut ws) = open_sample();
    assert!(!ws.dirty());
    external_add_hold(&dir, "sample.json", 64, "hold-KEY_F5");
    let disk_after_external = std::fs::read(dir.join("sample.json")).unwrap();

    let err = ws.save_open_profile().unwrap_err();
    assert!(err.to_string().contains("changed on disk"), "{err:#}");
    assert_eq!(
        std::fs::read(dir.join("sample.json")).unwrap(),
        disk_after_external
    );
    assert_eq!(
        ws.save_conflict().map(|conflict| conflict.kind),
        Some(SaveConflictKind::ChangedOnDisk)
    );
    assert!(!ws.dirty());
}

#[test]
fn reload_open_profile_accepts_disk_version_and_clears_conflict() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    external_add_hold(&dir, "sample.json", 64, "hold-KEY_F5");
    assert!(ws.save_open_profile().is_err());

    assert!(ws.reload_open_profile());
    assert_eq!(ws.save_conflict(), None);
    assert!(!ws.dirty());
    assert!(status_text(&ws).contains("Reloaded"));
    assert_eq!(
        ws.selected().unwrap().events[2].extra_data,
        120,
        "reload brings back the disk version"
    );
    assert!(ws.open().unwrap().file.macro_by_id("hold-KEY_F5").is_some());
    assert_eq!(ws.selected_macro.as_deref(), Some("m-1"));

    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert!(saved.macro_by_id("hold-KEY_F5").is_some());
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
}

#[test]
fn overwrite_open_profile_writes_local_edits_then_continues_cleanly() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    external_add_hold(&dir, "sample.json", 64, "hold-KEY_F5");
    assert!(ws.save_open_profile().is_err());

    ws.overwrite_open_profile().unwrap();
    assert_eq!(ws.save_conflict(), None);
    assert!(!ws.dirty());
    assert!(status_text(&ws).contains("Saved"));
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
    assert!(saved.macro_by_id("hold-KEY_F5").is_none());

    assert_eq!(ws.set_interval_ms("m-1", 2, 300), Ok(true));
    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 300);
}

#[test]
fn removed_profile_file_is_a_conflict_that_reload_handles() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "a.json", &sample_file());
    let mut other = sample_file();
    other.profile.name = "other".to_string();
    write_profile(&dir, "b.json", &other);
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("a.json");
    ws.select_macro("m-1");
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    std::fs::remove_file(dir.join("a.json")).unwrap();

    let err = ws.save_open_profile().unwrap_err();
    assert!(err.to_string().contains("removed from disk"), "{err:#}");
    assert_eq!(
        ws.save_conflict().map(|conflict| conflict.kind),
        Some(SaveConflictKind::RemovedFromDisk)
    );
    assert!(!dir.join("a.json").exists());
    assert!(ws.dirty());

    assert!(ws.reload_open_profile());
    assert_eq!(ws.save_conflict(), None);
    assert!(!ws.dirty());
    assert_eq!(
        ws.profiles
            .iter()
            .map(|doc| doc.file_name.as_str())
            .collect::<Vec<_>>(),
        vec!["b.json"]
    );
    assert_eq!(ws.open_profile.as_deref(), Some("b.json"));
}

#[test]
fn removed_profile_overwrite_recreates_the_file() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    std::fs::remove_file(dir.join("sample.json")).unwrap();
    assert!(ws.save_open_profile().is_err());
    assert_eq!(
        ws.save_conflict().map(|conflict| conflict.kind),
        Some(SaveConflictKind::RemovedFromDisk)
    );

    ws.overwrite_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
    assert_eq!(ws.save_conflict(), None);
    assert!(!ws.dirty());
}

#[test]
fn two_workspace_sessions_block_each_others_stale_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &sample_file());
    let mut first = Workspace::new();
    first.load_dir(&dir);
    first.select_profile("sample.json");
    first.select_macro("m-1");
    let mut second = Workspace::new();
    second.load_dir(&dir);
    second.select_profile("sample.json");
    second.select_macro("m-1");

    assert_eq!(first.set_interval_ms("m-1", 2, 250), Ok(true));
    second.add_app_rule("/usr/bin/bar".to_string());
    second.save_open_profile().unwrap();
    let second_bytes = std::fs::read(dir.join("sample.json")).unwrap();

    assert!(first.save_open_profile().is_err());
    assert_eq!(std::fs::read(dir.join("sample.json")).unwrap(), second_bytes);
    assert!(first.dirty());
    assert_eq!(first.selected().unwrap().events[2].extra_data, 250);

    first.overwrite_open_profile().unwrap();
    let first_bytes = std::fs::read(dir.join("sample.json")).unwrap();
    let first_version: ProfileFile = serde_json::from_slice(&first_bytes).unwrap();
    assert_eq!(first_version.macro_by_id("m-1").unwrap().events[2].extra_data, 250);

    second.add_app_rule("/usr/bin/baz".to_string());
    assert!(second.save_open_profile().is_err());
    assert_eq!(
        std::fs::read(dir.join("sample.json")).unwrap(),
        first_bytes,
        "the second session cannot overwrite the first session's saved version"
    );
    assert!(second.dirty());
    assert!(second.open().unwrap().file.profile.apps.contains(&"/usr/bin/baz".to_string()));
}

#[test]
fn save_waits_for_the_cooperating_profile_lock() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    let lock_path = dir.join(".sample.json.lock");
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .unwrap();

    let handle = std::thread::spawn(move || {
        let result = ws.save_open_profile();
        (result, ws)
    });
    std::thread::sleep(std::time::Duration::from_millis(120));
    let before_release: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert_eq!(
        before_release.macro_by_id("m-1").unwrap().events[2].extra_data,
        120,
        "save must wait while another writer holds the profile lock"
    );

    drop(held);
    let _ = std::fs::remove_file(&lock_path);
    let (result, ws) = handle.join().unwrap();
    result.unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
    assert!(!ws.dirty());
    assert!(!lock_path.exists(), "save removes its lock after writing");
}

#[test]
fn semantic_rewrite_without_content_changes_does_not_trigger_conflict() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    let text = std::fs::read_to_string(dir.join("sample.json")).unwrap();
    let parsed: ProfileFile = serde_json::from_str(&text).unwrap();
    std::fs::write(
        dir.join("sample.json"),
        format!("{}\n", serde_json::to_string_pretty(&parsed).unwrap()),
    )
    .unwrap();

    ws.save_open_profile().unwrap();
    assert_eq!(ws.save_conflict(), None);
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
}

#[cfg(unix)]
#[test]
fn symlinked_profile_saves_target_and_preserves_link_and_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let target_dir = tmp.path().join("dotfiles");
    std::fs::create_dir_all(&dir).unwrap();
    write_profile(&target_dir, "sample.json", &sample_file());
    let target = target_dir.join("sample.json");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&target, dir.join("sample.json")).unwrap();

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    ws.save_open_profile().unwrap();

    let link = dir.join("sample.json");
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(!target_dir.join(".sample.json.lock").exists());
    assert!(!dir.join(".sample.json.lock").exists());

    external_add_hold(&target_dir, "sample.json", 64, "hold-KEY_F5");
    let external_bytes = std::fs::read(&target).unwrap();
    assert!(ws.save_open_profile().is_err());
    assert_eq!(std::fs::read(&target).unwrap(), external_bytes);
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
}

#[cfg(unix)]
#[test]
fn symlinked_profile_save_locks_the_profile_path_macro_mcp_uses() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    let target_dir = tmp.path().join("dotfiles");
    std::fs::create_dir_all(&dir).unwrap();
    write_profile(&target_dir, "sample.json", &sample_file());
    let target = target_dir.join("sample.json");
    std::os::unix::fs::symlink(&target, dir.join("sample.json")).unwrap();

    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));

    let lock_path = dir.join(".sample.json.lock");
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .unwrap();
    let handle = std::thread::spawn(move || {
        let result = ws.save_open_profile();
        (result, ws)
    });
    std::thread::sleep(std::time::Duration::from_millis(120));
    let before: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(
        before.macro_by_id("m-1").unwrap().events[2].extra_data,
        120,
        "save must wait on the profile-path lock that macro-mcp uses"
    );

    drop(held);
    let _ = std::fs::remove_file(&lock_path);
    let (result, ws) = handle.join().unwrap();
    result.unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
    assert!(!ws.dirty());
    assert!(!dir.join(".sample.json.lock").exists());
    assert!(!target_dir.join(".sample.json.lock").exists());
    assert!(std::fs::symlink_metadata(dir.join("sample.json"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg(unix)]
#[test]
fn save_preserves_existing_profile_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let (_tmp, dir, mut ws) = open_sample();
    let path = dir.join("sample.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    ws.save_open_profile().unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(ws.set_interval_ms("m-1", 2, 300), Ok(true));
    ws.save_open_profile().unwrap();
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn reload_open_profile_keeps_edits_and_conflict_when_disk_json_is_invalid() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    external_add_hold(&dir, "sample.json", 64, "hold-KEY_F5");
    assert!(ws.save_open_profile().is_err());
    std::fs::write(dir.join("sample.json"), "{not json").unwrap();

    assert!(!ws.reload_open_profile());
    assert!(ws.save_conflict().is_some());
    assert!(ws.dirty());
    assert_eq!(ws.selected().unwrap().events[2].extra_data, 250);
    assert!(status_text(&ws).contains("cannot reload"), "{}", status_text(&ws));

    ws.overwrite_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    saved.validate().unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
}

#[cfg(unix)]
#[test]
fn reload_open_profile_reports_inaccessible_directory_without_dropping_doc() {
    use std::os::unix::fs::PermissionsExt;

    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    external_add_hold(&dir, "sample.json", 64, "hold-KEY_F5");
    assert!(ws.save_open_profile().is_err());
    let permissions = std::fs::metadata(&dir).unwrap().permissions();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_to_string(dir.join("sample.json")).is_ok() {
        std::fs::set_permissions(&dir, permissions).unwrap();
        return;
    }

    let reloaded = ws.reload_open_profile();
    std::fs::set_permissions(&dir, permissions).unwrap();
    assert!(!reloaded);
    assert!(ws.save_conflict().is_some());
    assert!(ws.dirty());
    assert_eq!(ws.selected().unwrap().events[2].extra_data, 250);
    assert!(status_text(&ws).contains("cannot reload"), "{}", status_text(&ws));
}

#[test]
fn save_breaks_a_stale_profile_lock() {
    let (_tmp, dir, mut ws) = open_sample();
    assert_eq!(ws.set_interval_ms("m-1", 2, 250), Ok(true));
    let lock_path = dir.join(".sample.json.lock");
    std::fs::write(&lock_path, "").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(&lock_path)
        .unwrap()
        .set_modified(old)
        .unwrap();

    ws.save_open_profile().unwrap();
    let saved: ProfileFile =
        serde_json::from_str(&std::fs::read_to_string(dir.join("sample.json")).unwrap()).unwrap();
    assert_eq!(saved.macro_by_id("m-1").unwrap().events[2].extra_data, 250);
    assert!(!lock_path.exists());
}

#[test]
fn tap_hold_target_macro_displays_trigger_and_blocks_trigger_replacement() {
    let mut file = sample_file();
    file.macros.push(Macro {
        id: "m-target".to_string(),
        name: "target".to_string(),
        events: vec![MacroEvent::key(41, true), MacroEvent::key(41, false)],
        recording_options: None,
        cloud_last_updated_at: String::new(),
        is_deleted: 0,
        is_new: 0,
    });
    file.bindings[0] = Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some("b-caps".to_string()),
        config_id: None,
        macro_id: None,
        trigger_data: serde_json::from_str(
            r#"{"kind":"tap_hold","hidCode":57,"page":1,"type":2,"tapping_term_ms":400,"tap":{"macro_id":"m-target"},"hold":{"hidCode":224,"page":1,"type":2}}"#,
        )
        .unwrap(),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    };
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &file);
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-target");

    assert!(ws.selected_binding().is_some());
    assert_eq!(
        human_trigger(&ws.selected_trigger().unwrap(), &ws.keymap),
        "Caps Lock (tap-hold 400ms)"
    );
    assert!(!ws.begin_picker(PickerKind::Trigger));
    assert!(status_text(&ws).contains("not editable"));
    assert!(!ws.choose_trigger(92));
    assert!(status_text(&ws).contains("not editable"));
    assert!(matches!(
        ws.selected_trigger().unwrap(),
        TriggerData::TapHold(_)
    ));
    assert!(!ws.dirty());

    ws.set_direction("m-target", -1);
    assert!(matches!(ws.status, Status::Error(_)));
    assert!(status_text(&ws).contains("playback"));
    assert!(!ws.dirty());
    assert_eq!(
        ws.selected_binding().unwrap().playback_options_data.direction,
        1
    );
}

#[test]
fn studio_edits_plain_binding_when_tap_hold_binding_shares_the_macro() {
    let mut file = sample_file();
    let tap_hold = Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some("b-caps".to_string()),
        config_id: None,
        macro_id: None,
        trigger_data: serde_json::from_str(
            r#"{"kind":"tap_hold","hidCode":57,"page":1,"type":2,"tapping_term_ms":400,"tap":{"macro_id":"m-1"},"hold":{"hidCode":224,"page":1,"type":2}}"#,
        )
        .unwrap(),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    };
    let plain = Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some("b-f5".to_string()),
        config_id: None,
        macro_id: Some("m-1".to_string()),
        trigger_data: TriggerData::key(62),
        device: None,
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    };
    file.bindings = vec![tap_hold, plain];
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "sample.json", &file);
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    ws.select_profile("sample.json");
    ws.select_macro("m-1");

    assert_eq!(ws.selected_binding().unwrap().id.as_deref(), Some("b-f5"));
    assert_eq!(
        human_trigger(&ws.selected_trigger().unwrap(), &ws.keymap),
        "F5 (press)"
    );
    assert!(ws.begin_picker(PickerKind::Trigger));
    assert!(ws.choose_trigger(92));
    let bindings = &ws.open().unwrap().file.bindings;
    assert!(matches!(bindings[0].trigger_data, TriggerData::TapHold(_)));
    assert_eq!(bindings[1].trigger_data.as_key().unwrap().hid_code, 92);

    ws.set_direction("m-1", -1);
    let bindings = &ws.open().unwrap().file.bindings;
    assert_eq!(bindings[0].playback_options_data.direction, 1);
    assert_eq!(bindings[1].playback_options_data.direction, -1);
}
