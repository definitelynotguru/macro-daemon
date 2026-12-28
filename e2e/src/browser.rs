//! Scoring and DOM-event pairing for the opt-in Chromium receiver example.
//!
//! The browser page records raw `keydown`/`keyup` events and their
//! `event.timeStamp` values; nothing in the page schedules a hold. The harness
//! pairs those events, scores browser-observed holds against the requested
//! duration, and keeps the cold attempt separate from warm holds.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use macro_daemon::config::MacroEvent;

use crate::stats::Stats;

/// HID usage 8 on page 1 is KEY_E (evdev 18), the output bound to Numpad 4.
pub const HID_KEY_E: u16 = 8;
pub const EVDEV_KEY_E: i32 = 18;
/// Same reporting tolerance as the engine-level hold harness.
pub const HOLD_TOLERANCE_MS: f64 = 10.0;

/// Press E, hold, release E, as authored by the Numpad 4 binding.
pub fn e_hold_events(hold_ms: u32) -> Vec<MacroEvent> {
    vec![
        MacroEvent::key(HID_KEY_E, true),
        MacroEvent::delay(hold_ms),
        MacroEvent::key(HID_KEY_E, false),
    ]
}

/// The single browser key the CDP bridge forwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrowserKey {
    pub key: &'static str,
    pub code: &'static str,
    pub windows_virtual_key_code: u32,
}

/// Map an evdev code from the engine to a DOM keyboard event identity.
///
/// Only KEY_E is mapped; other codes return `None` so the bridge fails loudly
/// instead of injecting a different key than the engine asked for.
pub fn browser_key_for_evdev(evdev_code: i32) -> Option<BrowserKey> {
    match evdev_code {
        EVDEV_KEY_E => Some(BrowserKey {
            key: "e",
            code: "KeyE",
            windows_virtual_key_code: 69,
        }),
        _ => None,
    }
}

/// One KeyE event recorded by the receiver page.
#[derive(Debug, Clone, Deserialize)]
pub struct BrowserKeyEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub key: String,
    pub code: String,
    pub repeat: bool,
    #[serde(rename = "isTrusted")]
    pub is_trusted: bool,
    #[serde(rename = "timeStamp")]
    pub time_stamp: f64,
}

fn validate_event(
    event: &BrowserKeyEvent,
    expected_type: &str,
    hold_index: usize,
    slot: usize,
) -> Result<()> {
    if event.event_type != expected_type {
        bail!(
            "hold {hold_index}: expected {expected_type} at event slot {slot}, got {}",
            event.event_type
        );
    }
    if event.code != "KeyE" || event.key != "e" {
        bail!(
            "hold {hold_index}: expected code KeyE and key e, got code {:?} key {:?}",
            event.code,
            event.key
        );
    }
    if !event.is_trusted {
        bail!("hold {hold_index}: {expected_type} event isTrusted=false");
    }
    if event.repeat {
        bail!("hold {hold_index}: {expected_type} event marked repeat=true");
    }
    if !event.time_stamp.is_finite() {
        bail!("hold {hold_index}: {expected_type} event.timeStamp is not finite");
    }
    Ok(())
}

/// Pair recorded events into holds using the browser's DOM event timestamps.
///
/// Expects exactly `expected_holds` keydown/keyup pairs in order, with no
/// repeats or untrusted events. Returns each hold in milliseconds.
pub fn observed_holds(events: &[BrowserKeyEvent], expected_holds: usize) -> Result<Vec<f64>> {
    let expected_events = expected_holds
        .checked_mul(2)
        .context("hold count is too large")?;
    if events.len() != expected_events {
        bail!(
            "expected {expected_events} KeyE events ({expected_holds} keydown/keyup pairs), observed {}",
            events.len()
        );
    }
    for pair in events.windows(2) {
        if pair[1].time_stamp < pair[0].time_stamp {
            bail!("DOM event timestamps are not monotonic across the recorded sequence");
        }
    }
    let mut holds = Vec::with_capacity(expected_holds);
    for (index, [down, up]) in events.as_chunks::<2>().0.iter().enumerate() {
        validate_event(down, "keydown", index, 0)?;
        validate_event(up, "keyup", index, 1)?;
        let hold = up.time_stamp - down.time_stamp;
        if hold < 0.0 {
            bail!("hold {index}: keyup timeStamp precedes keydown timeStamp");
        }
        holds.push(hold);
    }
    Ok(holds)
}

/// Engine-side timings recorded while one hold was dispatched to the browser.
#[derive(Debug, Clone, Copy)]
pub struct BridgeTiming {
    /// Injector call entry for press to injector call entry for release.
    pub engine_hold_ms: f64,
    /// Time the press `Input.dispatchKeyEvent` command took to return.
    pub press_command_ms: f64,
    /// Time the release `Input.dispatchKeyEvent` command took to return.
    pub release_command_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScoredHold {
    pub index: usize,
    pub engine_hold_ms: f64,
    pub browser_hold_ms: f64,
    pub error_ms: f64,
    pub abs_error_ms: f64,
    pub bridge_delta_ms: f64,
    pub within_tolerance: bool,
    pub press_command_ms: f64,
    pub release_command_ms: f64,
}

/// Score browser-observed holds against the requested duration.
///
/// `bridge_delta_ms` is browser-observed minus engine boundary. Like the
/// separate-process receiver algebra, it reflects delivery asymmetry across the
/// bridge rather than a clock comparison between the browser and the harness.
pub fn score_holds(
    requested_ms: f64,
    tolerance_ms: f64,
    timings: &[BridgeTiming],
    observed_ms: &[f64],
) -> Result<Vec<ScoredHold>> {
    if timings.is_empty() {
        bail!("no holds to score");
    }
    if timings.len() != observed_ms.len() {
        bail!(
            "engine recorded {} holds but browser observed {}",
            timings.len(),
            observed_ms.len()
        );
    }
    let mut scored = Vec::with_capacity(timings.len());
    for (index, (timing, &browser_hold_ms)) in timings.iter().zip(observed_ms).enumerate() {
        if !browser_hold_ms.is_finite() || !timing.engine_hold_ms.is_finite() {
            bail!("hold {index}: non-finite hold duration");
        }
        let error_ms = browser_hold_ms - requested_ms;
        scored.push(ScoredHold {
            index,
            engine_hold_ms: round3(timing.engine_hold_ms),
            browser_hold_ms: round3(browser_hold_ms),
            error_ms: round3(error_ms),
            abs_error_ms: round3(error_ms.abs()),
            bridge_delta_ms: round3(browser_hold_ms - timing.engine_hold_ms),
            within_tolerance: error_ms.abs() <= tolerance_ms,
            press_command_ms: round3(timing.press_command_ms),
            release_command_ms: round3(timing.release_command_ms),
        });
    }
    Ok(scored)
}

#[derive(Debug, Clone, Serialize)]
pub struct RangeStats {
    pub min: f64,
    pub median: f64,
    pub p95: f64,
    pub max: f64,
}

impl RangeStats {
    pub fn new(samples: &[f64]) -> Self {
        let s = Stats::new(samples);
        Self {
            min: round3(s.min),
            median: round3(s.median),
            p95: round3(s.p95),
            max: round3(s.max),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupSummary {
    pub count: usize,
    pub within_tolerance: usize,
    pub browser_hold_ms: RangeStats,
    pub engine_hold_ms: RangeStats,
    pub error_ms: RangeStats,
    pub bridge_delta_ms: RangeStats,
    pub press_command_ms: RangeStats,
    pub release_command_ms: RangeStats,
}

fn range_of(holds: &[ScoredHold], pick: impl Fn(&ScoredHold) -> f64) -> RangeStats {
    let samples: Vec<f64> = holds.iter().map(pick).collect();
    RangeStats::new(&samples)
}

pub fn summarize_holds(holds: &[ScoredHold]) -> GroupSummary {
    assert!(!holds.is_empty(), "summary of an empty hold group");
    GroupSummary {
        count: holds.len(),
        within_tolerance: holds.iter().filter(|h| h.within_tolerance).count(),
        browser_hold_ms: range_of(holds, |h| h.browser_hold_ms),
        engine_hold_ms: range_of(holds, |h| h.engine_hold_ms),
        error_ms: range_of(holds, |h| h.error_ms),
        bridge_delta_ms: range_of(holds, |h| h.bridge_delta_ms),
        press_command_ms: range_of(holds, |h| h.press_command_ms),
        release_command_ms: range_of(holds, |h| h.release_command_ms),
    }
}

pub fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}
