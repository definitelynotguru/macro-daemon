use std::path::{Path, PathBuf};

use macro_daemon::config::{
    binding_types, Binding, Macro, MacroEvent, PlaybackOptions, ProfileFile, ProfileMeta,
    TriggerData,
};
use macro_studio::editor::{handle_shortcut, select_opening, view};
use macro_studio::workspace::{filter_entries, MacroEntry, Status, Workspace};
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

fn tap(code: u16) -> Vec<MacroEvent> {
    vec![press(code), release(code)]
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
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
        device: None,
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

fn search_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(
        &dir,
        "alpha.json",
        &profile(
            "Design Suite",
            vec![
                (macro_def("m-hold", "hold-e", hold(400)), 92),
                (macro_def("m-paste", "paste-workflow", tap(25)), 71),
            ],
        ),
    );
    write_profile(
        &dir,
        "beta.json",
        &profile(
            "Browser",
            vec![
                (macro_def("m-paste", "paste-workflow", tap(25)), 71),
                (macro_def("m-palette", "open-palette", hold(300)), 72),
            ],
        ),
    );
    write_profile(
        &dir,
        "gamma.json",
        &profile(
            "Gaming",
            vec![(macro_def("m-burst", "wheel-burst", tap(62)), 62)],
        ),
    );
    (tmp, dir)
}

fn empty_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    write_profile(&dir, "empty.json", &profile("Empty", Vec::new()));
    (tmp, dir)
}

const LARGE_PROFILES: usize = 10;
const LARGE_PER_PROFILE: usize = 30;
const LARGE_TOTAL: usize = LARGE_PROFILES * LARGE_PER_PROFILE;

fn large_library_fixture() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    for profile_index in 0..LARGE_PROFILES {
        let mut entries = Vec::with_capacity(LARGE_PER_PROFILE);
        for index in 0..LARGE_PER_PROFILE {
            let name = match index {
                0 => format!("00-anchor-hold-{profile_index:02}"),
                1 => format!("01-shared-search-{profile_index:02}"),
                _ => format!("{index:02}-action-{profile_index:02}"),
            };
            let id = format!("m-{profile_index:02}-{index:02}");
            entries.push((macro_def(&id, &name, hold(400)), 4 + index as u16));
        }
        write_profile(
            &dir,
            &format!("library-{profile_index:02}.json"),
            &profile(&format!("Studio {profile_index:02}"), entries),
        );
    }
    (tmp, dir)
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

fn press_command(rt: &mut Runtime<Workspace>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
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

fn text_of(rt: &Runtime<Workspace>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .and_then(|e| e.text)
}

fn row_keys(rt: &Runtime<Workspace>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key)
        .filter(|key| key.starts_with("row/"))
        .collect()
}

fn assert_rows_laid_out(rt: &Runtime<Workspace>) {
    let rows: Vec<(String, [f32; 4])> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let key = e.key.filter(|key| key.starts_with("row/"))?;
            Some((key, e.rect))
        })
        .collect();
    assert!(!rows.is_empty());
    for pair in rows.windows(2) {
        let (prev_key, prev) = &pair[0];
        let (next_key, next) = &pair[1];
        assert!(
            next[1] >= prev[1] + prev[3] - 0.01,
            "{next_key} overlaps {prev_key}: {prev:?} then {next:?}"
        );
    }
}

fn status_text(rt: &Runtime<Workspace>) -> String {
    match &rt.state.status {
        Status::Info(text) | Status::Error(text) => text.clone(),
        Status::Idle => String::new(),
    }
}

fn search_focused(rt: &Runtime<Workspace>) -> bool {
    textbox(rt, "macro-search").is_some_and(|(_, focused)| focused)
}

fn blur_to_canvas(rt: &mut Runtime<Workspace>) {
    let canvas = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("canvas") && !e.exiting)
        .expect("canvas")
        .rect;
    click_at(rt, (canvas[0] + canvas[2] - 12.0, canvas[1] + canvas[3] - 12.0));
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

fn edit_hold_delay(rt: &mut Runtime<Workspace>, value: &str) {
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
    click(rt, &option_key);
    assert!(rt.state.picker.is_none(), "choosing a key closes the picker");
}

#[test]
fn filter_entries_matches_name_profile_and_file_case_insensitively() {
    let (_tmp, dir) = search_fixture();
    let mut ws = Workspace::new();
    ws.load_dir(&dir);
    let entries = ws.entries();
    assert_eq!(entries.len(), 5);
    assert!(entries
        .iter()
        .any(|entry| entry.file_name == "alpha.json" && entry.profile_name == "Design Suite"));
    assert!(entries
        .iter()
        .any(|entry| entry.file_name == "beta.json" && entry.profile_name == "Browser"));

    let ids = |query: &str| -> Vec<(String, String)> {
        filter_entries(&entries, query)
            .into_iter()
            .map(|entry| (entry.file_name, entry.id))
            .collect()
    };
    assert_eq!(ids("").len(), 5);
    assert_eq!(ids("   \t ").len(), 5);
    assert_eq!(
        ids("paste"),
        vec![
            ("alpha.json".to_string(), "m-paste".to_string()),
            ("beta.json".to_string(), "m-paste".to_string()),
        ]
    );
    assert_eq!(ids("PALETTE"), vec![("beta.json".to_string(), "m-palette".to_string())]);
    assert_eq!(
        ids("DESIGN suite"),
        vec![
            ("alpha.json".to_string(), "m-hold".to_string()),
            ("alpha.json".to_string(), "m-paste".to_string()),
        ]
    );
    assert_eq!(
        ids("alpha"),
        vec![
            ("alpha.json".to_string(), "m-hold".to_string()),
            ("alpha.json".to_string(), "m-paste".to_string()),
        ]
    );
    assert_eq!(
        ids("alpha.json"),
        vec![
            ("alpha.json".to_string(), "m-hold".to_string()),
            ("alpha.json".to_string(), "m-paste".to_string()),
        ]
    );
    assert_eq!(
        ids("ALPHA.JSON"),
        vec![
            ("alpha.json".to_string(), "m-hold".to_string()),
            ("alpha.json".to_string(), "m-paste".to_string()),
        ]
    );
    let dotted = vec![
        MacroEntry {
            file_name: "a.json.json".to_string(),
            profile_name: "Dot".to_string(),
            id: "m-dot".to_string(),
            name: "dot-macro".to_string(),
        },
        MacroEntry {
            file_name: "plain.json".to_string(),
            profile_name: "Plain".to_string(),
            id: "m-plain".to_string(),
            name: "plain-macro".to_string(),
        },
    ];
    let dotted_files = |query: &str| -> Vec<String> {
        filter_entries(&dotted, query)
            .into_iter()
            .map(|entry| entry.file_name)
            .collect()
    };
    assert_eq!(dotted_files("a.json"), vec!["a.json.json".to_string()]);
    assert_eq!(
        dotted_files("a.json.json"),
        vec!["a.json.json".to_string()]
    );
    assert_eq!(
        dotted_files("plain.json"),
        vec!["plain.json".to_string()]
    );
    assert_eq!(
        ids("hold e"),
        vec![("alpha.json".to_string(), "m-hold".to_string())]
    );
    assert!(ids("paste design").is_empty());
    assert!(ids("design browser").is_empty());
    assert!(ids("zzz-nothing").is_empty());
    assert_eq!(
        ids("browser"),
        vec![
            ("beta.json".to_string(), "m-palette".to_string()),
            ("beta.json".to_string(), "m-paste".to_string()),
        ]
    );
}

#[test]
fn rune_search_filters_by_name_and_profile_with_focus_and_empty_state() {
    let (_tmp, dir) = search_fixture();
    let mut rt = runtime_for(&dir);
    assert_eq!(row_keys(&rt).len(), 5);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("5"));
    assert_eq!(rt.state.open_profile.as_deref(), Some("alpha.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));
    assert!(
        texts_under(&rt, "row/alpha.json/m-hold")
            .iter()
            .any(|text| text == "Design Suite"),
        "row shows its profile: {:?}",
        texts_under(&rt, "row/alpha.json/m-hold")
    );
    let search = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("macro-search") && !e.exiting)
        .expect("search field");
    assert_eq!(search.role, "textbox");
    assert_eq!(search.label.as_deref(), Some("Search macros by name or profile"));
    assert!(!search.focused);

    press_key(&mut rt, Key::Tab);
    assert!(search_focused(&rt), "Tab reaches the search field first");
    press_key(&mut rt, Key::Escape);
    assert!(!search_focused(&rt), "Escape blurs an empty search field");

    click(&mut rt, "macro-search");
    assert!(search_focused(&rt), "clicking the field gives it focus");
    type_text(&mut rt, "browser");
    assert_eq!(
        row_keys(&rt),
        vec!["row/beta.json/m-palette", "row/beta.json/m-paste"]
    );
    assert_rows_laid_out(&rt);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("2 of 5"));
    assert_eq!(rt.state.open_profile.as_deref(), Some("alpha.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));
    assert!(
        rt.elements().iter().any(|e| e.text.as_deref() == Some("HOLD-E")),
        "center keeps the hidden selected macro open"
    );

    click(&mut rt, "macro-search-clear");
    assert_eq!(row_keys(&rt).len(), 5);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("5"));
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "");
    assert!(search_focused(&rt), "clear returns focus to the search field");
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "focused empty search hides the slash hint"
    );

    type_text(&mut rt, "hold e");
    assert_eq!(row_keys(&rt), vec!["row/alpha.json/m-hold"]);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("1 of 5"));

    press_key(&mut rt, Key::Escape);
    assert_eq!(row_keys(&rt).len(), 5);
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "");
    assert!(search_focused(&rt), "first Escape clears and keeps focus");
    press_key(&mut rt, Key::Escape);
    assert!(!search_focused(&rt), "second Escape blurs");
    type_text(&mut rt, "gaming");
    assert_eq!(row_keys(&rt).len(), 5, "unfocused typing does not filter");

    press_command(&mut rt, Key::Command('f'), primary_mods());
    assert!(search_focused(&rt), "Cmd/Ctrl+F focuses search");
    type_text(&mut rt, "gaming");
    assert_eq!(row_keys(&rt), vec!["row/gamma.json/m-burst"]);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("1 of 5"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));

    click(&mut rt, "macro-search");
    type_text(&mut rt, " no-such-macro");
    assert!(row_keys(&rt).is_empty());
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("0 of 5"));
    assert_eq!(text_of(&rt, "macro-empty-title").as_deref(), Some("No macros match"));
    assert_eq!(
        text_of(&rt, "macro-empty-query").as_deref(),
        Some("\"gaming no-such-macro\"")
    );
    assert!(text_of(&rt, "macro-empty-hint")
        .unwrap_or_default()
        .contains("Esc"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));
    assert!(
        rt.elements().iter().any(|e| e.text.as_deref() == Some("HOLD-E")),
        "empty results keep the selected macro visible in the center"
    );

    click(&mut rt, "macro-search-clear");
    assert_eq!(row_keys(&rt).len(), 5);
    let selected = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("row/alpha.json/m-hold") && !e.exiting)
        .expect("selected row");
    assert!(
        selected.fill.r > selected.fill.g && selected.fill.g > selected.fill.b,
        "selection returns orange after clearing: {:?}",
        selected.fill
    );

    press_key(&mut rt, Key::Escape);
    press_key(&mut rt, Key::Escape);
    assert!(!search_focused(&rt));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "unfocused empty search shows the slash hint"
    );
    press_key(&mut rt, Key::Text("/".to_string()));
    assert!(search_focused(&rt), "slash focuses search when not typing");
}

#[test]
fn rune_escape_clears_unfocused_search_and_focus_hides_slash_hint() {
    let (_tmp, dir) = search_fixture();
    let mut rt = runtime_for(&dir);
    assert!(!search_focused(&rt));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "empty unfocused search shows the slash hint"
    );

    press_key(&mut rt, Key::Tab);
    assert!(search_focused(&rt));
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "Tab focus hides the slash hint"
    );
    press_key(&mut rt, Key::Escape);
    assert!(!search_focused(&rt));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "blurring an empty field shows the slash hint again"
    );

    press_command(&mut rt, Key::Command('f'), primary_mods());
    assert!(search_focused(&rt));
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "Cmd/Ctrl+F hides the slash hint"
    );
    type_text(&mut rt, "browser");
    assert_eq!(
        row_keys(&rt),
        vec!["row/beta.json/m-palette", "row/beta.json/m-paste"]
    );
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));

    blur_to_canvas(&mut rt);
    assert!(!search_focused(&rt));
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "browser");
    assert_eq!(row_keys(&rt).len(), 2);

    press_key(&mut rt, Key::Escape);
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "");
    assert_eq!(row_keys(&rt).len(), 5);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("5"));
    assert!(!search_focused(&rt), "Escape clears without stealing focus");
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("macro-search-hint") && !e.exiting),
        "cleared unfocused search shows the slash hint"
    );
}

#[test]
fn rune_revert_clears_active_search_and_restores_rows() {
    let (_tmp, dir) = search_fixture();
    let mut rt = runtime_for(&dir);
    click(&mut rt, "macro-search");
    type_text(&mut rt, "browser");
    assert_eq!(row_keys(&rt).len(), 2);
    edit_hold_delay(&mut rt, "250");
    assert!(rt.state.dirty());

    click(&mut rt, "revert");
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "");
    assert!(!search_focused(&rt));
    assert_eq!(row_keys(&rt).len(), 5);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("5"));
    assert_eq!(status_text(&rt), "reverted");
    assert!(!rt.state.dirty());
    assert_eq!(rt.state.open_profile.as_deref(), Some("alpha.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.can_undo());
}

#[test]
fn rune_empty_library_shows_a_clear_empty_state() {
    let (_tmp, dir) = empty_fixture();
    let rt = runtime_for(&dir);
    assert!(row_keys(&rt).is_empty());
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("0"));
    assert_eq!(text_of(&rt, "macro-empty-title").as_deref(), Some("No macros yet"));
    assert_eq!(
        text_of(&rt, "macro-empty-hint").as_deref(),
        Some("Use + NEW to create one.")
    );
}

#[test]
fn rune_search_preserves_unsaved_edits_selection_history_and_draft() {
    let (_tmp, dir) = search_fixture();
    let mut rt = runtime_for(&dir);
    edit_hold_delay(&mut rt, "250");
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());

    press_command(&mut rt, Key::Command('f'), primary_mods());
    type_text(&mut rt, "browser");
    assert_eq!(row_keys(&rt).len(), 2);
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());

    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    assert!(rt.state.can_redo());
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "browser");
    assert_eq!(
        row_keys(&rt),
        vec!["row/beta.json/m-palette", "row/beta.json/m-paste"],
        "filter survives toolbar undo"
    );
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-hold"));

    click(&mut rt, "redo");
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "browser");

    click(&mut rt, "row/beta.json/m-paste");
    assert_eq!(rt.state.open_profile.as_deref(), Some("beta.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-paste"));
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "browser");
    assert!(
        rt.state.dirty(),
        "switching macros while filtered keeps alpha.json dirty"
    );

    click(&mut rt, "macro-search-clear");
    click(&mut rt, "row/alpha.json/m-hold");
    assert_eq!(
        rt.state.open_profile.as_deref(),
        Some("alpha.json"),
        "clicking the alpha row switches back to alpha"
    );
    assert_eq!(
        rt.state.selected_macro.as_deref(),
        Some("m-hold"),
        "clicking the alpha row selects m-hold"
    );
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.can_undo());
    assert!(rt.state.dirty());
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    click(&mut rt, "redo");
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());

    click(&mut rt, "new");
    assert!(rt.state.draft.is_some());
    pick_key(&mut rt, "add-press", "e", 8);
    let draft_id = rt.state.draft.as_ref().unwrap().id.clone();
    assert_eq!(rt.state.draft.as_ref().unwrap().events, vec![press(8)]);

    press_command(&mut rt, Key::Command('f'), primary_mods());
    type_text(&mut rt, "browser");
    assert_eq!(row_keys(&rt).len(), 2);
    assert_eq!(rt.state.selected_macro.as_deref(), Some(draft_id.as_str()));
    assert_eq!(rt.state.draft.as_ref().unwrap().events, vec![press(8)]);
    assert!(rt.state.dirty());
    assert!(rt.elements().iter().any(|e| e.text.as_deref() == Some("DRAFT")));

    press_key(&mut rt, Key::Escape);
    assert_eq!(row_keys(&rt).len(), 5);
    assert!(rt.state.draft.is_some());
    assert_eq!(rt.state.draft.as_ref().unwrap().events, vec![press(8)]);
    assert!(rt.state.dirty());
}

#[test]
fn rune_search_shortcuts_do_not_touch_timeline_history_while_typing() {
    let (_tmp, dir) = search_fixture();
    let mut rt = runtime_for(&dir);
    edit_hold_delay(&mut rt, "250");
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());

    press_command(&mut rt, Key::Command('f'), primary_mods());
    assert!(search_focused(&rt));
    press_command(&mut rt, Key::Command('z'), primary_mods());
    assert_eq!(
        rt.state.selected().unwrap().events,
        hold(250),
        "empty focused search must not pass Cmd+Z through to timeline undo"
    );
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());
    assert!(!rt.state.can_redo());

    type_text(&mut rt, "alpha");
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "alpha");
    press_command(&mut rt, Key::Command('z'), primary_mods());
    press_command(
        &mut rt,
        Key::Command('z'),
        Mods {
            shift: true,
            ..primary_mods()
        },
    );
    press_command(&mut rt, Key::Command('y'), primary_mods());
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());
    assert!(!rt.state.can_redo());
    assert_ne!(status_text(&rt), "undid last edit");

    blur_to_canvas(&mut rt);
    assert!(!search_focused(&rt));
    press_command(&mut rt, Key::Command('z'), primary_mods());
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    assert_eq!(status_text(&rt), "undid last edit");

    click(&mut rt, "delay-1");
    assert!(rt.state.interval_edit.is_some());
    press_command(&mut rt, Key::Command('f'), primary_mods());
    assert!(rt.state.interval_edit.is_some());
    assert_eq!(
        textbox(&rt, "delay-1-input").map(|(_, focused)| focused),
        Some(true),
        "Cmd/Ctrl+F leaves the interval field focused"
    );
    press_key(&mut rt, Key::Escape);
    assert!(rt.state.interval_edit.is_none());

    click(&mut rt, "add-press");
    assert!(rt.state.picker.is_some());
    press_command(&mut rt, Key::Command('f'), primary_mods());
    assert!(rt.state.picker.is_some());
    assert_eq!(
        textbox(&rt, "picker-input").map(|(_, focused)| focused),
        Some(true),
        "Cmd/Ctrl+F leaves the key picker focused"
    );
    click(&mut rt, "picker-cancel");
    assert!(rt.state.picker.is_none());
}

#[test]
fn rune_search_and_shortcuts_do_not_interfere_with_recording() {
    let (_tmp, dir) = search_fixture();
    let mut rt = runtime_for(&dir);
    assert_eq!(rt.state.selected().unwrap().events, hold(400));

    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    press_command(&mut rt, Key::Command('f'), primary_mods());
    assert!(
        rt.state.recording.is_some(),
        "Cmd/Ctrl+F must not steal focus from an active take"
    );
    assert!(!search_focused(&rt));

    send_key(&mut rt, PhysicalKeyCode::KeyE, true, 0.0);
    rt.frame(0.25);
    send_key(&mut rt, PhysicalKeyCode::KeyE, false, 0.0);
    assert_eq!(rt.state.recording.as_ref().unwrap().capture.key_count(), 2);

    click(&mut rt, "macro-search");
    assert!(rt.state.recording.is_none(), "focusing search ends the take");
    assert!(search_focused(&rt));
    assert_eq!(rt.state.selected().unwrap().events, hold(250));
    assert!(rt.state.dirty());
    assert!(rt.state.can_undo());

    type_text(&mut rt, "browser");
    assert_eq!(
        row_keys(&rt),
        vec!["row/beta.json/m-palette", "row/beta.json/m-paste"]
    );
    assert_eq!(
        rt.state.selected().unwrap().events,
        hold(250),
        "typing in search never adds events or alters the take"
    );
    assert!(rt.state.can_undo());
    assert!(rt.state.dirty());

    press_command(&mut rt, Key::Command('z'), primary_mods());
    assert_eq!(
        rt.state.selected().unwrap().events,
        hold(250),
        "search shortcut must not undo a kept take"
    );
    assert!(rt.state.can_undo());

    blur_to_canvas(&mut rt);
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
    assert!(!rt.state.dirty());
    assert!(rt.state.can_redo());

    if textbox(&rt, "macro-search").unwrap().0.is_empty() {
        click(&mut rt, "macro-search");
    } else {
        click(&mut rt, "macro-search-clear");
    }
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "");
    type_text(&mut rt, "alpha");
    assert_eq!(textbox(&rt, "macro-search").unwrap().0, "alpha");
    click(&mut rt, "record");
    assert!(rt.state.recording.is_some());
    send_key(&mut rt, PhysicalKeyCode::KeyF, true, 0.0);
    rt.frame(0.1);
    send_key(&mut rt, PhysicalKeyCode::KeyF, false, 0.0);
    click(&mut rt, "stop-recording");
    assert!(rt.state.recording.is_none());
    assert_eq!(
        rt.state.selected().unwrap().events,
        vec![press(9), delay(100), release(9)]
    );
    assert_eq!(
        textbox(&rt, "macro-search").unwrap().0,
        "alpha",
        "recording leaves the active filter query alone"
    );
    assert!(rt.state.can_undo());
    click(&mut rt, "undo");
    assert_eq!(rt.state.selected().unwrap().events, hold(400));
}

#[test]
fn rune_large_library_filters_by_name_and_profile_and_keeps_selection() {
    let (_tmp, dir) = large_library_fixture();
    let mut rt = runtime_for(&dir);
    assert_eq!(row_keys(&rt).len(), LARGE_TOTAL);
    assert_eq!(
        text_of(&rt, "macro-count").as_deref(),
        Some(LARGE_TOTAL.to_string().as_str())
    );
    assert_eq!(rt.state.open_profile.as_deref(), Some("library-00.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-00-00"));
    assert!(
        texts_under(&rt, "row/library-00.json/m-00-00")
            .iter()
            .any(|text| text == "Studio 00")
    );

    press_command(&mut rt, Key::Command('f'), primary_mods());
    type_text(&mut rt, "studio 07");
    let rows = row_keys(&rt);
    assert_eq!(rows.len(), LARGE_PER_PROFILE);
    assert!(rows.iter().all(|key| key.starts_with("row/library-07.json/")));
    assert_rows_laid_out(&rt);
    assert_eq!(
        text_of(&rt, "macro-count").as_deref(),
        Some(format!("{LARGE_PER_PROFILE} of {LARGE_TOTAL}").as_str())
    );
    assert_eq!(rt.state.open_profile.as_deref(), Some("library-00.json"));
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-00-00"));

    click(&mut rt, "macro-search-clear");
    type_text(&mut rt, "shared-search");
    assert_eq!(row_keys(&rt).len(), LARGE_PROFILES);
    assert_eq!(
        text_of(&rt, "macro-count").as_deref(),
        Some(format!("{LARGE_PROFILES} of {LARGE_TOTAL}").as_str())
    );

    type_text(&mut rt, " 03");
    assert_eq!(row_keys(&rt).len(), 1);
    assert!(row_keys(&rt)[0].starts_with("row/library-03.json/"));
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("1 of 300"));

    click(&mut rt, "macro-search-clear");
    type_text(&mut rt, "action 15");
    assert_eq!(row_keys(&rt).len(), LARGE_PROFILES);
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("10 of 300"));

    click(&mut rt, "macro-search-clear");
    type_text(&mut rt, "library-07");
    assert_eq!(row_keys(&rt).len(), LARGE_PER_PROFILE);
    assert!(row_keys(&rt)
        .iter()
        .all(|key| key.starts_with("row/library-07.json/")));

    click(&mut rt, "macro-search-clear");
    type_text(&mut rt, "library-07.json");
    assert_eq!(row_keys(&rt).len(), LARGE_PER_PROFILE);
    assert!(row_keys(&rt)
        .iter()
        .all(|key| key.starts_with("row/library-07.json/")));

    click(&mut rt, "macro-search-clear");
    type_text(&mut rt, "zzzz-no-match");
    assert!(row_keys(&rt).is_empty());
    assert_eq!(text_of(&rt, "macro-count").as_deref(), Some("0 of 300"));
    assert_eq!(text_of(&rt, "macro-empty-title").as_deref(), Some("No macros match"));
    assert_eq!(
        text_of(&rt, "macro-empty-query").as_deref(),
        Some("\"zzzz-no-match\"")
    );
    assert_eq!(rt.state.selected_macro.as_deref(), Some("m-00-00"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("00-ANCHOR-HOLD-00")),
        "large-library empty state keeps the selected macro open"
    );
    assert!(!rt.state.dirty());
    assert!(!rt.state.can_undo());

    click(&mut rt, "macro-search-clear");
    assert_eq!(row_keys(&rt).len(), LARGE_TOTAL);
    let selected = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("row/library-00.json/m-00-00") && !e.exiting)
        .expect("selected row");
    assert!(selected.fill.r > selected.fill.g && selected.fill.g > selected.fill.b);
}
