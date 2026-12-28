//! Validation warnings for legal trigger overlaps that change which bindings can fire.
//!
//! Documented intentional mappings are not warnings: a plain binding on a chord member key is
//! deferred until the chord window closes and is suppressed when the chord fires, and tap-hold
//! target keys are injected output rather than triggers. Bindings in different profiles are
//! disjoint because only the selected profile is active. Device-scoped bindings follow the same
//! rule: identical plain triggers or chords on provably disjoint devices never meet, and a
//! device-scoped trigger shadowing the identical global trigger on its own device is documented
//! precedence, while the global trigger still serves other devices. The overlaps below stay
//! legal at runtime but make one binding preempt or duplicate another.
use std::collections::BTreeSet;

use crate::config::{Binding, ProfileFile, TriggerData, TriggerKey};
use crate::keymap::Keymap;
use crate::preflight::Finding;
use crate::trigger::{
    TRIGGER_EXTRA_BUTTON, TRIGGER_KEYBOARD, TRIGGER_MOUSE_BUTTON, TRIGGER_MOUSE_TILT,
    TRIGGER_MOUSE_WHEEL,
};

type KeyId = (u8, u16);

struct PlainEntry<'a> {
    index: usize,
    binding: &'a Binding,
    key: &'a TriggerKey,
}

struct ChordEntry<'a> {
    index: usize,
    binding: &'a Binding,
    keys: BTreeSet<KeyId>,
    timeout_ms: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChordRelation {
    SameKeys,
    EarlierSubset,
    LaterSubset,
}

/// Warnings for one validated profile. Paths are profile-relative JSON paths; each message
/// names the profile and both binding identities.
pub fn profile_warnings(profile_name: &str, file: &ProfileFile, keymap: &Keymap) -> Vec<Finding> {
    let mut plains: Vec<PlainEntry<'_>> = Vec::new();
    let mut chords: Vec<ChordEntry<'_>> = Vec::new();
    let mut warnings = Vec::new();
    for (index, binding) in file.bindings.iter().enumerate() {
        match &binding.trigger_data {
            TriggerData::Key(key) => {
                let entry = PlainEntry {
                    index,
                    binding,
                    key,
                };
                for earlier in &plains {
                    if plain_scopes_compete(earlier.binding, entry.binding)
                        && plain_keys_overlap(entry.key, earlier.key, keymap)
                    {
                        warnings.push(plain_warning(profile_name, earlier, &entry, keymap));
                    }
                }
                plains.push(entry);
            }
            TriggerData::Chord(chord) => {
                let entry = ChordEntry {
                    index,
                    binding,
                    keys: chord.keys.iter().map(trigger_key_id).collect(),
                    timeout_ms: chord.timeout_ms,
                };
                for earlier in &chords {
                    let Some(relation) = chord_relation(&earlier.keys, &entry.keys) else {
                        continue;
                    };
                    if chord_scopes_compete(earlier.binding, entry.binding, relation) {
                        warnings.push(chord_warning(
                            profile_name,
                            earlier,
                            &entry,
                            relation,
                            keymap,
                        ));
                    }
                }
                chords.push(entry);
            }
            TriggerData::TapHold(_) => {}
        }
    }
    warnings
}

fn trigger_key_id(key: &TriggerKey) -> KeyId {
    (key.page, key.hid_code)
}

/// Whether two plain bindings can react to the same press. Two scoped bindings need
/// overlapping selectors; a global plus a scoped binding is intentional shadowing (the scoped
/// binding fires once on its device and the global binding covers other devices).
fn plain_scopes_compete(earlier: &Binding, later: &Binding) -> bool {
    match (&earlier.device, &later.device) {
        (None, None) => true,
        (Some(earlier), Some(later)) => earlier.overlaps(later),
        _ => false,
    }
}

/// Chords with nested key sets still interact on a scoped device, so only identical chords
/// shadow cleanly. Disjoint scoped selectors never meet on one device.
fn chord_scopes_compete(earlier: &Binding, later: &Binding, relation: ChordRelation) -> bool {
    match (&earlier.device, &later.device) {
        (Some(earlier), Some(later)) => earlier.overlaps(later),
        (None, None) => true,
        _ => relation != ChordRelation::SameKeys,
    }
}

/// Sample type and direction pairs that `trigger::normalize` emits for one physical key.
fn physical_samples(page: u8, hid_code: u16, keymap: &Keymap) -> Vec<(u8, i8)> {
    match (page, hid_code) {
        (0, 1..=5) => vec![(TRIGGER_MOUSE_BUTTON, 1)],
        (0, 6..=8) => vec![(TRIGGER_EXTRA_BUTTON, 1)],
        (0, 0) => vec![
            (TRIGGER_MOUSE_WHEEL, -1),
            (TRIGGER_MOUSE_WHEEL, 1),
            (TRIGGER_MOUSE_TILT, -1),
            (TRIGGER_MOUSE_TILT, 1),
        ],
        (1, _) if keymap.lookup(1, hid_code).is_some() => vec![(TRIGGER_KEYBOARD, 1)],
        _ => Vec::new(),
    }
}

/// Mirrors `resolver::key_matches_sample`: type 0 accepts mouse-button and extra-button
/// samples, wheel and tilt compare direction, and every other type matches only itself.
fn key_matches_physical_sample(
    key: &TriggerKey,
    page: u8,
    hid_code: u16,
    sample_type: u8,
    direction: i8,
) -> bool {
    if key.page != page || key.hid_code != hid_code {
        return false;
    }
    let kind_ok = match key.trigger_type {
        TRIGGER_KEYBOARD => sample_type == TRIGGER_KEYBOARD,
        TRIGGER_MOUSE_BUTTON => {
            sample_type == TRIGGER_MOUSE_BUTTON || sample_type == TRIGGER_EXTRA_BUTTON
        }
        TRIGGER_MOUSE_WHEEL => sample_type == TRIGGER_MOUSE_WHEEL,
        TRIGGER_MOUSE_TILT => sample_type == TRIGGER_MOUSE_TILT,
        other => sample_type == other,
    };
    if !kind_ok {
        return false;
    }
    if matches!(key.trigger_type, TRIGGER_MOUSE_WHEEL | TRIGGER_MOUSE_TILT) {
        return key.direction == direction;
    }
    true
}

fn plain_keys_overlap(a: &TriggerKey, b: &TriggerKey, keymap: &Keymap) -> bool {
    if a.page != b.page || a.hid_code != b.hid_code {
        return false;
    }
    physical_samples(a.page, a.hid_code, keymap)
        .into_iter()
        .any(|(sample_type, direction)| {
            key_matches_physical_sample(a, a.page, a.hid_code, sample_type, direction)
                && key_matches_physical_sample(b, b.page, b.hid_code, sample_type, direction)
        })
}

fn chord_relation(earlier: &BTreeSet<KeyId>, later: &BTreeSet<KeyId>) -> Option<ChordRelation> {
    if earlier.is_empty() || later.is_empty() {
        return None;
    }
    if earlier == later {
        Some(ChordRelation::SameKeys)
    } else if earlier.is_subset(later) {
        Some(ChordRelation::EarlierSubset)
    } else if later.is_subset(earlier) {
        Some(ChordRelation::LaterSubset)
    } else {
        None
    }
}

fn binding_identity(binding: &Binding, index: usize) -> String {
    match binding.id.as_deref() {
        Some(id) if !id.is_empty() => format!("binding `{id}` (bindings[{index}])"),
        _ => format!("binding at bindings[{index}]"),
    }
}

fn plain_key_label(key: &TriggerKey, keymap: &Keymap) -> String {
    match key.trigger_type {
        TRIGGER_KEYBOARD => keymap
            .lookup(key.page, key.hid_code)
            .map(|entry| entry.name.clone())
            .unwrap_or_else(|| format!("page {} hid 0x{:02x}", key.page, key.hid_code)),
        TRIGGER_MOUSE_BUTTON => format!("mouse{}", key.hid_code),
        TRIGGER_EXTRA_BUTTON => format!("mouse{} (extra button)", key.hid_code),
        TRIGGER_MOUSE_WHEEL => format!("wheel {}", if key.direction >= 0 { "down" } else { "up" }),
        TRIGGER_MOUSE_TILT => format!("tilt {}", if key.direction >= 0 { "right" } else { "left" }),
        other => format!(
            "page {} hid 0x{:02x} (type {other})",
            key.page, key.hid_code
        ),
    }
}

fn chord_label(keys: &BTreeSet<KeyId>, keymap: &Keymap) -> String {
    let mut labels: Vec<String> = keys
        .iter()
        .map(|&(page, hid_code)| {
            if page == 0 {
                format!("mouse{hid_code}")
            } else {
                keymap
                    .lookup(page, hid_code)
                    .map(|entry| entry.name.clone())
                    .unwrap_or_else(|| format!("page {page} hid 0x{hid_code:02x}"))
            }
        })
        .collect();
    labels.sort();
    labels.join("+")
}

fn plain_warning(
    profile_name: &str,
    earlier: &PlainEntry<'_>,
    later: &PlainEntry<'_>,
    keymap: &Keymap,
) -> Finding {
    let earlier_id = binding_identity(earlier.binding, earlier.index);
    let later_id = binding_identity(later.binding, later.index);
    let earlier_label = plain_key_label(earlier.key, keymap);
    let later_label = plain_key_label(later.key, keymap);
    let message = if earlier_label == later_label {
        format!(
            "profile `{profile_name}`: {later_id} repeats plain-key trigger {later_label} from {earlier_id}; both bindings fire together whenever {later_label} fires"
        )
    } else {
        format!(
            "profile `{profile_name}`: {later_id} plain-key trigger {later_label} overlaps {earlier_id} plain-key trigger {earlier_label}; both bindings fire together on every press that matches both"
        )
    };
    Finding {
        path: format!("bindings[{}].trigger_data", later.index),
        message,
        suggestion: "bind distinct keys or remove one of the overlapping bindings".into(),
    }
}

fn chord_warning(
    profile_name: &str,
    earlier: &ChordEntry<'_>,
    later: &ChordEntry<'_>,
    relation: ChordRelation,
    keymap: &Keymap,
) -> Finding {
    let earlier_id = binding_identity(earlier.binding, earlier.index);
    let later_id = binding_identity(later.binding, later.index);
    let earlier_keys = chord_label(&earlier.keys, keymap);
    let later_keys = chord_label(&later.keys, keymap);
    let (message, suggestion) = match relation {
        ChordRelation::SameKeys => {
            let outcome = if later.timeout_ms > earlier.timeout_ms {
                format!(
                    "the earlier binding wins ties, so this binding can fire only for presses completing after the earlier {}ms window closes",
                    earlier.timeout_ms
                )
            } else {
                "the earlier binding wins ties and its window is at least as long, so this binding cannot fire".to_string()
            };
            (
                format!(
                    "profile `{profile_name}`: {later_id} repeats chord [{later_keys}] from {earlier_id} (chord keys match in any order); {outcome}"
                ),
                "remove one chord binding or give them distinct key combinations".to_string(),
            )
        }
        ChordRelation::EarlierSubset | ChordRelation::LaterSubset => {
            let (shorter, longer) = if relation == ChordRelation::EarlierSubset {
                (&earlier_keys, &later_keys)
            } else {
                (&later_keys, &earlier_keys)
            };
            (
                format!(
                    "profile `{profile_name}`: {later_id} chord [{later_keys}] overlaps {earlier_id} chord [{earlier_keys}]; when both complete together within their windows the longer chord [{longer}] wins, while a shorter chord [{shorter}] that completes first fires and blocks the longer chord until a shorter-chord key is released, and the longer chord can fire alone after the shorter window expires"
                ),
                "keep both only if that precedence is intended, or use disjoint key combinations"
                    .to_string(),
            )
        }
    };
    Finding {
        path: format!("bindings[{}].trigger_data", later.index),
        message,
        suggestion,
    }
}
