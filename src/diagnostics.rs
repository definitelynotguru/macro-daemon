//! Playback diagnostics with separate evidence layers.
//!
//! An authored plan, a simulated preview, observed engine call-boundary times, and
//! receiver timestamps are different measurements. Each value names its source and
//! an unavailable receiver is never reported as a pass.
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::config::{MacroEvent, PlaybackOptions, PlaybackType};
use crate::engine::{plan_offsets, RunStats};
use crate::keymap::Keymap;

const FINISHED_HISTORY: usize = 32;

/// Wall-clock point where engine observations are taken.
pub const ENGINE_BOUNDARY: &str =
    "Injector call entry during Runner::execute (wall clock at the call boundary; not device readback)";

/// Evidence layer that owns a reported timing value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimingSource {
    /// Authored offsets from stored events. Nothing was executed.
    Plan,
    /// MockInjector plus FakeWait: event count and plan only, no wall clock.
    SimulatedPreview,
    /// Wall clock at the injector call boundary during an actual engine run.
    ObservedEngine,
    /// Timestamps recorded by an external receiver.
    ObservedReceiver,
}

impl TimingSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TimingSource::Plan => "plan",
            TimingSource::SimulatedPreview => "simulated_preview",
            TimingSource::ObservedEngine => "observed_engine",
            TimingSource::ObservedReceiver => "observed_receiver",
        }
    }
}

impl fmt::Display for TimingSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Authored event offsets and total duration. Never a measurement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimingPlan {
    pub single_run_ms: u64,
    pub runs: u32,
    pub repeat_delay_ms: u32,
    pub total_ms: u64,
    pub event_offsets_ms: Vec<u64>,
}

impl TimingPlan {
    pub fn from_events(events: &[MacroEvent], opts: &PlaybackOptions) -> Self {
        let event_offsets_ms = plan_offsets(events);
        let single_run_ms = event_offsets_ms.last().copied().unwrap_or(0);
        let runs = match opts.playback_type {
            PlaybackType::PlayOnce => 1,
            PlaybackType::RepeatNTimes => u32::from(opts.num_repeat.max(1)),
            _ => 1,
        };
        let repeat_delay_ms = if opts.playback_type.uses_repeat_delay() {
            u32::from(opts.repeat_delay)
        } else {
            0
        };
        let gaps = u64::from(repeat_delay_ms) * u64::from(runs.saturating_sub(1));
        let total_ms = single_run_ms
            .saturating_mul(u64::from(runs))
            .saturating_add(gaps);
        Self {
            single_run_ms,
            runs,
            repeat_delay_ms,
            total_ms,
            event_offsets_ms,
        }
    }
}

/// Result of a preview through MockInjector and FakeWait.
///
/// Carries the authored plan and simulated event count. It never carries wall-clock,
/// device, or receiver timing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimulatedPreview {
    pub source: TimingSource,
    pub label: String,
    pub iterations: u32,
    pub injected: u32,
    pub skipped: u32,
    pub cancelled: bool,
    pub planned_ms: u64,
    pub plan: TimingPlan,
}

impl SimulatedPreview {
    pub fn from_stats(label: impl Into<String>, stats: &RunStats, plan: TimingPlan) -> Self {
        Self {
            source: TimingSource::SimulatedPreview,
            label: label.into(),
            iterations: stats.iterations,
            injected: stats.injected,
            skipped: stats.skipped,
            cancelled: stats.cancelled,
            planned_ms: plan.total_ms,
            plan,
        }
    }

    pub fn summary(&self) -> String {
        format!(
            "simulated preview of {}: {} injected, {} planned ms (MockInjector + FakeWait; engine and receiver timing not observed)",
            self.label, self.injected, self.planned_ms
        )
    }
}

/// A key or mouse button that can be held down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeldInput {
    Key { evdev: i32 },
    Button { evdev: i32 },
}

impl HeldInput {
    pub fn evdev(self) -> i32 {
        match self {
            HeldInput::Key { evdev } | HeldInput::Button { evdev } => evdev,
        }
    }

    pub fn describe(self, keymap: &Keymap) -> String {
        match self {
            HeldInput::Key { evdev } => match keymap.name_for_evdev(evdev) {
                Some(name) => format!("{name} ({evdev})"),
                None => format!("evdev key {evdev}"),
            },
            HeldInput::Button { evdev } => format!("BTN 0x{evdev:x}"),
        }
    }
}

/// One input action observed at the injector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputAction {
    Key { evdev: i32, pressed: bool },
    Button { evdev: i32, pressed: bool },
    Wheel { horizontal: bool, delta: i32 },
}

impl InputAction {
    pub fn held_input(self) -> Option<(HeldInput, bool)> {
        match self {
            InputAction::Key { evdev, pressed } => Some((HeldInput::Key { evdev }, pressed)),
            InputAction::Button { evdev, pressed } => Some((HeldInput::Button { evdev }, pressed)),
            InputAction::Wheel { .. } => None,
        }
    }

    pub fn describe(self, keymap: &Keymap) -> String {
        match self {
            InputAction::Key { evdev, pressed } => {
                let name = keymap
                    .name_for_evdev(evdev)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("evdev {evdev}"));
                format!("{name} ({evdev}) {}", direction(pressed))
            }
            InputAction::Button { evdev, pressed } => {
                format!("BTN 0x{evdev:x} {}", direction(pressed))
            }
            InputAction::Wheel { horizontal, delta } => {
                if horizontal {
                    format!("REL_HWHEEL {delta}")
                } else {
                    format!("REL_WHEEL {delta}")
                }
            }
        }
    }
}

fn direction(pressed: bool) -> &'static str {
    if pressed {
        "down"
    } else {
        "up"
    }
}

/// One observed injector call, timed from the start of its iteration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservedEvent {
    pub sequence: usize,
    pub iteration: u32,
    pub plan_index: Option<usize>,
    pub planned_offset_ms: Option<u64>,
    pub observed_ms: f64,
    pub action: InputAction,
}

/// One press-to-release pair observed at the injector boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservedHold {
    pub input: HeldInput,
    pub press_iteration: u32,
    pub release_iteration: u32,
    pub press_ms: f64,
    pub release_ms: f64,
    pub duration_ms: f64,
    pub planned_hold_ms: Option<f64>,
}

/// Completed observed engine run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineObservation {
    pub source: TimingSource,
    pub boundary: String,
    pub run_id: u64,
    pub label: String,
    pub binding_key: String,
    pub playback: String,
    pub planned_ms: u64,
    pub elapsed_ms: f64,
    pub iterations: u32,
    pub injected: u32,
    pub skipped: u32,
    pub cancelled: bool,
    pub error: Option<String>,
    pub events: Vec<ObservedEvent>,
    pub holds: Vec<ObservedHold>,
    pub held_at_end: Vec<HeldInput>,
}

/// Inputs still held when the engine run finishes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeldInputSnapshot {
    pub input: HeldInput,
    pub owner_runs: Vec<u64>,
    pub intentional: bool,
    pub held_ms: f64,
}

/// One currently executing engine run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveRunSnapshot {
    pub run_id: u64,
    pub label: String,
    pub binding_key: String,
    pub playback: String,
    pub elapsed_ms: f64,
    pub planned_ms: u64,
    pub iteration: u32,
    pub injected: u32,
    pub held_inputs: Vec<HeldInput>,
}

/// Live view of active runs and held inputs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticsSnapshot {
    pub active_runs: Vec<ActiveRunSnapshot>,
    pub held_inputs: Vec<HeldInputSnapshot>,
}

/// Metadata attached to a monitored run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunMeta {
    pub label: String,
    pub binding_key: String,
    pub playback: PlaybackType,
    pub planned_ms: u64,
}

/// Final counters the engine reports for a monitored run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunFinish {
    pub iterations: u32,
    pub injected: u32,
    pub skipped: u32,
    pub cancelled: bool,
}

/// Delivery delays for one receiver observation, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReceiverDelivery {
    pub press_ms: f64,
    pub release_ms: f64,
}

/// Receiver hold implied by an engine hold and two delivery delays.
///
/// `receiver = engine + release_delivery - press_delivery`. A delayed first press
/// shortens only the receiver measurement and leaves the engine measurement unchanged.
pub fn project_receiver_hold_ms(engine_hold_ms: f64, delivery: ReceiverDelivery) -> f64 {
    engine_hold_ms + delivery.release_ms - delivery.press_ms
}

/// One press-to-release pair observed by a receiver on the receiver's clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReceiverSample {
    pub input: HeldInput,
    pub hold_ms: f64,
    pub press_delivery_ms: Option<f64>,
    pub release_delivery_ms: Option<f64>,
}

/// Receiver values only when a receiver observed them, otherwise an explicit reason.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReceiverTiming {
    Observed {
        source: TimingSource,
        boundary: String,
        samples: Vec<ReceiverSample>,
    },
    Unavailable {
        reason: String,
    },
}

impl ReceiverTiming {
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable {
            reason: reason.into(),
        }
    }

    pub fn is_observed(&self) -> bool {
        matches!(self, ReceiverTiming::Observed { .. })
    }
}

/// Receiver pass verdict. Returns `None` when no receiver sample exists, so an
/// unavailable receiver is never reported as a pass.
pub fn receiver_verdict(
    receiver: &ReceiverTiming,
    target_ms: f64,
    tolerance_ms: f64,
) -> Option<bool> {
    let ReceiverTiming::Observed { samples, .. } = receiver else {
        return None;
    };
    if samples.is_empty() {
        return None;
    }
    Some(
        samples
            .iter()
            .all(|sample| (sample.hold_ms - target_ms).abs() <= tolerance_ms),
    )
}

struct OpenHold {
    press_at: Instant,
    press_ms: f64,
    press_iteration: u32,
    planned_offset_ms: Option<u64>,
}

struct ActiveRunState {
    meta: RunMeta,
    started: Instant,
    iteration: u32,
    iteration_started: Instant,
    injected_live: u32,
    sequence: usize,
    current_held: Vec<HeldInput>,
    open_holds: BTreeMap<HeldInput, OpenHold>,
    events: Vec<ObservedEvent>,
    holds: Vec<ObservedHold>,
}

struct HeldEntry {
    owners: BTreeSet<u64>,
    since: Instant,
}

struct MonitorState {
    next_run_id: u64,
    active: BTreeMap<u64, ActiveRunState>,
    held: BTreeMap<HeldInput, HeldEntry>,
    finished: VecDeque<EngineObservation>,
    status_file: Option<PathBuf>,
}

/// Shared live diagnostics for active runs, held inputs, and bounded finished history.
#[derive(Clone)]
pub struct RunMonitor {
    shared: Arc<Mutex<MonitorState>>,
}

impl Default for RunMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl RunMonitor {
    pub fn new() -> Self {
        Self::with_status_file(None)
    }

    pub fn with_status_file(path: Option<PathBuf>) -> Self {
        Self {
            shared: Arc::new(Mutex::new(MonitorState {
                next_run_id: 1,
                active: BTreeMap::new(),
                held: BTreeMap::new(),
                finished: VecDeque::new(),
                status_file: path,
            })),
        }
    }

    pub fn start_run(&self, meta: RunMeta) -> RunTracker {
        let mut state = self.lock();
        let run_id = state.next_run_id;
        state.next_run_id += 1;
        let now = Instant::now();
        state.active.insert(
            run_id,
            ActiveRunState {
                meta,
                started: now,
                iteration: 0,
                iteration_started: now,
                injected_live: 0,
                sequence: 0,
                current_held: Vec::new(),
                open_holds: BTreeMap::new(),
                events: Vec::new(),
                holds: Vec::new(),
            },
        );
        persist(&state);
        drop(state);
        RunTracker {
            monitor: self.clone(),
            run_id,
        }
    }

    pub fn snapshot(&self) -> DiagnosticsSnapshot {
        snapshot_from(&self.lock(), Instant::now())
    }

    pub fn finished(&self, run_id: u64) -> Option<EngineObservation> {
        self.lock()
            .finished
            .iter()
            .rev()
            .find(|run| run.run_id == run_id)
            .cloned()
    }

    pub fn recent_finished(&self) -> Vec<EngineObservation> {
        self.lock().finished.iter().cloned().collect()
    }

    /// Clear physical held inputs after a stop barrier released them directly.
    pub fn clear_held(&self) {
        let mut state = self.lock();
        state.held.clear();
        for run in state.active.values_mut() {
            run.current_held.clear();
        }
        persist(&state);
    }

    pub fn write_snapshot(&self) -> io::Result<()> {
        let state = self.lock();
        write_snapshot_file(&state, Instant::now())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MonitorState> {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Per-run publication handle. The engine consumes it on `finish`.
#[derive(Clone)]
pub struct RunTracker {
    monitor: RunMonitor,
    run_id: u64,
}

impl RunTracker {
    pub fn run_id(&self) -> u64 {
        self.run_id
    }

    pub fn begin_iteration(&self, iteration: u32) {
        let mut state = self.monitor.lock();
        if let Some(run) = state.active.get_mut(&self.run_id) {
            run.iteration = iteration;
            run.iteration_started = Instant::now();
        }
    }

    pub fn record_event(
        &self,
        iteration: u32,
        plan_index: usize,
        planned_offset_ms: u64,
        at: Instant,
        action: InputAction,
    ) {
        self.record(
            iteration,
            Some(plan_index),
            Some(planned_offset_ms),
            at,
            action,
        );
    }

    pub fn record_cleanup_release(&self, iteration: u32, at: Instant, input: HeldInput) {
        let action = match input {
            HeldInput::Key { evdev } => InputAction::Key {
                evdev,
                pressed: false,
            },
            HeldInput::Button { evdev } => InputAction::Button {
                evdev,
                pressed: false,
            },
        };
        self.record(iteration, None, None, at, action);
    }

    fn record(
        &self,
        iteration: u32,
        plan_index: Option<usize>,
        planned_offset_ms: Option<u64>,
        at: Instant,
        action: InputAction,
    ) {
        let mut state = self.monitor.lock();
        let MonitorState { active, held, .. } = &mut *state;
        let Some(run) = active.get_mut(&self.run_id) else {
            return;
        };
        let observed_ms = round3(
            at.saturating_duration_since(run.iteration_started)
                .as_secs_f64()
                * 1000.0,
        );
        let sequence = run.sequence;
        run.sequence += 1;
        if plan_index.is_some() {
            run.injected_live += 1;
        }
        if let Some((input, pressed)) = action.held_input() {
            if pressed {
                if !run.current_held.contains(&input) {
                    run.current_held.push(input);
                }
                run.open_holds.entry(input).or_insert_with(|| OpenHold {
                    press_at: at,
                    press_ms: observed_ms,
                    press_iteration: iteration,
                    planned_offset_ms,
                });
                let entry = held.entry(input).or_insert_with(|| HeldEntry {
                    owners: BTreeSet::new(),
                    since: at,
                });
                entry.owners.insert(self.run_id);
            } else {
                if let Some(open) = run.open_holds.remove(&input) {
                    let duration_ms =
                        round3(at.saturating_duration_since(open.press_at).as_secs_f64() * 1000.0);
                    let planned_hold_ms = if open.press_iteration == iteration {
                        match (open.planned_offset_ms, planned_offset_ms) {
                            (Some(press), Some(release)) if release >= press => {
                                Some(round3((release - press) as f64))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    run.holds.push(ObservedHold {
                        input,
                        press_iteration: open.press_iteration,
                        release_iteration: iteration,
                        press_ms: open.press_ms,
                        release_ms: round3(open.press_ms + duration_ms),
                        duration_ms,
                        planned_hold_ms,
                    });
                }
                run.current_held.retain(|held| *held != input);
                if let Some(entry) = held.get_mut(&input) {
                    entry.owners.remove(&self.run_id);
                    if entry.owners.is_empty() {
                        held.remove(&input);
                    }
                }
            }
        }
        run.events.push(ObservedEvent {
            sequence,
            iteration,
            plan_index,
            planned_offset_ms,
            observed_ms,
            action,
        });
        persist(&state);
    }

    /// Finish the run, publish its observation, and keep intentional holds visible.
    pub fn finish(self, finish: RunFinish, error: Option<String>) -> Option<EngineObservation> {
        let mut state = self.monitor.lock();
        let run = state.active.remove(&self.run_id)?;
        let now = Instant::now();
        for input in &run.current_held {
            let entry = state.held.entry(*input).or_insert_with(|| HeldEntry {
                owners: BTreeSet::new(),
                since: now,
            });
            entry.owners.remove(&self.run_id);
        }
        let observation = EngineObservation {
            source: TimingSource::ObservedEngine,
            boundary: ENGINE_BOUNDARY.to_string(),
            run_id: self.run_id,
            label: run.meta.label,
            binding_key: run.meta.binding_key,
            playback: run.meta.playback.to_string(),
            planned_ms: run.meta.planned_ms,
            elapsed_ms: round3(now.saturating_duration_since(run.started).as_secs_f64() * 1000.0),
            iterations: finish.iterations,
            injected: finish.injected,
            skipped: finish.skipped,
            cancelled: finish.cancelled,
            error,
            events: run.events,
            holds: run.holds,
            held_at_end: run.current_held,
        };
        state.finished.push_back(observation.clone());
        while state.finished.len() > FINISHED_HISTORY {
            state.finished.pop_front();
        }
        persist(&state);
        Some(observation)
    }
}

fn snapshot_from(state: &MonitorState, now: Instant) -> DiagnosticsSnapshot {
    DiagnosticsSnapshot {
        active_runs: state
            .active
            .iter()
            .map(|(run_id, run)| ActiveRunSnapshot {
                run_id: *run_id,
                label: run.meta.label.clone(),
                binding_key: run.meta.binding_key.clone(),
                playback: run.meta.playback.to_string(),
                elapsed_ms: round3(
                    now.saturating_duration_since(run.started).as_secs_f64() * 1000.0,
                ),
                planned_ms: run.meta.planned_ms,
                iteration: run.iteration,
                injected: run.injected_live,
                held_inputs: run.current_held.clone(),
            })
            .collect(),
        held_inputs: state
            .held
            .iter()
            .map(|(input, entry)| HeldInputSnapshot {
                input: *input,
                owner_runs: entry.owners.iter().copied().collect(),
                intentional: entry.owners.is_empty(),
                held_ms: round3(now.saturating_duration_since(entry.since).as_secs_f64() * 1000.0),
            })
            .collect(),
    }
}

fn persist(state: &MonitorState) {
    if let Err(error) = write_snapshot_file(state, Instant::now()) {
        tracing::warn!(%error, "failed to write diagnostics status file");
    }
}

fn write_snapshot_file(state: &MonitorState, now: Instant) -> io::Result<()> {
    let Some(path) = &state.status_file else {
        return Ok(());
    };
    write_status_json(path, &snapshot_from(state, now))
}

fn write_status_json(path: &Path, snapshot: &DiagnosticsSnapshot) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let bytes = serde_json::to_vec_pretty(snapshot).map_err(io::Error::other)?;
    let mut temp_name = path.as_os_str().to_os_string();
    temp_name.push(".tmp");
    let temp = PathBuf::from(temp_name);
    std::fs::write(&temp, bytes)?;
    std::fs::rename(&temp, path)
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}
