use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use macro_daemon::clock::RealWait;
use macro_daemon::config::{
    binding_types, Binding, EventType, Macro, MacroEvent, PlaybackOptions, PlaybackType,
    ProfileFile, ProfileMeta, ProfileSet, TriggerData, TriggerKey, CONFIG_VERSION,
};
use macro_daemon::engine::Runner;
use macro_daemon::inject::{MockEvent, MockInjector};
use macro_daemon::keymap::{KeySearchError, Keymap};
use serde::Serialize;
use serde_json::{json, Value};

pub const MAX_HOLD_MS: u32 = 60_000;
pub const MAX_SEQUENCE_STEPS: usize = 32;
const MAX_ITERS: usize = 30;
const MAX_PROOF_TOTAL_MS: u64 = 60_000;
const MAX_SEQUENCE_TOTAL_MS: u64 = 60_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedKey {
    pub query: String,
    pub evdev_name: String,
    pub page: u8,
    pub hid_usage: u16,
    pub evdev: i32,
}

pub fn resolve_key(name: &str) -> Result<ResolvedKey> {
    let keymap = Keymap::load_embedded().context("loading embedded keymap")?;
    let query = name.trim();
    let key = match keymap.search(query) {
        Ok(key) => key,
        Err(KeySearchError::Unknown) => bail!("unknown key `{name}`"),
        Err(KeySearchError::Ambiguous(keys)) => {
            let names: Vec<&str> = keys.iter().map(|key| key.name.as_str()).collect();
            bail!("ambiguous key `{query}`: {}", names.join(", "));
        }
    };
    Ok(ResolvedKey {
        query: query.to_string(),
        evdev_name: key.name,
        page: key.page,
        hid_usage: key.code,
        evdev: key.evdev,
    })
}

pub struct BindHold {
    pub profiles_dir: PathBuf,
    pub profile: String,
    pub trigger: String,
    pub hold_key: String,
    pub hold_ms: u32,
    pub replace: bool,
    pub preview: bool,
    pub preview_token: Option<String>,
}

pub struct BindSequence {
    pub profiles_dir: PathBuf,
    pub profile: String,
    pub trigger: String,
    pub steps: Vec<SequenceStep>,
    pub replace: bool,
    pub preview: bool,
    pub preview_token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Down,
    Up,
    Tap,
}

impl KeyAction {
    fn as_str(self) -> &'static str {
        match self {
            KeyAction::Down => "down",
            KeyAction::Up => "up",
            KeyAction::Tap => "tap",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SequenceStep {
    Key { key: String, action: KeyAction },
    Delay { delay_ms: u32 },
}

pub fn parse_sequence_steps(value: &Value) -> Result<Vec<SequenceStep>> {
    let Some(items) = value.as_array() else {
        bail!("steps must be an array of step objects");
    };
    if items.is_empty() {
        bail!("steps must contain at least 1 step");
    }
    if items.len() > MAX_SEQUENCE_STEPS {
        bail!(
            "steps must contain at most {MAX_SEQUENCE_STEPS} steps, got {}",
            items.len()
        );
    }
    let mut steps = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(object) = item.as_object() else {
            bail!("steps[{index}] must be an object");
        };
        for key in object.keys() {
            if !matches!(key.as_str(), "key" | "action" | "delay_ms") {
                bail!("steps[{index}] has unknown field `{key}` (allowed: key, action, delay_ms)");
            }
        }
        let has_delay = object.contains_key("delay_ms");
        let has_key = object.contains_key("key");
        let has_action = object.contains_key("action");
        if has_delay {
            if has_key || has_action {
                bail!(
                    "steps[{index}] must be either a key step (`key` + `action`) or a delay step (`delay_ms`), not both"
                );
            }
            let Some(delay_ms) = object.get("delay_ms").and_then(Value::as_u64) else {
                bail!("steps[{index}].delay_ms must be an integer from 0 to {MAX_HOLD_MS}");
            };
            if delay_ms > u64::from(MAX_HOLD_MS) {
                bail!("steps[{index}].delay_ms must be from 0 to {MAX_HOLD_MS}, got {delay_ms}");
            }
            steps.push(SequenceStep::Delay {
                delay_ms: delay_ms as u32,
            });
        } else {
            if !has_key || !has_action {
                bail!(
                    "steps[{index}] must have `key` and `action` (down, up, or tap), or `delay_ms`"
                );
            }
            let Some(key) = object.get("key").and_then(Value::as_str) else {
                bail!("steps[{index}].key must be a string");
            };
            if key.trim().is_empty() {
                bail!("steps[{index}].key must not be empty");
            }
            let Some(action) = object.get("action").and_then(Value::as_str) else {
                bail!("steps[{index}].action must be `down`, `up`, or `tap`");
            };
            let action = match action {
                "down" => KeyAction::Down,
                "up" => KeyAction::Up,
                "tap" => KeyAction::Tap,
                other => {
                    bail!("steps[{index}].action must be `down`, `up`, or `tap`, got `{other}`")
                }
            };
            steps.push(SequenceStep::Key {
                key: key.to_string(),
                action,
            });
        }
    }
    Ok(steps)
}

#[derive(Clone, Copy)]
struct BindRequest<'a> {
    profiles_dir: &'a Path,
    profile: &'a str,
    replace: bool,
    preview: bool,
    preview_token: Option<&'a str>,
}

struct MacroDraft {
    kind: &'static str,
    binding_id: String,
    macro_id: String,
    name: String,
    events: Vec<MacroEvent>,
}

#[derive(Debug, Clone, Serialize)]
struct AffectedMacro {
    id: String,
    name: String,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    events: Vec<MacroEvent>,
}

struct WritePlan {
    file: ProfileFile,
    file_exists: bool,
    binding_id: String,
    macro_id: String,
    new_binding: Binding,
    new_macro: Macro,
    old_bindings: Vec<Binding>,
    displaced_bindings: Vec<Binding>,
    old_macro: Option<Macro>,
    affected_macros: Vec<AffectedMacro>,
    removed_macros: Vec<Macro>,
    requires_replace: bool,
    conflict: Value,
}

impl WritePlan {
    fn report(
        &self,
        path: &Path,
        trigger: &ResolvedKey,
        preview: bool,
        preview_token: Option<&str>,
        extra: &Value,
    ) -> Value {
        let old_binding = self
            .displaced_bindings
            .first()
            .or_else(|| self.old_bindings.first());
        let mut value = json!({
            "preview": preview,
            "written": !preview,
            "path": path.display().to_string(),
            "file_exists": self.file_exists,
            "profile": self.file.profile.name,
            "proposed_file": &self.file,
            "trigger": trigger,
            "binding_id": self.binding_id,
            "macro_id": self.macro_id,
            "old_binding": old_binding,
            "old_bindings": &self.old_bindings,
            "old_macro": &self.old_macro,
            "new_binding": &self.new_binding,
            "new_macro": &self.new_macro,
            "new_events": &self.new_macro.events,
            "affected_macros": &self.affected_macros,
            "requires_replace": self.requires_replace,
            "conflict": &self.conflict,
            "replaces_bindings": self
                .displaced_bindings
                .iter()
                .filter_map(|binding| binding.id.clone())
                .collect::<Vec<_>>(),
            "removed_macros": self
                .removed_macros
                .iter()
                .map(|macro_row| macro_row.id.clone())
                .collect::<Vec<_>>(),
        });
        if let (Some(object), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
            for (key, item) in extra {
                object.insert(key.clone(), item.clone());
            }
        }
        if let Some(token) = preview_token {
            value["preview_token"] = json!(token);
        }
        value
    }
}

pub fn bind_hold(args: BindHold) -> Result<Value> {
    if args.hold_ms > MAX_HOLD_MS {
        bail!("hold_ms must be at most {MAX_HOLD_MS}");
    }
    let trigger = resolve_key(&args.trigger)?;
    let hold = resolve_key(&args.hold_key)?;
    let draft = MacroDraft {
        kind: "hold",
        binding_id: format!("trig-{}", trigger.evdev_name),
        macro_id: format!("hold-{}", trigger.evdev_name),
        name: format!("hold {} for {} ms", hold.evdev_name, args.hold_ms),
        events: vec![
            key_event(&hold, true),
            MacroEvent::delay(args.hold_ms),
            key_event(&hold, false),
        ],
    };
    let extra = json!({
        "hold_key": &hold,
        "hold_ms": args.hold_ms,
    });
    let request = BindRequest {
        profiles_dir: &args.profiles_dir,
        profile: &args.profile,
        replace: args.replace,
        preview: args.preview,
        preview_token: args.preview_token.as_deref(),
    };
    bind_macro(&request, &trigger, &draft, &extra)
}

pub fn bind_sequence(args: BindSequence) -> Result<Value> {
    let trigger = resolve_key(&args.trigger)?;
    let mut events: Vec<MacroEvent> = Vec::new();
    let mut held: Vec<ResolvedKey> = Vec::new();
    let mut normalized_steps: Vec<Value> = Vec::new();
    let mut summary: Vec<String> = Vec::new();
    let mut total_delay_ms: u64 = 0;
    let mut key_steps: usize = 0;

    for (index, step) in args.steps.iter().enumerate() {
        match step {
            SequenceStep::Key { key, action } => {
                key_steps += 1;
                let resolved =
                    resolve_key(key).with_context(|| format!("steps[{index}].key `{key}`"))?;
                match action {
                    KeyAction::Down => {
                        if held.iter().any(|other| other.evdev == resolved.evdev) {
                            bail!(
                                "unbalanced sequence: steps[{index}] presses {} while it is already pressed",
                                resolved.evdev_name
                            );
                        }
                        held.push(resolved.clone());
                        events.push(key_event(&resolved, true));
                    }
                    KeyAction::Up => {
                        if let Some(position) =
                            held.iter().position(|other| other.evdev == resolved.evdev)
                        {
                            held.remove(position);
                        } else {
                            bail!(
                                "unbalanced sequence: steps[{index}] releases {} without a matching press",
                                resolved.evdev_name
                            );
                        }
                        events.push(key_event(&resolved, false));
                    }
                    KeyAction::Tap => {
                        if held.iter().any(|other| other.evdev == resolved.evdev) {
                            bail!(
                                "unbalanced sequence: steps[{index}] taps {} while it is already pressed",
                                resolved.evdev_name
                            );
                        }
                        events.push(key_event(&resolved, true));
                        events.push(key_event(&resolved, false));
                    }
                }
                summary.push(format!("{} {}", resolved.evdev_name, action.as_str()));
                normalized_steps.push(json!({
                    "action": action.as_str(),
                    "key": resolved,
                }));
            }
            SequenceStep::Delay { delay_ms } => {
                total_delay_ms = total_delay_ms.saturating_add(u64::from(*delay_ms));
                if total_delay_ms > MAX_SEQUENCE_TOTAL_MS {
                    bail!(
                        "steps total delay exceeds the bounded limit of {MAX_SEQUENCE_TOTAL_MS} ms at steps[{index}]"
                    );
                }
                events.push(MacroEvent::delay(*delay_ms));
                summary.push(format!("delay {delay_ms} ms"));
                normalized_steps.push(json!({
                    "action": "delay",
                    "delay_ms": delay_ms,
                }));
            }
        }
    }
    if key_steps == 0 {
        bail!("sequence must contain at least one key step");
    }
    if !held.is_empty() {
        let names: Vec<&str> = held.iter().map(|key| key.evdev_name.as_str()).collect();
        bail!(
            "unbalanced sequence: {} still pressed at the end; add an `up` step or use `tap`",
            names.join(", ")
        );
    }
    let draft = MacroDraft {
        kind: "sequence",
        binding_id: format!("trig-{}", trigger.evdev_name),
        macro_id: format!("seq-{}", trigger.evdev_name),
        name: format!("sequence {}", summary.join(", ")),
        events,
    };
    let event_count = draft.events.len();
    let extra = json!({
        "steps": normalized_steps,
        "event_count": event_count,
        "total_delay_ms": total_delay_ms,
    });
    let request = BindRequest {
        profiles_dir: &args.profiles_dir,
        profile: &args.profile,
        replace: args.replace,
        preview: args.preview,
        preview_token: args.preview_token.as_deref(),
    };
    bind_macro(&request, &trigger, &draft, &extra)
}

fn key_event(key: &ResolvedKey, pressed: bool) -> MacroEvent {
    MacroEvent::new(
        EventType::KeyboardKey,
        key.page,
        key.hid_usage,
        u32::from(pressed),
    )
}

fn bind_macro(
    request: &BindRequest<'_>,
    trigger: &ResolvedKey,
    draft: &MacroDraft,
    extra: &Value,
) -> Result<Value> {
    let path = profile_path(request.profiles_dir, request.profile)?;

    if request.preview {
        let state = read_target_bytes(&path)?;
        let token = state_token(request, &path, trigger, draft, state.as_deref());
        ProfileSet::validate_existing_except(request.profiles_dir, &path)
            .with_context(|| format!("preview rejected for {}", path.display()))?;
        let plan = build_plan(request, trigger, draft, &path, state.as_deref(), false)?;
        ProfileSet::validate_replacement(request.profiles_dir, &path, &plan.file)
            .with_context(|| format!("preview rejected for {}", path.display()))?;
        let token = if plan.requires_replace {
            None
        } else {
            Some(token.as_str())
        };
        return Ok(plan.report(&path, trigger, true, token, extra));
    }

    prepare_write(request, trigger, draft, &path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    with_profile_lock(&path, || {
        let (plan, _) = prepare_write(request, trigger, draft, &path)?;
        write_profile(&path, &plan.file)?;
        Ok(plan.report(&path, trigger, false, None, extra))
    })
}

fn prepare_write(
    request: &BindRequest<'_>,
    trigger: &ResolvedKey,
    draft: &MacroDraft,
    path: &Path,
) -> Result<(WritePlan, String)> {
    let state = read_target_bytes(path)?;
    let token = state_token(request, path, trigger, draft, state.as_deref());
    if let Some(expected) = request.preview_token {
        if expected != token {
            bail!(
                "stale preview: {} or the request changed since preview; run preview:true again",
                path.display()
            );
        }
    }
    ProfileSet::validate_existing_except(request.profiles_dir, path)
        .with_context(|| format!("write rejected for {}", path.display()))?;
    let plan = build_plan(request, trigger, draft, path, state.as_deref(), true)?;
    ProfileSet::validate_replacement(request.profiles_dir, path, &plan.file)
        .with_context(|| format!("write rejected for {}", path.display()))?;
    Ok((plan, token))
}

fn read_target_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
    }
}

fn build_plan(
    request: &BindRequest<'_>,
    trigger: &ResolvedKey,
    draft: &MacroDraft,
    path: &Path,
    state: Option<&[u8]>,
    enforce_replace: bool,
) -> Result<WritePlan> {
    let file_exists = state.is_some();
    let mut file = match state {
        Some(bytes) => {
            let text = std::str::from_utf8(bytes)
                .with_context(|| format!("parsing {}", path.display()))?;
            let mut parsed =
                macro_daemon::preflight::parse_profile_shape(text, Some(request.profile))
                    .with_context(|| format!("parsing {}", path.display()))?;
            if !parsed.profile.name.is_empty() && parsed.profile.name != request.profile {
                bail!(
                    "profile file {} declares internal name `{}`, not `{}`; align profile.name with the file stem and daemon default_profile/trace references before writing",
                    path.display(),
                    parsed.profile.name,
                    request.profile
                );
            }
            parsed.profile.name = request.profile.to_string();
            parsed
        }
        None => ProfileFile {
            version: CONFIG_VERSION,
            profile: ProfileMeta {
                name: request.profile.to_string(),
                apps: Vec::new(),
            },
            macros: Vec::new(),
            bindings: Vec::new(),
        },
    };

    let (binding_id, macro_id) =
        generated_ids_for(&file, trigger, &draft.binding_id, &draft.macro_id);
    let new_macro = Macro {
        id: macro_id.clone(),
        name: draft.name.clone(),
        events: draft.events.clone(),
        recording_options: None,
        cloud_last_updated_at: String::new(),
        is_deleted: 0,
        is_new: 0,
    };
    let new_binding = Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some(binding_id.clone()),
        config_id: None,
        macro_id: Some(macro_id.clone()),
        trigger_data: TriggerData::Key(TriggerKey {
            hid_code: trigger.hid_usage,
            page: trigger.page,
            trigger_type: 2,
            direction: 1,
        }),
        device: None,
        playback_options_data: PlaybackOptions {
            playback_type: PlaybackType::PlayOnce,
            ..PlaybackOptions::default()
        },
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    };

    let old_bindings: Vec<Binding> = file
        .bindings
        .iter()
        .filter(|binding| same_trigger(binding, trigger))
        .cloned()
        .collect();
    let displaced_bindings: Vec<Binding> = old_bindings
        .iter()
        .filter(|binding| {
            !(binding.id.as_deref() == Some(&binding_id)
                && binding.macro_id.as_deref() == Some(&macro_id))
        })
        .cloned()
        .collect();
    let conflict_labels: Vec<String> = displaced_bindings
        .iter()
        .map(|binding| {
            let id = binding.id.as_deref().unwrap_or("<unnamed binding>");
            match binding.macro_id.as_deref() {
                Some(macro_id) => format!("binding `{id}` (macro `{macro_id}`)"),
                None => format!("binding `{id}`"),
            }
        })
        .collect();
    let requires_replace = !displaced_bindings.is_empty() && !request.replace;
    let conflict = if requires_replace {
        json!({
            "requires_replace": true,
            "bindings": displaced_bindings
                .iter()
                .map(|binding| json!({
                    "binding_id": binding.id,
                    "macro_id": binding.macro_id,
                }))
                .collect::<Vec<_>>(),
            "message": format!(
                "trigger {} in {} is already bound by {}",
                trigger.evdev_name,
                path.display(),
                conflict_labels.join(", ")
            ),
        })
    } else {
        Value::Null
    };
    if requires_replace && enforce_replace {
        bail!(
            "trigger {} in {} is already bound by {}; pass replace:true to replace it, or preview:true to inspect the file, old binding, new events, and affected macros",
            trigger.evdev_name,
            path.display(),
            conflict_labels.join(", ")
        );
    }

    let original_macros = file.macros.clone();
    let old_macro = original_macros
        .iter()
        .find(|macro_row| macro_row.id == macro_id)
        .cloned();
    match file
        .macros
        .iter_mut()
        .find(|macro_row| macro_row.id == macro_id)
    {
        Some(existing) => *existing = new_macro.clone(),
        None => file.macros.push(new_macro.clone()),
    }
    file.bindings.retain(|binding| {
        !same_trigger(binding, trigger) || binding.id.as_deref() == Some(&binding_id)
    });
    match file
        .bindings
        .iter_mut()
        .find(|row| row.id.as_deref() == Some(&binding_id))
    {
        Some(existing) => *existing = new_binding.clone(),
        None => file.bindings.push(new_binding.clone()),
    }

    let mut affected_macros = Vec::new();
    if let Some(macro_row) = &old_macro {
        affected_macros.push(AffectedMacro {
            id: macro_row.id.clone(),
            name: macro_row.name.clone(),
            action: "replace",
            reason: None,
            events: macro_row.events.clone(),
        });
    }
    let mut candidate_macro_ids: Vec<String> = Vec::new();
    for binding in &old_bindings {
        if let Some(id) = &binding.macro_id {
            if id != &macro_id && !candidate_macro_ids.contains(id) {
                candidate_macro_ids.push(id.clone());
            }
        }
    }
    let mut removed_macros = Vec::new();
    for id in candidate_macro_ids {
        let Some(original) = original_macros.iter().find(|row| row.id == id) else {
            continue;
        };
        let still_referenced = file
            .bindings
            .iter()
            .any(|binding| binding.references_macro(id.as_str()));
        if still_referenced {
            affected_macros.push(AffectedMacro {
                id: original.id.clone(),
                name: original.name.clone(),
                action: "keep",
                reason: Some("still referenced by another binding"),
                events: original.events.clone(),
            });
        } else if let Some(position) = file.macros.iter().position(|row| row.id == id) {
            let removed = file.macros.remove(position);
            affected_macros.push(AffectedMacro {
                id: removed.id.clone(),
                name: removed.name.clone(),
                action: "remove",
                reason: None,
                events: removed.events.clone(),
            });
            removed_macros.push(removed);
        }
    }

    file.validate()
        .with_context(|| format!("profile `{}` failed validation", file.profile.name))?;
    Ok(WritePlan {
        file,
        file_exists,
        binding_id,
        macro_id,
        new_binding,
        new_macro,
        old_bindings,
        displaced_bindings,
        old_macro,
        affected_macros,
        removed_macros,
        requires_replace,
        conflict,
    })
}

fn state_token(
    request: &BindRequest<'_>,
    path: &Path,
    trigger: &ResolvedKey,
    draft: &MacroDraft,
    state: Option<&[u8]>,
) -> String {
    let mut material = Vec::new();
    material.extend_from_slice(b"macro-mcp-preview-v2\0");
    material.extend_from_slice(path.display().to_string().as_bytes());
    material.push(0);
    material.extend_from_slice(request.profile.as_bytes());
    material.push(0);
    push_resolved_key(&mut material, trigger);
    material.extend_from_slice(draft.kind.as_bytes());
    material.push(0);
    material.extend_from_slice(draft.binding_id.as_bytes());
    material.push(0);
    material.extend_from_slice(draft.macro_id.as_bytes());
    material.push(0);
    material.extend_from_slice(draft.name.as_bytes());
    material.push(0);
    material.extend_from_slice(&(draft.events.len() as u64).to_le_bytes());
    for event in &draft.events {
        material.push(event.event_type.as_code());
        material.push(event.page);
        material.extend_from_slice(&event.code.to_le_bytes());
        material.extend_from_slice(&event.extra_data.to_le_bytes());
        material.extend_from_slice(&event.timestamp.to_le_bytes());
    }
    material.push(u8::from(request.replace));
    match state {
        Some(bytes) => {
            material.extend_from_slice(b"present\0");
            material.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            material.extend_from_slice(bytes);
        }
        None => material.extend_from_slice(b"absent\0"),
    }
    format!("{:016x}", fnv1a64(&material))
}

fn push_resolved_key(material: &mut Vec<u8>, key: &ResolvedKey) {
    material.extend_from_slice(key.evdev_name.as_bytes());
    material.push(0);
    material.extend_from_slice(&key.page.to_le_bytes());
    material.extend_from_slice(&key.hid_usage.to_le_bytes());
    material.extend_from_slice(&key.evdev.to_le_bytes());
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn same_trigger(binding: &Binding, trigger: &ResolvedKey) -> bool {
    if binding.device.is_some() {
        return false;
    }
    match &binding.trigger_data {
        TriggerData::Key(key) => {
            key.hid_code == trigger.hid_usage && key.page == trigger.page && key.direction == 1
        }
        TriggerData::TapHold(tap_hold) => {
            let key = tap_hold.key();
            key.hid_code == trigger.hid_usage && key.page == trigger.page && key.direction == 1
        }
        TriggerData::Chord(_) => false,
    }
}

/// Generated binding/macro ids must not overwrite bindings preserved by another trigger or
/// device scope. Prefer the base ids; if a preserved binding uses either, pick the first
/// deterministic suffix that leaves both untouched so repeat writes stay idempotent.
fn generated_ids_for(
    file: &ProfileFile,
    trigger: &ResolvedKey,
    base_binding: &str,
    base_macro: &str,
) -> (String, String) {
    let preserved: Vec<&Binding> = file
        .bindings
        .iter()
        .filter(|binding| !same_trigger(binding, trigger))
        .collect();
    let available = |binding_id: &str, macro_id: &str| {
        !preserved.iter().any(|binding| {
            binding.id.as_deref() == Some(binding_id) || binding.references_macro(macro_id)
        })
    };
    if available(base_binding, base_macro) {
        return (base_binding.to_string(), base_macro.to_string());
    }
    let mut suffix = 2u64;
    loop {
        let binding_id = format!("{base_binding}-{suffix}");
        let macro_id = format!("{base_macro}-{suffix}");
        if available(&binding_id, &macro_id) {
            return (binding_id, macro_id);
        }
        suffix += 1;
    }
}

fn profile_path(dir: &Path, name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
    {
        bail!("profile name must be a single path segment, got `{name}`");
    }
    Ok(dir.join(format!("{name}.json")))
}

fn with_profile_lock<T>(path: &Path, body: impl FnOnce() -> Result<T>) -> Result<T> {
    let lock_path = path.with_file_name(format!(".{}.lock", file_label(path)));
    let started = std::time::Instant::now();
    loop {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(file) => {
                let result = body();
                drop(file);
                let _ = std::fs::remove_file(&lock_path);
                return result;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if lock_is_stale(&lock_path) {
                    let _ = std::fs::remove_file(&lock_path);
                    continue;
                }
                if started.elapsed() > std::time::Duration::from_secs(5) {
                    bail!("timed out waiting for {}", lock_path.display());
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(err) => {
                return Err(err).with_context(|| format!("locking {}", lock_path.display()));
            }
        }
    }
}

fn lock_is_stale(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.modified()
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > std::time::Duration::from_secs(10))
}

fn write_profile(path: &Path, file: &ProfileFile) -> Result<()> {
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(file).context("serializing profile")?
    );
    let label = file_label(path);
    for attempt in 1..=8 {
        let tmp = path.with_file_name(format!(".{label}.{}.{attempt}.part", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(mut out) => {
                use std::io::Write;
                out.write_all(body.as_bytes())
                    .with_context(|| format!("writing {}", tmp.display()))?;
                out.sync_all()
                    .with_context(|| format!("syncing {}", tmp.display()))?;
                drop(out);
                std::fs::rename(&tmp, path)
                    .with_context(|| format!("renaming {} to {}", tmp.display(), path.display()))?;
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("creating {}", tmp.display()));
            }
        }
    }
    bail!("could not create a temporary file for {}", path.display())
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile.json")
        .to_string()
}

pub fn validate_profiles(dir: &Path) -> Result<Value> {
    let set = ProfileSet::load_dir(dir).with_context(|| {
        format!(
            "validate failed for {} (same load ProfileSet::load_dir uses for --validate)",
            dir.display()
        )
    })?;
    let keymap = Keymap::load_embedded().context("loading embedded keymap")?;
    let profiles: Vec<Value> = set
        .profiles
        .iter()
        .map(|(name, file)| {
            json!({
                "name": name,
                "macros": file.macros.len(),
                "bindings": file.bindings.len(),
            })
        })
        .collect();
    let warnings: Vec<String> = set
        .profiles
        .iter()
        .flat_map(|(name, file)| {
            macro_daemon::overlaps::profile_warnings(name, file, &keymap)
                .into_iter()
                .map(|finding| finding.to_string())
        })
        .collect();
    Ok(json!({
        "ok": true,
        "profiles_dir": dir.display().to_string(),
        "profiles": profiles,
        "warnings": warnings,
    }))
}

pub fn hold_proof(hold_ms: u32, iters: usize) -> Result<Value> {
    if hold_ms > MAX_HOLD_MS {
        bail!("hold_ms must be at most {MAX_HOLD_MS}");
    }
    if iters == 0 || iters > MAX_ITERS {
        bail!("iters must be from 1 to {MAX_ITERS}");
    }
    let key = resolve_key("E")?;
    let events = vec![
        MacroEvent::key(key.hid_usage, true),
        MacroEvent::delay(hold_ms),
        MacroEvent::key(key.hid_usage, false),
    ];
    let samples = measure_hold(&events, key.evdev, iters)?;
    let mut proof = proof_json(
        hold_ms,
        &samples,
        "engine-level hold of KEY_E through Runner, not a device",
    )?;
    proof["source"] = json!("synthetic");
    Ok(proof)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProofKey {
    pub evdev_name: String,
    pub page: u8,
    pub hid_usage: u16,
    pub evdev: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum HoldShape {
    KeyDownDelayKeyUp,
    TimestampedKeyDownKeyUp,
}

struct StoredHold {
    key: ProofKey,
    target_ms: u32,
    scheduled_ms: u64,
    shape: HoldShape,
}

fn stored_hold_shape(macro_row: &Macro, keymap: &Keymap) -> Result<StoredHold> {
    let events = &macro_row.events;
    if events.is_empty() {
        bail!(
            "unsupported macro shape: macro `{}` has no events",
            macro_row.id
        );
    }
    if let Some((index, event)) = events
        .iter()
        .enumerate()
        .find(|(_, event)| !matches!(event.event_type, EventType::KeyboardKey | EventType::Delay))
    {
        bail!(
            "unsupported macro shape: macro `{}` event {index} is type {}; saved_hold_proof accepts only keyboard key press, delay, and keyboard key release",
            macro_row.id,
            event.event_type
        );
    }
    let timestamped = events.iter().any(|event| event.timestamp > 0);
    let delayed = events.iter().any(|event| event.event_type.is_delay());
    if timestamped && delayed {
        bail!(
            "unsupported macro shape: macro `{}` mixes timestamps with delay events",
            macro_row.id
        );
    }
    if timestamped {
        if events.len() != 2 {
            bail!(
                "unsupported macro shape: timestamped macro `{}` must have exactly [key down, key up], found {} events",
                macro_row.id,
                events.len()
            );
        }
        let (down, up) = (&events[0], &events[1]);
        check_key_transition(down, true, macro_row)?;
        check_key_transition(up, false, macro_row)?;
        if (down.page, down.code) != (up.page, up.code) {
            bail!(
                "unsupported macro shape: macro `{}` releases page {} code 0x{:02x} after pressing page {} code 0x{:02x}",
                macro_row.id,
                up.page,
                up.code,
                down.page,
                down.code
            );
        }
        if up.timestamp < down.timestamp {
            bail!(
                "unsupported macro shape: macro `{}` timestamps are not monotonic ({} then {})",
                macro_row.id,
                down.timestamp,
                up.timestamp
            );
        }
        if up.timestamp > MAX_HOLD_MS {
            bail!(
                "unsupported macro shape: macro `{}` schedules release at {} ms, above the {MAX_HOLD_MS} ms limit",
                macro_row.id,
                up.timestamp
            );
        }
        let target_ms = up.timestamp - down.timestamp;
        if target_ms == 0 {
            bail!(
                "unsupported macro shape: timestamped macro `{}` has no hold duration between press and release",
                macro_row.id
            );
        }
        let key = resolve_stored_key(keymap, down.page, down.code, &macro_row.id)?;
        return Ok(StoredHold {
            key,
            target_ms,
            scheduled_ms: u64::from(up.timestamp),
            shape: HoldShape::TimestampedKeyDownKeyUp,
        });
    }
    if events.len() != 3
        || events[0].event_type != EventType::KeyboardKey
        || !events[1].event_type.is_delay()
        || events[2].event_type != EventType::KeyboardKey
    {
        bail!(
            "unsupported macro shape: macro `{}` must be [key down, delay, key up] or timestamped [key down, key up], found {} events",
            macro_row.id,
            events.len()
        );
    }
    let (down, delay, up) = (&events[0], &events[1], &events[2]);
    check_key_transition(down, true, macro_row)?;
    check_key_transition(up, false, macro_row)?;
    if (down.page, down.code) != (up.page, up.code) {
        bail!(
            "unsupported macro shape: macro `{}` releases page {} code 0x{:02x} after pressing page {} code 0x{:02x}",
            macro_row.id,
            up.page,
            up.code,
            down.page,
            down.code
        );
    }
    if delay.page != 0 || delay.code != 0 {
        bail!(
            "unsupported macro shape: macro `{}` delay event uses page {} code 0x{:02x}; expected page 0 code 0",
            macro_row.id,
            delay.page,
            delay.code
        );
    }
    if delay.extra_data > MAX_HOLD_MS {
        bail!(
            "unsupported macro shape: macro `{}` delay is {} ms, above the {MAX_HOLD_MS} ms limit",
            macro_row.id,
            delay.extra_data
        );
    }
    let key = resolve_stored_key(keymap, down.page, down.code, &macro_row.id)?;
    Ok(StoredHold {
        key,
        target_ms: delay.extra_data,
        scheduled_ms: u64::from(delay.extra_data),
        shape: HoldShape::KeyDownDelayKeyUp,
    })
}

fn check_key_transition(event: &MacroEvent, pressed: bool, macro_row: &Macro) -> Result<()> {
    if event.event_type != EventType::KeyboardKey {
        bail!(
            "unsupported macro shape: macro `{}` expected a keyboard key {} event",
            macro_row.id,
            if pressed { "press" } else { "release" }
        );
    }
    let expected = u32::from(pressed);
    if event.extra_data != expected {
        bail!(
            "unsupported macro shape: macro `{}` key {} event must have extraData {expected}, got {}",
            macro_row.id,
            if pressed { "press" } else { "release" },
            event.extra_data
        );
    }
    Ok(())
}

fn resolve_stored_key(keymap: &Keymap, page: u8, code: u16, macro_id: &str) -> Result<ProofKey> {
    if page == macro_daemon::keymap::PAGE_CONSUMER {
        let Some(evdev) = macro_daemon::keymap::consumer_usage_to_evdev(code) else {
            bail!(
                "unsupported macro shape: macro `{macro_id}` uses unmapped consumer usage 0x{code:04x}"
            );
        };
        return Ok(ProofKey {
            evdev_name: format!("CONSUMER_0x{code:04X}"),
            page,
            hid_usage: code,
            evdev,
        });
    }
    let Some(key) = keymap.lookup(page, code) else {
        bail!(
            "unsupported macro shape: macro `{macro_id}` uses unmapped page {page} code 0x{code:02x}"
        );
    };
    Ok(ProofKey {
        evdev_name: key.name.clone(),
        page: key.page,
        hid_usage: key.code,
        evdev: key.evdev,
    })
}

fn binding_label(binding: &Binding) -> &str {
    binding.id.as_deref().unwrap_or("<unnamed binding>")
}

pub fn saved_hold_proof(
    profiles_dir: &Path,
    profile: &str,
    macro_id: &str,
    iters: usize,
) -> Result<Value> {
    if iters == 0 || iters > MAX_ITERS {
        bail!("iters must be from 1 to {MAX_ITERS}");
    }
    let set = ProfileSet::load_dir(profiles_dir)
        .with_context(|| format!("loading profiles from {}", profiles_dir.display()))?;
    let prof = set.profiles.get(profile).with_context(|| {
        let names: Vec<&str> = set.profiles.keys().map(String::as_str).collect();
        format!(
            "no profile named `{profile}` in {} (profiles: {})",
            profiles_dir.display(),
            names.join(", ")
        )
    })?;
    let macro_row = match prof.macro_by_id(macro_id) {
        Some(row) => row,
        None => {
            if let Some(deleted) = prof.macros.iter().find(|row| row.id == macro_id) {
                bail!(
                    "unsupported macro shape: macro `{macro_id}` in profile `{profile}` is marked deleted (is_deleted={}); saved_hold_proof only runs live macros",
                    deleted.is_deleted
                );
            }
            let ids: Vec<&str> = prof
                .macros
                .iter()
                .filter(|row| row.is_deleted == 0)
                .map(|row| row.id.as_str())
                .collect();
            bail!(
                "no macro `{macro_id}` in profile `{profile}` (macros: {})",
                ids.join(", ")
            );
        }
    };
    let bindings: Vec<&Binding> = prof
        .bindings
        .iter()
        .filter(|binding| binding.macro_id.as_deref() == Some(macro_id))
        .collect();
    if bindings.is_empty() {
        bail!(
            "unsupported macro shape: macro `{macro_id}` in profile `{profile}` is not referenced by a binding"
        );
    }
    let binding = match bindings.iter().copied().find(|binding| {
        binding.binding_type == binding_types::CUSTOM_ACTION
            && binding.playback_options_data.playback_type == PlaybackType::PlayOnce
    }) {
        Some(binding) => binding,
        None => {
            let found: Vec<String> = bindings
                .iter()
                .map(|binding| {
                    format!(
                        "binding `{}` is type `{}` with playback `{}`",
                        binding_label(binding),
                        binding.binding_type,
                        binding.playback_options_data.playback_type
                    )
                })
                .collect();
            bail!(
                "unsupported macro shape: macro `{macro_id}` in profile `{profile}` has no playOnce customAction binding; found {}",
                found.join("; ")
            );
        }
    };
    let keymap = Keymap::load_embedded().context("loading embedded keymap")?;
    let hold = stored_hold_shape(macro_row, &keymap)?;
    let total_ms = hold.scheduled_ms.saturating_mul(iters as u64);
    if total_ms > MAX_PROOF_TOTAL_MS {
        bail!(
            "saved_hold_proof total duration {total_ms} ms ({} ms per run x {iters} iterations) exceeds the bounded limit of {MAX_PROOF_TOTAL_MS} ms",
            hold.scheduled_ms
        );
    }
    let samples = measure_hold_with(
        &macro_row.events,
        &binding.playback_options_data,
        hold.key.evdev,
        iters,
    )?;
    let note = format!(
        "engine-level hold of {} from saved profile `{profile}` macro `{macro_id}` through Runner, not a device",
        hold.key.evdev_name
    );
    let mut proof = proof_json(hold.target_ms, &samples, &note)?;
    proof["source"] = json!("saved_profile");
    proof["profiles_dir"] = json!(profiles_dir.display().to_string());
    proof["profile"] = json!(profile);
    proof["macro_id"] = json!(macro_id);
    proof["macro_name"] = json!(macro_row.name);
    proof["binding_id"] = json!(binding.id);
    proof["shape"] = json!(hold.shape);
    proof["stored_events"] = json!(&macro_row.events);
    proof["hold_key"] = json!(hold.key);
    Ok(proof)
}

pub fn measure_hold(events: &[MacroEvent], evdev: i32, iters: usize) -> Result<Vec<f64>> {
    let opts = PlaybackOptions {
        playback_type: PlaybackType::PlayOnce,
        ..PlaybackOptions::default()
    };
    measure_hold_with(events, &opts, evdev, iters)
}

fn measure_hold_with(
    events: &[MacroEvent],
    opts: &PlaybackOptions,
    evdev: i32,
    iters: usize,
) -> Result<Vec<f64>> {
    let keymap = Keymap::load_embedded().context("loading embedded keymap")?;
    let mut samples = Vec::with_capacity(iters);
    for index in 0..iters {
        let mut mock = MockInjector::new();
        let mut clocked = ClockedInjector {
            inner: &mut mock,
            stamps: Vec::new(),
        };
        let mut wait = RealWait;
        let mut runner = Runner::new(&mut clocked, &keymap, &mut wait);
        runner
            .execute(events, opts, &mut |_| true)
            .with_context(|| format!("engine iteration {index}"))?;
        let hold = hold_ms_of(&clocked, evdev).with_context(|| {
            format!("iteration {index} did not press and release evdev {evdev}")
        })?;
        samples.push(hold);
    }
    Ok(samples)
}

struct ClockedInjector<'a> {
    inner: &'a mut MockInjector,
    stamps: Vec<Instant>,
}

impl macro_daemon::inject::Injector for ClockedInjector<'_> {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.stamps.push(Instant::now());
        self.inner.key(evdev_code, pressed)
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.stamps.push(Instant::now());
        self.inner.button(evdev_code, pressed)
    }

    fn wheel(&mut self, axis: macro_daemon::inject::WheelAxis, delta: i32) -> Result<()> {
        self.stamps.push(Instant::now());
        self.inner.wheel(axis, delta)
    }

    fn sync(&mut self) -> Result<()> {
        self.stamps.push(Instant::now());
        self.inner.sync()
    }

    fn describe(&self) -> &str {
        "engine-level clock"
    }
}

fn hold_ms_of(clocked: &ClockedInjector<'_>, evdev: i32) -> Option<f64> {
    let mut press = None;
    let mut release = None;
    for (index, event) in clocked.inner.events.iter().enumerate() {
        match event {
            MockEvent::Key {
                code,
                pressed: true,
            } if *code == evdev => {
                press = press.or(Some(index));
            }
            MockEvent::Key {
                code,
                pressed: false,
            } if *code == evdev => {
                release = Some(index);
            }
            _ => {}
        }
    }
    let (press, release) = press.zip(release)?;
    let (press_at, release_at) = (clocked.stamps.get(press)?, clocked.stamps.get(release)?);
    if release_at < press_at {
        return None;
    }
    Some(release_at.duration_since(*press_at).as_secs_f64() * 1000.0)
}

pub fn proof_json(target_ms: u32, samples: &[f64], note: &str) -> Result<Value> {
    if samples.is_empty() {
        bail!("no hold samples");
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = sorted.len();
    let median = if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    };
    let target = f64::from(target_ms);
    Ok(json!({
        "level": "engine",
        "note": note,
        "limiter": "std::thread::sleep inside engine::Runner until the delay offset",
        "hold_ms_target": target_ms,
        "iters": n,
        "min_ms": round3(sorted[0]),
        "median_ms": round3(median),
        "max_ms": round3(sorted[n - 1]),
        "within_10ms": (median - target).abs() <= 10.0,
        "samples_ms": samples.iter().copied().map(round3).collect::<Vec<_>>(),
    }))
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_sentence_needs_resolve_through_the_keymap() {
        let e = resolve_key("E").unwrap();
        let numpad = resolve_key("Numpad 4").unwrap();
        let long = resolve_key("KEY_KP4").unwrap();
        let short = resolve_key("KP4").unwrap();
        assert_eq!(e.evdev_name, "KEY_E");
        assert_eq!(e.page, 1);
        assert_eq!(numpad.evdev_name, "KEY_KP4");
        assert_eq!(long.evdev_name, short.evdev_name);
        assert_eq!(long.hid_usage, short.hid_usage);
        assert_eq!(long.evdev, short.evdev);
        assert_eq!(long.hid_usage, numpad.hid_usage);
        assert_eq!(long.evdev, numpad.evdev);
    }

    #[test]
    fn unknown_names_are_errors() {
        let err = resolve_key("NotAKey").unwrap_err().to_string();
        assert!(err.contains("unknown key"), "{err}");
        assert!(resolve_key("").is_err());
        assert!(resolve_key("   ").is_err());
    }

    #[test]
    fn keycap_labels_and_aliases_resolve_like_the_cli() {
        for (query, name, code) in [
            ("Spacebar", "KEY_SPACE", 44),
            ("Return", "KEY_ENTER", 40),
            ("LeftControl", "KEY_LEFTCTRL", 224),
            ("Keypad /", "KEY_KPPSLASH", 84),
            ("0x42", "KEY_F9", 66),
        ] {
            let key = resolve_key(query).unwrap();
            assert_eq!(
                (key.evdev_name.as_str(), key.hid_usage),
                (name, code),
                "query {query}"
            );
        }
        let err = resolve_key("Ctrl").unwrap_err().to_string();
        assert!(err.contains("ambiguous key `Ctrl`"), "{err}");
        assert!(err.contains("KEY_LEFTCTRL"), "{err}");
        assert!(err.contains("KEY_RIGHTCTRL"), "{err}");
    }

    #[test]
    fn bind_hold_is_idempotent_and_validates() {
        let dir = tempfile::tempdir().unwrap();
        let args = BindHold {
            profiles_dir: dir.path().to_path_buf(),
            profile: "sentence".to_string(),
            trigger: "Numpad 4".to_string(),
            hold_key: "E".to_string(),
            hold_ms: 400,
            replace: false,
            preview: false,
            preview_token: None,
        };
        bind_hold(args).unwrap();
        let again = BindHold {
            profiles_dir: dir.path().to_path_buf(),
            profile: "sentence".to_string(),
            trigger: "Numpad 4".to_string(),
            hold_key: "E".to_string(),
            hold_ms: 400,
            replace: false,
            preview: false,
            preview_token: None,
        };
        let written = bind_hold(again).unwrap();
        let path = PathBuf::from(written["path"].as_str().unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        let file: ProfileFile = serde_json::from_str(&text).unwrap();
        file.validate().unwrap();
        assert_eq!(file.bindings.len(), 1);
        assert_eq!(file.macros.len(), 1);
        assert_eq!(
            file.bindings[0]
                .trigger_data
                .as_key()
                .map(|key| key.direction),
            Some(1)
        );
        assert_eq!(
            file.bindings[0].playback_options_data.playback_type,
            PlaybackType::PlayOnce
        );
        assert_eq!(file.macros[0].events.len(), 3);
        assert!(file.macros[0].events[1].event_type.is_delay());
        assert_eq!(file.macros[0].events[1].extra_data, 400);
        let report = validate_profiles(dir.path()).unwrap();
        assert_eq!(report["ok"], true);
    }

    #[test]
    fn concurrent_binds_keep_both_triggers() {
        let dir = tempfile::tempdir().unwrap();
        let left = std::thread::spawn({
            let profiles_dir = dir.path().to_path_buf();
            move || {
                bind_hold(BindHold {
                    profiles_dir,
                    profile: "sentence".to_string(),
                    trigger: "Numpad 4".to_string(),
                    hold_key: "E".to_string(),
                    hold_ms: 400,
                    replace: false,
                    preview: false,
                    preview_token: None,
                })
            }
        });
        let right = std::thread::spawn({
            let profiles_dir = dir.path().to_path_buf();
            move || {
                bind_hold(BindHold {
                    profiles_dir,
                    profile: "sentence".to_string(),
                    trigger: "F".to_string(),
                    hold_key: "A".to_string(),
                    hold_ms: 50,
                    replace: false,
                    preview: false,
                    preview_token: None,
                })
            }
        });
        left.join().unwrap().unwrap();
        right.join().unwrap().unwrap();
        let text = std::fs::read_to_string(dir.path().join("sentence.json")).unwrap();
        let file: ProfileFile = serde_json::from_str(&text).unwrap();
        file.validate().unwrap();
        assert_eq!(file.bindings.len(), 2, "{text}");
        assert_eq!(file.macros.len(), 2, "{text}");
    }

    #[test]
    fn profile_name_cannot_escape_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let err = bind_hold(BindHold {
            profiles_dir: dir.path().to_path_buf(),
            profile: "../escape".to_string(),
            trigger: "E".to_string(),
            hold_key: "E".to_string(),
            hold_ms: 1,
            replace: false,
            preview: false,
            preview_token: None,
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("path segment"), "{err}");
    }
}
