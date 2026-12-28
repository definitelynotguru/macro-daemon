use macro_daemon::config::{EventType, MacroEvent};
use macro_daemon::engine::plan_offsets;
use rune::tok::{motion, TextStyle};
use rune::{
    color, Color, Cx, Cycle, El, Key, KeyEvent, ScrollSpec, Shape, Tx, col, el, row, text,
    text_input,
};

use crate::keymenu::key_choices;
use crate::schema::{event_label, human_trigger, key_name};
use crate::workspace::{
    filter_entries, MacroEntry, PickerKind, SaveConflict, Status, Workspace,
};

fn srgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: color::srgb_decode(r as f32 / 255.0),
        g: color::srgb_decode(g as f32 / 255.0),
        b: color::srgb_decode(b as f32 / 255.0),
        a: 1.0,
    }
}

fn window() -> Color { srgb(42, 47, 54) }
fn rail_bg() -> Color { srgb(34, 39, 45) }
fn center_bg() -> Color { srgb(46, 52, 59) }
fn canvas_bg() -> Color { srgb(106, 114, 124) }
fn orange() -> Color { srgb(255, 106, 0) }
fn teal() -> Color { srgb(47, 143, 140) }
fn delay_bg() -> Color { srgb(22, 24, 28) }
fn edit_bg() -> Color { srgb(31, 35, 42) }
fn button_bg() -> Color { srgb(74, 82, 92) }
fn revert_bg() -> Color { srgb(58, 65, 74) }
fn text_color() -> Color { srgb(232, 234, 236) }
fn muted() -> Color { srgb(154, 160, 168) }
fn row_text() -> Color { srgb(210, 214, 218) }
fn dot() -> Color { srgb(141, 148, 156) }
fn record_red() -> Color { srgb(226, 57, 50) }
fn line() -> Color { srgb(210, 214, 218) }

const LABEL: TextStyle = TextStyle::new(11.0, 600.0);
const ROW: TextStyle = TextStyle::new(12.5, 500.0);
const TITLE: TextStyle = TextStyle::new(13.0, 600.0);
const CHIP: TextStyle = TextStyle::new(12.0, 500.0);
const BTN: TextStyle = TextStyle::new(11.0, 600.0);
const CAPTION: TextStyle = TextStyle::new(11.0, 450.0);

pub fn view(ws: &Workspace, _: &mut Cx<Workspace>) -> El {
    row()
        .key("editor")
        .w_full()
        .h_full()
        .fill(window())
        .child(rail(ws))
        .child(stage(ws))
}

pub fn handle_shortcut(ws: &mut Workspace, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ws.interval_edit.is_some() || ws.picker.is_some() || ws.recording.is_some() {
        return false;
    }
    if ev.is_command('f') {
        tx.focus("macro-search", true);
        return true;
    }
    if ev.key == Key::Escape && !ws.macro_filter.text.is_empty() {
        ws.macro_filter.clear();
        return true;
    }
    if tx.focused() == Some("macro-search") {
        return false;
    }
    if matches!(&ev.key, Key::Text(text) if text == "/")
        && !ev.mods.cmd
        && !ev.mods.ctrl
        && !ev.mods.alt
    {
        tx.focus("macro-search", true);
        return true;
    }
    if ev.is_command('z') {
        if ev.mods.shift {
            ws.redo_selected();
        } else {
            ws.undo_selected();
        }
        true
    } else if ev.is_command('y') {
        ws.redo_selected();
        true
    } else {
        false
    }
}

pub fn select_opening(ws: &mut Workspace) {
    let error = load_error(ws);
    let entries = ws.entries();
    let pick = entries
        .iter()
        .find(|entry| entry_has_delay(ws, entry))
        .or(entries.first())
        .cloned();
    if let Some(entry) = pick {
        ws.select_entry(&entry.file_name, &entry.id);
    }
    restore_load_error(ws, error);
}

fn load_error(ws: &Workspace) -> Option<String> {
    match &ws.status {
        Status::Error(text) => Some(text.clone()),
        _ => None,
    }
}

fn restore_load_error(ws: &mut Workspace, error: Option<String>) {
    if let Some(text) = error {
        ws.status = Status::Error(text);
    }
}

fn entry_has_delay(ws: &Workspace, entry: &MacroEntry) -> bool {
    ws.profiles
        .iter()
        .find(|doc| doc.file_name == entry.file_name)
        .and_then(|doc| doc.file.macro_by_id(&entry.id))
        .is_some_and(|macro_def| {
            macro_def
                .events
                .iter()
                .any(|event| event.event_type == EventType::Delay)
        })
}

fn rail(ws: &Workspace) -> El {
    let all_entries = ws.entries();
    let total = all_entries.len();
    let entries = filter_entries(&all_entries, &ws.macro_filter.text);
    let filtering = !ws.macro_filter.text.trim().is_empty();
    let count_label = if filtering {
        format!("{} of {total}", entries.len())
    } else {
        total.to_string()
    };
    let rows: Vec<El> = entries
        .iter()
        .map(|entry| {
            let selected = ws.open_profile.as_deref() == Some(entry.file_name.as_str())
                && ws.selected_macro.as_deref() == Some(entry.id.as_str());
            macro_row(entry, selected)
        })
        .collect();
    let list = col()
        .key("macro-list")
        .grow(1.0)
        .min_h(0.0)
        .instant_changes()
        .scroll(ScrollSpec { stick_bottom: false });
    let list = if entries.is_empty() {
        list.child(empty_macro_list(ws, total))
    } else {
        list.children(rows)
    };
    col()
        .key("rail")
        .w(248.0)
        .h_full()
        .fill(rail_bg())
        .child(
            row()
                .w_full()
                .px(14.0)
                .pt(14.0)
                .pb(8.0)
                .gap(8.0)
                .items_center()
                .child(text("MACROS").font(LABEL).color(muted()))
                .child(el().grow(1.0))
                .child(
                    text(count_label)
                        .key("macro-count")
                        .font(CAPTION)
                        .color(muted()),
                ),
        )
        .child(el().px(10.0).pb(8.0).child(macro_search_box(ws)))
        .child(list)
        .child(
            el().px(10.0)
                .py(10.0)
                .child(action("new", "+  NEW", button_bg(), text_color(), new_macro)),
        )
}

fn search_glyph(color: Color) -> El {
    let mut circle = Vec::new();
    for step in 0..=12 {
        let angle = step as f32 / 12.0 * std::f32::consts::TAU;
        circle.push([5.0 + 4.0 * angle.cos(), 5.0 + 4.0 * angle.sin()]);
    }
    el().size(14.0, 14.0).shape(
        Shape::new()
            .stroke(circle, 1.4, color)
            .stroke(vec![[8.2, 8.2], [12.0, 12.0]], 1.4, color),
    )
}

fn clear_glyph(color: Color) -> El {
    el().size(14.0, 14.0).shape(
        Shape::new()
            .stroke(vec![[3.5, 3.5], [10.5, 10.5]], 1.4, color)
            .stroke(vec![[10.5, 3.5], [3.5, 10.5]], 1.4, color),
    )
}

fn macro_search_box(ws: &Workspace) -> El {
    let field = text_input(&ws.macro_filter, CHIP)
        .key("macro-search")
        .label("Search macros by name or profile")
        .single_line()
        .grow(1.0)
        .min_w(0.0)
        .h(20.0)
        .color(Color::WHITE)
        .caret(Color::WHITE, orange())
        .placeholder("Search macros", muted())
        .on_edit(|ws: &mut Workspace| &mut ws.macro_filter)
        .on_input_key(|ws: &mut Workspace, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                if ws.macro_filter.text.is_empty() {
                    tx.blur();
                } else {
                    ws.macro_filter.clear();
                }
                true
            } else {
                false
            }
        });
    let trailing = if !ws.macro_filter.text.is_empty() {
        Some(
            el().key("macro-search-clear")
                .size(20.0, 20.0)
                .radius(10.0)
                .center()
                .role("button")
                .label("Clear search")
                .focusable(false)
                .preserve_focus_on_press(true)
                .on_press_tx(|ws: &mut Workspace, tx: &mut Tx| {
                    ws.macro_filter.clear();
                    tx.focus("macro-search", false);
                })
                .child(clear_glyph(muted())),
        )
    } else if !ws.macro_filter.focused {
        Some(
            el().key("macro-search-hint")
                .h(18.0)
                .px(5.0)
                .radius(3.0)
                .border(1.0, muted())
                .center()
                .child(text("/").font(CAPTION).color(muted())),
        )
    } else {
        None
    };
    let mut search = row()
        .key("macro-search-box")
        .w_full()
        .h(30.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(4.0)
        .fill(edit_bg())
        .border(1.0, button_bg())
        .focus_within_ring(1.0, 0.0, orange())
        .preserve_focus_on_press(true)
        .on_press_tx(|_: &mut Workspace, tx: &mut Tx| tx.focus("macro-search", false))
        .child(search_glyph(muted()))
        .child(field);
    if let Some(trailing) = trailing {
        search = search.child(trailing);
    }
    search
}

fn empty_macro_list(ws: &Workspace, total: usize) -> El {
    if total == 0 {
        return col()
            .key("macro-empty")
            .w_full()
            .px(14.0)
            .pt(12.0)
            .gap(3.0)
            .child(
                text("No macros yet")
                    .key("macro-empty-title")
                    .font(ROW)
                    .color(text_color()),
            )
            .child(
                text("Use + NEW to create one.")
                    .key("macro-empty-hint")
                    .font(CAPTION)
                    .color(muted()),
            );
    }
    let query = ws.macro_filter.text.trim().to_string();
    col()
        .key("macro-empty")
        .w_full()
        .px(14.0)
        .pt(12.0)
        .gap(3.0)
        .child(
            text("No macros match")
                .key("macro-empty-title")
                .font(ROW)
                .color(text_color()),
        )
        .child(
            text(format!("\"{query}\""))
                .key("macro-empty-query")
                .font(CHIP)
                .color(row_text())
                .truncate(),
        )
        .child(
            text("Try another name or profile, or press Esc.")
                .key("macro-empty-hint")
                .font(CAPTION)
                .color(muted()),
        )
}

fn macro_row(entry: &MacroEntry, selected: bool) -> El {
    let file_name = entry.file_name.clone();
    let id = entry.id.clone();
    let name = entry.name.clone();
    let profile = entry.profile_name.clone();
    row()
        .key(format!("row/{file_name}/{id}"))
        .w_full()
        .h(42.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(if selected { orange() } else { rail_bg() })
        .motion(motion::SNAPPY)
        .role("radio")
        .label(format!("{name}, profile {profile}"))
        .checked(selected)
        .focusable(true)
        .on_press(move |ws: &mut Workspace| ws.select_entry(&file_name, &id))
        .child(radio(selected))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name)
                        .font(ROW)
                        .color(if selected { Color::WHITE } else { row_text() })
                        .truncate(),
                )
                .child(
                    text(profile)
                        .font(CAPTION)
                        .color(if selected {
                            Color::WHITE.alpha(0.82)
                        } else {
                            muted()
                        })
                        .truncate(),
                ),
        )
}

fn radio(on: bool) -> El {
    let mark = el().size(8.0, 8.0).radius(4.0);
    if on {
        mark.fill(Color::WHITE)
    } else {
        mark.border(1.5, dot())
    }
}

fn stage(ws: &Workspace) -> El {
    let mut layout = col()
        .key("stage")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(center_bg())
        .padding(16.0)
        .gap(10.0)
        .child(heading(ws));
    if ws.recording.is_none() {
        if let Some(conflict) = ws.save_conflict() {
            layout = layout.child(conflict_bar(conflict));
        }
    }
    layout.child(canvas(ws)).child(bottom_bar(ws))
}

fn conflict_bar(conflict: &SaveConflict) -> El {
    row()
        .key("conflict")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .items_center()
        .radius(4.0)
        .fill(edit_bg())
        .border(1.0, record_red())
        .child(text(conflict.title()).font(LABEL).color(record_red()))
        .child(text(conflict.message()).font(CAPTION).color(text_color()))
        .child(el().grow(1.0))
        .child(action(
            "conflict-reload",
            "RELOAD",
            button_bg(),
            text_color(),
            reload_conflict,
        ))
        .child(action(
            "conflict-overwrite",
            "OVERWRITE",
            orange(),
            Color::WHITE,
            overwrite_conflict,
        ))
}

fn canvas(ws: &Workspace) -> El {
    let content = if ws.recording.is_some() {
        recording_panel(ws)
    } else if ws.picker.is_some() {
        picker_panel(ws)
    } else {
        col()
            .key("timeline")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(event_tools(ws))
            .child(chip_strip(ws))
    };
    col()
        .key("canvas")
        .grow(1.0)
        .min_h(0.0)
        .radius(4.0)
        .fill(canvas_bg())
        .child(content)
}

fn heading(ws: &Workspace) -> El {
    let name = ws
        .selected_name()
        .map(|name| name.to_uppercase())
        .unwrap_or_else(|| "NO MACRO".to_string());
    let has_macro = ws.selected_draft().is_some() || ws.selected().is_some();
    let trigger_label = if has_macro {
        match ws.selected_trigger() {
            Some(trigger) => format!("Trigger: {}", human_trigger(&trigger, &ws.keymap)),
            None if ws.selected_draft().is_some() => "Trigger: not set".to_string(),
            None => "Trigger: no binding".to_string(),
        }
    } else {
        "Trigger: none".to_string()
    };
    let trigger_enabled = ws.selected_draft().is_some() || ws.selected_binding().is_some();
    let mut top = row()
        .key("heading")
        .w_full()
        .gap(10.0)
        .items_center()
        .child(text(name).font(TITLE).color(text_color()))
        .child(trigger_button(&trigger_label, trigger_enabled));
    if ws.selected_draft().is_some() {
        top = top.child(text("DRAFT").font(LABEL).color(orange()));
    }
    let mut block = col().gap(4.0).child(top);
    let note = match &ws.status {
        Status::Idle => None,
        Status::Info(text) | Status::Error(text) => Some(text.clone()),
    };
    if let Some(note) = note {
        let shown_in_conflict = ws
            .save_conflict()
            .is_some_and(|conflict| conflict.summary() == note);
        if !shown_in_conflict {
            block = block.child(text(note).font(CAPTION).color(muted()));
        }
    }
    block
}

fn trigger_button(label: &str, enabled: bool) -> El {
    let mut button = row()
        .key("trigger")
        .h(26.0)
        .px(9.0)
        .radius(4.0)
        .fill(button_bg())
        .items_center()
        .role("button")
        .label(label.to_string())
        .focusable(enabled)
        .disabled(!enabled)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .motion(motion::SNAPPY);
    if enabled {
        button = button.on_press_tx(|ws: &mut Workspace, tx: &mut Tx| {
            if ws.begin_picker(PickerKind::Trigger) {
                tx.focus("picker-input", false);
            }
        });
    }
    button.child(text(label.to_string()).font(BTN).color(if enabled { text_color() } else { muted() }))
}

fn event_tools(ws: &Workspace) -> El {
    let events = ws.selected_events();
    let has_macro = events.is_some();
    let count = events.map_or(0, |events| events.len());
    let selected = ws.selected_event.filter(|index| *index < count);
    row()
        .key("event-tools")
        .w_full()
        .px(12.0)
        .pt(12.0)
        .pb(4.0)
        .gap(8.0)
        .items_center()
        .child(tool("add-press", "+  PRESS", has_macro, |ws, tx| {
            if ws.begin_picker(PickerKind::AddPress) {
                tx.focus("picker-input", false);
            }
        }))
        .child(tool("add-delay", "+  DELAY", has_macro, |ws, _| {
            ws.insert_delay();
        }))
        .child(tool("add-release", "+  RELEASE", has_macro, |ws, tx| {
            if ws.begin_picker(PickerKind::AddRelease) {
                tx.focus("picker-input", false);
            }
        }))
        .child(el().grow(1.0))
        .child(tool("undo", "UNDO", ws.can_undo(), |ws, _| {
            ws.undo_selected();
        }))
        .child(tool("redo", "REDO", ws.can_redo(), |ws, _| {
            ws.redo_selected();
        }))
        .child(tool(
            "move-left",
            "MOVE LEFT",
            selected.is_some_and(|index| index > 0),
            |ws, _| {
                ws.move_selected_event(-1);
            },
        ))
        .child(tool(
            "move-right",
            "MOVE RIGHT",
            selected.is_some_and(|index| index + 1 < count),
            |ws, _| {
                ws.move_selected_event(1);
            },
        ))
        .child(tool(
            "delete-event",
            "DELETE",
            selected.is_some(),
            |ws, _| {
                ws.delete_selected_event();
            },
        ))
        .child(tool("trim", "TRIM", ws.can_trim_selected(), |ws, _| {
            ws.trim_selected();
        }))
}

fn tool(
    key: &'static str,
    label: &'static str,
    enabled: bool,
    press: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    let mut button = el()
        .key(key)
        .h(28.0)
        .px(10.0)
        .radius(4.0)
        .fill(button_bg())
        .center()
        .role("button")
        .label(label)
        .focusable(enabled)
        .disabled(!enabled)
        .opacity(if enabled { 1.0 } else { 0.45 })
        .motion(motion::SNAPPY);
    if enabled {
        button = button.on_press_tx(press);
    }
    button.child(text(label).font(BTN).color(if enabled { text_color() } else { muted() }))
}

fn picker_panel(ws: &Workspace) -> El {
    let kind = ws.picker.unwrap_or(PickerKind::Trigger);
    let title = match kind {
        PickerKind::Trigger => "CHOOSE TRIGGER",
        PickerKind::AddPress => "CHOOSE KEY TO PRESS",
        PickerKind::AddRelease => "CHOOSE KEY TO RELEASE",
    };
    let choices = key_choices(&ws.keymap, &ws.picker_query.text);
    let mut list = col()
        .key("key-list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(4.0)
        .scroll(ScrollSpec { stick_bottom: false });
    if choices.is_empty() {
        list = list.child(text("No keys match").font(CAPTION).color(muted()));
    } else {
        for choice in choices {
            let code = choice.code;
            let choice_key = choice.key();
            let label = choice.label;
            list = list.child(
                row()
                    .key(choice_key)
                    .w_full()
                    .h(28.0)
                    .px(10.0)
                    .gap(8.0)
                    .items_center()
                    .radius(3.0)
                    .fill(button_bg())
                    .motion(motion::SNAPPY)
                    .role("button")
                    .label(label.clone())
                    .focusable(true)
                    .on_press(move |ws: &mut Workspace| {
                        ws.choose_key(code);
                    })
                    .child(text(label).font(ROW).color(text_color()))
                    .child(el().grow(1.0))
                    .child(text(format!("HID {code}")).font(CAPTION).color(muted())),
            );
        }
    }
    col()
        .key("key-picker")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(14.0)
        .gap(10.0)
        .child(
            row()
                .key("picker-head")
                .w_full()
                .gap(10.0)
                .items_center()
                .child(text(title).font(TITLE).color(text_color()))
                .child(
                    text_input(&ws.picker_query, CHIP)
                        .key("picker-input")
                        .label("Search keys")
                        .single_line()
                        .w(320.0)
                        .h(28.0)
                        .px(8.0)
                        .radius(3.0)
                        .fill(edit_bg())
                        .color(Color::WHITE)
                        .caret(Color::WHITE, orange())
                        .placeholder("Search keys", muted())
                        .on_edit(|ws: &mut Workspace| &mut ws.picker_query)
                        .on_input_key(|ws: &mut Workspace, ev: &KeyEvent, tx: &mut Tx| {
                            if ev.key == Key::Escape {
                                ws.cancel_picker();
                                tx.blur();
                                true
                            } else {
                                false
                            }
                        }),
                )
                .child(action(
                    "picker-cancel",
                    "CANCEL",
                    button_bg(),
                    text_color(),
                    Workspace::cancel_picker,
                )),
        )
        .child(list)
}

fn chip_strip(ws: &Workspace) -> El {
    let mut strip = row()
        .key("strip")
        .padding(14.0)
        .gap(8.0)
        .items_center()
        .scroll_x();
    let Some(events) = ws.selected_events() else {
        return strip;
    };
    if events.is_empty() {
        return strip.child(
            text("No events yet. Use +  PRESS, +  DELAY, or +  RELEASE.")
                .font(CAPTION)
                .color(muted()),
        );
    }
    let offsets = plan_offsets(events);
    let absolute = events.iter().any(|event| event.timestamp > 0);
    let mut previous = 0i64;
    let mut first = true;
    for (index, event) in events.iter().enumerate() {
        let gap = (offsets[index] as i64 - previous).max(0) as u64;
        previous = offsets[index] as i64;
        let implicit = index == 0 || events[index - 1].event_type != EventType::Delay;
        let selected = ws.selected_event == Some(index);
        if event.event_type != EventType::Delay && (gap > 0 || (absolute && implicit)) {
            if !first {
                strip = strip.child(connector());
            }
            first = false;
            strip = strip.child(interval_chip(ws, index, false, gap));
        }
        if !first {
            strip = strip.child(connector());
        }
        first = false;
        strip = strip.child(chip(ws, index, event, gap, selected));
    }
    strip
}

fn chip(ws: &Workspace, index: usize, event: &MacroEvent, gap: u64, selected: bool) -> El {
    match event.event_type {
        EventType::Delay => interval_chip(ws, index, true, gap),
        EventType::KeyboardKey => {
            let label = key_name(event.page, event.code, &ws.keymap);
            key_chip(index, &label, event.extra_data != 0, selected)
        }
        _ => {
            let label = event_label(event, &ws.keymap);
            let mut chip = row()
                .key(format!("event-{index}"))
                .h(28.0)
                .px(8.0)
                .radius(3.0)
                .fill(teal())
                .motion(motion::SNAPPY)
                .items_center()
                .role("button")
                .label(format!("Select event {index}: {label}"))
                .focusable(true)
                .on_press(move |ws: &mut Workspace| ws.select_event(index))
                .child(text(label).font(CHIP).color(Color::WHITE));
            if selected {
                chip = chip.border(2.0, orange());
            }
            chip
        }
    }
}

fn key_chip(index: usize, label: &str, down: bool, selected: bool) -> El {
    let mut chip = row()
        .key(format!("key-{index}"))
        .h(28.0)
        .px(6.0)
        .gap(5.0)
        .radius(3.0)
        .fill(teal())
        .motion(motion::SNAPPY)
        .items_center()
        .role("button")
        .label(format!(
            "Select event {index}: {label} {}",
            if down { "press" } else { "release" }
        ))
        .focusable(true)
        .on_press(move |ws: &mut Workspace| ws.select_event(index))
        .child(key_glyph())
        .child(text(label.to_string()).font(CHIP).color(Color::WHITE))
        .child(arrow(down));
    if selected {
        chip = chip.border(2.0, orange());
    }
    chip
}

fn interval_key(index: usize, is_delay: bool) -> String {
    if is_delay {
        format!("delay-{index}")
    } else {
        format!("gap-{index}")
    }
}

fn interval_chip(ws: &Workspace, index: usize, is_delay: bool, gap: u64) -> El {
    let key = interval_key(index, is_delay);
    let editing = ws.selected_macro.as_deref().is_some_and(|id| {
        ws.interval_edit
            .as_ref()
            .is_some_and(|editing| editing.macro_id == id && editing.index == index)
    });
    if editing {
        row()
            .key(key.clone())
            .h(28.0)
            .px(8.0)
            .gap(5.0)
            .radius(3.0)
            .fill(edit_bg())
            .border(1.0, orange())
            .motion(motion::SNAPPY)
            .items_center()
            .child(clock_glyph())
            .child(
                text_input(&ws.interval_draft, CHIP)
                    .key(format!("{key}-input"))
                    .single_line()
                    .w(58.0)
                    .h(20.0)
                    .px(2.0)
                    .color(Color::WHITE)
                    .caret(Color::WHITE, orange())
                    .on_edit(|ws: &mut Workspace| &mut ws.interval_draft)
                    .on_submit(|ws: &mut Workspace, tx: &mut Tx| {
                        if ws.commit_interval_edit() {
                            tx.blur();
                        }
                    })
                    .on_input_key(|ws: &mut Workspace, ev: &KeyEvent, tx: &mut Tx| {
                        if ev.key == Key::Escape {
                            ws.cancel_interval_edit();
                            tx.blur();
                            true
                        } else {
                            false
                        }
                    }),
            )
            .child(text("ms").font(CHIP).color(muted()))
    } else {
        let focus_key = key.clone();
        let selected = ws.selected_event == Some(index);
        let mut button = row()
            .key(key)
            .h(28.0)
            .px(8.0)
            .gap(5.0)
            .radius(3.0)
            .fill(delay_bg())
            .motion(motion::SNAPPY)
            .items_center()
            .role("button")
            .label(format!("Edit interval {gap} ms"))
            .focusable(true)
            .on_press_tx(move |ws: &mut Workspace, tx: &mut Tx| {
                ws.select_event(index);
                if ws.begin_interval_edit(index) {
                    tx.focus(focus_key.clone(), false);
                }
            })
            .child(clock_glyph())
            .child(text(format!("{gap} ms")).font(CHIP).color(Color::WHITE));
        if selected {
            button = button.border(2.0, orange());
        }
        button
    }
}

fn connector() -> El {
    el().size(14.0, 1.5).radius(1.0).fill(line())
}

fn key_glyph() -> El {
    el().size(14.0, 10.0)
        .radius(1.5)
        .border(1.0, Color::WHITE)
        .child(
            row()
                .absolute(2.0, 2.0)
                .gap(1.0)
                .child(el().size(2.0, 2.0).radius(0.4).fill(Color::WHITE))
                .child(el().size(2.0, 2.0).radius(0.4).fill(Color::WHITE))
                .child(el().size(2.0, 2.0).radius(0.4).fill(Color::WHITE)),
        )
}

fn clock_glyph() -> El {
    el().size(12.0, 12.0)
        .radius(6.0)
        .border(1.0, Color::WHITE)
        .child(el().absolute(5.5, 2.0).size(1.0, 4.0).fill(Color::WHITE))
        .child(el().absolute(5.5, 5.5).size(3.0, 1.0).fill(Color::WHITE))
}

fn arrow(down: bool) -> El {
    let points = if down {
        vec![[1.0, 1.0], [5.0, 7.0], [9.0, 1.0]]
    } else {
        vec![[1.0, 7.0], [5.0, 1.0], [9.0, 7.0]]
    };
    el().size(10.0, 8.0)
        .shape(Shape::new().stroke(points, 1.3, Color::WHITE))
}

fn bottom_bar(ws: &Workspace) -> El {
    if let Some(active) = ws.recording.as_ref() {
        return row()
            .key("bottom")
            .w_full()
            .h(36.0)
            .gap(8.0)
            .items_center()
            .child(text("RECORDING").font(BTN).color(record_red()))
            .child(
                text(format!(
                    "focused window · {}",
                    format_elapsed(active.elapsed_ms)
                ))
                .font(CAPTION)
                .color(muted()),
            )
            .child(el().grow(1.0))
            .child(record_button(true));
    }
    let dirty = ws.dirty() || ws.has_conflicts();
    row()
        .key("bottom")
        .w_full()
        .h(36.0)
        .gap(8.0)
        .items_center()
        .child(gear())
        .child(action("clear", "CLEAR", button_bg(), text_color(), Workspace::clear_selected_events))
        .child(el().grow(1.0))
        .child(action("start", "START", button_bg(), text_color(), Workspace::play_selected))
        .child(record_button(false))
        .child(revert(dirty))
        .child(action("save", "SAVE", orange(), Color::WHITE, save_profile))
}

fn gear() -> El {
    el().key("gear")
        .size(28.0, 28.0)
        .radius(4.0)
        .fill(button_bg())
        .center()
        .label("Settings")
        .on_press(|ws: &mut Workspace| {
            ws.status = Status::Info(format!("{}", ws.dir.display()));
        })
        .child(
            el().size(12.0, 12.0)
                .radius(6.0)
                .border(1.5, text_color())
                .child(el().absolute(4.0, 4.0).size(4.0, 4.0).radius(2.0).fill(button_bg())),
        )
}

fn record_button(recording: bool) -> El {
    let label = if recording { "Stop" } else { "Record" };
    let mut button = el()
        .key("record")
        .size(28.0, 28.0)
        .radius(if recording { 4.0 } else { 14.0 })
        .fill(record_red())
        .center()
        .role("button")
        .label(label)
        .focusable(false)
        .preserve_focus_on_press(true)
        .motion(motion::SNAPPY)
        .on_press_tx(|ws: &mut Workspace, tx: &mut Tx| {
            ws.toggle_recording(tx);
        });
    if recording {
        button = button.child(el().size(8.0, 8.0).radius(1.5).fill(Color::WHITE));
    }
    button
}

const RECORD_PULSE_STOPS: &[(f32, f32)] = &[(0.0, 1.0), (0.5, 0.35), (1.0, 1.0)];

fn pulse_dot() -> El {
    el().key("record-pulse")
        .size(10.0, 10.0)
        .radius(5.0)
        .fill(record_red())
        .cycle(Cycle {
            period: 1.2,
            phase: 0.0,
            stops: RECORD_PULSE_STOPS,
            still: 1.0,
            fps: Cycle::DISPLAY_RATE,
        })
}

fn format_elapsed(ms: u64) -> String {
    format!("{:.2} s", ms as f64 / 1000.0)
}

fn recording_panel(ws: &Workspace) -> El {
    let Some(active) = ws.recording.as_ref() else {
        return el();
    };
    let capture = &active.capture;
    let key_count = capture.key_count();
    let ignored = capture.ignored();
    let held: Vec<String> = capture
        .held_codes()
        .iter()
        .map(|code| key_name(macro_daemon::keymap::PAGE_KEYBOARD, *code, &ws.keymap))
        .collect();
    let header = row()
        .key("record-head")
        .w_full()
        .gap(10.0)
        .items_center()
        .child(pulse_dot())
        .child(text("RECORDING").font(TITLE).color(Color::WHITE))
        .child(
            text(format_elapsed(active.elapsed_ms))
                .key("record-elapsed")
                .font(CHIP)
                .color(text_color()),
        )
        .child(el().grow(1.0))
        .child(
            el().key("record-scope")
                .h(22.0)
                .px(8.0)
                .radius(11.0)
                .border(1.0, record_red())
                .center()
                .child(text("FOCUSED WINDOW ONLY").font(LABEL).color(record_red())),
        );
    let instruction = text(
        "Keys pressed in this window are captured. STOP keeps the take; CANCEL discards it. Switching windows stops recording.",
    )
    .font(CAPTION)
    .color(muted());
    let mut content = row()
        .key("record-preview-content")
        .h(26.0)
        .gap(8.0)
        .items_center();
    if capture.events().is_empty() {
        content = content.child(text("Waiting for keys...").font(CAPTION).color(muted()));
    } else {
        let mut previous = 0u32;
        for (index, key) in capture.events().iter().enumerate() {
            if index > 0 {
                let gap = key.at_ms.saturating_sub(previous);
                if gap > 0 {
                    content = content.child(preview_gap(index, u64::from(gap)));
                }
            }
            let label = key_name(macro_daemon::keymap::PAGE_KEYBOARD, key.code, &ws.keymap);
            content = content.child(preview_key(index, &label, key.pressed));
            previous = key.at_ms;
        }
    }
    let strip = row()
        .key("record-preview")
        .w_full()
        .scroll_x()
        .child(content);
    let stats = format!(
        "{key_count} key event{} · {} planned ms",
        if key_count == 1 { "" } else { "s" },
        capture.span_ms()
    );
    let mut footer = row()
        .key("record-footer")
        .w_full()
        .gap(10.0)
        .items_center()
        .child(text(stats).font(CAPTION).color(row_text()))
        .child(el().grow(1.0));
    if ignored > 0 {
        footer = footer.child(
            text(format!(
                "{ignored} unsupported key event{} ignored",
                if ignored == 1 { "" } else { "s" }
            ))
            .font(CAPTION)
            .color(muted()),
        );
    }
    footer = footer
        .child(panel_action(
            "record-cancel",
            "Cancel recording",
            "CANCEL",
            button_bg(),
            text_color(),
            |ws, tx| {
                ws.cancel_recording(tx);
            },
        ))
        .child(panel_action(
            "stop-recording",
            "Stop recording",
            "STOP",
            record_red(),
            Color::WHITE,
            |ws, tx| {
                ws.stop_recording(tx);
            },
        ));
    let mut panel = col()
        .key("record-panel")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(18.0)
        .gap(12.0)
        .fill(edit_bg())
        .border(1.0, record_red())
        .radius(4.0)
        .focusable(true)
        .preserve_focus_on_press(true)
        .on_physical_input(|ws: &mut Workspace, event: &rune::PhysicalInput, tx: &mut Tx| {
            ws.record_physical_input(event, tx)
        })
        .child(header)
        .child(instruction)
        .child(strip)
        .child(
            text("Pauses between keys become editable intervals. TRIM removes dead air at either end.")
                .key("record-hint")
                .font(CAPTION)
                .color(muted()),
        );
    if !held.is_empty() {
        panel = panel.child(
            text(format!(
                "Held: {} (released when recording ends)",
                held.join(", ")
            ))
            .key("record-held")
            .font(CAPTION)
            .color(record_red()),
        );
    }
    panel
        .child(el().grow(1.0))
        .child(footer)
}

fn preview_gap(index: usize, gap: u64) -> El {
    row()
        .key(format!("record-gap-{index}"))
        .h(26.0)
        .px(7.0)
        .gap(5.0)
        .radius(3.0)
        .fill(delay_bg())
        .items_center()
        .child(clock_glyph())
        .child(text(format!("{gap} ms")).font(CHIP).color(Color::WHITE))
}

fn preview_key(index: usize, label: &str, down: bool) -> El {
    row()
        .key(format!("record-key-{index}"))
        .h(26.0)
        .px(6.0)
        .gap(5.0)
        .radius(3.0)
        .fill(teal())
        .items_center()
        .label(format!(
            "Captured {label} {}",
            if down { "press" } else { "release" }
        ))
        .child(key_glyph())
        .child(text(label.to_string()).font(CHIP).color(Color::WHITE))
        .child(arrow(down))
}

fn panel_action(
    key: &'static str,
    label: &'static str,
    caption: &'static str,
    fill: Color,
    fg: Color,
    press: fn(&mut Workspace, &mut Tx),
) -> El {
    el().key(key)
        .h(30.0)
        .px(12.0)
        .radius(4.0)
        .fill(fill)
        .center()
        .role("button")
        .label(label)
        .focusable(false)
        .preserve_focus_on_press(true)
        .motion(motion::SNAPPY)
        .on_press_tx(press)
        .child(text(caption).font(BTN).color(fg))
}

fn revert(dirty: bool) -> El {
    action("revert", "REVERT", revert_bg(), muted(), revert_edits)
        .opacity(if dirty { 1.0 } else { 0.45 })
}

fn action(
    key: &'static str,
    label: &'static str,
    fill: Color,
    fg: Color,
    press: fn(&mut Workspace),
) -> El {
    el().key(key)
        .h(28.0)
        .px(12.0)
        .radius(4.0)
        .fill(fill)
        .center()
        .label(label)
        .on_press(press)
        .child(text(label).font(BTN).color(fg))
}

fn new_macro(ws: &mut Workspace) {
    ws.new_draft();
}

fn report_save_error(ws: &mut Workspace, err: anyhow::Error) {
    let text = format!("{err:#}");
    let shown_in_conflict = ws
        .save_conflict()
        .is_some_and(|conflict| text.starts_with(&conflict.summary()));
    if !shown_in_conflict {
        ws.status = Status::Error(text);
    }
}

fn save_profile(ws: &mut Workspace) {
    if !ws.commit_interval_edit() {
        return;
    }
    if let Err(err) = ws.save_open_profile() {
        report_save_error(ws, err);
    }
}

fn overwrite_conflict(ws: &mut Workspace) {
    if !ws.commit_interval_edit() {
        return;
    }
    if let Err(err) = ws.overwrite_open_profile() {
        report_save_error(ws, err);
    }
}

fn reload_conflict(ws: &mut Workspace) {
    let had_conflict = ws.save_conflict().is_some();
    let open = ws.open_profile.clone();
    if !ws.reload_open_profile() {
        return;
    }
    if !had_conflict || ws.selected().is_some() {
        return;
    }
    let message = match &ws.status {
        Status::Info(text) => Some(text.clone()),
        _ => None,
    };
    let entries = ws.entries();
    let fallback = entries
        .iter()
        .find(|entry| Some(&entry.file_name) == open.as_ref())
        .or_else(|| entries.first())
        .cloned();
    if let Some(entry) = fallback {
        ws.select_entry(&entry.file_name, &entry.id);
        if let Some(message) = message {
            ws.status = Status::Info(message);
        }
    }
}

fn revert_edits(ws: &mut Workspace) {
    ws.cancel_interval_edit();
    ws.cancel_picker();
    if !ws.dirty() && !ws.has_conflicts() {
        return;
    }
    let selected = ws.selected_macro.clone();
    let open = ws.open_profile.clone();
    let had_draft = ws.draft.is_some();
    ws.reload();
    let error = load_error(ws);
    let target_exists = !had_draft
        && selected.as_ref().is_some_and(|id| {
            ws.open()
                .is_some_and(|doc| doc.file.macro_by_id(id).is_some())
        });
    if had_draft {
        if let Some(file_name) = open {
            if let Some(entry) = ws
                .entries()
                .into_iter()
                .find(|entry| entry.file_name == file_name)
            {
                ws.select_entry(&entry.file_name, &entry.id);
            }
        }
    } else if target_exists {
        if let (Some(file_name), Some(id)) = (open, selected) {
            ws.select_entry(&file_name, &id);
        }
    } else {
        select_opening(ws);
    }
    if error.is_some() {
        restore_load_error(ws, error);
        return;
    }
    ws.status = Status::Info("reverted".to_string());
}
