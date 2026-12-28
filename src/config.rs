//! Configuration schema.
//!
//! Field names and shapes mirror the recovered engine (see `MACRO_SPEC.md` §A):
//! `macros.events[]` is an array of `{type, page, code, extraData, timestamp}`,
//! `bindings.trigger_data` is `{hidCode, page, type, direction}` and
//! `bindings.playback_options_data` is `{type, num_repeat, repeat_delay}`.
//!
//! The database stores `macros.events` as a JSON *string* and the Go decoder wraps it as
//! `{"events": <string>}` before unmarshalling (MACRO_SPEC.md §A.2). [`Macro::db_events_string`]
//! and [`Macro::from_db_events_string`] reproduce that framing byte-for-byte so configs can be
//! round-tripped against real engine data.
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const CONFIG_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Event types  (MACRO_SPEC.md §A.2 table)
// ---------------------------------------------------------------------------

/// `DeviceEvent.Function` / JSON `type`.
///
/// Values are the ones the recovered engine actually emits: the client enum
/// `inputEventTypes` (`{mouseButton:0, mouseWheel:1, keyboardKey:2, mouseTilt:12,
/// mouseExtraButton:13}`) plus `4 = delay` and `5 = repeat marker`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventType {
    MouseButton = 0,
    MouseWheel = 1,
    KeyboardKey = 2,
    Delay = 4,
    /// Only ever produced by the engine itself when appending repeat metadata
    /// (MACRO_SPEC.md §B.4). We never inject it; we skip it on replay.
    RepeatMarker = 5,
    MouseTilt = 12,
    MouseExtraButton = 13,
}

impl EventType {
    pub fn from_code(code: u8) -> Result<Self> {
        Ok(match code {
            0 => EventType::MouseButton,
            1 => EventType::MouseWheel,
            2 => EventType::KeyboardKey,
            4 => EventType::Delay,
            5 => EventType::RepeatMarker,
            12 => EventType::MouseTilt,
            13 => EventType::MouseExtraButton,
            other => {
                bail!("unknown macro event type {other} (MACRO_SPEC.md §A.2 lists 0,1,2,4,5,12,13)")
            }
        })
    }

    pub fn as_code(self) -> u8 {
        self as u8
    }

    /// `true` for event types that carry a standalone delay in `extraData`.
    pub fn is_delay(self) -> bool {
        matches!(self, EventType::Delay)
    }
}

impl fmt::Display for EventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_code())
    }
}

impl Serialize for EventType {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(self.as_code())
    }
}

impl<'de> Deserialize<'de> for EventType {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = u8::deserialize(d)?;
        EventType::from_code(raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Playback types — THE dual-numbering trap  (MACRO_SPEC.md §A.4)
// ---------------------------------------------------------------------------

/// Playback mode.
///
/// The discriminants are the **wire/firmware** numbering (`MACRO_SPEC.md` §A.4, second table):
/// `playOnce=1 … holdWhilePressed=6`. That is what an onboard macro header carries.
///
/// The **client/DB** numbering is `playOnce=0 … toggleHold=4` and is what
/// `bindings.playback_options_data.type` holds on disk. It never reaches the execution path:
/// configs are deserialized through [`PlaybackType::from_client`], and anything that has to talk
/// about the firmware form goes through [`PlaybackType::to_wire`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaybackType {
    PlayOnce = 1,
    RepeatNTimes = 2,
    RepeatWhilePressed = 3,
    ToggleRepeat = 4,
    ToggleHold = 5,
    HoldWhilePressed = 6,
}

impl PlaybackType {
    /// Client/DB numbering (0..=4) → enum. Unknown values are a hard error, never coerced.
    pub fn from_client(code: u8) -> Result<Self> {
        Ok(match code {
            0 => PlaybackType::PlayOnce,
            1 => PlaybackType::RepeatNTimes,
            2 => PlaybackType::RepeatWhilePressed,
            3 => PlaybackType::ToggleRepeat,
            4 => PlaybackType::ToggleHold,
            other => bail!(
                "unknown playback type {other} in client numbering (valid: 0..=4, \
                 MACRO_SPEC.md §A.4)"
            ),
        })
    }

    /// Enum → client/DB numbering.
    pub fn to_client(self) -> u8 {
        match self {
            PlaybackType::PlayOnce => 0,
            PlaybackType::RepeatNTimes => 1,
            PlaybackType::RepeatWhilePressed => 2,
            PlaybackType::ToggleRepeat => 3,
            PlaybackType::ToggleHold => 4,
            // Wire-only mode: the client model has no slot for it. ToggleHold is the
            // closest semantics the DB can express; callers that need the distinction
            // must look at `to_wire()`.
            PlaybackType::HoldWhilePressed => 4,
        }
    }

    /// Wire/firmware numbering (1..=6) → enum.
    pub fn from_wire(code: u8) -> Result<Self> {
        Ok(match code {
            1 => PlaybackType::PlayOnce,
            2 => PlaybackType::RepeatNTimes,
            3 => PlaybackType::RepeatWhilePressed,
            4 => PlaybackType::ToggleRepeat,
            5 => PlaybackType::ToggleHold,
            6 => PlaybackType::HoldWhilePressed,
            other => bail!(
                "unknown playback type {other} in wire numbering (valid: 1..=6, \
                 MACRO_SPEC.md §A.4)"
            ),
        })
    }

    /// Enum → wire/firmware numbering.
    pub fn to_wire(self) -> u8 {
        self as u8
    }

    /// `true` when `repeat_delay` is honoured (MACRO_SPEC.md §B.4 table).
    pub fn uses_repeat_delay(self) -> bool {
        matches!(
            self,
            PlaybackType::RepeatNTimes
                | PlaybackType::RepeatWhilePressed
                | PlaybackType::ToggleRepeat
        )
    }

    /// `true` when `num_repeat` is honoured.
    pub fn uses_num_repeat(self) -> bool {
        matches!(self, PlaybackType::RepeatNTimes)
    }
}

impl fmt::Display for PlaybackType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            PlaybackType::PlayOnce => "playOnce",
            PlaybackType::RepeatNTimes => "repeatNTimes",
            PlaybackType::RepeatWhilePressed => "repeatWhilePressed",
            PlaybackType::ToggleRepeat => "toggleRepeat",
            PlaybackType::ToggleHold => "toggleHold",
            PlaybackType::HoldWhilePressed => "holdWhilePressed",
        };
        write!(f, "{name}")
    }
}

// On disk (config + DB) playback type is the *client* numbering.
impl Serialize for PlaybackType {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(self.to_client())
    }
}

impl<'de> Deserialize<'de> for PlaybackType {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = u8::deserialize(d)?;
        PlaybackType::from_client(raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// One `DeviceEvent` record — 12 bytes in the engine (MACRO_SPEC.md §A.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroEvent {
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub page: u8,
    pub code: u16,
    #[serde(rename = "extraData")]
    pub extra_data: u32,
    #[serde(default)]
    pub timestamp: u32,
}

impl MacroEvent {
    pub fn new(event_type: EventType, page: u8, code: u16, extra_data: u32) -> Self {
        Self {
            event_type,
            page,
            code,
            extra_data,
            timestamp: 0,
        }
    }

    pub fn key(code: u16, pressed: bool) -> Self {
        MacroEvent::new(EventType::KeyboardKey, 1, code, u8::from(pressed) as u32)
    }

    pub fn delay(ms: u32) -> Self {
        MacroEvent::new(EventType::Delay, 0, 0, ms)
    }
}

// ---------------------------------------------------------------------------
// Playback options
// ---------------------------------------------------------------------------

fn default_num_repeat() -> u8 {
    1
}
fn default_repeat_delay() -> u16 {
    15 // MACRO_SPEC.md §A.4 — DB default is {"type":0,"num_repeat":1,"repeat_delay":15}
}
fn default_direction() -> i8 {
    1
}

/// `domains.PlaybackOptions` (MACRO_SPEC.md §A.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackOptions {
    #[serde(rename = "type")]
    pub playback_type: PlaybackType,
    #[serde(rename = "num_repeat", default = "default_num_repeat")]
    pub num_repeat: u8,
    #[serde(rename = "repeat_delay", default = "default_repeat_delay")]
    pub repeat_delay: u16,
    /// Present in the client model only (MACRO_SPEC.md §A.4); `1` forward, `-1` reverse.
    #[serde(default = "default_direction", skip_serializing_if = "is_forward")]
    pub direction: i8,
}

fn is_forward(d: &i8) -> bool {
    *d == 1
}

impl Default for PlaybackOptions {
    fn default() -> Self {
        Self {
            playback_type: PlaybackType::PlayOnce,
            num_repeat: default_num_repeat(),
            repeat_delay: default_repeat_delay(),
            direction: 1,
        }
    }
}

// ---------------------------------------------------------------------------
// Triggers
// ---------------------------------------------------------------------------

/// Explicit trigger shape. Plain key triggers omit `kind` on disk for compatibility;
/// chord and tap-hold triggers require it so stray fields never degrade into a plain key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    Key,
    Chord,
    TapHold,
}

impl fmt::Display for TriggerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            TriggerKind::Key => "key",
            TriggerKind::Chord => "chord",
            TriggerKind::TapHold => "tap_hold",
        };
        write!(f, "{name}")
    }
}

/// One physical key/button inside a trigger. Chords and tap-hold keys must be
/// press/release controls (keyboard keys or mouse buttons); wheel pulses cannot be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerKey {
    #[serde(rename = "hidCode")]
    pub hid_code: u16,
    pub page: u8,
    #[serde(rename = "type")]
    pub trigger_type: u8,
    #[serde(default = "default_direction", skip_serializing_if = "is_forward")]
    pub direction: i8,
}

impl TriggerKey {
    pub fn key(code: u16) -> Self {
        Self {
            hid_code: code,
            page: 1,
            trigger_type: 2, // keyboardKey
            direction: 1,
        }
    }
}

pub const CHORD_MIN_KEYS: usize = 2;
pub const CHORD_MAX_KEYS: usize = 8;
pub const CHORD_TIMEOUT_MIN_MS: u32 = 1;
pub const CHORD_TIMEOUT_MAX_MS: u32 = 1000;
pub const TAPPING_TERM_MIN_MS: u32 = 1;
pub const TAPPING_TERM_MAX_MS: u32 = 5000;

/// Unordered simultaneous keys. `timeout_ms` is the inclusive window from the first
/// currently-held chord key to the press that completes the chord.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChordTrigger {
    pub keys: Vec<TriggerKey>,
    pub timeout_ms: u32,
}

/// A tap or hold target: either a single key press/release or a macro in the same profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacroTarget {
    pub macro_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TriggerTarget {
    Key(TriggerKey),
    Macro(MacroTarget),
}

impl TriggerTarget {
    pub fn macro_id(&self) -> Option<&str> {
        match self {
            TriggerTarget::Macro(target) => Some(target.macro_id.as_str()),
            TriggerTarget::Key(_) => None,
        }
    }

    pub fn key(&self) -> Option<&TriggerKey> {
        match self {
            TriggerTarget::Key(key) => Some(key),
            TriggerTarget::Macro(_) => None,
        }
    }
}

/// One key with a short-press tap target and a long-press hold target.
/// The physical key uses the same flat fields as a plain key trigger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TapHoldTrigger {
    #[serde(rename = "hidCode")]
    pub hid_code: u16,
    pub page: u8,
    #[serde(rename = "type")]
    pub trigger_type: u8,
    #[serde(default = "default_direction", skip_serializing_if = "is_forward")]
    pub direction: i8,
    pub tapping_term_ms: u32,
    pub tap: TriggerTarget,
    pub hold: TriggerTarget,
}

impl TapHoldTrigger {
    pub fn new(
        key: TriggerKey,
        tapping_term_ms: u32,
        tap: TriggerTarget,
        hold: TriggerTarget,
    ) -> Self {
        Self {
            hid_code: key.hid_code,
            page: key.page,
            trigger_type: key.trigger_type,
            direction: key.direction,
            tapping_term_ms,
            tap,
            hold,
        }
    }

    pub fn key(&self) -> TriggerKey {
        TriggerKey {
            hid_code: self.hid_code,
            page: self.page,
            trigger_type: self.trigger_type,
            direction: self.direction,
        }
    }
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

/// Stable identity of one evdev node, captured when a reader opens it.
///
/// `/dev/input/eventN` is deliberately absent: node numbers move across boots and replugs.
/// The name, unique name, physical path, and bus ids identify the hardware instead.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceIdentity {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uniq: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phys: Option<String>,
    pub vendor: u16,
    pub product: u16,
}

/// Opt-in source-device scope for a binding. Every configured field must match the device
/// that produced the input sample. A bare string is shorthand for `{"name": "..."}`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceSelector {
    pub name: Option<String>,
    pub uniq: Option<String>,
    pub phys: Option<String>,
    pub vendor: Option<u16>,
    pub product: Option<u16>,
}

/// Validate one textual selector field. Shared by raw preflight and typed deserialization.
pub fn validate_device_text(field: &str, value: &str) -> std::result::Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("device selector `{field}` must not be empty"));
    }
    if value.chars().any(char::is_control) {
        return Err(format!(
            "device selector `{field}` must not contain control characters"
        ));
    }
    let trimmed = value.trim();
    if trimmed == "/dev/input" || trimmed.starts_with("/dev/input/") {
        return Err(format!(
            "device selector `{field}` must not be a /dev/input path; eventN numbers move across boots, so use the stable name, uniq, or phys printed by --list-devices"
        ));
    }
    Ok(())
}

impl DeviceSelector {
    pub fn name(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            uniq: None,
            phys: None,
            vendor: None,
            product: None,
        }
    }

    /// Valid copyable selector for a concrete device, used by `--list-devices`.
    /// Text fields that fail selector validation are omitted; bus ids are always kept.
    pub fn for_identity(identity: &DeviceIdentity) -> Self {
        Self {
            name: Some(identity.name.clone())
                .filter(|text| validate_device_text("name", text).is_ok()),
            uniq: identity
                .uniq
                .clone()
                .filter(|text| validate_device_text("uniq", text).is_ok()),
            phys: identity
                .phys
                .clone()
                .filter(|text| validate_device_text("phys", text).is_ok()),
            vendor: Some(identity.vendor),
            product: Some(identity.product),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.uniq.is_none()
            && self.phys.is_none()
            && self.vendor.is_none()
            && self.product.is_none()
    }

    pub fn matches(&self, device: &DeviceIdentity) -> bool {
        self.name.as_deref().is_none_or(|v| v == device.name)
            && self
                .uniq
                .as_deref()
                .is_none_or(|v| device.uniq.as_deref() == Some(v))
            && self
                .phys
                .as_deref()
                .is_none_or(|v| device.phys.as_deref() == Some(v))
            && self.vendor.is_none_or(|v| v == device.vendor)
            && self.product.is_none_or(|v| v == device.product)
    }

    /// False only when two selectors demand different values for the same identity field.
    /// Absence of hardware means anything else might name the same device.
    pub fn overlaps(&self, other: &Self) -> bool {
        let conflict = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        };
        !(conflict(&self.name, &other.name)
            || conflict(&self.uniq, &other.uniq)
            || conflict(&self.phys, &other.phys)
            || matches!((self.vendor, other.vendor), (Some(a), Some(b)) if a != b)
            || matches!((self.product, other.product), (Some(a), Some(b)) if a != b))
    }

    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.is_empty() {
            return Err(
                "device selector must set at least one of name, uniq, phys, vendor, product".into(),
            );
        }
        for (field, value) in [
            ("name", &self.name),
            ("uniq", &self.uniq),
            ("phys", &self.phys),
        ] {
            if let Some(text) = value {
                validate_device_text(field, text)?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for DeviceSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match serde_json::to_string(self) {
            Ok(text) => f.write_str(&text),
            Err(_) => write!(f, "<invalid device selector>"),
        }
    }
}

impl Serialize for DeviceSelector {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if let (Some(name), None, None, None, None) = (
            &self.name,
            &self.uniq,
            &self.phys,
            &self.vendor,
            &self.product,
        ) {
            return s.serialize_str(name);
        }
        #[derive(Serialize)]
        struct SelectorOut<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            uniq: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            phys: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            vendor: Option<u16>,
            #[serde(skip_serializing_if = "Option::is_none")]
            product: Option<u16>,
        }
        SelectorOut {
            name: self.name.as_deref(),
            uniq: self.uniq.as_deref(),
            phys: self.phys.as_deref(),
            vendor: self.vendor,
            product: self.product,
        }
        .serialize(s)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceSelectorObject {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    uniq: Option<String>,
    #[serde(default)]
    phys: Option<String>,
    #[serde(default)]
    vendor: Option<u16>,
    #[serde(default)]
    product: Option<u16>,
}

impl<'de> Deserialize<'de> for DeviceSelector {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        let selector = match value {
            serde_json::Value::String(name) => Self::name(name),
            serde_json::Value::Object(_) => {
                let object: DeviceSelectorObject =
                    serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                Self {
                    name: object.name,
                    uniq: object.uniq,
                    phys: object.phys,
                    vendor: object.vendor,
                    product: object.product,
                }
            }
            _ => {
                return Err(serde::de::Error::custom(
                    "device must be a device name string or an object with name, uniq, phys, vendor, or product",
                ))
            }
        };
        selector.validate().map_err(serde::de::Error::custom)?;
        Ok(selector)
    }
}

/// True when two binding device scopes could match the same physical device. A global binding
/// (no selector) overlaps every scope; two selectors overlap unless they disagree on a field.
pub fn device_scopes_overlap(a: Option<&DeviceSelector>, b: Option<&DeviceSelector>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.overlaps(b),
        _ => true,
    }
}

/// `types.Trigger` (MACRO_SPEC.md §D.2) — the physical control that fires a binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerData {
    Key(TriggerKey),
    Chord(ChordTrigger),
    TapHold(TapHoldTrigger),
}

impl TriggerData {
    pub fn key(code: u16) -> Self {
        Self::Key(TriggerKey::key(code))
    }

    pub fn kind(&self) -> TriggerKind {
        match self {
            TriggerData::Key(_) => TriggerKind::Key,
            TriggerData::Chord(_) => TriggerKind::Chord,
            TriggerData::TapHold(_) => TriggerKind::TapHold,
        }
    }

    /// HID code used in fallback gate keys for bindings without an `id`.
    pub fn gate_code(&self) -> u16 {
        match self {
            TriggerData::Key(key) => key.hid_code,
            TriggerData::Chord(chord) => chord.keys.first().map(|key| key.hid_code).unwrap_or(0),
            TriggerData::TapHold(tap_hold) => tap_hold.hid_code,
        }
    }

    pub fn references_macro(&self, macro_id: &str) -> bool {
        match self {
            TriggerData::TapHold(tap_hold) => {
                tap_hold.tap.macro_id() == Some(macro_id)
                    || tap_hold.hold.macro_id() == Some(macro_id)
            }
            _ => false,
        }
    }

    pub fn as_key(&self) -> Option<&TriggerKey> {
        match self {
            TriggerData::Key(key) => Some(key),
            _ => None,
        }
    }

    pub fn as_key_mut(&mut self) -> Option<&mut TriggerKey> {
        match self {
            TriggerData::Key(key) => Some(key),
            _ => None,
        }
    }
}

impl Serialize for TriggerData {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct KeyOut {
            #[serde(rename = "hidCode")]
            hid_code: u16,
            page: u8,
            #[serde(rename = "type")]
            trigger_type: u8,
            direction: i8,
        }
        #[derive(Serialize)]
        struct ChordOut<'a> {
            kind: &'static str,
            keys: &'a [TriggerKey],
            timeout_ms: u32,
        }
        #[derive(Serialize)]
        struct TapHoldOut<'a> {
            kind: &'static str,
            #[serde(rename = "hidCode")]
            hid_code: u16,
            page: u8,
            #[serde(rename = "type")]
            trigger_type: u8,
            #[serde(skip_serializing_if = "is_forward")]
            direction: i8,
            tapping_term_ms: u32,
            tap: &'a TriggerTarget,
            hold: &'a TriggerTarget,
        }
        match self {
            TriggerData::Key(key) => KeyOut {
                hid_code: key.hid_code,
                page: key.page,
                trigger_type: key.trigger_type,
                direction: key.direction,
            }
            .serialize(s),
            TriggerData::Chord(chord) => ChordOut {
                kind: "chord",
                keys: &chord.keys,
                timeout_ms: chord.timeout_ms,
            }
            .serialize(s),
            TriggerData::TapHold(tap_hold) => TapHoldOut {
                kind: "tap_hold",
                hid_code: tap_hold.hid_code,
                page: tap_hold.page,
                trigger_type: tap_hold.trigger_type,
                direction: tap_hold.direction,
                tapping_term_ms: tap_hold.tapping_term_ms,
                tap: &tap_hold.tap,
                hold: &tap_hold.hold,
            }
            .serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for TriggerData {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(d)?;
        let Some(object) = value.as_object_mut() else {
            return Err(serde::de::Error::custom(
                "trigger_data must be a JSON object",
            ));
        };
        let kind = match object.remove("kind") {
            None => TriggerKind::Key,
            Some(serde_json::Value::String(name)) => match name.as_str() {
                "key" => TriggerKind::Key,
                "chord" => TriggerKind::Chord,
                "tap_hold" => TriggerKind::TapHold,
                other => {
                    return Err(serde::de::Error::custom(format!(
                        "unknown trigger kind `{other}` (valid: key, chord, tap_hold)"
                    )))
                }
            },
            Some(_) => {
                return Err(serde::de::Error::custom(
                    "trigger_data.kind must be a string (key, chord, tap_hold)",
                ))
            }
        };
        let parsed = match kind {
            TriggerKind::Key => serde_json::from_value::<TriggerKey>(value).map(TriggerData::Key),
            TriggerKind::Chord => {
                serde_json::from_value::<ChordTrigger>(value).map(TriggerData::Chord)
            }
            TriggerKind::TapHold => {
                serde_json::from_value::<TapHoldTrigger>(value).map(TriggerData::TapHold)
            }
        };
        parsed.map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Bindings
// ---------------------------------------------------------------------------

fn de_bool_or_int<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    // The DB column is INTEGER 0/1 (MACRO_SPEC.md §D.1) while the JSON DTO is a bool.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum BoolOrInt {
        Bool(bool),
        Int(i64),
    }
    Ok(match BoolOrInt::deserialize(d)? {
        BoolOrInt::Bool(b) => b,
        BoolOrInt::Int(i) => i != 0,
    })
}

fn ser_bool_as_bool<S: Serializer>(v: &bool, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_bool(*v)
}

/// `domains.TransparentMacroData` (MACRO_SPEC.md §D.3) — a single key/button binding that
/// needs no macro row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransparentMacroData {
    #[serde(rename = "hidCode")]
    pub hid_code: u16,
    pub page: u8,
    #[serde(rename = "type")]
    pub macro_type: u8,
}

fn de_opt_transparent<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<TransparentMacroData>, D::Error> {
    // The DB column is TEXT NOT NULL DEFAULT '' (MACRO_SPEC.md §D.1), the DTO is an object.
    let raw = Option::<serde_json::Value>::deserialize(d)?;
    match raw {
        None => Ok(None),
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(v) => serde_json::from_value(v)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// Key for a binding's in-flight gate.
///
/// Prefers the binding id so a release still finds its gate after a profile switch. Index and
/// HID usage are the fallback for configs written without ids.
pub fn gate_key(id: Option<&str>, index: usize, hid_code: u16) -> String {
    match id {
        Some(id) => id.to_string(),
        None => format!("idx{index}:{hid_code}"),
    }
}

/// `bindings` row (MACRO_SPEC.md §D.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    #[serde(rename = "type")]
    pub binding_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macro_id: Option<String>,
    pub trigger_data: TriggerData,
    /// Optional source-device scope. `None` keeps the binding global across all devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceSelector>,
    #[serde(default)]
    pub playback_options_data: PlaybackOptions,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os_macro_type: String,
    #[serde(
        default,
        deserialize_with = "de_opt_transparent",
        skip_serializing_if = "Option::is_none"
    )]
    pub transparent_macro_data: Option<TransparentMacroData>,
    #[serde(
        default,
        deserialize_with = "de_bool_or_int",
        serialize_with = "ser_bool_as_bool"
    )]
    pub is_passthrough: bool,
}

impl Binding {
    /// True when the binding's own macro or a tap-hold target references `macro_id`.
    pub fn references_macro(&self, macro_id: &str) -> bool {
        self.macro_id.as_deref() == Some(macro_id) || self.trigger_data.references_macro(macro_id)
    }

    /// True when this binding's device scope admits input from `device`. Global bindings admit
    /// every source; scoped bindings require a source whose stable identity matches.
    pub fn matches_device(&self, device: Option<&DeviceIdentity>) -> bool {
        match &self.device {
            None => true,
            Some(selector) => device.is_some_and(|identity| selector.matches(identity)),
        }
    }
}

/// Binding type strings as shipped by the client (`bindings.type`, MACRO_SPEC.md §D.3).
pub mod binding_types {
    pub const CUSTOM_ACTION: &str = "customAction";
    pub const TRANSPARENT_MACRO: &str = "transparentMacro";
    pub const OS_MACRO_ACTION: &str = "osMacroAction";
    pub const TEXT_MACRO: &str = "text_macro";
    pub const KEYBOARD_BUTTON: &str = "keyboardButtonAction";
    pub const MOUSE_BUTTON: &str = "mouseButtonAction";
}

// ---------------------------------------------------------------------------
// Macros
// ---------------------------------------------------------------------------

fn default_is_new() -> i64 {
    0
}

/// `macros` row (MACRO_SPEC.md §A.1), with `events` kept structured in memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub id: String,
    pub name: String,
    pub events: Vec<MacroEvent>,
    #[serde(
        rename = "recordingOptions",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub recording_options: Option<RecordingOptions>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cloud_last_updated_at: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub is_deleted: i64,
    /// Not part of the JSON DTO but present in the table; kept so a row can be
    /// reconstructed faithfully.
    #[serde(default = "default_is_new", skip_serializing_if = "is_zero")]
    pub is_new: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl Macro {
    /// Rebuild the exact text the Go decoder expects: `{"events": <array>}`.
    ///
    /// `device.unmarshalMacroEvents` (VA 0x1404d2520) builds `{"events": ` (11 bytes,
    /// literal at 0x140a81fe6) + the column text + `}`. MACRO_SPEC.md §A.2.
    pub fn db_events_string(&self) -> String {
        let inner = serde_json::to_string(&self.events).expect("events always serialise");
        format!("{{\"events\": {inner}}}")
    }

    /// Inverse of [`Macro::db_events_string`]. Accepts both the wrapped form and a bare array.
    pub fn from_db_events_string(id: &str, name: &str, raw: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Wrapped {
            events: Vec<MacroEvent>,
        }

        let trimmed = raw.trim_start();
        let events: Vec<MacroEvent> = if trimmed.starts_with('[') {
            serde_json::from_str(trimmed).context("events column is not a JSON array")?
        } else {
            let w: Wrapped = serde_json::from_str(trimmed)
                .context("events column is not {\"events\": [...]}")?;
            w.events
        };

        Ok(Self {
            id: id.to_string(),
            name: name.to_string(),
            events,
            recording_options: None,
            cloud_last_updated_at: String::new(),
            is_deleted: 0,
            is_new: 0,
        })
    }
}

/// `module_ipc.MacroRecordingOptions` (MACRO_SPEC.md §A.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordingOptions {
    pub timeout: i64,
}

// ---------------------------------------------------------------------------
// Profile file
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileMeta {
    pub name: String,
    /// Per-application rule (MACRO_SPEC.md §D.4): applications are matched by
    /// **executable path**, never window title.
    #[serde(default)]
    pub apps: Vec<String>,
}

/// One `profiles/<name>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub profile: ProfileMeta,
    #[serde(default)]
    pub macros: Vec<Macro>,
    #[serde(default)]
    pub bindings: Vec<Binding>,
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

impl ProfileFile {
    pub fn validate(&self) -> Result<()> {
        crate::preflight::validate_profile(self)
    }

    /// Look up a macro that can actually run. Deleted rows stay in the table as tombstones
    /// (`macros.is_deleted`, MACRO_SPEC.md §A.1), so they must not resolve.
    pub fn macro_by_id(&self, id: &str) -> Option<&Macro> {
        self.macros.iter().find(|m| m.id == id && m.is_deleted == 0)
    }
}

// ---------------------------------------------------------------------------
// Daemon config
// ---------------------------------------------------------------------------

fn default_profiles_dir() -> PathBuf {
    PathBuf::from("profiles")
}
fn default_poll_ms() -> u64 {
    500
}
fn default_debounce_ms() -> u64 {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    /// evdev nodes to read triggers from.
    #[serde(default)]
    pub devices: Vec<PathBuf>,
    #[serde(default = "default_profiles_dir")]
    pub profiles_dir: PathBuf,
    #[serde(default)]
    pub default_profile: String,
    /// Uniform ±jitter around every scheduled delay. 0 = off (the recovered engine has no
    /// jitter field at all — MACRO_SPEC.md §A.4 — so this is opt-in and defaults to 0).
    #[serde(default)]
    pub jitter_ms: u32,
    /// evdev key name to toggle the daemon (e.g. "KEY_SCROLLLOCK").
    #[serde(default)]
    pub toggle_hotkey: Option<String>,
    /// Focus poll interval for per-application rules.
    #[serde(default = "default_poll_ms")]
    pub focus_poll_ms: u64,
    /// Ignore repeat triggers closer than this (milliseconds) per binding.
    #[serde(default = "default_debounce_ms")]
    pub debounce_ms: u64,
    /// Grab the trigger devices exclusively (EVIOCGRAB). Stops the OS from also seeing them.
    #[serde(default)]
    pub grab: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            profiles_dir: default_profiles_dir(),
            default_profile: String::new(),
            jitter_ms: 0,
            toggle_hotkey: None,
            focus_poll_ms: default_poll_ms(),
            debounce_ms: default_debounce_ms(),
            grab: false,
        }
    }
}

impl DaemonConfig {
    pub fn load(path: &std::path::Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading daemon config {}", path.display()))?;
        crate::preflight::parse_daemon_config(&text)
            .with_context(|| format!("parsing daemon config {}", path.display()))
    }
}

// ---------------------------------------------------------------------------
// Profile set
// ---------------------------------------------------------------------------

/// All profiles on disk.
#[derive(Debug, Clone, Default)]
pub struct ProfileSet {
    pub profiles: BTreeMap<String, ProfileFile>,
}

/// How an app rule matched the focused executable path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchKind {
    ExactPath,
    Basename,
}

impl MatchKind {
    pub fn label(self) -> &'static str {
        match self {
            MatchKind::ExactPath => "exact path",
            MatchKind::Basename => "basename",
        }
    }

    fn precedence(self) -> u8 {
        match self {
            MatchKind::ExactPath => 0,
            MatchKind::Basename => 1,
        }
    }
}

/// One profile's app rule that matched the focused executable path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleMatch {
    pub profile: String,
    pub rule: String,
    pub kind: MatchKind,
}

/// Why a profile was selected when no app rule matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackReason {
    /// The configured default profile was used.
    DefaultProfile,
    /// `default_profile` was empty, so the first profile by name was used.
    FirstProfile,
    /// The configured `default_profile` does not exist; the first profile by name was used.
    MissingDefaultProfile {
        configured: String,
    },
    NoProfiles,
}

/// Selected profile plus the winning rule or fallback reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub profile: String,
    /// Set when an app rule won; `rule.profile == profile`.
    pub rule: Option<RuleMatch>,
    /// Set when no app rule matched.
    pub fallback: Option<FallbackReason>,
}

impl Selection {
    /// One-line explanation of the winning rule or fallback for logs and diagnostics.
    pub fn rule_label(&self) -> String {
        if let Some(rule) = &self.rule {
            return format!("{} ({})", rule.rule, rule.kind.label());
        }
        match &self.fallback {
            Some(FallbackReason::DefaultProfile) => "default profile".into(),
            Some(FallbackReason::FirstProfile) => "first profile (default_profile is empty)".into(),
            Some(FallbackReason::MissingDefaultProfile { configured }) => {
                format!("first profile (default_profile `{configured}` not found)")
            }
            Some(FallbackReason::NoProfiles) | None => "no profiles".into(),
        }
    }
}

/// Selection and every matching app rule in precedence order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppExplanation {
    pub selection: Selection,
    pub matches: Vec<RuleMatch>,
}

fn read_profile(path: &std::path::Path) -> Result<ProfileFile> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading profile {}", path.display()))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unnamed");
    crate::preflight::parse_profile_named(&text, Some(stem))
        .with_context(|| format!("parsing profile {}", path.display()))
}

fn read_profile_shape(path: &std::path::Path) -> Result<ProfileFile> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading profile {}", path.display()))?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unnamed");
    crate::preflight::parse_profile_shape(&text, Some(stem))
        .with_context(|| format!("parsing profile {}", path.display()))
}

fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

impl ProfileSet {
    pub fn load_dir(dir: &std::path::Path) -> Result<Self> {
        let (profiles, _) = Self::read_dir(dir, None)?;
        if profiles.is_empty() {
            bail!("no profiles found in {}", dir.display());
        }
        Ok(Self { profiles })
    }

    /// Load every profile in `dir`, sorted by path so duplicate-name errors name the same
    /// pair on every run. A `shape_only` path is parsed without semantic reference checks so an
    /// explicit update can repair it; its caller validates the proposed replacement.
    fn read_dir(
        dir: &std::path::Path,
        shape_only: Option<&std::path::Path>,
    ) -> Result<(BTreeMap<String, ProfileFile>, BTreeMap<String, PathBuf>)> {
        let mut paths = Vec::new();
        for entry in std::fs::read_dir(dir)
            .with_context(|| format!("reading profiles dir {}", dir.display()))?
        {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                paths.push(path);
            }
        }
        paths.sort();
        let mut profiles = BTreeMap::new();
        let mut sources: BTreeMap<String, PathBuf> = BTreeMap::new();
        for path in paths {
            let prof = match shape_only {
                Some(target) if same_path(target, &path) => read_profile_shape(&path)?,
                _ => read_profile(&path)?,
            };
            let name = prof.profile.name.clone();
            if let Some(first) = sources.get(&name) {
                let (a, b) = if first <= &path {
                    (first, &path)
                } else {
                    (&path, first)
                };
                bail!(
                    "duplicate profile name `{name}` in {} and {}",
                    a.display(),
                    b.display()
                );
            }
            sources.insert(name.clone(), path);
            profiles.insert(name, prof);
        }
        Ok((profiles, sources))
    }

    /// Validate the profiles already on disk without requiring the directory to exist or
    /// contain a profile.
    pub fn validate_existing(dir: &std::path::Path) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        Self::read_dir(dir, None).map(|_| ())
    }

    /// Like [`ProfileSet::validate_existing`], but the target file is parsed for fields only so
    /// an update can repair its dangling references. Every other profile is fully validated.
    pub fn validate_existing_except(dir: &std::path::Path, target: &std::path::Path) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        Self::read_dir(dir, Some(target)).map(|_| ())
    }

    /// Validate `dir` as it would look with `file` written at `target`. Rejects a broken
    /// neighbour, two other files with the same name, or a proposed name already used by
    /// another file, before the writer changes any bytes.
    pub fn validate_replacement(
        dir: &std::path::Path,
        target: &std::path::Path,
        file: &ProfileFile,
    ) -> Result<()> {
        file.validate()?;
        if !dir.exists() {
            return Ok(());
        }
        let (_, sources) = Self::read_dir(dir, Some(target))?;
        if let Some(source) = sources.get(&file.profile.name) {
            if !same_path(source, target) {
                let (a, b): (&std::path::Path, &std::path::Path) = if source.as_path() <= target {
                    (source.as_path(), target)
                } else {
                    (target, source.as_path())
                };
                bail!(
                    "duplicate profile name `{}` in {} and {}",
                    file.profile.name,
                    a.display(),
                    b.display()
                );
            }
        }
        Ok(())
    }

    /// Pick the profile for an active application path (MACRO_SPEC.md §D.4).
    ///
    /// Exact executable-path rules outrank basename rules. Ties within a kind break by
    /// profile name, then rule order in the profile, so file order never decides a match.
    /// With no focused app or no matching rule, the default profile applies.
    pub fn explain_app(&self, app: Option<&std::path::Path>, default: &str) -> AppExplanation {
        let mut matches = Vec::new();
        if let Some(app) = app {
            let app_str = app.to_string_lossy();
            for (name, prof) in &self.profiles {
                for rule in &prof.profile.apps {
                    if let Some(kind) = match_rule(rule, &app_str) {
                        matches.push(RuleMatch {
                            profile: name.clone(),
                            rule: rule.clone(),
                            kind,
                        });
                    }
                }
            }
        }
        matches.sort_by(|a, b| {
            a.kind
                .precedence()
                .cmp(&b.kind.precedence())
                .then_with(|| a.profile.cmp(&b.profile))
        });
        let selection = if let Some(rule) = matches.first().cloned() {
            Selection {
                profile: rule.profile.clone(),
                rule: Some(rule),
                fallback: None,
            }
        } else {
            let (profile, fallback) = if self.profiles.is_empty() {
                (default.to_string(), FallbackReason::NoProfiles)
            } else if default.is_empty() {
                (
                    self.profiles.keys().next().cloned().unwrap_or_default(),
                    FallbackReason::FirstProfile,
                )
            } else if self.profiles.contains_key(default) {
                (default.to_string(), FallbackReason::DefaultProfile)
            } else {
                (
                    self.profiles.keys().next().cloned().unwrap_or_default(),
                    FallbackReason::MissingDefaultProfile {
                        configured: default.to_string(),
                    },
                )
            };
            Selection {
                profile,
                rule: None,
                fallback: Some(fallback),
            }
        };
        AppExplanation { selection, matches }
    }

    /// Selected profile name for an active application path.
    pub fn select_for(&self, app: Option<&std::path::Path>, default: &str) -> String {
        self.explain_app(app, default).selection.profile
    }

    /// True when a binding promises the physical key still reaches the application while the
    /// macro plays (`bindings.is_passthrough`, MACRO_SPEC.md §D.1).
    pub fn has_passthrough(&self) -> bool {
        self.profiles
            .values()
            .any(|p| p.bindings.iter().any(|b| b.is_passthrough))
    }
}

/// Classify how an app rule matches an executable path.
///
/// Application scanner stores full paths (`applications.path`, MACRO_SPEC.md §D.3), so rules
/// match either the exact path or the basename, never a window title.
pub fn match_rule(rule: &str, app: &str) -> Option<MatchKind> {
    if rule.is_empty() {
        return None;
    }
    if app == rule && rule.contains('/') {
        return Some(MatchKind::ExactPath);
    }
    let app_base = app.rsplit('/').next().unwrap_or(app);
    let rule_base = rule.rsplit('/').next().unwrap_or(rule);
    (!rule_base.is_empty() && app_base == rule_base).then_some(MatchKind::Basename)
}

/// True when an app rule matches the executable path by exact path or basename.
pub fn path_matches(rule: &str, app: &str) -> bool {
    match_rule(rule, app).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_dual_numbering_roundtrip() {
        // client 0..4 -> wire 1..5 (MACRO_SPEC.md §A.4)
        let table = [
            (0u8, PlaybackType::PlayOnce, 1u8),
            (1, PlaybackType::RepeatNTimes, 2),
            (2, PlaybackType::RepeatWhilePressed, 3),
            (3, PlaybackType::ToggleRepeat, 4),
            (4, PlaybackType::ToggleHold, 5),
        ];
        for (client, expected, wire) in table {
            let p = PlaybackType::from_client(client).unwrap();
            assert_eq!(p, expected);
            assert_eq!(p.to_client(), client);
            assert_eq!(p.to_wire(), wire);
            assert_eq!(PlaybackType::from_wire(wire).unwrap(), expected);
        }
        assert_eq!(
            PlaybackType::from_wire(6).unwrap(),
            PlaybackType::HoldWhilePressed
        );
    }

    #[test]
    fn unknown_discriminants_are_errors() {
        assert!(PlaybackType::from_client(5).is_err());
        assert!(PlaybackType::from_wire(0).is_err());
        assert!(PlaybackType::from_wire(7).is_err());
        assert!(EventType::from_code(3).is_err());
        assert!(EventType::from_code(255).is_err());
    }
}
