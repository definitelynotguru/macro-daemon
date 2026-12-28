//! Host-side injection through `/dev/uinput`.
//!
//! The original product never injects input — `PlayMacro` ends in `deployMacros(…, 0x10)` and
//! the install contains no `SendInput`/`keybd_event`/`mouse_event` import at all
//! (MACRO_SPEC.md §B.5). This module is the deliberate replacement: every keyboard becomes a
//! software injection target, which is the whole point of the clone.
//!
//! Sync policy: after each logical step (one key transition, one button transition, one wheel
//! notch) we emit `EV_SYN/SYN_REPORT` so the receiving application sees discrete steps rather
//! than coalesced state.
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use evdev::EventType as EvType;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelAxis {
    Vertical,
    Horizontal,
}

/// Error returned when a run tries to emit through a handle closed by a stop barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunClosed;

impl std::fmt::Display for RunClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "macro run is no longer active (cancelled or daemon stopped)"
        )
    }
}

impl std::error::Error for RunClosed {}

/// Minimal injection surface so the engine is testable without a device.
pub trait Injector: Send {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()>;
    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()>;
    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()>;
    fn sync(&mut self) -> Result<()>;
    fn describe(&self) -> &str;
}

/// Real device backed by uinput.
pub struct UinputInjector {
    dev: uinput::Device,
    name: String,
}

impl UinputInjector {
    /// Create the virtual keyboard + mouse for the daemon's lifetime.
    ///
    /// Failure is reported with the actual fix rather than a panic: on most distributions
    /// `/dev/uinput` is root-only until the udev rule ships (see README).
    pub fn create(name: &str) -> Result<Self> {
        preflight_uinput()?;

        let dev = uinput::default()
            .context("opening /dev/uinput")?
            .name(name)
            .context("setting device name")?
            // All EV_KEY codes: keyboard usages and BTN_* both live in that event type.
            .event(uinput::event::Keyboard::All)
            .context("declaring keyboard capability")?
            .event(uinput::event::Relative::Wheel(
                uinput::event::relative::Wheel::Vertical,
            ))
            .context("declaring vertical wheel capability")?
            .event(uinput::event::Relative::Wheel(
                uinput::event::relative::Wheel::Horizontal,
            ))
            .context("declaring horizontal wheel capability")?
            .create()
            .context("creating uinput device (check /dev/uinput permissions: see README)")?;

        Ok(Self {
            dev,
            name: name.to_string(),
        })
    }

    fn emit(&mut self, kind: EvType, code: i32, value: i32) -> Result<()> {
        self.dev
            .write(kind.0 as i32, code, value)
            .with_context(|| format!("writing {kind:?}/{code}"))
    }
}

impl Injector for UinputInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.emit(EvType::KEY, evdev_code, i32::from(pressed))
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.emit(EvType::KEY, evdev_code, i32::from(pressed))
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        let code = match axis {
            WheelAxis::Vertical => crate::keymap::REL_WHEEL,
            WheelAxis::Horizontal => crate::keymap::REL_HWHEEL,
        };
        self.emit(EvType::RELATIVE, code, delta)
    }

    fn sync(&mut self) -> Result<()> {
        self.dev.synchronize().context("EV_SYN")
    }

    fn describe(&self) -> &str {
        &self.name
    }
}

/// Readiness probe for `/dev/uinput` without creating a device.
pub fn check_uinput() -> std::result::Result<(), String> {
    preflight_uinput().map_err(|err| format!("{err:#}"))
}

fn preflight_uinput() -> Result<()> {
    let path = Path::new("/dev/uinput");
    if !path.exists() {
        anyhow::bail!(
            "/dev/uinput does not exist.\n  \
             Load the module:        sudo modprobe uinput\n  \
             Persist it:             echo uinput | sudo tee /etc/modules-load.d/uinput.conf\n  \
             Then re-run; if it still fails the node is root-only — install the udev rule from README."
        );
    }
    // Access check without opening for write (uinput crate reports EACCES itself, but a clear
    // message up front is friendlier than a raw os error).
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => anyhow::bail!(
            "/dev/uinput is not writable ({e}).\n  \
             Quick fix:  sudo usermod -aG input $USER   (then log out/in)\n  \
             Or install the udev rule shipped in README so the node is group-writable."
        ),
        Err(e) => Err(e).context("opening /dev/uinput"),
    }
}

// ---------------------------------------------------------------------------
// Mock injector
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockEvent {
    Key { code: i32, pressed: bool },
    Button { code: i32, pressed: bool },
    Wheel { axis: WheelAxis, delta: i32 },
    Sync,
}

/// Records emissions. Used by the unit tests and by `--dry-run`.
#[derive(Debug, Default)]
pub struct MockInjector {
    pub events: Vec<MockEvent>,
    pub syncs: usize,
}

impl MockInjector {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Injector for MockInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.events.push(MockEvent::Key {
            code: evdev_code,
            pressed,
        });
        Ok(())
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.events.push(MockEvent::Button {
            code: evdev_code,
            pressed,
        });
        Ok(())
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        self.events.push(MockEvent::Wheel { axis, delta });
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.events.push(MockEvent::Sync);
        self.syncs += 1;
        Ok(())
    }

    fn describe(&self) -> &str {
        "mock"
    }
}

/// Injector view over a shared, mutex-guarded device.
///
/// The lock is taken per emission, not per macro. A looping macro sleeps between events, so
/// holding the device for a whole run serialises every other macro behind it.
pub struct LockedInjector<'a> {
    shared: &'a Mutex<Box<dyn Injector>>,
}

impl<'a> LockedInjector<'a> {
    pub fn new(shared: &'a Mutex<Box<dyn Injector>>) -> Self {
        Self { shared }
    }

    fn with<T>(&self, f: impl FnOnce(&mut dyn Injector) -> Result<T>) -> Result<T> {
        let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut **guard)
    }
}

impl Injector for LockedInjector<'_> {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.with(|i| i.key(evdev_code, pressed))
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.with(|i| i.button(evdev_code, pressed))
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        self.with(|i| i.wheel(axis, delta))
    }

    fn sync(&mut self) -> Result<()> {
        self.with(|i| i.sync())
    }

    fn describe(&self) -> &str {
        "shared"
    }
}

/// A key or mouse button currently down on the shared device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeldInput {
    Key(i32),
    Button(i32),
}

#[derive(Debug)]
struct RunState {
    claims: Vec<HeldInput>,
    active: bool,
    closed: bool,
}

struct SharedState {
    device: Box<dyn Injector>,
    runs: HashMap<u64, RunState>,
    owners: HashMap<HeldInput, Vec<u64>>,
    down: Vec<HeldInput>,
}

/// Run-scoped ownership over one shared device.
///
/// Each run claims a key or button on press and drops its claim on release. A physical release
/// is emitted only when the last claimant lets go. A run that finishes normally with an unmatched
/// press keeps its claim as an intentional hold until another run releases it or
/// [`SharedInjector::release_all`] runs. `release_all` emits key-ups for every physically held
/// input and closes active runs; disable, reload, and shutdown call it as their barrier.
pub struct SharedInjector {
    state: Mutex<SharedState>,
    next_run: AtomicU64,
}

impl SharedInjector {
    pub fn new(device: Box<dyn Injector>) -> Self {
        Self {
            state: Mutex::new(SharedState {
                device,
                runs: HashMap::new(),
                owners: HashMap::new(),
                down: Vec::new(),
            }),
            next_run: AtomicU64::new(1),
        }
    }

    pub fn run(self: &Arc<Self>) -> RunInjector {
        let run_id = self.next_run.fetch_add(1, Ordering::Relaxed);
        self.lock().runs.insert(
            run_id,
            RunState {
                claims: Vec::new(),
                active: true,
                closed: false,
            },
        );
        RunInjector {
            shared: Arc::clone(self),
            run_id,
        }
    }

    pub fn release_all(&self) {
        let mut state = self.lock();
        for run in state.runs.values_mut() {
            run.closed = true;
            run.claims.clear();
        }
        state.owners.clear();
        let pending = std::mem::take(&mut state.down);
        let mut failed = Vec::new();
        for input in pending.into_iter().rev() {
            let result = match input {
                HeldInput::Key(code) => state.device.key(code, false),
                HeldInput::Button(code) => state.device.button(code, false),
            };
            match result {
                Ok(()) => {
                    if let Err(error) = state.device.sync() {
                        tracing::warn!(?input, %error, "failed to sync held input release");
                    }
                }
                Err(error) => {
                    tracing::warn!(?input, %error, "failed to release held input");
                    failed.push(input);
                }
            }
        }
        state.down = failed;
        state.runs.retain(|_, run| run.active);
    }

    /// Inputs still physically down after [`SharedInjector::release_all`].
    ///
    /// Empty after a clean barrier; failed key-up attempts remain listed because the
    /// physical input is still held.
    pub fn remaining_held(&self) -> Vec<HeldInput> {
        self.lock().down.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SharedState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn press(&self, run_id: u64, input: HeldInput) -> Result<()> {
        let mut state = self.lock();
        let closed = state
            .runs
            .get(&run_id)
            .map(|run| run.closed)
            .unwrap_or(true);
        if closed {
            return Err(anyhow::Error::new(RunClosed));
        }
        match input {
            HeldInput::Key(code) => state.device.key(code, true)?,
            HeldInput::Button(code) => state.device.button(code, true)?,
        }
        if !state.down.contains(&input) {
            state.down.push(input);
        }
        if let Some(run) = state.runs.get_mut(&run_id) {
            if !run.claims.contains(&input) {
                run.claims.push(input);
            }
        }
        let owners = state.owners.entry(input).or_default();
        if !owners.contains(&run_id) {
            owners.push(run_id);
        }
        Ok(())
    }

    fn release(&self, run_id: u64, input: HeldInput) -> Result<()> {
        let mut state = self.lock();
        let Some(run) = state.runs.get(&run_id) else {
            return Ok(());
        };
        if run.closed {
            if state.down.contains(&input) {
                return Err(anyhow::Error::new(RunClosed));
            }
            return Ok(());
        }
        if run.claims.contains(&input) {
            if let Some(run) = state.runs.get_mut(&run_id) {
                run.claims.retain(|held| *held != input);
            }
            if let Some(owners) = state.owners.get_mut(&input) {
                owners.retain(|owner| *owner != run_id);
            }
        }
        let active = state.active_owners(input);
        state.clear_finished_claims(input, &active);
        if !active.is_empty() {
            return Ok(());
        }
        emit_up(&mut state, input)
    }
}

impl SharedState {
    fn active_owners(&self, input: HeldInput) -> Vec<u64> {
        self.owners
            .get(&input)
            .map(|owners| {
                owners
                    .iter()
                    .copied()
                    .filter(|owner| self.runs.get(owner).is_some_and(|run| run.active))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn clear_finished_claims(&mut self, input: HeldInput, active: &[u64]) {
        for run in self.runs.values_mut() {
            if !run.active {
                run.claims.retain(|held| *held != input);
            }
        }
        self.runs
            .retain(|_, run| run.active || !run.claims.is_empty());
        if active.is_empty() {
            self.owners.remove(&input);
        } else if let Some(owners) = self.owners.get_mut(&input) {
            owners.retain(|owner| active.contains(owner));
        }
    }
}

fn emit_up(state: &mut SharedState, input: HeldInput) -> Result<()> {
    match input {
        HeldInput::Key(code) => state.device.key(code, false)?,
        HeldInput::Button(code) => state.device.button(code, false)?,
    }
    state.down.retain(|held| *held != input);
    Ok(())
}

/// Device handle for one macro run. See [`SharedInjector`].
pub struct RunInjector {
    shared: Arc<SharedInjector>,
    run_id: u64,
}

impl Injector for RunInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        let input = HeldInput::Key(evdev_code);
        if pressed {
            self.shared.press(self.run_id, input)
        } else {
            self.shared.release(self.run_id, input)
        }
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        let input = HeldInput::Button(evdev_code);
        if pressed {
            self.shared.press(self.run_id, input)
        } else {
            self.shared.release(self.run_id, input)
        }
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        let mut state = self.shared.lock();
        let closed = state
            .runs
            .get(&self.run_id)
            .map(|run| run.closed)
            .unwrap_or(true);
        if closed {
            return Err(anyhow::Error::new(RunClosed));
        }
        state.device.wheel(axis, delta)
    }

    fn sync(&mut self) -> Result<()> {
        let mut state = self.shared.lock();
        let closed = state
            .runs
            .get(&self.run_id)
            .map(|run| run.closed)
            .unwrap_or(true);
        if closed {
            return Ok(());
        }
        state.device.sync()
    }

    fn describe(&self) -> &str {
        "shared"
    }
}

impl Drop for RunInjector {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        let remove = match state.runs.get_mut(&self.run_id) {
            Some(run) => {
                run.active = false;
                run.claims.is_empty()
            }
            None => false,
        };
        if remove {
            state.runs.remove(&self.run_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_holds_are_pruned_after_release_only_events() {
        let shared = Arc::new(SharedInjector::new(Box::new(MockInjector::new())));
        for _ in 0..3 {
            let mut hold = shared.run();
            hold.key(30, true).unwrap();
            drop(hold);
            let mut release = shared.run();
            release.key(30, false).unwrap();
        }
        let state = shared.lock();
        assert!(state.runs.is_empty(), "finished runs must not retain state");
        assert!(state.owners.is_empty());
        assert!(state.down.is_empty());
    }
}
