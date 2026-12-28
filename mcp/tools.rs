use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use macro_daemon::clock::RealWait;
use macro_daemon::config::{
    binding_types, Binding, Macro, MacroEvent, PlaybackOptions, PlaybackType, ProfileFile,
    ProfileMeta, ProfileSet, TriggerData, CONFIG_VERSION,
};
use macro_daemon::engine::Runner;
use macro_daemon::inject::{MockEvent, MockInjector};
use macro_daemon::keymap::Keymap;
use serde::Serialize;
use serde_json::{json, Value};

const MAX_HOLD_MS: u32 = 60_000;
const MAX_ITERS: usize = 30;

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
    resolve_with(&keymap, name)
}

fn resolve_with(keymap: &Keymap, name: &str) -> Result<ResolvedKey> {
    let query = name.trim();
    if query.is_empty() {
        bail!("unknown key `{name}`");
    }
    let mut hits: Vec<ResolvedKey> = Vec::new();
    for candidate in candidate_evdev_names(query) {
        let Some(evdev) = keymap.by_name(&candidate) else {
            continue;
        };
        let Some((page, code)) = keymap.reverse(evdev) else {
            continue;
        };
        let Some(key) = keymap.lookup(page, code) else {
            continue;
        };
        if hits
            .iter()
            .any(|hit| hit.evdev == key.evdev && hit.hid_usage == key.code)
        {
            continue;
        }
        hits.push(ResolvedKey {
            query: query.to_string(),
            evdev_name: key.name.clone(),
            page: key.page,
            hid_usage: key.code,
            evdev: key.evdev,
        });
    }
    match hits.len() {
        0 => bail!("unknown key `{query}`"),
        1 => Ok(hits.remove(0)),
        _ => {
            let names: Vec<&str> = hits.iter().map(|hit| hit.evdev_name.as_str()).collect();
            bail!("ambiguous key `{query}`: {}", names.join(", "));
        }
    }
}

fn candidate_evdev_names(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let upper = query.to_ascii_uppercase();
    push_unique(&mut out, upper.clone());
    if !upper.starts_with("KEY_") {
        push_unique(&mut out, format!("KEY_{upper}"));
    }

    let mut body = query.to_ascii_lowercase();
    if let Some(rest) = body.strip_prefix("key_") {
        body = rest.to_string();
    } else if let Some(rest) = body.strip_prefix("key ") {
        body = rest.to_string();
    }
    body = body.replace("numpad", "kp").replace("keypad", "kp");
    let squashed: String = body
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase();
    if !squashed.is_empty() {
        let named = if squashed.starts_with("KEY_") {
            squashed
        } else {
            format!("KEY_{squashed}")
        };
        push_unique(&mut out, named);
    }
    out
}

fn push_unique(out: &mut Vec<String>, value: String) {
    if !value.is_empty() && !out.iter().any(|existing| existing == &value) {
        out.push(value);
    }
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

#[derive(Debug, Clone, Serialize)]
struct AffectedMacro {
    id: String,
    name: String,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    events: Vec<MacroEvent>,
}

struct HoldPlan {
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

impl HoldPlan {
    fn report(
        &self,
        args: &BindHold,
        path: &Path,
        trigger: &ResolvedKey,
        hold: &ResolvedKey,
        preview: bool,
        preview_token: Option<&str>,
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
            "hold_key": hold,
            "hold_ms": args.hold_ms,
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
    let path = profile_path(&args.profiles_dir, &args.profile)?;

    if args.preview {
        let state = read_target_bytes(&path)?;
        let token = state_token(&args, &path, &trigger, &hold, state.as_deref());
        ProfileSet::validate_existing_except(&args.profiles_dir, &path)
            .with_context(|| format!("preview rejected for {}", path.display()))?;
        let plan = build_plan(&args, &trigger, &hold, &path, state.as_deref(), false)?;
        ProfileSet::validate_replacement(&args.profiles_dir, &path, &plan.file)
            .with_context(|| format!("preview rejected for {}", path.display()))?;
        let token = if plan.requires_replace {
            None
        } else {
            Some(token.as_str())
        };
        return Ok(plan.report(&args, &path, &trigger, &hold, true, token));
    }

    prepare_write(&args, &trigger, &hold, &path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    with_profile_lock(&path, || {
        let (plan, _) = prepare_write(&args, &trigger, &hold, &path)?;
        write_profile(&path, &plan.file)?;
        Ok(plan.report(&args, &path, &trigger, &hold, false, None))
    })
}

fn prepare_write(
    args: &BindHold,
    trigger: &ResolvedKey,
    hold: &ResolvedKey,
    path: &Path,
) -> Result<(HoldPlan, String)> {
    let state = read_target_bytes(path)?;
    let token = state_token(args, path, trigger, hold, state.as_deref());
    if let Some(expected) = &args.preview_token {
        if expected != &token {
            bail!(
                "stale preview: {} or the request changed since preview; run preview:true again",
                path.display()
            );
        }
    }
    ProfileSet::validate_existing_except(&args.profiles_dir, &path)
        .with_context(|| format!("write rejected for {}", path.display()))?;
    let plan = build_plan(args, trigger, hold, path, state.as_deref(), true)?;
    ProfileSet::validate_replacement(&args.profiles_dir, path, &plan.file)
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
    args: &BindHold,
    trigger: &ResolvedKey,
    hold: &ResolvedKey,
    path: &Path,
    state: Option<&[u8]>,
    enforce_replace: bool,
) -> Result<HoldPlan> {
    let file_exists = state.is_some();
    let mut file = match state {
        Some(bytes) => {
            let text = std::str::from_utf8(bytes)
                .with_context(|| format!("parsing {}", path.display()))?;
            let mut parsed =
                macro_daemon::preflight::parse_profile_shape(text, Some(&args.profile))
                    .with_context(|| format!("parsing {}", path.display()))?;
            if !parsed.profile.name.is_empty() && parsed.profile.name != args.profile {
                bail!(
                    "profile file {} declares internal name `{}`, not `{}`; align profile.name with the file stem and daemon default_profile/trace references before writing",
                    path.display(),
                    parsed.profile.name,
                    args.profile
                );
            }
            parsed.profile.name = args.profile.clone();
            parsed
        }
        None => ProfileFile {
            version: CONFIG_VERSION,
            profile: ProfileMeta {
                name: args.profile.clone(),
                apps: Vec::new(),
            },
            macros: Vec::new(),
            bindings: Vec::new(),
        },
    };

    let binding_id = format!("trig-{}", trigger.evdev_name);
    let macro_id = format!("hold-{}", trigger.evdev_name);
    let new_events = vec![
        MacroEvent::key(hold.hid_usage, true),
        MacroEvent::delay(args.hold_ms),
        MacroEvent::key(hold.hid_usage, false),
    ];
    let new_macro = Macro {
        id: macro_id.clone(),
        name: format!("hold {} for {} ms", hold.evdev_name, args.hold_ms),
        events: new_events,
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
        trigger_data: TriggerData {
            hid_code: trigger.hid_usage,
            page: trigger.page,
            trigger_type: 2,
            direction: 1,
        },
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
    let requires_replace = !displaced_bindings.is_empty() && !args.replace;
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
            .any(|binding| binding.macro_id.as_deref() == Some(id.as_str()));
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
    Ok(HoldPlan {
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
    args: &BindHold,
    path: &Path,
    trigger: &ResolvedKey,
    hold: &ResolvedKey,
    state: Option<&[u8]>,
) -> String {
    let mut material = Vec::new();
    material.extend_from_slice(b"macro-mcp-preview-v1\0");
    material.extend_from_slice(path.display().to_string().as_bytes());
    material.push(0);
    material.extend_from_slice(args.profile.as_bytes());
    material.push(0);
    for key in [trigger, hold] {
        material.extend_from_slice(key.evdev_name.as_bytes());
        material.push(0);
        material.extend_from_slice(&key.page.to_le_bytes());
        material.extend_from_slice(&key.hid_usage.to_le_bytes());
        material.extend_from_slice(&key.evdev.to_le_bytes());
    }
    material.extend_from_slice(&args.hold_ms.to_le_bytes());
    material.push(u8::from(args.replace));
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

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn same_trigger(binding: &Binding, trigger: &ResolvedKey) -> bool {
    binding.trigger_data.hid_code == trigger.hid_usage
        && binding.trigger_data.page == trigger.page
        && binding.trigger_data.direction == 1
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
    Ok(json!({
        "ok": true,
        "profiles_dir": dir.display().to_string(),
        "profiles": profiles,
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
    proof_json(
        hold_ms,
        &samples,
        "engine-level hold of KEY_E through Runner, not a device",
    )
}

pub fn measure_hold(events: &[MacroEvent], evdev: i32, iters: usize) -> Result<Vec<f64>> {
    let keymap = Keymap::load_embedded().context("loading embedded keymap")?;
    let opts = PlaybackOptions {
        playback_type: PlaybackType::PlayOnce,
        ..PlaybackOptions::default()
    };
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
            .execute(events, &opts, &mut |_| true)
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
        assert_eq!(file.bindings[0].trigger_data.direction, 1);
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
