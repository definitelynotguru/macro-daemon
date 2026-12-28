use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use macro_daemon::config::{EventType, Macro, MacroEvent, ProfileFile, TriggerData};
use rune::{PhysicalInput, TextEdit, Tx};

use crate::persist::{disk_state, resolve_write_path, write_atomic, DiskState, ProfileLock};
use crate::recorder::{
    hid_usage, Capture, PushOutcome, RecordTarget, RecordedTake, MAX_RECORD_MS,
};
use crate::schema::{
    append_key_event, can_trim_events, delete_event, effective_gap_ms, human_trigger,
    insert_delay_after, key_name, move_event, new_macro_id, parse_interval_ms, set_interval_ms,
    trim_events, IntervalError, DEFAULT_DELAY_MS,
};

pub struct ProfileDoc {
    pub file_name: String,
    pub file: ProfileFile,
    pub dirty: bool,
    baseline: ProfileFile,
    pub conflict: Option<SaveConflict>,
}

impl ProfileDoc {
    fn sync_dirty(&mut self) {
        self.dirty = self.file != self.baseline;
    }
}

#[derive(Clone, PartialEq, Eq)]
struct TimelineState {
    events: Vec<MacroEvent>,
    selected_event: Option<usize>,
}

#[derive(Default)]
struct TimelineHistory {
    undo: Vec<TimelineState>,
    redo: Vec<TimelineState>,
}

const MAX_UNDO: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveConflictKind {
    ChangedOnDisk,
    RemovedFromDisk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveConflict {
    pub file_name: String,
    pub kind: SaveConflictKind,
}

impl SaveConflict {
    pub fn title(&self) -> &'static str {
        match self.kind {
            SaveConflictKind::ChangedOnDisk => "CHANGED ON DISK",
            SaveConflictKind::RemovedFromDisk => "REMOVED ON DISK",
        }
    }

    pub fn summary(&self) -> String {
        match self.kind {
            SaveConflictKind::ChangedOnDisk => {
                format!("{} changed on disk; save paused", self.file_name)
            }
            SaveConflictKind::RemovedFromDisk => {
                format!("{} was removed from disk; save paused", self.file_name)
            }
        }
    }

    pub fn message(&self) -> String {
        match self.kind {
            SaveConflictKind::ChangedOnDisk => format!(
                "{} changed on disk since you opened it. Your edits are still here.",
                self.file_name
            ),
            SaveConflictKind::RemovedFromDisk => format!(
                "{} was removed from disk since you opened it. Your edits are still here.",
                self.file_name
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Status {
    Idle,
    Info(String),
    Error(String),
}

#[derive(Clone)]
pub struct MacroEntry {
    pub file_name: String,
    pub profile_name: String,
    pub id: String,
    pub name: String,
}

fn profile_stem(file_name: &str) -> &str {
    file_name.strip_suffix(".json").unwrap_or(file_name)
}

pub fn filter_entries(entries: &[MacroEntry], query: &str) -> Vec<MacroEntry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return entries.to_vec();
    }
    entries
        .iter()
        .filter(|entry| {
            let fields = [
                entry.name.to_lowercase(),
                entry.profile_name.to_lowercase(),
                profile_stem(&entry.file_name).to_lowercase(),
                entry.file_name.to_lowercase(),
            ];
            fields
                .iter()
                .any(|field| tokens.iter().all(|token| field.contains(token)))
        })
        .cloned()
        .collect()
}

pub struct IntervalEdit {
    pub macro_id: String,
    pub index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Trigger,
    AddPress,
    AddRelease,
}

pub struct MacroDraft {
    pub id: String,
    pub name: String,
    pub trigger: Option<TriggerData>,
    pub events: Vec<MacroEvent>,
}

impl MacroDraft {
    pub fn is_complete(&self) -> bool {
        self.trigger
            .as_ref()
            .and_then(|trigger| trigger.as_key())
            .is_some_and(|key| key.hid_code != 0)
            && !self.events.is_empty()
    }

    pub fn missing(&self) -> &'static str {
        let has_trigger = self
            .trigger
            .as_ref()
            .and_then(|trigger| trigger.as_key())
            .is_some_and(|key| key.hid_code != 0);
        match (has_trigger, self.events.is_empty()) {
            (false, true) => "choose a trigger and add events",
            (false, false) => "choose a trigger",
            (true, true) => "add at least one event",
            (true, false) => "",
        }
    }
}

pub struct Workspace {
    pub keymap: macro_daemon::keymap::Keymap,
    pub dir: PathBuf,
    pub profiles: Vec<ProfileDoc>,
    pub open_profile: Option<String>,
    pub selected_macro: Option<String>,
    pub selected_event: Option<usize>,
    pub interval_edit: Option<IntervalEdit>,
    pub interval_draft: TextEdit,
    pub draft: Option<MacroDraft>,
    pub picker: Option<PickerKind>,
    pub picker_query: TextEdit,
    pub macro_filter: TextEdit,
    pub recording: Option<ActiveRecording>,
    pub status: Status,
    history: HashMap<(String, String), TimelineHistory>,
}

const RECORD_POLL_S: f64 = 0.1;

#[derive(Debug, Clone)]
pub struct ActiveRecording {
    pub target: RecordTarget,
    pub capture: Capture,
    pub elapsed_ms: u64,
    pub next_poll_at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    Stop,
    FocusLost,
    Timeout,
    EventLimit,
}

impl Workspace {
    pub fn new() -> Self {
        Self {
            keymap: macro_daemon::keymap::Keymap::load_embedded().unwrap_or_default(),
            dir: PathBuf::from("profiles"),
            profiles: Vec::new(),
            open_profile: None,
            selected_macro: None,
            selected_event: None,
            interval_edit: None,
            interval_draft: TextEdit::default(),
            draft: None,
            picker: None,
            picker_query: TextEdit::default(),
            macro_filter: TextEdit::default(),
            recording: None,
            status: Status::Idle,
            history: HashMap::new(),
        }
    }

    pub fn load_dir(&mut self, dir: &Path) {
        self.recording = None;
        self.history.clear();
        self.dir = dir.to_path_buf();
        self.interval_edit = None;
        self.interval_draft = TextEdit::default();
        self.draft = None;
        self.picker = None;
        self.picker_query = TextEdit::default();
        self.macro_filter = TextEdit::default();
        let mut docs = Vec::new();
        let mut errors = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            self.profiles = Vec::new();
            self.open_profile = None;
            self.clear_selection();
            self.status = Status::Error(format!("cannot read {}", dir.display()));
            return;
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    errors.push(err.to_string());
                    continue;
                }
            };
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            match Self::read_profile(&path) {
                Ok(mut file) => {
                    if file.profile.name.is_empty() {
                        file.profile.name = profile_stem(&file_name).to_string();
                    }
                    docs.push(ProfileDoc {
                        file_name,
                        baseline: file.clone(),
                        file,
                        dirty: false,
                        conflict: None,
                    });
                }
                Err(err) => errors.push(format!("{file_name}: {err:#}")),
            }
        }
        docs.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        self.profiles = docs;
        if let Some(open) = &self.open_profile {
            if !self.profiles.iter().any(|p| &p.file_name == open) {
                self.open_profile = None;
            }
        }
        if self.open_profile.is_none() {
            self.open_profile = self.profiles.first().map(|p| p.file_name.clone());
        }
        self.clear_selection();
        if errors.is_empty() {
            self.status = Status::Idle;
        } else {
            self.status = Status::Error(errors.join("; "));
        }
    }

    fn read_profile(path: &Path) -> Result<ProfileFile> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let file_name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        Self::parse_profile_text(&text, file_name)
            .with_context(|| format!("validating {}", path.display()))
    }

    fn parse_profile_text(text: &str, file_name: &str) -> Result<ProfileFile> {
        let stem = Path::new(file_name).file_stem().and_then(|stem| stem.to_str());
        macro_daemon::preflight::parse_profile_named(text, stem)
    }

    fn clear_selection(&mut self) {
        self.selected_macro = None;
        self.selected_event = None;
    }

    pub fn dirty(&self) -> bool {
        self.draft.is_some() || self.profiles.iter().any(|p| p.dirty)
    }

    pub fn has_conflicts(&self) -> bool {
        self.profiles.iter().any(|doc| doc.conflict.is_some())
    }

    fn timeline_key(&self) -> Option<(String, String)> {
        let file_name = self.open_profile.clone()?;
        let macro_id = self.selected_macro.clone()?;
        if let Some(draft) = &self.draft {
            return (draft.id == macro_id).then_some((file_name, macro_id));
        }
        let doc = self
            .profiles
            .iter()
            .find(|doc| doc.file_name == file_name)?;
        doc.file.macro_by_id(&macro_id)?;
        Some((file_name, macro_id))
    }

    fn timeline_state(&self, key: &(String, String)) -> Option<TimelineState> {
        let selected = self.open_profile.as_deref() == Some(key.0.as_str())
            && self.selected_macro.as_deref() == Some(key.1.as_str());
        let selected_event = if selected { self.selected_event } else { None };
        if self.open_profile.as_deref() == Some(key.0.as_str()) {
            if let Some(draft) = &self.draft {
                if draft.id == key.1 {
                    return Some(TimelineState {
                        events: draft.events.clone(),
                        selected_event,
                    });
                }
            }
        }
        let doc = self.profiles.iter().find(|doc| doc.file_name == key.0)?;
        let macro_def = doc.file.macro_by_id(&key.1)?;
        Some(TimelineState {
            events: macro_def.events.clone(),
            selected_event,
        })
    }

    fn selected_timeline(&self) -> Option<((String, String), TimelineState)> {
        let key = self.timeline_key()?;
        let state = self.timeline_state(&key)?;
        Some((key, state))
    }

    fn push_undo(&mut self, key: (String, String), state: TimelineState) {
        let history = self.history.entry(key).or_default();
        history.undo.push(state);
        if history.undo.len() > MAX_UNDO {
            history.undo.remove(0);
        }
        history.redo.clear();
    }

    fn discard_draft(&mut self) {
        if let Some(draft) = self.draft.take() {
            if let Some(file_name) = self.open_profile.clone() {
                self.history.remove(&(file_name, draft.id));
            }
        }
    }

    fn clear_profile_history(&mut self, file_name: &str) {
        self.history.retain(|(file, _), _| file != file_name);
    }

    pub fn can_undo(&self) -> bool {
        if self.recording.is_some() {
            return false;
        }
        self.timeline_key()
            .and_then(|key| self.history.get(&key))
            .is_some_and(|history| !history.undo.is_empty())
    }

    pub fn can_redo(&self) -> bool {
        if self.recording.is_some() {
            return false;
        }
        self.timeline_key()
            .and_then(|key| self.history.get(&key))
            .is_some_and(|history| !history.redo.is_empty())
    }

    pub fn undo_selected(&mut self) -> bool {
        self.apply_history(true)
    }

    pub fn redo_selected(&mut self) -> bool {
        self.apply_history(false)
    }

    fn apply_history(&mut self, undo: bool) -> bool {
        if self.recording.is_some() {
            return false;
        }
        if !self.commit_interval_edit() {
            return false;
        }
        let Some(key) = self.timeline_key() else {
            self.status = Status::Error("no macro selected".to_string());
            return false;
        };
        let Some(current) = self.timeline_state(&key) else {
            return false;
        };
        let Some(history) = self.history.get_mut(&key) else {
            self.status = Status::Info(format!(
                "nothing to {}",
                if undo { "undo" } else { "redo" }
            ));
            return false;
        };
        let restored = if undo {
            let Some(state) = history.undo.pop() else {
                self.status = Status::Info("nothing to undo".to_string());
                return false;
            };
            history.redo.push(current);
            state
        } else {
            let Some(state) = history.redo.pop() else {
                self.status = Status::Info("nothing to redo".to_string());
                return false;
            };
            history.undo.push(current);
            state
        };
        if !self.apply_timeline_state(&key, restored) {
            return false;
        }
        self.status = Status::Info(if undo {
            "undid last edit".to_string()
        } else {
            "redid last edit".to_string()
        });
        true
    }

    fn apply_timeline_state(&mut self, key: &(String, String), state: TimelineState) -> bool {
        let selected = self.open_profile.as_deref() == Some(key.0.as_str())
            && self.selected_macro.as_deref() == Some(key.1.as_str());
        if self.open_profile.as_deref() == Some(key.0.as_str()) {
            if let Some(draft) = self.draft.as_mut() {
                if draft.id == key.1 {
                    draft.events = state.events;
                    let len = draft.events.len();
                    if selected {
                        self.selected_event = state.selected_event.filter(|index| *index < len);
                    }
                    return true;
                }
            }
        }
        let Some(doc) = self.profiles.iter_mut().find(|doc| doc.file_name == key.0) else {
            return false;
        };
        let Some(macro_def) = doc
            .file
            .macros
            .iter_mut()
            .find(|m| m.id == key.1 && m.is_deleted == 0)
        else {
            return false;
        };
        macro_def.events = state.events;
        let len = macro_def.events.len();
        doc.sync_dirty();
        if selected {
            self.selected_event = state.selected_event.filter(|index| *index < len);
        }
        true
    }

    pub fn open(&self) -> Option<&ProfileDoc> {
        let open = self.open_profile.as_ref()?;
        self.profiles.iter().find(|p| &p.file_name == open)
    }

    pub fn open_mut(&mut self) -> Option<&mut ProfileDoc> {
        let open = self.open_profile.clone()?;
        self.profiles.iter_mut().find(|p| p.file_name == open)
    }

    pub fn selected(&self) -> Option<&macro_daemon::config::Macro> {
        let id = self.selected_macro.as_ref()?;
        let doc = self.open()?;
        doc.file.macro_by_id(id)
    }

    pub fn selected_draft(&self) -> Option<&MacroDraft> {
        self.draft.as_ref()
    }

    pub fn selected_name(&self) -> Option<&str> {
        if let Some(draft) = &self.draft {
            Some(draft.name.as_str())
        } else {
            self.selected().map(|macro_def| macro_def.name.as_str())
        }
    }

    pub fn selected_events(&self) -> Option<&[MacroEvent]> {
        if let Some(draft) = &self.draft {
            Some(draft.events.as_slice())
        } else {
            self.selected().map(|macro_def| macro_def.events.as_slice())
        }
    }

    pub fn selected_trigger(&self) -> Option<TriggerData> {
        if let Some(draft) = &self.draft {
            draft.trigger.clone()
        } else {
            self.selected_binding()
                .map(|binding| binding.trigger_data.clone())
        }
    }

    fn plain_binding_for_macro(&self, id: &str) -> Option<&macro_daemon::config::Binding> {
        let doc = self.open()?;
        doc.file.bindings.iter().find(|b| {
            b.macro_id.as_deref() == Some(id)
                && b.binding_type == macro_daemon::config::binding_types::CUSTOM_ACTION
        })
    }

    fn referencing_binding_for_macro(&self, id: &str) -> Option<&macro_daemon::config::Binding> {
        let doc = self.open()?;
        doc.file.bindings.iter().find(|b| {
            b.references_macro(id)
                && b.binding_type == macro_daemon::config::binding_types::CUSTOM_ACTION
        })
    }

    pub fn selected_binding(&self) -> Option<&macro_daemon::config::Binding> {
        let id = self.selected_macro.as_ref()?;
        self.plain_binding_for_macro(id.as_str())
            .or_else(|| self.referencing_binding_for_macro(id.as_str()))
    }

    fn events_for_macro(&self, macro_id: &str) -> Option<&[MacroEvent]> {
        if let Some(draft) = &self.draft {
            if draft.id == macro_id {
                return Some(draft.events.as_slice());
            }
        }
        self.open()?
            .file
            .macro_by_id(macro_id)
            .map(|macro_def| macro_def.events.as_slice())
    }

    fn close_picker(&mut self) {
        self.picker = None;
        self.picker_query = TextEdit::default();
    }

    pub fn select_profile(&mut self, file_name: &str) {
        if !self.profiles.iter().any(|p| p.file_name == file_name) {
            return;
        }
        if self.open_profile.as_deref() == Some(file_name) {
            return;
        }
        if !self.commit_interval_edit() {
            return;
        }
        self.recording = None;
        self.discard_draft();
        self.close_picker();
        self.open_profile = Some(file_name.to_string());
        self.clear_selection();
        self.status = Status::Idle;
    }

    pub fn select_macro(&mut self, id: &str) {
        let exists = self
            .open()
            .is_some_and(|doc| doc.file.macro_by_id(id).is_some());
        if !exists {
            return;
        }
        if self.selected_macro.as_deref() == Some(id) {
            return;
        }
        if !self.commit_interval_edit() {
            return;
        }
        self.recording = None;
        self.discard_draft();
        self.close_picker();
        self.selected_macro = Some(id.to_string());
        self.selected_event = None;
        self.status = Status::Idle;
    }

    pub fn select_event(&mut self, index: usize) {
        let Some(count) = self.selected_events().map(|events| events.len()) else {
            return;
        };
        if index >= count {
            return;
        }
        self.selected_event = Some(index);
    }

    pub fn deselect_event(&mut self) {
        self.selected_event = None;
    }

    pub fn new_draft(&mut self) -> bool {
        if self.open().is_none() {
            self.status = Status::Error("no profile open".to_string());
            return false;
        }
        if !self.commit_interval_edit() {
            return false;
        }
        if let Some(draft) = &self.draft {
            if draft.trigger.is_some() || !draft.events.is_empty() {
                self.status = Status::Info(
                    "draft has changes; finish it or use REVERT to discard it".to_string(),
                );
                return false;
            }
        }
        let base = new_macro_id();
        let existing_draft = self.draft.as_ref().map(|draft| draft.id.clone());
        let mut id = base.clone();
        let mut suffix = 1u32;
        while existing_draft.as_deref() == Some(id.as_str())
            || self
                .open()
                .is_some_and(|doc| doc.file.macros.iter().any(|m| m.id == id))
        {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        self.discard_draft();
        self.recording = None;
        self.draft = Some(MacroDraft {
            id: id.clone(),
            name: "new-macro".to_string(),
            trigger: None,
            events: Vec::new(),
        });
        self.selected_macro = Some(id);
        self.selected_event = None;
        self.close_picker();
        self.status = Status::Info("new macro draft: choose a trigger and add events".to_string());
        true
    }

    fn materialize_draft(&mut self) -> bool {
        let Some(draft) = self.draft.as_ref() else {
            return false;
        };
        if !draft.is_complete() {
            return false;
        }
        let Some(draft) = self.draft.take() else {
            return false;
        };
        let Some(trigger) = draft.trigger.clone() else {
            self.draft = Some(draft);
            return false;
        };
        let Some(doc) = self.open_mut() else {
            self.draft = Some(draft);
            return false;
        };
        let mut binding = crate::schema::default_binding(&draft.id);
        binding.trigger_data = trigger;
        doc.file.macros.push(Macro {
            id: draft.id.clone(),
            name: draft.name,
            events: draft.events,
            recording_options: None,
            cloud_last_updated_at: String::new(),
            is_deleted: 0,
            is_new: 0,
        });
        doc.file.bindings.push(binding);
        doc.sync_dirty();
        self.selected_macro = Some(draft.id);
        true
    }

    pub fn begin_picker(&mut self, kind: PickerKind) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        match kind {
            PickerKind::Trigger => {
                if self.selected_macro.is_none() {
                    self.status = Status::Error("no macro selected".to_string());
                    return false;
                }
                if self.draft.is_none() {
                    let Some(binding) = self.selected_binding() else {
                        self.status = Status::Error("selected macro has no binding".to_string());
                        return false;
                    };
                    if binding.trigger_data.as_key().is_none() {
                        self.status = Status::Error(
                            "chord and tap-hold triggers are not editable in the studio".to_string(),
                        );
                        return false;
                    }
                }
            }
            PickerKind::AddPress | PickerKind::AddRelease => {
                if self.selected_events().is_none() {
                    self.status = Status::Error("no macro selected".to_string());
                    return false;
                }
            }
        }
        self.picker = Some(kind);
        let mut query = TextEdit::default();
        query.focused = true;
        self.picker_query = query;
        self.status = Status::Info(
            match kind {
                PickerKind::Trigger => "choose a trigger key",
                PickerKind::AddPress => "choose a key to press",
                PickerKind::AddRelease => "choose a key to release",
            }
            .to_string(),
        );
        true
    }

    pub fn cancel_picker(&mut self) {
        if self.picker.take().is_some() {
            self.picker_query = TextEdit::default();
            self.status = Status::Idle;
        }
    }

    pub fn choose_key(&mut self, code: u16) -> bool {
        let Some(kind) = self.picker.take() else {
            return false;
        };
        self.picker_query = TextEdit::default();
        match kind {
            PickerKind::Trigger => self.choose_trigger(code),
            PickerKind::AddPress => self.insert_key(code, true),
            PickerKind::AddRelease => self.insert_key(code, false),
        }
    }

    pub fn choose_trigger(&mut self, code: u16) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        if self
            .keymap
            .lookup(macro_daemon::keymap::PAGE_KEYBOARD, code)
            .is_none()
        {
            self.status = Status::Error(format!("unknown key usage {code}"));
            return false;
        }
        let trigger = TriggerData::key(code);
        let label = human_trigger(&trigger, &self.keymap);
        if self.draft.is_some() {
            self.draft.as_mut().unwrap().trigger = Some(trigger);
            self.status = Status::Info(format!("trigger set to {label}"));
            self.materialize_draft();
            return true;
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("no macro selected".to_string());
            return false;
        };
        let Some(binding) = self.selected_binding() else {
            self.status = Status::Error("selected macro has no binding".to_string());
            return false;
        };
        if binding.trigger_data.as_key().is_none() {
            self.status = Status::Error(
                "chord and tap-hold triggers are not editable in the studio".to_string(),
            );
            return false;
        }
        self.set_trigger(&id, |trigger_data| {
            *trigger_data = trigger;
        });
        let label = self
            .selected_binding()
            .map(|binding| human_trigger(&binding.trigger_data, &self.keymap))
            .unwrap_or(label);
        self.status = Status::Info(format!("trigger set to {label}"));
        true
    }

    pub fn insert_key(&mut self, code: u16, pressed: bool) -> bool {
        if self
            .keymap
            .lookup(macro_daemon::keymap::PAGE_KEYBOARD, code)
            .is_none()
        {
            self.status = Status::Error(format!("unknown key usage {code}"));
            return false;
        }
        let action = if pressed { "press" } else { "release" };
        let key_label = key_name(macro_daemon::keymap::PAGE_KEYBOARD, code, &self.keymap);
        let before = self.selected_timeline();
        if self.draft.is_some() {
            let index = append_key_event(&mut self.draft.as_mut().unwrap().events, code, pressed);
            self.selected_event = Some(index);
            self.materialize_draft();
            if let Some((key, state)) = before {
                self.push_undo(key, state);
            }
            self.status = Status::Info(format!("inserted {key_label} {action}"));
            return true;
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("no macro selected".to_string());
            return false;
        };
        let index = {
            let Some(doc) = self.open_mut() else {
                return false;
            };
            let Some(macro_def) = doc
                .file
                .macros
                .iter_mut()
                .find(|m| m.id == id && m.is_deleted == 0)
            else {
                self.status = Status::Error("no macro selected".to_string());
                return false;
            };
            let index = append_key_event(&mut macro_def.events, code, pressed);
            doc.sync_dirty();
            index
        };
        if let Some((key, state)) = before {
            self.push_undo(key, state);
        }
        self.selected_event = Some(index);
        self.status = Status::Info(format!("inserted {key_label} {action}"));
        true
    }

    pub fn insert_delay(&mut self) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        let Some(len) = self.selected_events().map(|events| events.len()) else {
            self.status = Status::Error("no macro selected".to_string());
            return false;
        };
        if self.selected_event.is_some_and(|index| index >= len) {
            self.selected_event = None;
        }
        let after = self.selected_event;
        let before = self.selected_timeline();
        if self.draft.is_some() {
            let outcome = insert_delay_after(
                &mut self.draft.as_mut().unwrap().events,
                after,
                DEFAULT_DELAY_MS,
            );
            return match outcome {
                Ok(index) => {
                    self.selected_event = Some(index);
                    self.materialize_draft();
                    if let Some((key, state)) = before {
                        self.push_undo(key, state);
                    }
                    self.status = Status::Info(format!("inserted {DEFAULT_DELAY_MS} ms delay"));
                    true
                }
                Err(err) => {
                    self.status = Status::Error(err.to_string());
                    false
                }
            };
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("no macro selected".to_string());
            return false;
        };
        let outcome = {
            let Some(doc) = self.open_mut() else {
                return false;
            };
            let Some(macro_def) = doc
                .file
                .macros
                .iter_mut()
                .find(|m| m.id == id && m.is_deleted == 0)
            else {
                self.status = Status::Error("no macro selected".to_string());
                return false;
            };
            let outcome = insert_delay_after(&mut macro_def.events, after, DEFAULT_DELAY_MS);
            if outcome.is_ok() {
                doc.sync_dirty();
            }
            outcome
        };
        match outcome {
            Ok(index) => {
                if let Some((key, state)) = before {
                    self.push_undo(key, state);
                }
                self.selected_event = Some(index);
                self.status = Status::Info(format!("inserted {DEFAULT_DELAY_MS} ms delay"));
                true
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
                false
            }
        }
    }

    pub fn delete_selected_event(&mut self) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        let Some(index) = self.selected_event else {
            self.status = Status::Error("select an event first".to_string());
            return false;
        };
        let before = self.selected_timeline();
        if let Some(draft) = self.draft.as_mut() {
            let outcome = delete_event(&mut draft.events, index);
            let len = draft.events.len();
            return match outcome {
                Ok(()) => {
                    self.selected_event = if len == 0 {
                        None
                    } else {
                        Some(index.min(len - 1))
                    };
                    if let Some((key, state)) = before {
                        self.push_undo(key, state);
                    }
                    self.status = Status::Info("deleted event".to_string());
                    true
                }
                Err(err) => {
                    self.status = Status::Error(err.to_string());
                    false
                }
            };
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("select an event first".to_string());
            return false;
        };
        let outcome = {
            let Some(doc) = self.open_mut() else {
                return false;
            };
            let Some(macro_def) = doc
                .file
                .macros
                .iter_mut()
                .find(|m| m.id == id && m.is_deleted == 0)
            else {
                self.status = Status::Error("no macro selected".to_string());
                return false;
            };
            let outcome = delete_event(&mut macro_def.events, index);
            if outcome.is_ok() {
                doc.sync_dirty();
            }
            outcome
        };
        match outcome {
            Ok(()) => {
                let len = self.selected().map(|m| m.events.len()).unwrap_or(0);
                self.selected_event = if len == 0 {
                    None
                } else {
                    Some(index.min(len - 1))
                };
                if let Some((key, state)) = before {
                    self.push_undo(key, state);
                }
                self.status = Status::Info("deleted event".to_string());
                true
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
                false
            }
        }
    }

    pub fn move_selected_event(&mut self, delta: i64) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        let Some(index) = self.selected_event else {
            self.status = Status::Error("select an event first".to_string());
            return false;
        };
        let direction = if delta < 0 { "left" } else { "right" };
        let before = self.selected_timeline();
        if let Some(draft) = self.draft.as_mut() {
            let outcome = move_event(&mut draft.events, index, delta);
            return match outcome {
                Ok(Some(new_index)) => {
                    self.selected_event = Some(new_index);
                    if let Some((key, state)) = before {
                        self.push_undo(key, state);
                    }
                    self.status = Status::Info(format!("moved event {direction}"));
                    true
                }
                Ok(None) => {
                    self.status = Status::Info(format!("already at the {direction} end"));
                    false
                }
                Err(err) => {
                    self.status = Status::Error(err.to_string());
                    false
                }
            };
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("select an event first".to_string());
            return false;
        };
        let outcome = {
            let Some(doc) = self.open_mut() else {
                return false;
            };
            let Some(macro_def) = doc
                .file
                .macros
                .iter_mut()
                .find(|m| m.id == id && m.is_deleted == 0)
            else {
                self.status = Status::Error("no macro selected".to_string());
                return false;
            };
            let outcome = move_event(&mut macro_def.events, index, delta);
            if matches!(outcome, Ok(Some(_))) {
                doc.sync_dirty();
            }
            outcome
        };
        match outcome {
            Ok(Some(new_index)) => {
                self.selected_event = Some(new_index);
                if let Some((key, state)) = before {
                    self.push_undo(key, state);
                }
                self.status = Status::Info(format!("moved event {direction}"));
                true
            }
            Ok(None) => {
                self.status = Status::Info(format!("already at the {direction} end"));
                false
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
                false
            }
        }
    }

    pub fn can_trim_selected(&self) -> bool {
        self.selected_events().is_some_and(can_trim_events)
    }

    pub fn trim_selected(&mut self) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        let before = self.selected_timeline();
        if let Some(draft) = self.draft.as_mut() {
            let changed = trim_events(&mut draft.events);
            if changed {
                self.selected_event = None;
                self.status = Status::Info("trimmed boundary delays".to_string());
                self.materialize_draft();
                if let Some((key, state)) = before {
                    self.push_undo(key, state);
                }
            } else {
                self.status = Status::Info("nothing to trim".to_string());
            }
            return changed;
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("select a macro first".to_string());
            return false;
        };
        let changed = {
            let Some(doc) = self.open_mut() else {
                return false;
            };
            let Some(macro_def) = doc
                .file
                .macros
                .iter_mut()
                .find(|m| m.id == id && m.is_deleted == 0)
            else {
                self.status = Status::Error("no macro selected".to_string());
                return false;
            };
            let changed = trim_events(&mut macro_def.events);
            if changed {
                doc.sync_dirty();
            }
            changed
        };
        if changed {
            self.selected_event = None;
            if let Some((key, state)) = before {
                self.push_undo(key, state);
            }
            self.status = Status::Info("trimmed boundary delays".to_string());
        } else {
            self.status = Status::Info("nothing to trim".to_string());
        }
        changed
    }

    pub fn duplicate_macro(&mut self, id: &str, new_id: String) {
        if !self.commit_interval_edit() {
            return;
        }
        let file_name = self.open_profile.clone();
        let Some(doc) = self.open_mut() else {
            return;
        };
        if doc.file.macros.iter().any(|m| m.id == new_id) {
            return;
        }
        let Some(source) = doc
            .file
            .macros
            .iter()
            .find(|m| m.id == id && m.is_deleted == 0)
        else {
            return;
        };
        let mut copy = source.clone();
        copy.id = new_id.clone();
        copy.name = format!("{} copy", source.name);
        let binding = doc
            .file
            .bindings
            .iter()
            .find(|b| b.macro_id.as_deref() == Some(id))
            .cloned();
        doc.file.macros.push(copy);
        if let Some(mut binding) = binding {
            binding.id = Some(format!("b-{new_id}"));
            binding.macro_id = Some(new_id.clone());
            doc.file.bindings.push(binding);
        }
        doc.sync_dirty();
        self.recording = None;
        self.discard_draft();
        if let Some(file_name) = file_name {
            self.history.remove(&(file_name, new_id.clone()));
        }
        self.close_picker();
        self.selected_macro = Some(new_id);
        self.selected_event = None;
        self.status = Status::Idle;
    }

    pub fn delete_macro(&mut self, id: &str) {
        if !self.commit_interval_edit() {
            return;
        }
        self.recording = None;
        if self.draft.as_ref().is_some_and(|draft| draft.id == id) {
            self.discard_draft();
            self.close_picker();
            self.clear_selection();
            self.status = Status::Idle;
            return;
        }
        let mut removed = false;
        if let Some(doc) = self.open_mut() {
            let before = doc.file.macros.len() + doc.file.bindings.len();
            doc.file.macros.retain(|m| m.id != id);
            doc.file.bindings.retain(|b| !b.references_macro(id));
            removed = before != doc.file.macros.len() + doc.file.bindings.len();
            if removed {
                doc.sync_dirty();
            }
        }
        if removed {
            if let Some(file_name) = self.open_profile.clone() {
                self.history.remove(&(file_name, id.to_string()));
            }
        }
        if self.selected_macro.as_deref() == Some(id) {
            self.clear_selection();
        }
        self.status = Status::Idle;
    }

    pub fn set_trigger(
        &mut self,
        id: &str,
        apply: impl FnOnce(&mut macro_daemon::config::TriggerData),
    ) {
        let has_plain = self.plain_binding_for_macro(id).is_some();
        let plain_is_key = self
            .plain_binding_for_macro(id)
            .is_some_and(|b| b.trigger_data.as_key().is_some());
        let has_reference = self.referencing_binding_for_macro(id).is_some();
        if (has_plain && !plain_is_key) || (!has_plain && has_reference) {
            self.status = Status::Error(
                "chord and tap-hold triggers are not editable in the studio".to_string(),
            );
            return;
        }
        if !has_plain {
            return;
        }
        self.mutate_binding(id, |b| apply(&mut b.trigger_data));
    }

    pub fn set_playback(
        &mut self,
        id: &str,
        apply: impl FnOnce(&mut macro_daemon::config::PlaybackOptions),
    ) {
        let has_plain = self.plain_binding_for_macro(id).is_some();
        if !has_plain && self.referencing_binding_for_macro(id).is_some() {
            self.status = Status::Error(
                "tap-hold target macros run once and do not use studio playback options"
                    .to_string(),
            );
            return;
        }
        self.mutate_binding(id, |b| apply(&mut b.playback_options_data));
    }

    fn mutate_binding(&mut self, id: &str, apply: impl FnOnce(&mut macro_daemon::config::Binding)) {
        let Some(doc) = self.open_mut() else {
            return;
        };
        let Some(binding) = doc.file.bindings.iter_mut().find(|b| {
            b.macro_id.as_deref() == Some(id)
                && b.binding_type == macro_daemon::config::binding_types::CUSTOM_ACTION
        }) else {
            return;
        };
        let changed = {
            let before = binding.clone();
            apply(binding);
            *binding != before
        };
        if changed {
            doc.sync_dirty();
        }
    }

    pub fn set_num_repeat(&mut self, id: &str, value: u8) {
        self.set_playback(id, |p| p.num_repeat = value);
    }

    pub fn set_repeat_delay(&mut self, id: &str, value: u16) {
        self.set_playback(id, |p| p.repeat_delay = value);
    }

    pub fn set_direction(&mut self, id: &str, direction: i8) {
        self.set_playback(id, |p| p.direction = direction);
    }

    pub fn add_app_rule(&mut self, path: String) {
        if path.trim().is_empty() {
            return;
        }
        let Some(doc) = self.open_mut() else {
            return;
        };
        if doc.file.profile.apps.iter().any(|a| a == &path) {
            return;
        }
        doc.file.profile.apps.push(path);
        doc.sync_dirty();
    }

    pub fn remove_app_rule(&mut self, index: usize) {
        let Some(doc) = self.open_mut() else {
            return;
        };
        if index >= doc.file.profile.apps.len() {
            return;
        }
        doc.file.profile.apps.remove(index);
        doc.sync_dirty();
    }

    pub fn update_event(
        &mut self,
        macro_id: &str,
        index: usize,
        apply: impl FnOnce(&mut macro_daemon::config::MacroEvent),
    ) {
        let Some(file_name) = self.open_profile.clone() else {
            return;
        };
        let key = (file_name, macro_id.to_string());
        let before = self.timeline_state(&key);
        let changed = {
            let Some(doc) = self.open_mut() else {
                return;
            };
            let prior = {
                let Some(m) = doc
                    .file
                    .macros
                    .iter_mut()
                    .find(|m| m.id == macro_id && m.is_deleted == 0)
                else {
                    return;
                };
                if index >= m.events.len() {
                    return;
                }
                let previous = m.events[index];
                apply(&mut m.events[index]);
                m.events[index] != previous
            };
            if prior {
                doc.sync_dirty();
            }
            prior
        };
        if changed {
            if let Some(state) = before {
                self.push_undo(key, state);
            }
        }
    }

    pub fn set_interval_ms(
        &mut self,
        macro_id: &str,
        index: usize,
        ms: u32,
    ) -> Result<bool, IntervalError> {
        self.apply_interval(macro_id, index, ms)
    }

    fn apply_interval(
        &mut self,
        macro_id: &str,
        index: usize,
        ms: u32,
    ) -> Result<bool, IntervalError> {
        let key = self
            .open_profile
            .clone()
            .map(|file_name| (file_name, macro_id.to_string()));
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.id == macro_id)
        {
            let Some(key) = key else {
                return Err(IntervalError::MissingMacro);
            };
            let before = self.timeline_state(&key);
            let draft = self.draft.as_mut().unwrap();
            let changed = set_interval_ms(&mut draft.events, index, ms)?;
            if changed {
                if let Some(state) = before {
                    self.push_undo(key, state);
                }
            }
            return Ok(changed);
        }
        let Some(key) = key else {
            return Err(IntervalError::MissingMacro);
        };
        let before = self.timeline_state(&key);
        let changed = {
            let Some(doc) = self.open_mut() else {
                return Err(IntervalError::MissingMacro);
            };
            let changed = {
                let Some(macro_def) = doc
                    .file
                    .macros
                    .iter_mut()
                    .find(|m| m.id == macro_id && m.is_deleted == 0)
                else {
                    return Err(IntervalError::MissingMacro);
                };
                set_interval_ms(&mut macro_def.events, index, ms)?
            };
            if changed {
                doc.sync_dirty();
            }
            changed
        };
        if changed {
            if let Some(state) = before {
                self.push_undo(key, state);
            }
        }
        Ok(changed)
    }

    pub fn begin_interval_edit(&mut self, index: usize) -> bool {
        let Some(macro_id) = self.selected_macro.clone() else {
            self.status = Status::Error("no macro selected".to_string());
            return false;
        };
        if self
            .interval_edit
            .as_ref()
            .is_some_and(|editing| editing.macro_id == macro_id && editing.index == index)
        {
            return true;
        }
        if !self.commit_interval_edit() {
            return false;
        }
        let Some(events) = self.events_for_macro(&macro_id) else {
            return false;
        };
        if index >= events.len() {
            return false;
        }
        let sequential = !events.iter().any(|event| event.timestamp > 0);
        if sequential && events[index].event_type != EventType::Delay {
            self.status = Status::Error(IntervalError::NotEditable.to_string());
            return false;
        }
        let gap = effective_gap_ms(events, index).unwrap_or(0);
        let mut draft = TextEdit::new(gap.to_string());
        draft.anchor = 0;
        draft.focus = draft.text.len();
        draft.focused = true;
        self.interval_draft = draft;
        self.interval_edit = Some(IntervalEdit { macro_id, index });
        self.status = Status::Info(format!("editing interval {gap} ms"));
        true
    }

    pub fn commit_interval_edit(&mut self) -> bool {
        let Some(editing) = self.interval_edit.take() else {
            return true;
        };
        let typed = self.interval_draft.text.trim().parse::<u32>().ok();
        let current = self.current_interval_ms(&editing.macro_id, editing.index);
        let outcome = if typed.is_some_and(|ms| current == Some(u64::from(ms))) {
            Ok((false, typed.unwrap()))
        } else {
            parse_interval_ms(&self.interval_draft.text).and_then(|ms| {
                self.apply_interval(&editing.macro_id, editing.index, ms)
                    .map(|changed| (changed, ms))
            })
        };
        match outcome {
            Ok((changed, ms)) => {
                self.interval_draft = TextEdit::default();
                self.status = Status::Info(if changed {
                    format!("interval set to {ms} ms")
                } else {
                    format!("interval unchanged: {ms} ms")
                });
                true
            }
            Err(err) => {
                self.status = Status::Error(err.to_string());
                self.interval_edit = Some(editing);
                false
            }
        }
    }

    fn current_interval_ms(&self, macro_id: &str, index: usize) -> Option<u64> {
        let events = self.events_for_macro(macro_id)?;
        effective_gap_ms(events, index)
    }

    pub fn commit_interval_on_blur(&mut self) -> bool {
        if self.interval_edit.is_none() {
            return false;
        }
        if self.interval_draft.focused {
            return false;
        }
        if self.commit_interval_edit() {
            return true;
        }
        self.interval_edit = None;
        self.interval_draft = TextEdit::default();
        true
    }

    pub fn cancel_interval_edit(&mut self) {
        if self.interval_edit.take().is_some() {
            self.interval_draft = TextEdit::default();
            self.status = Status::Idle;
        }
    }

    fn recording_target(&self) -> Option<(RecordTarget, String)> {
        if let Some(draft) = &self.draft {
            return Some((
                RecordTarget::Draft {
                    macro_id: draft.id.clone(),
                },
                draft.name.clone(),
            ));
        }
        let doc = self.open()?;
        let id = self.selected_macro.as_ref()?;
        let macro_def = doc.file.macro_by_id(id)?;
        if macro_def.is_deleted != 0 {
            return None;
        }
        Some((
            RecordTarget::Macro {
                file_name: doc.file_name.clone(),
                macro_id: id.clone(),
            },
            macro_def.name.clone(),
        ))
    }

    pub fn start_recording(&mut self, tx: &mut Tx) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        if self.recording.is_some() {
            return false;
        }
        self.close_picker();
        let Some((target, _)) = self.recording_target() else {
            self.status = Status::Error("select a macro before recording".to_string());
            return false;
        };
        let next_poll_at = tx.clock() + RECORD_POLL_S;
        self.recording = Some(ActiveRecording {
            target,
            capture: Capture::new(tx.clock(), tx.input_time()),
            elapsed_ms: 0,
            next_poll_at,
        });
        self.status = Status::Info(
            "recording: focused window only; press keys, then STOP or CANCEL".to_string(),
        );
        tx.focus("record-panel", false);
        tx.wake_at(next_poll_at);
        true
    }

    pub fn toggle_recording(&mut self, tx: &mut Tx) -> bool {
        if self.recording.is_some() {
            self.stop_recording(tx)
        } else {
            self.start_recording(tx)
        }
    }

    pub fn stop_recording(&mut self, tx: &mut Tx) -> bool {
        let Some(active) = self.recording.as_ref() else {
            return false;
        };
        let now_ms = active.capture.sample_ms(tx.clock(), tx.input_time());
        self.finish_recording(tx, StopReason::Stop, now_ms, true)
    }

    pub fn cancel_recording(&mut self, tx: &mut Tx) -> bool {
        let Some(active) = self.recording.take() else {
            return false;
        };
        let count = active.capture.key_count();
        self.status = Status::Info(if count == 0 {
            "recording cancelled; macro unchanged".to_string()
        } else {
            format!(
                "recording cancelled; {count} captured key event{} discarded",
                plural(count)
            )
        });
        tx.blur();
        true
    }

    fn ignore_recording_key(&mut self, elapsed: u64) {
        let Some(active) = self.recording.as_mut() else {
            return;
        };
        active.elapsed_ms = elapsed;
        active.capture.note_ignored();
        let ignored = active.capture.ignored();
        self.status = Status::Info(format!(
            "recording: unsupported key ignored ({ignored} ignored)"
        ));
    }

    pub fn record_physical_input(&mut self, event: &PhysicalInput, tx: &mut Tx) -> bool {
        let Some(active) = self.recording.as_ref() else {
            return false;
        };
        let elapsed = active.capture.sample_ms(tx.clock(), tx.input_time());
        match event {
            PhysicalInput::Key {
                key,
                pressed,
                repeat,
                ..
            } => {
                if *repeat {
                    return true;
                }
                let Some(code) = hid_usage(*key) else {
                    self.ignore_recording_key(elapsed);
                    return true;
                };
                if self
                    .keymap
                    .lookup(macro_daemon::keymap::PAGE_KEYBOARD, code)
                    .is_none()
                {
                    self.ignore_recording_key(elapsed);
                    return true;
                }
                let label =
                    key_name(macro_daemon::keymap::PAGE_KEYBOARD, code, &self.keymap);
                let outcome = {
                    let Some(active) = self.recording.as_mut() else {
                        return true;
                    };
                    active.elapsed_ms = elapsed;
                    active.capture.push_key(code, *pressed, elapsed)
                };
                match outcome {
                    PushOutcome::Added => {
                        let count = self
                            .recording
                            .as_ref()
                            .map(|active| active.capture.key_count())
                            .unwrap_or(0);
                        self.status = Status::Info(format!(
                            "recording: {label} {} captured ({count} event{})",
                            if *pressed { "press" } else { "release" },
                            plural(count)
                        ));
                    }
                    PushOutcome::Ignored => {
                        self.status = Status::Info(format!(
                            "recording: {label} release ignored (press was not captured)"
                        ));
                    }
                    PushOutcome::LimitReached => {
                        self.finish_recording(tx, StopReason::EventLimit, elapsed, true);
                    }
                }
                true
            }
            PhysicalInput::FocusLost => {
                self.finish_recording(tx, StopReason::FocusLost, elapsed, false);
                true
            }
            PhysicalInput::Modifiers(_) => {
                if let Some(active) = self.recording.as_mut() {
                    active.elapsed_ms = elapsed;
                }
                true
            }
        }
    }

    fn finish_recording(
        &mut self,
        tx: &mut Tx,
        reason: StopReason,
        now_ms: u64,
        release_focus: bool,
    ) -> bool {
        let Some(active) = self.recording.take() else {
            return false;
        };
        if release_focus {
            tx.blur();
        }
        let RecordedTake {
            events,
            key_events,
            planned_ms,
            synthesized_releases,
            ignored,
        } = active.capture.finalize(now_ms);
        let prefix = match reason {
            StopReason::Stop => None,
            StopReason::FocusLost => Some("recording stopped (focus lost)"),
            StopReason::Timeout => Some("recording stopped (2 min limit)"),
            StopReason::EventLimit => Some("recording stopped (event limit)"),
        };
        if events.is_empty() {
            let mut message = String::new();
            if let Some(prefix) = prefix {
                message.push_str(prefix);
                message.push_str(": ");
            }
            message.push_str("nothing captured");
            self.status = Status::Info(message);
            return true;
        }
        let Some(name) = self.apply_recorded(&active.target, events) else {
            self.status =
                Status::Error("recording stopped; target macro is no longer open".to_string());
            return true;
        };
        let draft_pending =
            matches!(active.target, RecordTarget::Draft { .. }) && self.draft.is_some();
        let mut message = String::new();
        if let Some(prefix) = prefix {
            message.push_str(prefix);
            message.push_str(": ");
        }
        message.push_str(&format!(
            "recorded {key_events} key event{} into {name}, {planned_ms} planned ms",
            plural(key_events)
        ));
        if synthesized_releases > 0 {
            message.push_str(&format!(
                "; released {synthesized_releases} held key{}",
                plural(synthesized_releases)
            ));
        }
        if ignored > 0 {
            message.push_str(&format!(
                "; ignored {ignored} unsupported key event{}",
                plural(ignored)
            ));
        }
        if draft_pending {
            message.push_str("; choose a trigger for the draft");
        } else {
            message.push_str("; edit intervals or TRIM before saving");
        }
        self.status = Status::Info(message);
        true
    }

    fn apply_recorded(&mut self, target: &RecordTarget, events: Vec<MacroEvent>) -> Option<String> {
        match target {
            RecordTarget::Draft { macro_id } => {
                let (id, name) = {
                    let draft = self.draft.as_ref()?;
                    if draft.id != *macro_id {
                        return None;
                    }
                    (draft.id.clone(), draft.name.clone())
                };
                let file_name = self.open_profile.clone()?;
                let key = (file_name, macro_id.clone());
                let before = self.timeline_state(&key);
                let changed = before
                    .as_ref()
                    .is_some_and(|state| state.events != events);
                self.draft.as_mut()?.events = events;
                self.selected_event = None;
                self.selected_macro = Some(id);
                self.materialize_draft();
                if changed {
                    if let Some(state) = before {
                        self.push_undo(key, state);
                    }
                }
                Some(name)
            }
            RecordTarget::Macro {
                file_name,
                macro_id,
            } => {
                let key = (file_name.clone(), macro_id.clone());
                let before = self.timeline_state(&key);
                let changed = before
                    .as_ref()
                    .is_some_and(|state| state.events != events);
                let name = {
                    let doc = self
                        .profiles
                        .iter_mut()
                        .find(|doc| doc.file_name == *file_name)?;
                    let name = {
                        let macro_def = doc
                            .file
                            .macros
                            .iter_mut()
                            .find(|m| m.id == *macro_id && m.is_deleted == 0)?;
                        let name = macro_def.name.clone();
                        macro_def.events = events;
                        name
                    };
                    doc.dirty = true;
                    name
                };
                if changed {
                    if let Some(state) = before {
                        self.push_undo(key, state);
                    }
                }
                if self.open_profile.as_deref() == Some(file_name.as_str())
                    && self.selected_macro.as_deref() == Some(macro_id.as_str())
                {
                    self.selected_event = None;
                }
                Some(name)
            }
        }
    }

    pub fn poll_recording(&mut self, tx: &mut Tx) -> bool {
        let Some(active) = self.recording.as_ref() else {
            return false;
        };
        let elapsed = active.capture.sample_ms(tx.clock(), tx.input_time());
        if elapsed >= MAX_RECORD_MS {
            self.finish_recording(tx, StopReason::Timeout, MAX_RECORD_MS, true);
            return true;
        }
        let now = tx.clock();
        let Some(active) = self.recording.as_mut() else {
            return false;
        };
        if active.next_poll_at <= now {
            while active.next_poll_at <= now {
                active.next_poll_at += RECORD_POLL_S;
            }
            tx.wake_at(active.next_poll_at);
        }
        if active.elapsed_ms == elapsed {
            return false;
        }
        active.elapsed_ms = elapsed;
        true
    }

    pub fn save_conflict(&self) -> Option<&SaveConflict> {
        self.open().and_then(|doc| doc.conflict.as_ref())
    }

    pub fn save_open_profile(&mut self) -> Result<()> {
        self.write_open_profile(false)
    }

    pub fn overwrite_open_profile(&mut self) -> Result<()> {
        self.write_open_profile(true)
    }

    fn write_open_profile(&mut self, overwrite: bool) -> Result<()> {
        if !self.commit_interval_edit() {
            anyhow::bail!("interval is invalid");
        }
        self.close_picker();
        if let Some(missing) = self.draft.as_ref().map(|draft| draft.missing()) {
            anyhow::bail!("draft is incomplete: {missing}");
        }
        let Some(file_name) = self.open_profile.clone() else {
            anyhow::bail!("no profile open");
        };
        let link_path = self.dir.join(&file_name);
        let _lock = ProfileLock::acquire(&link_path)?;
        let path = resolve_write_path(&link_path)?;
        let mut conflict = None;
        let mut text = String::new();
        {
            let Some(doc) = self.open_mut() else {
                anyhow::bail!("no profile open");
            };
            if !overwrite {
                let kind = match disk_state(&path, &file_name, &doc.baseline)? {
                    DiskState::Current => None,
                    DiskState::Changed => Some(SaveConflictKind::ChangedOnDisk),
                    DiskState::Removed => Some(SaveConflictKind::RemovedFromDisk),
                };
                if let Some(kind) = kind {
                    let pending = SaveConflict {
                        file_name: file_name.clone(),
                        kind,
                    };
                    doc.conflict = Some(pending.clone());
                    conflict = Some(pending);
                }
            }
            if conflict.is_none() {
                doc.file.validate()?;
                text = serde_json::to_string_pretty(&doc.file)?;
            }
        }
        if let Some(conflict) = conflict {
            let summary = conflict.summary();
            self.status = Status::Error(summary.clone());
            anyhow::bail!(
                "{summary}. Your edits are still here. Use RELOAD to load the disk version or OVERWRITE to save yours."
            );
        }
        write_atomic(&path, text.as_bytes())?;
        let Some(doc) = self.open_mut() else {
            anyhow::bail!("no profile open");
        };
        doc.baseline = doc.file.clone();
        doc.dirty = false;
        doc.conflict = None;
        self.status = Status::Info(format!("Saved {file_name}"));
        Ok(())
    }

    pub fn reload_open_profile(&mut self) -> bool {
        self.recording = None;
        let Some(file_name) = self.open_profile.clone() else {
            self.status = Status::Error("no profile open".to_string());
            return false;
        };
        let path = self.dir.join(&file_name);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.profiles.retain(|doc| doc.file_name != file_name);
                self.clear_profile_history(&file_name);
                self.draft = None;
                self.close_picker();
                self.interval_edit = None;
                self.interval_draft = TextEdit::default();
                if self.open_profile.as_deref() == Some(file_name.as_str()) {
                    self.open_profile = self.profiles.first().map(|doc| doc.file_name.clone());
                    self.clear_selection();
                }
                self.status = Status::Info(format!(
                    "{file_name} is no longer on disk; removed it from the workspace"
                ));
                return true;
            }
            Err(err) => {
                self.status = Status::Error(format!(
                    "cannot reload {file_name}: reading {}: {err}",
                    path.display()
                ));
                return false;
            }
        };
        let mut file = match Self::parse_profile_text(&text, &file_name) {
            Ok(file) => file,
            Err(err) => {
                self.status = Status::Error(format!("cannot reload {file_name}: {err:#}"));
                return false;
            }
        };
        if file.profile.name.is_empty() {
            file.profile.name = profile_stem(&file_name).to_string();
        }
        let Some(doc) = self.profiles.iter_mut().find(|doc| doc.file_name == file_name) else {
            return false;
        };
        doc.file = file;
        doc.baseline = doc.file.clone();
        doc.dirty = false;
        doc.conflict = None;
        self.clear_profile_history(&file_name);
        self.draft = None;
        self.close_picker();
        self.interval_edit = None;
        self.interval_draft = TextEdit::default();
        let selection_valid = match (&self.selected_macro, self.open()) {
            (Some(id), Some(doc)) => doc.file.macro_by_id(id).is_some(),
            _ => false,
        };
        if !selection_valid {
            self.clear_selection();
        } else if let Some(index) = self.selected_event {
            let len = self
                .selected()
                .map(|macro_def| macro_def.events.len())
                .unwrap_or(0);
            if index >= len {
                self.selected_event = None;
            }
        }
        self.status = Status::Info(format!("Reloaded {file_name} from disk"));
        true
    }

    pub fn reload(&mut self) {
        self.load_dir(&self.dir.clone());
    }

    pub fn entries(&self) -> Vec<MacroEntry> {
        let mut entries = Vec::new();
        for doc in &self.profiles {
            let profile_name = if doc.file.profile.name.is_empty() {
                profile_stem(&doc.file_name).to_string()
            } else {
                doc.file.profile.name.clone()
            };
            for macro_def in &doc.file.macros {
                if macro_def.is_deleted != 0 {
                    continue;
                }
                entries.push(MacroEntry {
                    file_name: doc.file_name.clone(),
                    profile_name: profile_name.clone(),
                    id: macro_def.id.clone(),
                    name: macro_def.name.clone(),
                });
            }
        }
        entries.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.file_name.cmp(&b.file_name))
                .then(a.id.cmp(&b.id))
        });
        entries
    }

    pub fn select_entry(&mut self, file_name: &str, id: &str) {
        self.select_profile(file_name);
        self.select_macro(id);
    }

    pub fn clear_selected_events(&mut self) {
        if !self.commit_interval_edit() {
            return;
        }
        let before = self.selected_timeline();
        if let Some(draft) = self.draft.as_mut() {
            if draft.events.is_empty() {
                self.status = Status::Info("already clear".to_string());
                return;
            }
            draft.events.clear();
            self.selected_event = None;
            if let Some((key, state)) = before {
                self.push_undo(key, state);
            }
            self.status = Status::Info("cleared events".to_string());
            return;
        }
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("no macro selected".to_string());
            return;
        };
        let cleared = {
            let Some(doc) = self.open_mut() else {
                return;
            };
            let cleared = {
                let Some(macro_def) = doc.file.macros.iter_mut().find(|m| m.id == id) else {
                    return;
                };
                if macro_def.events.is_empty() {
                    false
                } else {
                    macro_def.events.clear();
                    true
                }
            };
            if cleared {
                doc.sync_dirty();
            }
            cleared
        };
        if !cleared {
            self.status = Status::Info("already clear".to_string());
            return;
        }
        self.selected_event = None;
        if let Some((key, state)) = before {
            self.push_undo(key, state);
        }
        self.status = Status::Info("cleared events".to_string());
    }

    pub fn play_selected(&mut self) {
        if !self.commit_interval_edit() {
            return;
        }
        self.close_picker();
        if let Some(missing) = self.draft.as_ref().map(|draft| draft.missing()) {
            self.status = Status::Error(format!("draft is incomplete: {missing}"));
            return;
        }
        let Some(events) = self.selected().map(|m| m.events.clone()) else {
            self.status = Status::Error("no macro selected".to_string());
            return;
        };
        let name = self
            .selected()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "macro".to_string());
        let opts = self
            .selected_binding()
            .filter(|binding| {
                self.selected_macro
                    .as_deref()
                    .is_some_and(|id| binding.macro_id.as_deref() == Some(id))
            })
            .map(|binding| binding.playback_options_data)
            .unwrap_or_default();
        let plan = macro_daemon::diagnostics::TimingPlan::from_events(&events, &opts);
        let mut injector = macro_daemon::MockInjector::new();
        let mut wait = macro_daemon::clock::FakeWait::default();
        let mut runner = macro_daemon::engine::Runner::new(&mut injector, &self.keymap, &mut wait);
        let mut gate = |_iteration: u32| false;
        match runner.execute(&events, &opts, &mut gate) {
            Ok(stats) => {
                let preview =
                    macro_daemon::diagnostics::SimulatedPreview::from_stats(&name, &stats, plan);
                self.status = Status::Info(preview.summary());
            }
            Err(err) => self.status = Status::Error(format!("play failed: {err:#}")),
        }
    }
}

impl Default for Workspace {
    fn default() -> Self {
        Self::new()
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

pub fn poll_interval_edit(ws: &mut Workspace, _t: f64, tx: &mut rune::Tx) -> bool {
    let mut changed = ws.commit_interval_on_blur();
    changed |= ws.poll_recording(tx);
    changed
}
