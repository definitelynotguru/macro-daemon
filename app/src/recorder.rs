//! Focused-window capture for the Rune editor.
//!
//! Recording is opt-in and visible: the capture handler mounts only on the focused recording
//! panel while a take is active, so Rune delivers physical keys only from this window and
//! nothing runs in the background. A take converts to the editor's existing sequential timing
//! shape, key events with `type:4` delays between them, so the delay chips, plan offsets,
//! validation, and save path stay the single source of truth.

use std::time::Instant;

use macro_daemon::config::MacroEvent;
use rune::PhysicalKeyCode as K;

use crate::schema::MAX_INTERVAL_MS;

pub const MAX_RECORD_MS: u64 = 120_000;
pub const MAX_RECORD_EVENTS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordTarget {
    Draft { macro_id: String },
    Macro { file_name: String, macro_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedKey {
    pub code: u16,
    pub pressed: bool,
    pub at_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    Added,
    Ignored,
    LimitReached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedTake {
    pub events: Vec<MacroEvent>,
    pub key_events: usize,
    pub planned_ms: u64,
    pub synthesized_releases: usize,
    pub ignored: usize,
}

/// One active take. Physical key timestamps use the input's arrival time when Rune provides it
/// and fall back to the frame clock in headless runs, where input has no arrival stamp.
#[derive(Debug, Clone)]
pub struct Capture {
    origin_clock_s: f64,
    origin_instant: Option<Instant>,
    events: Vec<CapturedKey>,
    held: Vec<u16>,
    ignored: usize,
    last_event_ms: u64,
}

impl Capture {
    pub fn new(origin_clock_s: f64, origin_instant: Option<Instant>) -> Self {
        Self {
            origin_clock_s,
            origin_instant,
            events: Vec::new(),
            held: Vec::new(),
            ignored: 0,
            last_event_ms: 0,
        }
    }

    pub fn events(&self) -> &[CapturedKey] {
        &self.events
    }

    pub fn key_count(&self) -> usize {
        self.events.len()
    }

    pub fn ignored(&self) -> usize {
        self.ignored
    }

    pub fn held_codes(&self) -> &[u16] {
        &self.held
    }

    pub fn span_ms(&self) -> u64 {
        match (self.events.first(), self.events.last()) {
            (Some(first), Some(last)) => {
                u64::from(last.at_ms).saturating_sub(u64::from(first.at_ms))
            }
            _ => 0,
        }
    }

    pub fn sample_ms(&self, clock_s: f64, instant: Option<Instant>) -> u64 {
        let raw = if let (Some(start), Some(now)) = (self.origin_instant, instant) {
            now.saturating_duration_since(start).as_millis() as u64
        } else {
            ((clock_s - self.origin_clock_s).max(0.0) * 1000.0).round() as u64
        };
        raw.max(self.last_event_ms)
    }

    pub fn note_ignored(&mut self) {
        self.ignored = self.ignored.saturating_add(1);
    }

    pub fn push_key(&mut self, code: u16, pressed: bool, at_ms: u64) -> PushOutcome {
        if !pressed && !self.held.contains(&code) {
            return PushOutcome::Ignored;
        }
        let new_hold = pressed && !self.held.contains(&code);
        if pressed
            && self.events.len() + self.held.len() + usize::from(new_hold) + 1 > MAX_RECORD_EVENTS
        {
            return PushOutcome::LimitReached;
        }
        let at = at_ms.max(self.last_event_ms).min(u64::from(u32::MAX)) as u32;
        self.last_event_ms = u64::from(at);
        if pressed {
            if new_hold {
                self.held.push(code);
            }
        } else if let Some(position) = self.held.iter().rposition(|held| *held == code) {
            self.held.remove(position);
        }
        self.events.push(CapturedKey {
            code,
            pressed,
            at_ms: at,
        });
        PushOutcome::Added
    }

    /// Finish the take: release keys still held at `now_ms`, then turn the stream into sequential
    /// key and delay events. Dead air before the first key and after the last key never enters
    /// the macro; a held key is released at the moment the take ends so the macro cannot leave a
    /// key down.
    pub fn finalize(mut self, now_ms: u64) -> RecordedTake {
        let end_ms = now_ms.max(self.last_event_ms).min(u64::from(u32::MAX)) as u32;
        let mut synthesized_releases = 0usize;
        while let Some(code) = self.held.pop() {
            self.events.push(CapturedKey {
                code,
                pressed: false,
                at_ms: end_ms,
            });
            synthesized_releases += 1;
        }
        let mut events = Vec::with_capacity(self.events.len() * 2);
        let mut previous: Option<u64> = None;
        let mut planned_ms = 0u64;
        for key in &self.events {
            if let Some(prev) = previous {
                let gap = u64::from(key.at_ms)
                    .saturating_sub(prev)
                    .min(u64::from(MAX_INTERVAL_MS));
                if gap > 0 {
                    events.push(MacroEvent::delay(gap as u32));
                    planned_ms = planned_ms.saturating_add(gap);
                }
            }
            events.push(MacroEvent::key(key.code, key.pressed));
            previous = Some(u64::from(key.at_ms));
        }
        RecordedTake {
            events,
            key_events: self.events.len(),
            planned_ms,
            synthesized_releases,
            ignored: self.ignored,
        }
    }
}

/// HID keyboard-page usage for a Rune physical key. Keys without a mapping (media keys, language
/// keys absent from the embedded keymap) are ignored and counted by the take.
pub fn hid_usage(key: K) -> Option<u16> {
    Some(match key {
        K::Escape => 41,
        K::Digit1 => 30,
        K::Digit2 => 31,
        K::Digit3 => 32,
        K::Digit4 => 33,
        K::Digit5 => 34,
        K::Digit6 => 35,
        K::Digit7 => 36,
        K::Digit8 => 37,
        K::Digit9 => 38,
        K::Digit0 => 39,
        K::Minus => 45,
        K::Equal => 46,
        K::Backspace => 42,
        K::Tab => 43,
        K::KeyQ => 20,
        K::KeyW => 26,
        K::KeyE => 8,
        K::KeyR => 21,
        K::KeyT => 23,
        K::KeyY => 28,
        K::KeyU => 24,
        K::KeyI => 12,
        K::KeyO => 18,
        K::KeyP => 19,
        K::BracketLeft => 47,
        K::Enter => 40,
        K::ControlLeft => 224,
        K::KeyA => 4,
        K::KeyS => 22,
        K::KeyD => 7,
        K::KeyF => 9,
        K::KeyG => 10,
        K::KeyH => 11,
        K::KeyJ => 13,
        K::KeyK => 14,
        K::KeyL => 15,
        K::Semicolon => 51,
        K::Quote => 52,
        K::Backquote => 53,
        K::ShiftLeft => 225,
        K::Backslash => 100,
        K::KeyZ => 29,
        K::KeyX => 27,
        K::KeyC => 6,
        K::KeyV => 25,
        K::KeyB => 5,
        K::KeyN => 17,
        K::KeyM => 16,
        K::Comma => 54,
        K::Period => 55,
        K::Slash => 56,
        K::ShiftRight => 229,
        K::NumpadMultiply => 85,
        K::AltLeft => 226,
        K::Space => 44,
        K::CapsLock => 57,
        K::F1 => 58,
        K::F2 => 59,
        K::F3 => 60,
        K::F4 => 61,
        K::F5 => 62,
        K::F6 => 63,
        K::F7 => 64,
        K::F8 => 65,
        K::F9 => 66,
        K::F10 => 67,
        K::NumLock => 83,
        K::ScrollLock => 71,
        K::Numpad7 => 95,
        K::Numpad8 => 96,
        K::Numpad9 => 97,
        K::NumpadSubtract => 86,
        K::Numpad4 => 92,
        K::Numpad5 => 93,
        K::Numpad6 => 94,
        K::NumpadAdd => 87,
        K::Numpad1 => 89,
        K::Numpad2 => 90,
        K::Numpad3 => 91,
        K::Numpad0 => 98,
        K::NumpadDecimal => 99,
        K::F11 => 68,
        K::F12 => 69,
        K::IntlRo => 135,
        K::Convert => 138,
        K::KanaMode => 136,
        K::NonConvert => 139,
        K::NumpadEnter => 88,
        K::ControlRight => 228,
        K::NumpadDivide => 84,
        K::PrintScreen => 70,
        K::AltRight => 230,
        K::Home => 74,
        K::ArrowUp => 82,
        K::PageUp => 75,
        K::ArrowLeft => 80,
        K::ArrowRight => 79,
        K::End => 77,
        K::ArrowDown => 81,
        K::PageDown => 78,
        K::Insert => 73,
        K::Delete => 76,
        K::Pause => 72,
        K::NumpadComma => 133,
        K::Lang1 => 144,
        K::Lang2 => 145,
        K::IntlYen => 137,
        K::SuperLeft => 227,
        K::SuperRight => 231,
        K::ContextMenu => 101,
        _ => return None,
    })
}
