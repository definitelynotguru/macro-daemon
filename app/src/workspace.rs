use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use macro_daemon::config::{EventType, ProfileFile};
use rune::TextEdit;

use crate::schema::{effective_gap_ms, parse_interval_ms, set_interval_ms, IntervalError};

pub struct ProfileDoc {
    pub file_name: String,
    pub file: ProfileFile,
    pub dirty: bool,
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
    pub id: String,
    pub name: String,
}

pub struct IntervalEdit {
    pub macro_id: String,
    pub index: usize,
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
    pub status: Status,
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
            status: Status::Idle,
        }
    }

    pub fn load_dir(&mut self, dir: &Path) {
        self.dir = dir.to_path_buf();
        self.interval_edit = None;
        self.interval_draft = TextEdit::default();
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
                        file.profile.name = file_name.trim_end_matches(".json").to_string();
                    }
                    docs.push(ProfileDoc {
                        file_name,
                        file,
                        dirty: false,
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
        let file: ProfileFile =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        file.validate()
            .with_context(|| format!("validating {}", path.display()))?;
        Ok(file)
    }

    fn clear_selection(&mut self) {
        self.selected_macro = None;
        self.selected_event = None;
    }

    pub fn dirty(&self) -> bool {
        self.profiles.iter().any(|p| p.dirty)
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

    pub fn selected_binding(&self) -> Option<&macro_daemon::config::Binding> {
        let doc = self.open()?;
        let id = self.selected_macro.as_ref()?;
        doc.file.bindings.iter().find(|b| {
            b.macro_id.as_deref() == Some(id.as_str())
                && b.binding_type == macro_daemon::config::binding_types::CUSTOM_ACTION
        })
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
        self.selected_macro = Some(id.to_string());
        self.selected_event = None;
        self.status = Status::Idle;
    }

    pub fn select_event(&mut self, index: usize) {
        let Some(count) = self.selected().map(|m| m.events.len()) else {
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

    pub fn new_macro(&mut self, id: String, binding: macro_daemon::config::Binding) -> bool {
        if !self.commit_interval_edit() {
            return false;
        }
        let Some(doc) = self.open_mut() else {
            return false;
        };
        if doc.file.macros.iter().any(|m| m.id == id) {
            return false;
        }
        doc.dirty = true;
        doc.file.macros.push(macro_daemon::config::Macro {
            id: id.clone(),
            name: "new-macro".to_string(),
            events: Vec::new(),
            recording_options: None,
            cloud_last_updated_at: String::new(),
            is_deleted: 0,
            is_new: 0,
        });
        doc.file.bindings.push(binding);
        self.selected_macro = Some(id);
        self.selected_event = None;
        self.status = Status::Idle;
        true
    }

    pub fn duplicate_macro(&mut self, id: &str, new_id: String) {
        if !self.commit_interval_edit() {
            return;
        }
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
        doc.dirty = true;
        self.selected_macro = Some(new_id);
        self.selected_event = None;
        self.status = Status::Idle;
    }

    pub fn delete_macro(&mut self, id: &str) {
        if !self.commit_interval_edit() {
            return;
        }
        if let Some(doc) = self.open_mut() {
            let before = doc.file.macros.len() + doc.file.bindings.len();
            doc.file.macros.retain(|m| m.id != id);
            doc.file
                .bindings
                .retain(|b| b.macro_id.as_deref() != Some(id));
            if before != doc.file.macros.len() + doc.file.bindings.len() {
                doc.dirty = true;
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
        self.mutate_binding(id, |b| apply(&mut b.trigger_data));
    }

    pub fn set_playback(
        &mut self,
        id: &str,
        apply: impl FnOnce(&mut macro_daemon::config::PlaybackOptions),
    ) {
        self.mutate_binding(id, |b| apply(&mut b.playback_options_data));
    }

    fn mutate_binding(&mut self, id: &str, apply: impl FnOnce(&mut macro_daemon::config::Binding)) {
        let Some(doc) = self.open_mut() else {
            return;
        };
        let Some(binding) = doc
            .file
            .bindings
            .iter_mut()
            .find(|b| b.macro_id.as_deref() == Some(id))
        else {
            return;
        };
        apply(binding);
        doc.dirty = true;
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
        doc.dirty = true;
    }

    pub fn remove_app_rule(&mut self, index: usize) {
        let Some(doc) = self.open_mut() else {
            return;
        };
        if index >= doc.file.profile.apps.len() {
            return;
        }
        doc.file.profile.apps.remove(index);
        doc.dirty = true;
    }

    pub fn update_event(
        &mut self,
        macro_id: &str,
        index: usize,
        apply: impl FnOnce(&mut macro_daemon::config::MacroEvent),
    ) {
        let Some(doc) = self.open_mut() else {
            return;
        };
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
        let before = m.events[index];
        apply(&mut m.events[index]);
        if m.events[index] != before {
            doc.dirty = true;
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
        let Some(doc) = self.open_mut() else {
            return Err(IntervalError::MissingMacro);
        };
        let Some(macro_def) = doc
            .file
            .macros
            .iter_mut()
            .find(|m| m.id == macro_id && m.is_deleted == 0)
        else {
            return Err(IntervalError::MissingMacro);
        };
        let changed = set_interval_ms(&mut macro_def.events, index, ms)?;
        if changed {
            doc.dirty = true;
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
        let Some(events) = self.open().and_then(|doc| {
            doc.file
                .macro_by_id(&macro_id)
                .map(|macro_def| &macro_def.events)
        }) else {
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
        let macro_def = self.open()?.file.macro_by_id(macro_id)?;
        effective_gap_ms(&macro_def.events, index)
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

    pub fn save_open_profile(&mut self) -> Result<()> {
        if !self.commit_interval_edit() {
            anyhow::bail!("interval is invalid");
        }
        let Some(file_name) = self.open_profile.clone() else {
            anyhow::bail!("no profile open");
        };
        let text = {
            let Some(doc) = self.open_mut() else {
                anyhow::bail!("no profile open");
            };
            doc.file.validate()?;
            serde_json::to_string_pretty(&doc.file)?
        };
        let path = self.dir.join(&file_name);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        if let Some(doc) = self.open_mut() {
            doc.dirty = false;
        }
        self.status = Status::Info(format!("Saved {file_name}"));
        Ok(())
    }

    pub fn reload(&mut self) {
        self.load_dir(&self.dir.clone());
    }

    pub fn entries(&self) -> Vec<MacroEntry> {
        let mut entries = Vec::new();
        for doc in &self.profiles {
            for macro_def in &doc.file.macros {
                if macro_def.is_deleted != 0 {
                    continue;
                }
                entries.push(MacroEntry {
                    file_name: doc.file_name.clone(),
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
        let Some(id) = self.selected_macro.clone() else {
            self.status = Status::Error("no macro selected".to_string());
            return;
        };
        let Some(doc) = self.open_mut() else {
            return;
        };
        let Some(macro_def) = doc.file.macros.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if macro_def.events.is_empty() {
            self.status = Status::Info("already clear".to_string());
            return;
        }
        macro_def.events.clear();
        doc.dirty = true;
        self.selected_event = None;
        self.status = Status::Info("cleared events".to_string());
    }

    pub fn play_selected(&mut self) {
        if !self.commit_interval_edit() {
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
            .map(|binding| binding.playback_options_data)
            .unwrap_or_default();
        let mut injector = macro_daemon::MockInjector::new();
        let mut wait = macro_daemon::clock::FakeWait::default();
        let mut runner = macro_daemon::engine::Runner::new(&mut injector, &self.keymap, &mut wait);
        let mut gate = |_iteration: u32| false;
        match runner.execute(&events, &opts, &mut gate) {
            Ok(stats) => {
                self.status = Status::Info(format!(
                    "played {name} through MockInjector: {} injected, {} planned ms (engine-level, no device)",
                    stats.injected, stats.planned_ms
                ));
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

pub fn poll_interval_edit(ws: &mut Workspace, _t: f64, _tx: &mut rune::Tx) -> bool {
    ws.commit_interval_on_blur()
}
