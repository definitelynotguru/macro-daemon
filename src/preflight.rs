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

use crate::config::{
    binding_types, device_scopes_overlap, validate_device_text, DaemonConfig, DeviceSelector,
    ProfileFile, ProfileSet, TriggerData, TriggerKey, TriggerTarget, CHORD_MAX_KEYS,
    CHORD_MIN_KEYS, CHORD_TIMEOUT_MAX_MS, CHORD_TIMEOUT_MIN_MS, CONFIG_VERSION,
    TAPPING_TERM_MAX_MS, TAPPING_TERM_MIN_MS,
};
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
    "device",
    "id",
    "is_passthrough",
    "macro_id",
    "os_macro_type",
    "playback_options_data",
    "transparent_macro_data",
    "trigger_data",
    "type",
];
const DEVICE_SELECTOR_FIELDS: &[&str] = &["name", "phys", "product", "uniq", "vendor"];
const TRIGGER_FIELDS: &[&str] = &["direction", "hidCode", "page", "type"];
const TRIGGER_KEY_KIND_FIELDS: &[&str] = &["direction", "hidCode", "kind", "page", "type"];
const CHORD_TRIGGER_FIELDS: &[&str] = &["keys", "kind", "timeout_ms"];
const TAP_HOLD_TRIGGER_FIELDS: &[&str] = &[
    "direction",
    "hidCode",
    "hold",
    "kind",
    "page",
    "tap",
    "tapping_term_ms",
    "type",
];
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
        "chord" | "chords" | "combo" | "combination" => Some(
            "move multi-key chords under trigger_data with \"kind\": \"chord\", \"keys\", and \"timeout_ms\"",
        ),
        "keys" => Some(
            "move keys under trigger_data with \"kind\": \"chord\", \"keys\", and \"timeout_ms\"",
        ),
        "tap" | "hold" | "tapping_term_ms" | "tappingTermMs" | "tap_hold" | "tapHold"
        | "mod_tap" | "modTap" => Some(
            "move tap-hold under trigger_data with \"kind\": \"tap_hold\" (flat hidCode/page/type, tapping_term_ms, tap, hold)",
        ),
        "layer" | "layers" => {
            Some("remove it; layers are not implemented, use one profile per app")
        }
        "device" => Some(
            "set `device` on the binding object (sibling of `trigger_data`) to a device name or selector object from --list-devices",
        ),
        "source_device" | "sourceDevice" => Some(
            "use `device` on the binding object with a stable selector from --list-devices",
        ),
        _ => None,
    }
}

fn trigger_kind_hint(field: &str, kind: &str) -> Option<&'static str> {
    match field {
        "tap" | "hold" | "tapping_term_ms" | "tappingTermMs" | "tap_hold" | "tapHold"
        | "mod_tap" | "modTap"
            if kind != "tap_hold" =>
        {
            Some("use a tap-hold trigger: kind `tap_hold` with flat hidCode/page/type fields, `tapping_term_ms`, `tap`, and `hold`")
        }
        "keys" | "timeout_ms" if kind != "chord" => {
            Some("use a chord trigger: kind `chord` with `keys` and `timeout_ms`")
        }
        "chord" | "chords" | "combo" | "combination" if kind != "chord" => {
            Some("use kind `chord` with `keys` and `timeout_ms` instead of a separate chord field")
        }
        "key" if kind == "tap_hold" => Some(
            "put the physical key fields directly on trigger_data: hidCode, page, and type",
        ),
        "hidCode" | "page" | "type" | "direction" | "key" if kind == "chord" => {
            Some("put chord keys in the `keys` array; `timeout_ms` sets the press window")
        }
        "key" if kind == "key" => {
            Some("a plain key trigger uses hidCode/page/type/direction; a tap-hold trigger uses kind `tap_hold` with tapping_term_ms, tap, and hold")
        }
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
                check_trigger_fields(trigger, &format!("{base}.trigger_data"), &mut findings);
            }
            if let Some(device) = binding.get("device") {
                check_device_selector(device, &format!("{base}.device"), &mut findings);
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

fn missing_field(findings: &mut Vec<Finding>, path: &str, field: &str, suggestion: &str) {
    findings.push(Finding {
        path: child_path(path, field),
        message: format!("missing required field `{field}`"),
        suggestion: suggestion.to_string(),
    });
}

fn check_integer_field(
    object: &serde_json::Map<String, Value>,
    field: &str,
    path: &str,
    findings: &mut Vec<Finding>,
    min: i64,
    max: i64,
    suggestion: &str,
) {
    match object.get(field) {
        None => missing_field(findings, path, field, suggestion),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(value) if (min..=max).contains(&value) => {}
            _ => findings.push(Finding {
                path: child_path(path, field),
                message: format!("`{field}` must be an integer {min}..={max}"),
                suggestion: suggestion.to_string(),
            }),
        },
        Some(_) => findings.push(Finding {
            path: child_path(path, field),
            message: format!("`{field}` must be an integer {min}..={max}"),
            suggestion: suggestion.to_string(),
        }),
    }
}

fn check_trigger_key_shape(
    object: &serde_json::Map<String, Value>,
    path: &str,
    findings: &mut Vec<Finding>,
) {
    check_integer_field(
        object,
        "hidCode",
        path,
        findings,
        0,
        65_535,
        "provide a HID usage number such as 25 for V or 92 for Keypad 4",
    );
    check_integer_field(
        object,
        "page",
        path,
        findings,
        0,
        255,
        "use page 1 for keyboard keys, 0 for mouse buttons, or 12 for consumer keys",
    );
    check_integer_field(
        object,
        "type",
        path,
        findings,
        0,
        255,
        "use type 2 (keyboard), 0 (mouse button), or 13 (extra mouse button)",
    );
    if let Some(direction) = object.get("direction") {
        let valid = direction
            .as_i64()
            .is_some_and(|value| (-128..=127).contains(&value));
        if !valid {
            findings.push(Finding {
                path: child_path(path, "direction"),
                message: "`direction` must be an integer".into(),
                suggestion: "omit it or use 1 (or -1 for reverse wheel/tilt)".into(),
            });
        }
    }
}

fn check_trigger_key_value(value: &Value, path: &str, findings: &mut Vec<Finding>) {
    let Some(object) = value.as_object() else {
        findings.push(Finding {
            path: path.to_string(),
            message: "trigger key must be an object".into(),
            suggestion: "use {\"hidCode\": ..., \"page\": 1, \"type\": 2}".into(),
        });
        return;
    };
    check_fields(value, path, TRIGGER_FIELDS, true, findings);
    check_trigger_key_shape(object, path, findings);
}

fn check_trigger_target_value(value: &Value, path: &str, findings: &mut Vec<Finding>) {
    let Some(object) = value.as_object() else {
        findings.push(Finding {
            path: path.to_string(),
            message: "tap/hold target must be an object".into(),
            suggestion: "use either {\"macro_id\": \"...\"} or a key object {hidCode, page, type}"
                .into(),
        });
        return;
    };
    let has_macro = object.contains_key("macro_id");
    let has_key_fields = ["direction", "hidCode", "page", "type"]
        .iter()
        .any(|field| object.contains_key(*field));
    if has_macro && has_key_fields {
        findings.push(Finding {
            path: path.to_string(),
            message: "tap/hold target mixes `macro_id` with key fields".into(),
            suggestion: "use either {\"macro_id\": \"...\"} or a key object {hidCode, page, type}"
                .into(),
        });
        return;
    }
    if has_macro {
        check_fields(value, path, &["macro_id"], false, findings);
        match object.get("macro_id") {
            Some(Value::String(id)) if !id.trim().is_empty() => {}
            Some(Value::String(_)) => findings.push(Finding {
                path: child_path(path, "macro_id"),
                message: "macro_id must not be empty".into(),
                suggestion: "name a macro in this profile".into(),
            }),
            Some(_) => findings.push(Finding {
                path: child_path(path, "macro_id"),
                message: "macro_id must be a string".into(),
                suggestion: "name a macro in this profile".into(),
            }),
            None => {}
        }
        return;
    }
    if !has_key_fields {
        findings.push(Finding {
            path: path.to_string(),
            message: "tap/hold target is empty or missing fields".into(),
            suggestion: "use either {\"macro_id\": \"...\"} or a key object {hidCode, page, type}"
                .into(),
        });
        return;
    }
    check_trigger_key_value(value, path, findings);
}

fn check_device_selector(value: &Value, path: &str, findings: &mut Vec<Finding>) {
    match value {
        Value::String(text) => {
            if let Err(message) = validate_device_text("name", text) {
                findings.push(Finding {
                    path: path.to_string(),
                    message,
                    suggestion: "use a non-empty device name or the selector object printed by --list-devices".into(),
                });
            }
        }
        Value::Object(object) => {
            check_fields(value, path, DEVICE_SELECTOR_FIELDS, false, findings);
            if object.is_empty() {
                findings.push(Finding {
                    path: path.to_string(),
                    message: "device selector must set at least one of name, uniq, phys, vendor, product".into(),
                    suggestion: "use a device name string or a selector object with stable identity fields from --list-devices".into(),
                });
                return;
            }
            for field in ["name", "uniq", "phys"] {
                let Some(field_value) = object.get(field) else {
                    continue;
                };
                match field_value {
                    Value::String(text) => {
                        if let Err(message) = validate_device_text(field, text) {
                            findings.push(Finding {
                                path: child_path(path, field),
                                message,
                                suggestion: "use a non-empty stable string from --list-devices; do not use /dev/input paths".into(),
                            });
                        }
                    }
                    _ => findings.push(Finding {
                        path: child_path(path, field),
                        message: format!("`{field}` must be a non-empty string"),
                        suggestion: format!("set `{field}` to the value printed by --list-devices"),
                    }),
                }
            }
            for field in ["vendor", "product"] {
                let Some(field_value) = object.get(field) else {
                    continue;
                };
                let valid = field_value
                    .as_i64()
                    .is_some_and(|value| (0..=65_535).contains(&value));
                if !valid {
                    findings.push(Finding {
                        path: child_path(path, field),
                        message: format!("`{field}` must be an integer 0..=65535"),
                        suggestion: format!("use the numeric {field} id printed by --list-devices"),
                    });
                }
            }
        }
        _ => findings.push(Finding {
            path: path.to_string(),
            message: "device selector must be a string or object".into(),
            suggestion: "use a device name string or an object with name, uniq, phys, vendor, or product from --list-devices".into(),
        }),
    }
}

fn check_trigger_fields(value: &Value, path: &str, findings: &mut Vec<Finding>) {
    let Some(object) = value.as_object() else {
        return;
    };
    let kind = match object.get("kind") {
        None => "key",
        Some(Value::String(name)) => match name.as_str() {
            "key" => "key",
            "chord" => "chord",
            "tap_hold" => "tap_hold",
            other => {
                findings.push(Finding {
                    path: child_path(path, "kind"),
                    message: format!("unknown trigger kind `{other}`"),
                    suggestion: "use `key`, `chord`, or `tap_hold`".into(),
                });
                return;
            }
        },
        Some(_) => {
            findings.push(Finding {
                path: child_path(path, "kind"),
                message: "trigger kind must be a string".into(),
                suggestion: "use `key`, `chord`, or `tap_hold`".into(),
            });
            return;
        }
    };
    let allowed: &[&str] = match kind {
        "key" => TRIGGER_KEY_KIND_FIELDS,
        "chord" => CHORD_TRIGGER_FIELDS,
        _ => TAP_HOLD_TRIGGER_FIELDS,
    };
    for key in object.keys() {
        if allowed.contains(&key.as_str()) {
            continue;
        }
        let field_path = child_path(path, key);
        if let Some(fix) = trigger_kind_hint(key, kind) {
            findings.push(Finding {
                path: field_path,
                message: format!("field `{key}` is not valid for a `{kind}` trigger"),
                suggestion: fix.to_string(),
            });
            continue;
        }
        if let Some(fix) = unsupported_behavior_fix(key) {
            findings.push(Finding {
                path: field_path,
                message: format!("unsupported field `{key}`"),
                suggestion: fix.to_string(),
            });
            continue;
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
    match kind {
        "key" => check_trigger_key_shape(object, path, findings),
        "chord" => {
            match object.get("keys") {
                None => missing_field(
                    findings,
                    path,
                    "keys",
                    "provide an array of 2 to 8 key objects",
                ),
                Some(Value::Array(keys)) => {
                    for (index, key) in keys.iter().enumerate() {
                        check_trigger_key_value(key, &format!("{}.keys[{index}]", path), findings);
                    }
                }
                Some(_) => findings.push(Finding {
                    path: child_path(path, "keys"),
                    message: "`keys` must be an array of key objects".into(),
                    suggestion: "provide an array of 2 to 8 key objects".into(),
                }),
            }
            check_integer_field(
                object,
                "timeout_ms",
                path,
                findings,
                0,
                65_535,
                "provide the chord press window in milliseconds (1..=1000)",
            );
        }
        _ => {
            check_trigger_key_shape(object, path, findings);
            check_integer_field(
                object,
                "tapping_term_ms",
                path,
                findings,
                0,
                65_535,
                "provide the tap-hold threshold in milliseconds (1..=5000)",
            );
            for field in ["tap", "hold"] {
                match object.get(field) {
                    None => missing_field(
                        findings,
                        path,
                        field,
                        "provide either {\"macro_id\": \"...\"} or a key object {hidCode, page, type}",
                    ),
                    Some(value) => {
                        check_trigger_target_value(value, &child_path(path, field), findings)
                    }
                }
            }
        }
    }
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyUse {
    Trigger,
    Target,
}

/// Semantic findings for a typed profile: schema version, macro ids, macro references.
fn check_semantic_trigger_key(
    key: &TriggerKey,
    base: &str,
    key_use: KeyUse,
    findings: &mut Vec<Finding>,
) {
    if !matches!(key.trigger_type, 0 | 2 | 13) {
        findings.push(Finding {
            path: format!("{base}.type"),
            message: format!(
                "trigger key type {} cannot be held as an interactive key",
                key.trigger_type
            ),
            suggestion: "use type 2 (keyboard), 0 (mouse button), or 13 (extra mouse button)"
                .into(),
        });
    }
    if key.direction != 1 {
        findings.push(Finding {
            path: format!("{base}.direction"),
            message: format!(
                "direction {} is not valid for an interactive trigger key",
                key.direction
            ),
            suggestion: "omit direction or set it to 1".into(),
        });
    }
    match key.trigger_type {
        2 => {
            if key_use == KeyUse::Trigger && key.page != 1 {
                findings.push(Finding {
                    path: format!("{base}.page"),
                    message: "keyboard trigger key requires page 1".into(),
                    suggestion:
                        "set page to 1; page 12 consumer keys are only valid as injection targets"
                            .into(),
                });
            } else if key_use == KeyUse::Target && key.page == 0 {
                findings.push(Finding {
                    path: format!("{base}.page"),
                    message: "keyboard key requires a HID usage page".into(),
                    suggestion: "set page to 1 (keyboard) or 12 (consumer)".into(),
                });
            }
        }
        0 | 13 => {
            if key.page != 0 {
                findings.push(Finding {
                    path: format!("{base}.page"),
                    message: "mouse button requires page 0".into(),
                    suggestion: "set page to 0".into(),
                });
            }
            if !(1..=8).contains(&key.hid_code) {
                findings.push(Finding {
                    path: format!("{base}.hidCode"),
                    message: format!("mouse button usage {} is outside 1..=8", key.hid_code),
                    suggestion: "use a mouse button number from 1 to 8".into(),
                });
            }
        }
        _ => {}
    }
}

struct TriggerClaim<'a> {
    binding_index: usize,
    key: (u8, u16),
    device: Option<&'a DeviceSelector>,
}

struct ChordClaim<'a> {
    binding_index: usize,
    key_index: usize,
    key: (u8, u16),
    device: Option<&'a DeviceSelector>,
}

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

    let mut tap_claims: Vec<TriggerClaim<'_>> = Vec::new();
    let mut plain_claims: Vec<TriggerClaim<'_>> = Vec::new();
    let mut chord_claims: Vec<ChordClaim<'_>> = Vec::new();

    for (i, binding) in file.bindings.iter().enumerate() {
        let tap_hold = matches!(binding.trigger_data, TriggerData::TapHold(_));
        if let Some(device) = &binding.device {
            if let Err(message) = device.validate() {
                findings.push(Finding {
                    path: format!("bindings[{i}].device"),
                    message,
                    suggestion:
                        "use a device name or the selector object printed by --list-devices".into(),
                });
            }
        }
        if let Some(id) = &binding.macro_id {
            if !tap_hold && !file.macros.iter().any(|m| &m.id == id) {
                findings.push(Finding {
                    path: format!("bindings[{i}].macro_id"),
                    message: format!("references missing macro `{id}`"),
                    suggestion: "add that macro id or point the binding at an existing macro"
                        .into(),
                });
            }
        }
        if binding.binding_type == binding_types::CUSTOM_ACTION
            && binding.macro_id.is_none()
            && !tap_hold
        {
            findings.push(Finding {
                path: format!("bindings[{i}].macro_id"),
                message: "customAction binding without macro_id".into(),
                suggestion: "set macro_id to a macro in this profile".into(),
            });
        }

        match &binding.trigger_data {
            TriggerData::Key(key) => {
                if matches!(key.trigger_type, 0 | 2 | 13) {
                    plain_claims.push(TriggerClaim {
                        binding_index: i,
                        key: (key.page, key.hid_code),
                        device: binding.device.as_ref(),
                    });
                }
            }
            TriggerData::Chord(chord) => {
                let base = format!("bindings[{i}].trigger_data");
                if !(CHORD_MIN_KEYS..=CHORD_MAX_KEYS).contains(&chord.keys.len()) {
                    findings.push(Finding {
                        path: format!("{base}.keys"),
                        message: format!(
                            "chord has {} keys; expected {} to {}",
                            chord.keys.len(),
                            CHORD_MIN_KEYS,
                            CHORD_MAX_KEYS
                        ),
                        suggestion: "list 2 to 8 distinct keyboard or mouse-button keys".into(),
                    });
                }
                if !(CHORD_TIMEOUT_MIN_MS..=CHORD_TIMEOUT_MAX_MS).contains(&chord.timeout_ms) {
                    findings.push(Finding {
                        path: format!("{base}.timeout_ms"),
                        message: format!(
                            "timeout_ms {} is outside {}..={}",
                            chord.timeout_ms, CHORD_TIMEOUT_MIN_MS, CHORD_TIMEOUT_MAX_MS
                        ),
                        suggestion: "use a chord window between 1 and 1000 ms".into(),
                    });
                }
                let mut seen_keys: BTreeMap<(u8, u16), usize> = BTreeMap::new();
                for (j, key) in chord.keys.iter().enumerate() {
                    check_semantic_trigger_key(
                        key,
                        &format!("{base}.keys[{j}]"),
                        KeyUse::Trigger,
                        &mut findings,
                    );
                    let id = (key.page, key.hid_code);
                    if let Some(first) = seen_keys.get(&id) {
                        findings.push(Finding {
                            path: format!("{base}.keys[{j}]"),
                            message: format!("duplicate key in chord (first at keys[{first}])"),
                            suggestion: "list each key once; chord matching is order-independent"
                                .into(),
                        });
                    } else {
                        seen_keys.insert(id, j);
                    }
                    chord_claims.push(ChordClaim {
                        binding_index: i,
                        key_index: j,
                        key: id,
                        device: binding.device.as_ref(),
                    });
                }
            }
            TriggerData::TapHold(tap_hold) => {
                let base = format!("bindings[{i}].trigger_data");
                if binding.binding_type != binding_types::CUSTOM_ACTION {
                    findings.push(Finding {
                        path: format!("bindings[{i}].type"),
                        message: format!(
                            "tap_hold trigger requires binding type `{}` (found `{}`)",
                            binding_types::CUSTOM_ACTION,
                            binding.binding_type
                        ),
                        suggestion: format!("set `type` to `{}`", binding_types::CUSTOM_ACTION),
                    });
                }
                if binding.macro_id.is_some() {
                    findings.push(Finding {
                        path: format!("bindings[{i}].macro_id"),
                        message: "tap_hold trigger defines its own tap and hold targets; remove macro_id"
                            .into(),
                        suggestion: "omit macro_id; tap and hold targets live in trigger_data.tap and trigger_data.hold"
                            .into(),
                    });
                }
                let key = tap_hold.key();
                check_semantic_trigger_key(&key, &base, KeyUse::Trigger, &mut findings);
                let id = (key.page, key.hid_code);
                let scope = binding.device.as_ref();
                let duplicate_tap = tap_claims
                    .iter()
                    .find(|claim| claim.key == id && device_scopes_overlap(claim.device, scope))
                    .map(|claim| claim.binding_index);
                if let Some(first) = duplicate_tap {
                    findings.push(Finding {
                        path: base.clone(),
                        message: format!(
                            "duplicate tap_hold trigger for this key (first at bindings[{first}].trigger_data)"
                        ),
                        suggestion: "use one tap_hold trigger per key and device scope".into(),
                    });
                } else {
                    tap_claims.push(TriggerClaim {
                        binding_index: i,
                        key: id,
                        device: scope,
                    });
                }
                if !(TAPPING_TERM_MIN_MS..=TAPPING_TERM_MAX_MS).contains(&tap_hold.tapping_term_ms)
                {
                    findings.push(Finding {
                        path: format!("{base}.tapping_term_ms"),
                        message: format!(
                            "tapping_term_ms {} is outside {}..={}",
                            tap_hold.tapping_term_ms, TAPPING_TERM_MIN_MS, TAPPING_TERM_MAX_MS
                        ),
                        suggestion: "use a tap-hold threshold between 1 and 5000 ms".into(),
                    });
                }
                for (name, target) in [("tap", &tap_hold.tap), ("hold", &tap_hold.hold)] {
                    match target {
                        TriggerTarget::Key(key) => check_semantic_trigger_key(
                            key,
                            &format!("{base}.{name}"),
                            KeyUse::Target,
                            &mut findings,
                        ),
                        TriggerTarget::Macro(target) => {
                            if target.macro_id.trim().is_empty() {
                                findings.push(Finding {
                                    path: format!("{base}.{name}.macro_id"),
                                    message: "macro_id must not be empty".into(),
                                    suggestion: "name a macro in this profile".into(),
                                });
                            } else if file.macro_by_id(&target.macro_id).is_none() {
                                findings.push(Finding {
                                    path: format!("{base}.{name}.macro_id"),
                                    message: format!(
                                        "references missing macro `{}`",
                                        target.macro_id
                                    ),
                                    suggestion:
                                        "add that macro id or point the target at an existing macro"
                                            .into(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    for claim in &plain_claims {
        let conflict = tap_claims
            .iter()
            .find(|tap| tap.key == claim.key && device_scopes_overlap(tap.device, claim.device))
            .map(|tap| tap.binding_index);
        if let Some(first) = conflict {
            findings.push(Finding {
                path: format!("bindings[{}].trigger_data", claim.binding_index),
                message: format!(
                    "single-key trigger conflicts with tap_hold trigger on the same key at bindings[{first}].trigger_data"
                ),
                suggestion: "use distinct keys for tap_hold and single-key triggers, or give them disjoint device scopes".into(),
            });
        }
    }
    for claim in &chord_claims {
        let conflict = tap_claims
            .iter()
            .find(|tap| tap.key == claim.key && device_scopes_overlap(tap.device, claim.device))
            .map(|tap| tap.binding_index);
        if let Some(first) = conflict {
            findings.push(Finding {
                path: format!(
                    "bindings[{}].trigger_data.keys[{}]",
                    claim.binding_index, claim.key_index
                ),
                message: format!(
                    "chord key conflicts with tap_hold trigger on the same key at bindings[{first}].trigger_data"
                ),
                suggestion: "use distinct keys for tap_hold and chord triggers, or give them disjoint device scopes".into(),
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
    for (name, profile) in &profiles.profiles {
        warnings.extend(crate::overlaps::profile_warnings(name, profile, keymap));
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
