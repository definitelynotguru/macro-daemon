//! Macro execution: pacing, repeat semantics, event replay.
//!
//! Every behaviour here traces to MACRO_SPEC.md:
//!   * event → input mapping      §A.2 table
//!   * pacing model               §B.4 (timestamp offsets, `type:4` delay events)
//!   * repeat semantics           §B.4 table + §A.4 dual numbering
//!   * no jitter by default       §A.3/A.4 (the format has no jitter field)
use std::collections::HashSet;
use std::fmt;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::clock::{CancelToken, Jitter, Scheduler, Wait};
use crate::config::{EventType, MacroEvent, PlaybackOptions, PlaybackType};
use crate::diagnostics::{
    EngineObservation, HeldInput as ObservedInput, InputAction, RunFinish, RunTracker,
};
use crate::inject::{Injector, WheelAxis};
use crate::keymap::{self, Keymap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldInput {
    Key(i32),
    Button(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PressKind {
    Key,
    Button,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmatchedPress {
    pub kind: PressKind,
    pub evdev: i32,
    pub page: u8,
    pub code: u16,
    pub name: String,
}

impl fmt::Display for UnmatchedPress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (evdev {}, HID page {} code 0x{:02x})",
            self.name, self.evdev, self.page, self.code
        )
    }
}

/// Presses still down at the end of `events`, resolved the way `run_once` resolves them.
///
/// Delays, repeat markers, wheel/tilt, and unmapped usages produce no press and are ignored.
pub fn unmatched_presses(events: &[MacroEvent], keymap: &Keymap) -> Vec<UnmatchedPress> {
    let mut held: Vec<UnmatchedPress> = Vec::new();
    for ev in events {
        let press = match ev.event_type {
            EventType::KeyboardKey => {
                let (evdev, name) = if ev.page == keymap::PAGE_CONSUMER {
                    match keymap::consumer_usage_to_evdev(ev.code) {
                        Some(evdev) => (evdev, format!("consumer 0x{:04x}", ev.code)),
                        None => continue,
                    }
                } else {
                    match keymap.lookup(ev.page, ev.code) {
                        Some(key) => (key.evdev, key.name.clone()),
                        None => continue,
                    }
                };
                UnmatchedPress {
                    kind: PressKind::Key,
                    evdev,
                    page: ev.page,
                    code: ev.code,
                    name,
                }
            }
            EventType::MouseButton | EventType::MouseExtraButton => {
                let Some(evdev) = keymap::mouse_button_code(ev.code) else {
                    continue;
                };
                UnmatchedPress {
                    kind: PressKind::Button,
                    evdev,
                    page: ev.page,
                    code: ev.code,
                    name: format!("BTN 0x{evdev:x}"),
                }
            }
            _ => continue,
        };
        if ev.extra_data != 0 {
            if !held
                .iter()
                .any(|item| item.kind == press.kind && item.evdev == press.evdev)
            {
                held.push(press);
            }
        } else {
            held.retain(|item| item.kind != press.kind || item.evdev != press.evdev);
        }
    }
    held
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RunStats {
    pub iterations: u32,
    pub injected: u32,
    pub skipped: u32,
    pub planned_ms: u64,
    /// True when playback stopped early: cancellation, a closed loop gate, or the iteration cap.
    pub cancelled: bool,
}

/// Turn the event list into monotonic millisecond offsets from macro start.
///
/// Two readings are possible and the spec only pins one of them:
///   * if any event carries a non-zero `timestamp`, timestamps are absolute offsets —
///     that is what a recorded macro produces;
///   * otherwise the macro is a sequential script and only `type:4` delay events carry time.
///
/// [SPEC-GAP] MACRO_SPEC.md §E.3 — the timestamp origin (recording start vs. previous event)
/// is not observable statically. Absolute-from-start is the conservative reading: it cannot
/// compress a recorded macro, and it degrades exactly to sequential order when all timestamps
/// are zero, which is what the editor emits (`pretty/render_463.js:32242`).
pub fn plan_offsets(events: &[MacroEvent]) -> Vec<u64> {
    let absolute = events.iter().any(|e| e.timestamp > 0);
    let mut out = Vec::with_capacity(events.len());
    let mut running: u64 = 0;
    for ev in events {
        if absolute {
            out.push(ev.timestamp as u64);
        } else if ev.event_type.is_delay() {
            running = running.saturating_add(ev.extra_data as u64);
            out.push(running);
        } else {
            out.push(running);
        }
    }
    out
}

/// True when a macro carries both absolute timestamps and explicit delay events.
///
/// Timestamp mode treats `type:4` delays as redundant, so a macro that mixes both loses the
/// delay rows. The condition is legal but suspicious, and the runner logs it instead of
/// silently replaying without the delays.
pub fn has_mixed_timing(events: &[MacroEvent]) -> bool {
    let timed = events.iter().any(|e| e.timestamp > 0);
    let delayed = events.iter().any(|e| e.event_type.is_delay());
    timed && delayed
}

/// Upper bound on loop iterations so a stuck "held" gate can never pin a thread forever.
const MAX_ITERATIONS: u32 = 10_000;

pub struct Runner<'a> {
    pub injector: &'a mut dyn Injector,
    pub keymap: &'a Keymap,
    pub wait: &'a mut dyn Wait,
    pub jitter: Jitter,
    /// Pairs already reported as unmappable, so a broken macro logs once, not once per event.
    warned: HashSet<(u8, u16)>,
    held: Vec<HeldInput>,
    cancel: CancelToken,
    rng: u64,
    monitor: Option<RunTracker>,
    last_observation: Option<EngineObservation>,
    current_iteration: u32,
}

enum RunOnceOutcome {
    Completed,
    Cancelled,
}

impl<'a> Runner<'a> {
    pub fn new(injector: &'a mut dyn Injector, keymap: &'a Keymap, wait: &'a mut dyn Wait) -> Self {
        Self {
            injector,
            keymap,
            wait,
            jitter: Jitter::off(),
            warned: HashSet::new(),
            held: Vec::new(),
            cancel: CancelToken::new(),
            rng: crate::clock::seed_from_time(),
            monitor: None,
            last_observation: None,
            current_iteration: 0,
        }
    }

    pub fn with_jitter(mut self, jitter: Jitter) -> Self {
        self.jitter = jitter;
        self
    }

    /// Attach a stop token that interrupts waits and blocks new events in every playback mode.
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Attach a monitor that receives live held-input state and observed call-boundary times.
    ///
    /// One tracker belongs to one `execute` call. After `execute` returns, the completed
    /// observation is available from [`Runner::last_observation`] and from the monitor.
    pub fn with_monitor(mut self, tracker: RunTracker) -> Self {
        self.monitor = Some(tracker);
        self
    }

    pub fn last_observation(&self) -> Option<&EngineObservation> {
        self.last_observation.as_ref()
    }

    /// Replay a macro according to its playback options.
    ///
    /// `gate` is consulted before every iteration after the first and only for the looping
    /// modes (`repeatWhilePressed`, `toggleRepeat`, `toggleHold`, `holdWhilePressed`). It
    /// returns whether another run should happen — for held modes that is "is the trigger key
    /// still down", for toggle modes "has the toggle not been switched off". A stop request is
    /// separate from the gate: the runner's [`CancelToken`] interrupts the current wait in
    /// every mode and emits only cleanup releases for inputs this run still holds.
    pub fn execute(
        &mut self,
        events: &[MacroEvent],
        opts: &PlaybackOptions,
        gate: &mut dyn FnMut(u32) -> bool,
    ) -> Result<RunStats> {
        self.last_observation = None;
        self.current_iteration = 0;
        let mut stats = RunStats::default();
        let planned = plan_offsets(events);
        stats.planned_ms = planned.last().copied().unwrap_or(0);

        if has_mixed_timing(events) {
            tracing::warn!(
                delays = events.iter().filter(|e| e.event_type.is_delay()).count(),
                "macro mixes absolute timestamps with delay events; timestamps win and the \
                 delay rows are not applied (MACRO_SPEC.md §E.3)"
            );
        }

        // MACRO_SPEC.md §B.4: `playOnce` runs once. `repeatNTimes` runs num_repeat times
        // (clamped >= 1 — the DB column is uint8 with a client-side floor of 1). Everything
        // else loops on the gate.
        let fixed_iterations: Option<u32> = match opts.playback_type {
            PlaybackType::PlayOnce => Some(1),
            PlaybackType::RepeatNTimes => Some(u32::from(opts.num_repeat.max(1))),
            _ => None,
        };

        let mut iteration: u32 = 0;
        let mut stopped = false;
        loop {
            if self.cancel.is_cancelled() {
                stopped = true;
                break;
            }
            if iteration > 0 {
                if let Some(total) = fixed_iterations {
                    if iteration >= total {
                        break;
                    }
                } else if !gate(iteration) {
                    stopped = true;
                    break;
                }
                if self.cancel.is_cancelled() {
                    stopped = true;
                    break;
                }

                // `repeat_delay` sits *between* whole runs, and only for the three modes the
                // recovered client enables it for (§B.4 table: repeatNTimes,
                // repeatWhilePressed, toggleRepeat).
                if opts.playback_type.uses_repeat_delay() {
                    let sched = Scheduler::new(self.jitter);
                    let cancelled = sched.sleep_for_cancellable(
                        u64::from(opts.repeat_delay),
                        self.wait,
                        &mut self.rng,
                        &self.cancel,
                    );
                    if cancelled {
                        stopped = true;
                        break;
                    }
                    stats.planned_ms = stats
                        .planned_ms
                        .saturating_add(u64::from(opts.repeat_delay));
                }
            }

            let current_iteration = iteration + 1;
            match self.run_once(events, &planned, &mut stats, current_iteration) {
                Ok(RunOnceOutcome::Completed) => {}
                Ok(RunOnceOutcome::Cancelled) => {
                    stopped = true;
                    break;
                }
                Err(error) => {
                    // A stop barrier can close the run's injector while an event is in flight;
                    // that is the requested stop, not a device failure.
                    if self.cancel.is_cancelled()
                        && error
                            .chain()
                            .any(|cause| cause.is::<crate::inject::RunClosed>())
                    {
                        stopped = true;
                        break;
                    }
                    stats.iterations = current_iteration;
                    self.release_held();
                    let message = format!("{error:#}");
                    self.finish_observation(&stats, Some(message));
                    return Err(error);
                }
            }
            iteration += 1;
            stats.iterations = iteration;

            // A stop can arrive while the final injector call is in flight. Recheck before
            // accepting natural completion so held inputs are released, not kept as a hold.
            if self.cancel.is_cancelled() {
                stopped = true;
                break;
            }

            if iteration >= MAX_ITERATIONS {
                tracing::warn!(
                    "macro reached the {} iteration safety cap; stopping",
                    MAX_ITERATIONS
                );
                stopped = true;
                break;
            }
            if let Some(total) = fixed_iterations {
                if iteration >= total {
                    break;
                }
            }
        }
        if stopped || self.cancel.is_cancelled() {
            stats.cancelled = true;
            self.release_held();
        } else {
            self.held.clear();
        }
        self.finish_observation(&stats, None);

        Ok(stats)
    }

    fn run_once(
        &mut self,
        events: &[MacroEvent],
        planned: &[u64],
        stats: &mut RunStats,
        iteration: u32,
    ) -> Result<RunOnceOutcome> {
        self.current_iteration = iteration;
        let scheduler = Scheduler::new(self.jitter);
        if let Some(monitor) = &self.monitor {
            monitor.begin_iteration(iteration);
        }

        for (idx, ev) in events.iter().enumerate() {
            let offset = planned.get(idx).copied().unwrap_or(0);
            if scheduler.sleep_until_offset_cancellable(
                offset,
                self.wait,
                &mut self.rng,
                &self.cancel,
            ) {
                return Ok(RunOnceOutcome::Cancelled);
            }
            if self.cancel.is_cancelled() {
                return Ok(RunOnceOutcome::Cancelled);
            }

            match ev.event_type {
                // §A.2: page selects the usage page; page 1 keyboard, page 12 consumer.
                EventType::KeyboardKey => {
                    let code = match ev.page {
                        keymap::PAGE_CONSUMER => keymap::consumer_usage_to_evdev(ev.code),
                        _ => self.keymap.lookup(ev.page, ev.code).map(|k| k.evdev),
                    };
                    match code {
                        Some(code) => {
                            let pressed = ev.extra_data != 0;
                            let at = Instant::now();
                            self.injector.key(code, pressed)?;
                            self.record_event(
                                iteration,
                                idx,
                                offset,
                                at,
                                InputAction::Key {
                                    evdev: code,
                                    pressed,
                                },
                            );
                            if pressed {
                                self.hold_input(HeldInput::Key(code));
                            } else {
                                self.release_input(HeldInput::Key(code));
                            }
                            stats.injected += 1;
                            self.injector.sync()?;
                        }
                        None => {
                            self.warn_missing(ev.page, ev.code);
                            stats.skipped += 1;
                        }
                    }
                }
                // §A.2: mouse button, code 1..8, extraData 1 = down / 0 = up.
                EventType::MouseButton | EventType::MouseExtraButton => {
                    match keymap::mouse_button_code(ev.code) {
                        Some(code) => {
                            let pressed = ev.extra_data != 0;
                            let at = Instant::now();
                            self.injector.button(code, pressed)?;
                            self.record_event(
                                iteration,
                                idx,
                                offset,
                                at,
                                InputAction::Button {
                                    evdev: code,
                                    pressed,
                                },
                            );
                            if pressed {
                                self.hold_input(HeldInput::Button(code));
                            } else {
                                self.release_input(HeldInput::Button(code));
                            }
                            stats.injected += 1;
                            self.injector.sync()?;
                        }
                        None => {
                            self.warn_missing(0, ev.code);
                            stats.skipped += 1;
                        }
                    }
                }
                // §A.2: wheel delta is 1 or 255 (−1 as a byte).
                EventType::MouseWheel => {
                    let delta = signed_tiny(ev.extra_data);
                    if delta != 0 {
                        let at = Instant::now();
                        self.injector.wheel(WheelAxis::Vertical, delta)?;
                        self.record_event(
                            iteration,
                            idx,
                            offset,
                            at,
                            InputAction::Wheel {
                                horizontal: false,
                                delta,
                            },
                        );
                        stats.injected += 1;
                        self.injector.sync()?;
                    }
                }
                // §A.2 lists tilt as type 12 with the same 1/255 encoding.
                EventType::MouseTilt => {
                    let delta = signed_tiny(ev.extra_data);
                    if delta != 0 {
                        let at = Instant::now();
                        self.injector.wheel(WheelAxis::Horizontal, delta)?;
                        self.record_event(
                            iteration,
                            idx,
                            offset,
                            at,
                            InputAction::Wheel {
                                horizontal: true,
                                delta,
                            },
                        );
                        stats.injected += 1;
                        self.injector.sync()?;
                    }
                }
                // Time is consumed by the scheduler above, not injected.
                EventType::Delay => {}
                // The engine's own metadata marker (§B.4); repeats are computed here instead.
                EventType::RepeatMarker => {}
            }
        }
        Ok(RunOnceOutcome::Completed)
    }

    fn hold_input(&mut self, input: HeldInput) {
        if !self.held.contains(&input) {
            self.held.push(input);
        }
    }

    fn release_input(&mut self, input: HeldInput) {
        self.held.retain(|held| *held != input);
    }

    fn release_held(&mut self) {
        let held = std::mem::take(&mut self.held);
        for input in held.into_iter().rev() {
            let at = Instant::now();
            let released = match input {
                HeldInput::Key(code) => self.injector.key(code, false),
                HeldInput::Button(code) => self.injector.button(code, false),
            };
            if let Err(error) = released {
                tracing::warn!(?input, %error, "failed to release held input on macro exit");
                continue;
            }
            if let Some(monitor) = &self.monitor {
                let observed = match input {
                    HeldInput::Key(code) => ObservedInput::Key { evdev: code },
                    HeldInput::Button(code) => ObservedInput::Button { evdev: code },
                };
                monitor.record_cleanup_release(self.current_iteration, at, observed);
            }
            if let Err(error) = self.injector.sync() {
                tracing::warn!(?input, %error, "failed to sync held input release");
            }
        }
    }

    fn record_event(
        &self,
        iteration: u32,
        plan_index: usize,
        planned_offset_ms: u64,
        at: Instant,
        action: InputAction,
    ) {
        if let Some(monitor) = &self.monitor {
            monitor.record_event(iteration, plan_index, planned_offset_ms, at, action);
        }
    }

    fn finish_observation(&mut self, stats: &RunStats, error: Option<String>) {
        let Some(monitor) = self.monitor.take() else {
            return;
        };
        let observation = monitor.finish(
            RunFinish {
                iterations: stats.iterations,
                injected: stats.injected,
                skipped: stats.skipped,
                cancelled: stats.cancelled || self.cancel.is_cancelled(),
            },
            error,
        );
        self.last_observation = observation;
    }

    fn warn_missing(&mut self, page: u8, code: u16) {
        if self.warned.insert((page, code)) {
            tracing::warn!(
                page,
                code = format!("0x{code:02x}"),
                "no evdev equivalent for this HID usage; event skipped (MACRO_SPEC.md §C.3)"
            );
        }
    }
}

/// Decode the engine's signed-byte-in-a-u32 wheel convention (1 / 255).
fn signed_tiny(v: u32) -> i32 {
    match v {
        0 => 0,
        1 => 1,
        255 => -1,
        // [SPEC-GAP] MACRO_SPEC.md §A.2 documents only 1/255 for wheel and tilt; larger values
        // are not described. Conservative reading: treat values < 128 as positive, else −1.
        v if v < 128 => v as i32,
        _ => -1,
    }
}

/// Total wall time a macro occupies, useful for `--dry-run` reporting.
pub fn estimated_duration(events: &[MacroEvent], opts: &PlaybackOptions) -> Duration {
    let plan = plan_offsets(events);
    let single = plan.last().copied().unwrap_or(0);
    let runs = match opts.playback_type {
        PlaybackType::PlayOnce => 1,
        PlaybackType::RepeatNTimes => u64::from(opts.num_repeat.max(1)),
        _ => 1,
    };
    let gaps = if opts.playback_type.uses_repeat_delay() {
        u64::from(opts.repeat_delay) * runs.saturating_sub(1)
    } else {
        0
    };
    Duration::from_millis(single * runs + gaps)
}
