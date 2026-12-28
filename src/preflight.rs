//! Shared configuration preflight for every surface (CLI, Studio, MCP).
//!
//! Raw JSON is inspected before typed deserialization so an unknown field is reported with
//! its JSON path and a concrete fix instead of being silently discarded. Semantic checks
//! (references, version, hotkey, grab/passthrough) live here so validation and daemon startup
//! agree. Hardware readiness is reported separately in [`crate::readiness`].
use std::collections::BTreeMap;
use std::fmt;

use anyhow::{bail, Result};
use serde_json::Value;

use crate::config::{binding_types, DaemonConfig, ProfileFile, ProfileSet, CONFIG_VERSION};
use crate::keymap::Keymap;

/// One actionable configuration problem or warning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// JSON path to the offending field, e.g. `bindings[0].trigger_data.chord`.
    pub path: String,
    pub message: String,
    pub suggestion: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}; {}", self.message, self.suggestion)
        } else {
            write!(f, "{}: {}; {}", self.path, self.message, self.suggestion)
        }
    }
}

fn joined(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(Finding::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

const DAEMON_FIELDS: &[&str] = &[
    "debounce_ms",
    "default_profile",
    "devices",
    "focus_poll_ms",
    "grab",
    "jitter_ms",
    "profiles_dir",
    "toggle_hotkey",
];
const PROFILE_FIELDS: &[&str] = &["bindings", "macros", "profile", "version"];
const PROFILE_META_FIELDS: &[&str] = &["apps", "name"];
const MACRO_FIELDS: &[&str] = &[
    "cloud_last_updated_at",
    "events",
    "id",
    "is_deleted",
    "is_new",
    "name",
    "recordingOptions",
];
const EVENT_FIELDS: &[&str] = &["code", "extraData", "page", "timestamp", "type"];
const RECORDING_FIELDS: &[&str] = &["timeout"];
const BINDING_FIELDS: &[&str] = &[
    "config_id",
    "id",
    "is_passthrough",
    "macro_id",
    "os_macro_type",
    "playback_options_data",
    "transparent_macro_data",
    "trigger_data",
    "type",
];
const TRIGGER_FIELDS: &[&str] = &["direction", "hidCode", "page", "type"];
const PLAYBACK_FIELDS: &[&str] = &["direction", "num_repeat", "repeat_delay", "type"];
const TRANSPARENT_FIELDS: &[&str] = &["hidCode", "page", "type"];

fn child_path(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn check_fields(
    value: &Value,
    path: &str,
    allowed: &[&str],
    behavior_hints: bool,
    findings: &mut Vec<Finding>,
) {
    let Some(object) = value.as_object() else {
        return;
    };
    for key in object.keys() {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        let field_path = child_path(path, key);
        if behavior_hints {
            if let Some(fix) = unsupported_behavior_fix(key) {
                findings.push(Finding {
                    path: field_path,
                    message: format!("unsupported field `{key}`"),
                    suggestion: fix.to_string(),
                });
                continue;
            }
        }
        match nearest_field(key, allowed) {
            Some(near) => findings.push(Finding {
                path: field_path,
                message: format!("unknown field `{key}`"),
                suggestion: format!("did you mean `{near}`?"),
            }),
            None => findings.push(Finding {
                path: field_path,
                message: format!("unknown field `{key}`"),
                suggestion: format!("remove it (allowed fields: {})", allowed.join(", ")),
            }),
        }
    }
}

fn unsupported_behavior_fix(field: &str) -> Option<&'static str> {
    match field {
        "chord" | "chords" | "keys" | "combo" | "combination" => Some(
            "remove it; multi-key chords are not implemented, use one trigger_data per binding",
        ),
        "tap" | "hold" | "tapping_term_ms" | "tappingTermMs" | "tap_hold" | "tapHold"
        | "mod_tap" | "modTap" => Some(
            "remove it; tap-hold triggers are not implemented, use a plain trigger or a delay event",
        ),
        "layer" | "layers" => {
            Some("remove it; layers are not implemented, use one profile per app")
        }
        "device" | "source_device" | "sourceDevice" => Some(
            "remove it; device-scoped bindings are not implemented, set `devices` in daemon.json",
        ),
        _ => None,
    }
}

fn normalize(field: &str) -> String {
    field
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn nearest_field<'a>(unknown: &str, allowed: &[&'a str]) -> Option<&'a str> {
    let norm = normalize(unknown);
    if let Some(exact) = allowed.iter().find(|field| normalize(field) == norm) {
        return Some(exact);
    }
    let max_len = norm.chars().count().max(1);
    let mut best: Option<(usize, &'a str)> = None;
    for field in allowed {
        let candidate = normalize(field);
        let distance = levenshtein(&norm, &candidate);
        let threshold = (max_len.max(candidate.chars().count()) / 3).max(1);
        let better = match best {
            None => true,
            Some((best_distance, _)) => distance < best_distance,
        };
        if distance <= threshold && better {
            best = Some((distance, field));
        }
    }
    if let Some((_, field)) = best {
        return Some(field);
    }
    if unknown.len() >= 3 {
        return allowed
            .iter()
            .find(|field| normalize(field).ends_with(&norm) || norm.ends_with(&normalize(field)))
            .copied();
    }
    None
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// Unknown fields in a daemon config value, each with a JSON path and a correction.
pub fn check_daemon_value(root: &Value) -> Vec<Finding> {
    let mut findings = Vec::new();
    check_fields(root, "", DAEMON_FIELDS, false, &mut findings);
    findings
}

/// Unknown fields in a profile file value, each with a JSON path and a correction.
pub fn check_profile_value(root: &Value) -> Vec<Finding> {
    let mut findings = Vec::new();
    check_fields(root, "", PROFILE_FIELDS, true, &mut findings);
    if let Some(meta) = root.get("profile") {
        check_fields(meta, "profile", PROFILE_META_FIELDS, true, &mut findings);
    }
    if let Some(macros) = root.get("macros").and_then(Value::as_array) {
        for (i, macro_value) in macros.iter().enumerate() {
            let base = format!("macros[{i}]");
            check_fields(macro_value, &base, MACRO_FIELDS, true, &mut findings);
            if let Some(events) = macro_value.get("events").and_then(Value::as_array) {
                for (j, event) in events.iter().enumerate() {
                    check_fields(
                        event,
                        &format!("{base}.events[{j}]"),
                        EVENT_FIELDS,
                        true,
                        &mut findings,
                    );
                }
            }
            if let Some(recording) = macro_value.get("recordingOptions") {
                check_fields(
                    recording,
                    &format!("{base}.recordingOptions"),
                    RECORDING_FIELDS,
                    true,
                    &mut findings,
                );
            }
        }
    }
    if let Some(bindings) = root.get("bindings").and_then(Value::as_array) {
        for (i, binding) in bindings.iter().enumerate() {
            let base = format!("bindings[{i}]");
            check_fields(binding, &base, BINDING_FIELDS, true, &mut findings);
            if let Some(trigger) = binding.get("trigger_data") {
                check_fields(
                    trigger,
                    &format!("{base}.trigger_data"),
                    TRIGGER_FIELDS,
                    true,
                    &mut findings,
                );
            }
            if let Some(playback) = binding.get("playback_options_data") {
                check_fields(
                    playback,
                    &format!("{base}.playback_options_data"),
                    PLAYBACK_FIELDS,
                    true,
                    &mut findings,
                );
            }
            if let Some(transparent) = binding
                .get("transparent_macro_data")
                .filter(|value| value.is_object())
            {
                check_fields(
                    transparent,
                    &format!("{base}.transparent_macro_data"),
                    TRANSPARENT_FIELDS,
                    true,
                    &mut findings,
                );
            }
        }
    }
    findings
}

/// Parse and validate a daemon config through the shared preflight.
pub fn parse_daemon_config(text: &str) -> Result<DaemonConfig> {
    let value: Value = serde_json::from_str(text)?;
    let findings = check_daemon_value(&value);
    if !findings.is_empty() {
        bail!("{}", joined(&findings));
    }
    Ok(serde_json::from_str::<DaemonConfig>(text)?)
}

/// Parse a profile file, check unknown fields, and validate it.
pub fn parse_profile(text: &str) -> Result<ProfileFile> {
    parse_profile_named(text, None)
}

/// Like [`parse_profile`], filling an empty `profile.name` from the file stem or target name
/// before validation so callers that key profiles by file share the same fallback.
pub fn parse_profile_named(text: &str, fallback_name: Option<&str>) -> Result<ProfileFile> {
    let file = parse_profile_shape(text, fallback_name)?;
    validate_profile(&file)?;
    Ok(file)
}

/// Parse a profile's fields without reference checks. An explicit update parses its target with
/// this so the update can repair dangling references; the caller must validate the result.
pub fn parse_profile_shape(text: &str, fallback_name: Option<&str>) -> Result<ProfileFile> {
    let value: Value = serde_json::from_str(text)?;
    let findings = check_profile_value(&value);
    if !findings.is_empty() {
        bail!("{}", joined(&findings));
    }
    let mut file: ProfileFile = serde_json::from_str(text)?;
    if file.profile.name.is_empty() {
        if let Some(name) = fallback_name.filter(|name| !name.is_empty()) {
            file.profile.name = name.to_string();
        }
    }
    Ok(file)
}

/// Semantic findings for a typed profile: schema version, macro ids, macro references.
pub fn profile_findings(file: &ProfileFile) -> Vec<Finding> {
    let mut findings = Vec::new();
    if file.version != CONFIG_VERSION {
        findings.push(Finding {
            path: "version".into(),
            message: format!(
                "unsupported config version {} (this build speaks {})",
                file.version, CONFIG_VERSION
            ),
            suggestion: format!("set version to {CONFIG_VERSION}"),
        });
    }
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, macro_row) in file.macros.iter().enumerate() {
        if macro_row.id.is_empty() {
            findings.push(Finding {
                path: format!("macros[{i}].id"),
                message: "macro with empty id".into(),
                suggestion: "give the macro a non-empty `id`".into(),
            });
        } else if let Some(first) = seen.get(macro_row.id.as_str()) {
            findings.push(Finding {
                path: format!("macros[{i}].id"),
                message: format!(
                    "duplicate macro id `{}` (first at macros[{first}].id)",
                    macro_row.id
                ),
                suggestion: "use a unique id for each macro".into(),
            });
        } else {
            seen.insert(macro_row.id.as_str(), i);
        }
    }
    for (i, binding) in file.bindings.iter().enumerate() {
        if let Some(id) = &binding.macro_id {
            if !file.macros.iter().any(|m| &m.id == id) {
                findings.push(Finding {
                    path: format!("bindings[{i}].macro_id"),
                    message: format!("references missing macro `{id}`"),
                    suggestion: "add that macro id or point the binding at an existing macro"
                        .into(),
                });
            }
        }
        if binding.binding_type == binding_types::CUSTOM_ACTION && binding.macro_id.is_none() {
            findings.push(Finding {
                path: format!("bindings[{i}].macro_id"),
                message: "customAction binding without macro_id".into(),
                suggestion: "set macro_id to a macro in this profile".into(),
            });
        }
    }
    findings
}

/// Validate a typed profile with the shared semantic checks.
pub fn validate_profile(file: &ProfileFile) -> Result<()> {
    let findings = profile_findings(file);
    if findings.is_empty() {
        Ok(())
    } else {
        bail!("{}", joined(&findings))
    }
}

/// Result of the daemon-level semantic checks shared by `--validate` and startup.
#[derive(Debug, Clone)]
pub struct DaemonCheck {
    pub hotkey: Option<(u8, u16)>,
    pub warnings: Vec<Finding>,
}

/// Resolve `toggle_hotkey` to HID `(page, usage)`.
pub fn resolve_hotkey(spec: &str, keymap: &Keymap) -> Result<(u8, u16)> {
    if let Some((page, hid)) = keymap.hotkey_hid(spec) {
        return Ok((page, hid));
    }
    if let Ok(evdev) = spec.parse::<i32>() {
        if let Some((page, hid)) = keymap.reverse(evdev) {
            return Ok((page, hid));
        }
    }
    bail!("unknown hotkey `{spec}`")
}

/// Checks that need the daemon config, all profiles, and the keymap. Errors make both
/// `--validate` and daemon startup fail; warnings do not.
pub fn check_daemon(
    cfg: &DaemonConfig,
    profiles: &ProfileSet,
    keymap: &Keymap,
) -> Result<DaemonCheck> {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let hotkey = match &cfg.toggle_hotkey {
        Some(spec) => match resolve_hotkey(spec, keymap) {
            Ok(pair) => Some(pair),
            Err(err) => {
                errors.push(Finding {
                    path: "toggle_hotkey".into(),
                    message: err.to_string(),
                    suggestion: "use a KEY_* name from keymap.json (for example KEY_F11), or a numeric evdev code".into(),
                });
                None
            }
        },
        None => None,
    };
    if cfg.grab {
        for (name, profile) in &profiles.profiles {
            for (i, binding) in profile.bindings.iter().enumerate() {
                if !binding.is_passthrough {
                    continue;
                }
                let label = binding.id.as_deref().unwrap_or("anonymous");
                errors.push(Finding {
                    path: "grab".into(),
                    message: format!(
                        "true conflicts with profile `{name}` bindings[{i}] ({label}) marked is_passthrough"
                    ),
                    suggestion: "set `grab` to false, or clear `is_passthrough` on those bindings; a grabbed device cannot pass keys through".into(),
                });
            }
        }
    }
    if !cfg.default_profile.is_empty() && !profiles.profiles.contains_key(&cfg.default_profile) {
        let fallback = profiles.select_for(None, &cfg.default_profile);
        warnings.push(Finding {
            path: "default_profile".into(),
            message: format!(
                "profile `{}` not found; falling back to `{fallback}`",
                cfg.default_profile
            ),
            suggestion: format!(
                "set `default_profile` to one of: {}",
                profiles
                    .profiles
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
    }
    if !errors.is_empty() {
        bail!("{}", joined(&errors));
    }
    Ok(DaemonCheck { hotkey, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_field_finds_typos_and_casing() {
        assert_eq!(
            nearest_field("default_profil", DAEMON_FIELDS),
            Some("default_profile")
        );
        assert_eq!(nearest_field("hidcode", TRIGGER_FIELDS), Some("hidCode"));
        assert_eq!(nearest_field("extra_data", EVENT_FIELDS), Some("extraData"));
        assert_eq!(nearest_field("mystery", BINDING_FIELDS), None);
    }
}
