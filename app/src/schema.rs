use std::fmt;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use macro_daemon::config::{
    binding_types, Binding, EventType, MacroEvent, PlaybackOptions, TriggerData,
};
use macro_daemon::engine::plan_offsets;
use macro_daemon::keymap::{Keymap, PAGE_PSEUDO};

pub const KEY_EVENT_WIDTH_PX: f32 = 56.0;
pub const MAX_INTERVAL_MS: u32 = 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntervalError {
    MissingMacro,
    MissingEvent,
    NotEditable,
    NotANumber,
    OutOfRange,
    TimestampOverflow,
}

impl fmt::Display for IntervalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IntervalError::MissingMacro => write!(f, "no macro selected"),
            IntervalError::MissingEvent => write!(f, "no event at that position"),
            IntervalError::NotEditable => {
                write!(f, "this event carries no editable interval")
            }
            IntervalError::NotANumber => write!(f, "interval must be a whole number of ms"),
            IntervalError::OutOfRange => {
                write!(f, "interval must be 0 to {MAX_INTERVAL_MS} ms")
            }
            IntervalError::TimestampOverflow => {
                write!(f, "that interval would overflow the timestamp range")
            }
        }
    }
}

impl std::error::Error for IntervalError {}

pub fn parse_interval_ms(text: &str) -> Result<u32, IntervalError> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(IntervalError::NotANumber);
    }
    let ms: u32 = trimmed
        .parse()
        .map_err(|_| IntervalError::OutOfRange)?;
    if ms > MAX_INTERVAL_MS {
        return Err(IntervalError::OutOfRange);
    }
    Ok(ms)
}

/// Effective milliseconds between event `index` and the event before it.
///
/// In sequential macros this equals a delay event's `extraData`; in timestamped macros it is
/// derived from adjacent absolute timestamps, including implicit gaps with no delay event.
pub fn effective_gap_ms(events: &[MacroEvent], index: usize) -> Option<u64> {
    if index >= events.len() {
        return None;
    }
    let offsets = plan_offsets(events);
    let previous = if index == 0 { 0 } else { offsets[index - 1] as i64 };
    Some((offsets[index] as i64 - previous).max(0) as u64)
}

/// Set the interval immediately before event `index`, preserving all later spacing.
///
/// Sequential macros write the delay's `extraData`; timestamped macros shift the timestamps from
/// `index` onward by the same delta. Returns `false` when the value is already in effect.
pub fn set_interval_ms(
    events: &mut [MacroEvent],
    index: usize,
    ms: u32,
) -> Result<bool, IntervalError> {
    if index >= events.len() {
        return Err(IntervalError::MissingEvent);
    }
    let absolute = events.iter().any(|e| e.timestamp > 0);
    if !absolute {
        if events[index].event_type != EventType::Delay {
            return Err(IntervalError::NotEditable);
        }
        if events[index].extra_data == ms {
            return Ok(false);
        }
        if ms > MAX_INTERVAL_MS {
            return Err(IntervalError::OutOfRange);
        }
        events[index].extra_data = ms;
        return Ok(true);
    }
    let offsets = plan_offsets(events);
    let previous = if index == 0 { 0 } else { offsets[index - 1] as i64 };
    let old_gap = offsets[index] as i64 - previous;
    if i64::from(ms) == old_gap.max(0) {
        return Ok(false);
    }
    if ms > MAX_INTERVAL_MS {
        return Err(IntervalError::OutOfRange);
    }
    let delta = i64::from(ms) - old_gap;
    let mut shifted = Vec::with_capacity(events.len() - index);
    for event in &events[index..] {
        let next = i64::from(event.timestamp) + delta;
        if !(0..=i64::from(u32::MAX)).contains(&next) {
            return Err(IntervalError::TimestampOverflow);
        }
        shifted.push(next as u32);
    }
    let is_delay = events[index].event_type == EventType::Delay;
    for (offset, timestamp) in shifted.into_iter().enumerate() {
        events[index + offset].timestamp = timestamp;
    }
    if is_delay {
        events[index].extra_data = ms;
    }
    if !events.iter().any(|e| e.timestamp > 0) {
        for event in events
            .iter_mut()
            .filter(|event| event.event_type == EventType::Delay)
        {
            event.extra_data = 0;
        }
    }
    Ok(true)
}

pub struct PlaybackEntry {
    pub code: u8,
    pub label: &'static str,
}

pub const PLAYBACK_TABLE: [PlaybackEntry; 5] = [
    PlaybackEntry {
        code: 0,
        label: "play once",
    },
    PlaybackEntry {
        code: 1,
        label: "repeat N times",
    },
    PlaybackEntry {
        code: 2,
        label: "repeat while pressed",
    },
    PlaybackEntry {
        code: 3,
        label: "toggle repeat",
    },
    PlaybackEntry {
        code: 4,
        label: "toggle hold",
    },
];

pub fn key_name(page: u8, code: u16, keymap: &Keymap) -> String {
    keymap
        .lookup(page, code)
        .map(|k| key_display_name(&k.name))
        .unwrap_or_else(|| format!("usage({page},{code})"))
}

fn key_display_name(evdev_name: &str) -> String {
    let Some(rest) = evdev_name.strip_prefix("KEY_") else {
        return evdev_name.to_string();
    };
    rest.split('_')
        .map(title_case_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_case_word(word: &str) -> String {
    if let Some(split) = split_acronym(word) {
        return split;
    }
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().to_string() + &chars.as_str().to_lowercase(),
        None => word.to_string(),
    }
}

fn split_acronym(word: &str) -> Option<String> {
    let table: [(&str, &str); 4] = [
        ("LEFTCTRL", "Left Ctrl"),
        ("RIGHTCTRL", "Right Ctrl"),
        ("CAPSLOCK", "Caps Lock"),
        ("SCROLLLOCK", "Scroll Lock"),
    ];
    table
        .iter()
        .find(|(raw, _)| raw.eq_ignore_ascii_case(word))
        .map(|(_, label)| label.to_string())
}

pub fn event_label(event: &MacroEvent, keymap: &Keymap) -> String {
    match event.event_type {
        EventType::KeyboardKey => {
            let name = key_name(event.page, event.code, keymap);
            if event.extra_data > 0 {
                format!("v {name}")
            } else {
                format!("^ {name}")
            }
        }
        EventType::Delay => format!("{}ms", event.extra_data),
        EventType::MouseButton => format!("Btn {}", event.code),
        EventType::MouseExtraButton => format!("Btn {}", event.code),
        EventType::MouseWheel => format!("Wheel {}", event.extra_data),
        EventType::MouseTilt => format!("Tilt {}", event.extra_data),
        EventType::RepeatMarker => "repeat".to_string(),
    }
}

pub fn macro_total_ms(events: &[MacroEvent]) -> u64 {
    events
        .iter()
        .filter(|e| e.event_type == EventType::Delay)
        .map(|e| e.extra_data as u64)
        .sum()
}

pub fn human_trigger(trigger: &TriggerData, keymap: &Keymap) -> String {
    let direction = match trigger.direction {
        -1 => "release",
        1 => "press",
        _ => "dir?",
    };
    if trigger.trigger_type == 2 && trigger.page != PAGE_PSEUDO {
        format!(
            "{} ({direction})",
            key_name(trigger.page, trigger.hid_code, keymap)
        )
    } else if trigger.page == PAGE_PSEUDO && (1..=8).contains(&trigger.hid_code) {
        format!("Mouse {direction}")
    } else {
        format!("usage({},{}) ({direction})", trigger.page, trigger.hid_code)
    }
}

pub fn direction_label(direction: i8) -> &'static str {
    if direction < 0 {
        "reverse"
    } else {
        "forward"
    }
}

pub fn default_binding(macro_id: &str) -> Binding {
    Binding {
        binding_type: binding_types::CUSTOM_ACTION.to_string(),
        id: Some(format!("b-{macro_id}")),
        config_id: None,
        macro_id: Some(macro_id.to_string()),
        trigger_data: TriggerData::key(0),
        playback_options_data: PlaybackOptions::default(),
        os_macro_type: String::new(),
        transparent_macro_data: None,
        is_passthrough: false,
    }
}

pub fn new_macro_id() -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("m-{stamp:x}")
}

fn cached_keymap() -> &'static Keymap {
    static KEYMAP: OnceLock<Keymap> = OnceLock::new();
    KEYMAP.get_or_init(|| Keymap::load_embedded().unwrap_or_default())
}

pub fn keymap_cached() -> Keymap {
    cached_keymap().clone()
}
