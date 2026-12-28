//! Prompt cancellation across playback modes, waits, and shared run ownership.
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use macro_daemon::clock::{CancelToken, FakeWait, RealWait, Wait};
use macro_daemon::config::{MacroEvent, PlaybackOptions, PlaybackType};
use macro_daemon::engine::Runner;
use macro_daemon::inject::{Injector, MockEvent, MockInjector, SharedInjector, WheelAxis};
use macro_daemon::keymap::Keymap;

const KEY_LEFTCTRL: i32 = 29;
const KEY_A: i32 = 30;
const KEY_B: i32 = 48;

fn keymap() -> Keymap {
    Keymap::load_embedded().unwrap()
}

#[derive(Clone, Debug)]
struct TimedEvent {
    at: Instant,
    event: MockEvent,
}

#[derive(Default)]
struct RecordState {
    events: Vec<TimedEvent>,
    down_keys: BTreeSet<i32>,
}

#[derive(Clone)]
struct TimedRecorder {
    state: Arc<Mutex<RecordState>>,
    changed: Arc<Condvar>,
}

impl TimedRecorder {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RecordState::default())),
            changed: Arc::new(Condvar::new()),
        }
    }

    fn events(&self) -> Vec<TimedEvent> {
        self.state.lock().unwrap().events.clone()
    }

    fn down_keys(&self) -> Vec<i32> {
        self.state
            .lock()
            .unwrap()
            .down_keys
            .iter()
            .copied()
            .collect()
    }

    fn wait_for_key_down(&self, code: i32, timeout: Duration) {
        self.wait_until(
            timeout,
            |state| state.down_keys.contains(&code),
            |state| format!("key {code} down; events={:?}", state.events),
        );
    }

    fn wait_for_key_presses(&self, code: i32, count: usize, timeout: Duration) {
        self.wait_until(
            timeout,
            |state| {
                state
                    .events
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.event,
                            MockEvent::Key {
                                code: event_code,
                                pressed: true
                            } if event_code == code
                        )
                    })
                    .count()
                    >= count
            },
            |state| format!("{count} presses of key {code}; events={:?}", state.events),
        );
    }

    fn wait_until(
        &self,
        timeout: Duration,
        ready: impl Fn(&RecordState) -> bool,
        detail: impl Fn(&RecordState) -> String,
    ) {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap();
        while !ready(&state) {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                panic!("timed out waiting for {}", detail(&state));
            };
            let (next, _) = self.changed.wait_timeout(state, remaining).unwrap();
            state = next;
        }
    }
}

impl Injector for TimedRecorder {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        let at = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.events.push(TimedEvent {
            at,
            event: MockEvent::Key {
                code: evdev_code,
                pressed,
            },
        });
        if pressed {
            state.down_keys.insert(evdev_code);
        } else {
            state.down_keys.remove(&evdev_code);
        }
        self.changed.notify_all();
        Ok(())
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        let at = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.events.push(TimedEvent {
            at,
            event: MockEvent::Button {
                code: evdev_code,
                pressed,
            },
        });
        self.changed.notify_all();
        Ok(())
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        let at = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.events.push(TimedEvent {
            at,
            event: MockEvent::Wheel { axis, delta },
        });
        self.changed.notify_all();
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        let at = Instant::now();
        let mut state = self.state.lock().unwrap();
        state.events.push(TimedEvent {
            at,
            event: MockEvent::Sync,
        });
        self.changed.notify_all();
        Ok(())
    }

    fn describe(&self) -> &str {
        "timed-recorder"
    }
}

fn key_changes_after(events: &[TimedEvent], at: Instant) -> Vec<(Duration, i32, bool)> {
    events
        .iter()
        .filter(|item| item.at >= at)
        .filter_map(|item| match item.event {
            MockEvent::Key { code, pressed } => Some((item.at.duration_since(at), code, pressed)),
            _ => None,
        })
        .collect()
}

#[test]
fn cancel_mid_wait_interrupts_every_playback_mode_and_only_cleans_up() {
    let km = keymap();
    let cases = [
        ("playOnce", PlaybackType::PlayOnce, 1, 0),
        ("repeatNTimes", PlaybackType::RepeatNTimes, 2, 100),
        (
            "repeatWhilePressed",
            PlaybackType::RepeatWhilePressed,
            1,
            100,
        ),
        ("toggleRepeat", PlaybackType::ToggleRepeat, 1, 100),
        ("toggleHold", PlaybackType::ToggleHold, 1, 0),
        ("holdWhilePressed", PlaybackType::HoldWhilePressed, 1, 0),
    ];
    let events = vec![
        MacroEvent::key(4, true),
        MacroEvent::delay(1000),
        MacroEvent::key(4, false),
        MacroEvent::key(5, true),
        MacroEvent::key(5, false),
    ];

    for (label, playback_type, num_repeat, repeat_delay) in cases {
        let recorder = TimedRecorder::new();
        let cancel = CancelToken::new();
        let opts = PlaybackOptions {
            playback_type,
            num_repeat,
            repeat_delay,
            direction: 1,
        };
        let (outcome, cancel_at, exit_at) = thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let mut injector = recorder.clone();
                let mut wait = RealWait;
                let mut runner =
                    Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel.clone());
                let outcome = runner.execute(&events, &opts, &mut |_| true);
                (outcome, Instant::now())
            });
            recorder.wait_for_key_down(KEY_A, Duration::from_secs(2));
            thread::sleep(Duration::from_millis(30));
            let cancel_at = Instant::now();
            cancel.cancel();
            let (outcome, exit_at) = handle.join().unwrap();
            (outcome, cancel_at, exit_at)
        });

        let stats = outcome.unwrap_or_else(|error| panic!("{label}: {error:#}"));
        assert!(
            stats.cancelled,
            "{label}: stats must report cancelled: {stats:?}"
        );
        assert_eq!(
            stats.injected, 1,
            "{label}: only the initial press may be injected: {stats:?}"
        );

        let events = recorder.events();
        let key_changes = key_changes_after(&events, cancel_at);
        assert_eq!(
            key_changes.len(),
            1,
            "{label}: only a cleanup release is allowed after cancel: {key_changes:?}"
        );
        assert_eq!(key_changes[0].1, KEY_A, "{label}: releases the held key");
        assert!(!key_changes[0].2, "{label}: cleanup is a release");
        let release_latency = key_changes[0].0;
        assert!(
            release_latency < Duration::from_millis(100),
            "{label}: cleanup release took {release_latency:?}"
        );
        assert!(
            !events
                .iter()
                .any(|item| matches!(item.event, MockEvent::Key { code: KEY_B, .. })),
            "{label}: events after the wait must never run"
        );
        assert!(
            recorder.down_keys().is_empty(),
            "{label}: no key may remain down"
        );
        let exit_latency = exit_at.duration_since(cancel_at);
        assert!(
            exit_latency >= release_latency,
            "{label}: release ({release_latency:?}) precedes worker return ({exit_latency:?})"
        );
        assert!(
            exit_latency < Duration::from_millis(500),
            "{label}: worker took {exit_latency:?} to return after cancel"
        );
    }
}

#[test]
fn cancel_during_repeat_delay_releases_held_key_and_skips_next_iteration() {
    let km = keymap();
    let recorder = TimedRecorder::new();
    let cancel = CancelToken::new();
    let opts = PlaybackOptions {
        playback_type: PlaybackType::RepeatWhilePressed,
        num_repeat: 1,
        repeat_delay: 1000,
        direction: 1,
    };
    let events = vec![MacroEvent::key(4, true)];

    let (outcome, cancel_at, exit_at) = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let mut injector = recorder.clone();
            let mut wait = RealWait;
            let mut runner = Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel.clone());
            let outcome = runner.execute(&events, &opts, &mut |_| true);
            (outcome, Instant::now())
        });
        recorder.wait_for_key_down(KEY_A, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(30));
        let cancel_at = Instant::now();
        cancel.cancel();
        let (outcome, exit_at) = handle.join().unwrap();
        (outcome, cancel_at, exit_at)
    });

    let stats = outcome.unwrap();
    assert!(stats.cancelled, "{stats:?}");
    assert_eq!(stats.iterations, 1, "first iteration completed: {stats:?}");
    assert_eq!(stats.injected, 1, "{stats:?}");
    let events = recorder.events();
    let key_changes = key_changes_after(&events, cancel_at);
    assert_eq!(
        key_changes,
        vec![(
            key_changes.first().expect("cleanup release present").0,
            KEY_A,
            false
        )],
        "repeat delay stop releases the intentionally held key"
    );
    assert!(key_changes[0].0 < Duration::from_millis(100));
    assert!(recorder.down_keys().is_empty());
    assert!(
        !events.iter().any(|item| matches!(
            item.event,
            MockEvent::Key {
                code: KEY_A,
                pressed: true
            }
        ) && item.at > cancel_at),
        "no second iteration press after cancel"
    );
    assert!(exit_at.duration_since(cancel_at) < Duration::from_millis(500));
}

#[test]
fn cancel_during_fixed_repeat_delay_returns_before_next_iteration() {
    let km = keymap();
    let recorder = TimedRecorder::new();
    let cancel = CancelToken::new();
    let opts = PlaybackOptions {
        playback_type: PlaybackType::RepeatNTimes,
        num_repeat: 3,
        repeat_delay: 1000,
        direction: 1,
    };
    let events = vec![MacroEvent::key(4, true), MacroEvent::key(4, false)];

    let (outcome, cancel_at, exit_at) = thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let mut injector = recorder.clone();
            let mut wait = RealWait;
            let mut runner = Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel.clone());
            let outcome = runner.execute(&events, &opts, &mut |_| false);
            (outcome, Instant::now())
        });
        recorder.wait_for_key_presses(KEY_A, 1, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(30));
        let cancel_at = Instant::now();
        cancel.cancel();
        let (outcome, exit_at) = handle.join().unwrap();
        (outcome, cancel_at, exit_at)
    });

    let stats = outcome.unwrap();
    assert!(stats.cancelled, "{stats:?}");
    assert_eq!(stats.iterations, 1, "{stats:?}");
    assert_eq!(stats.injected, 2, "{stats:?}");
    let events = recorder.events();
    assert!(
        key_changes_after(&events, cancel_at).is_empty(),
        "cancel during the repeat gap emits nothing: {events:?}"
    );
    assert!(
        !events.iter().any(|item| item.at > cancel_at),
        "fixed mode must not wait out the repeat gap: {events:?}"
    );
    assert!(exit_at.duration_since(cancel_at) < Duration::from_millis(100));
}

#[test]
fn pre_cancelled_token_emits_nothing_and_sleeps_nothing() {
    let km = keymap();
    let mut injector = TimedRecorder::new();
    let cancel = CancelToken::new();
    cancel.cancel();
    let events = vec![
        MacroEvent::key(4, true),
        MacroEvent::delay(100),
        MacroEvent::key(4, false),
    ];
    let mut wait = FakeWait::default();
    let stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel);
        runner
            .execute(&events, &PlaybackOptions::default(), &mut |_| true)
            .unwrap()
    };
    assert!(stats.cancelled);
    assert_eq!(stats.iterations, 0);
    assert_eq!(stats.injected, 0);
    assert!(injector.events().is_empty());
    assert!(wait.slept.is_empty());
}

#[test]
fn cancel_one_owner_keeps_shared_key_down_until_last_owner_stops() {
    let km = keymap();
    let recorder = TimedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let cancel_a = CancelToken::new();
    let cancel_b = CancelToken::new();
    let events = vec![
        MacroEvent::key(224, true), // KEY_LEFTCTRL down
        MacroEvent::delay(1000),
        MacroEvent::key(224, false),
    ];

    thread::scope(|scope| {
        let a = {
            let shared = Arc::clone(&shared);
            let cancel = cancel_a.clone();
            let km = &km;
            let events = &events;
            let recorder = recorder.clone();
            scope.spawn(move || {
                let mut injection = shared.run();
                let mut wait = RealWait;
                let mut runner = Runner::new(&mut injection, km, &mut wait).with_cancel(cancel);
                let outcome = runner.execute(events, &PlaybackOptions::default(), &mut |_| false);
                (outcome, recorder)
            })
        };
        let b = {
            let shared = Arc::clone(&shared);
            let cancel = cancel_b.clone();
            let km = &km;
            let events = &events;
            let recorder = recorder.clone();
            scope.spawn(move || {
                let mut injection = shared.run();
                let mut wait = RealWait;
                let mut runner = Runner::new(&mut injection, km, &mut wait).with_cancel(cancel);
                let outcome = runner.execute(events, &PlaybackOptions::default(), &mut |_| false);
                (outcome, recorder)
            })
        };
        recorder.wait_for_key_presses(KEY_LEFTCTRL, 2, Duration::from_secs(2));
        cancel_a.cancel();
        let (outcome, _) = a.join().unwrap();
        assert!(outcome.unwrap().cancelled);
        assert_eq!(
            recorder.down_keys(),
            vec![KEY_LEFTCTRL],
            "stopping one owner must not release the other owner's key"
        );
        assert!(
            !recorder.events().iter().any(|item| matches!(
                item.event,
                MockEvent::Key {
                    code: KEY_LEFTCTRL,
                    pressed: false
                }
            )),
            "no physical release while another active owner holds Ctrl"
        );

        cancel_b.cancel();
        let (outcome, _) = b.join().unwrap();
        assert!(outcome.unwrap().cancelled);
    });

    assert!(
        recorder.down_keys().is_empty(),
        "last owner stopping releases the shared key"
    );
    let ups = recorder
        .events()
        .into_iter()
        .filter(|item| {
            matches!(
                item.event,
                MockEvent::Key {
                    code: KEY_LEFTCTRL,
                    pressed: false
                }
            )
        })
        .count();
    assert_eq!(ups, 1, "exactly one physical release");
}

#[test]
fn naturally_completed_run_is_not_marked_cancelled() {
    let km = keymap();
    let mut injector = TimedRecorder::new();
    let mut wait = FakeWait::default();
    let events = vec![MacroEvent::key(4, true), MacroEvent::key(4, false)];
    let stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner
            .execute(&events, &PlaybackOptions::default(), &mut |_| false)
            .unwrap()
    };
    assert!(!stats.cancelled);
    assert_eq!(stats.iterations, 1);
    assert_eq!(stats.injected, 2);
}

struct SignaledRealWait {
    entered: Arc<(Mutex<bool>, Condvar)>,
    inner: RealWait,
}

impl Wait for SignaledRealWait {
    fn wait(&mut self, d: Duration) {
        self.inner.wait(d);
    }

    fn wait_cancellable(&mut self, d: Duration, cancel: &CancelToken) -> bool {
        let (lock, changed) = &*self.entered;
        *lock.lock().unwrap() = true;
        changed.notify_all();
        self.inner.wait_cancellable(d, cancel)
    }
}

#[test]
fn cancel_during_initial_wait_emits_nothing() {
    let km = keymap();
    let recorder = TimedRecorder::new();
    let cancel = CancelToken::new();
    let entered = Arc::new((Mutex::new(false), Condvar::new()));
    let events = vec![
        MacroEvent::delay(1000),
        MacroEvent::key(4, true),
        MacroEvent::key(4, false),
    ];

    let (outcome, cancel_at) = thread::scope(|scope| {
        let entered_worker = entered.clone();
        let handle = scope.spawn(|| {
            let mut injector = recorder.clone();
            let mut wait = SignaledRealWait {
                entered: entered_worker,
                inner: RealWait,
            };
            let mut runner = Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel.clone());
            runner.execute(&events, &PlaybackOptions::default(), &mut |_| true)
        });
        {
            let (lock, changed) = &*entered;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = changed.wait(ready).unwrap();
            }
        }
        let cancel_at = Instant::now();
        cancel.cancel();
        let outcome = handle.join().unwrap();
        (outcome, cancel_at)
    });

    let stats = outcome.unwrap();
    assert!(stats.cancelled, "{stats:?}");
    assert_eq!(stats.injected, 0);
    assert_eq!(stats.iterations, 0);
    assert!(recorder.events().is_empty(), "no key event may run");
    assert!(
        Instant::now().duration_since(cancel_at) < Duration::from_millis(100),
        "worker returned promptly from the initial wait"
    );
}

struct PausingInjector {
    inner: TimedRecorder,
    pause_on_sync: bool,
    entered: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
    paused: bool,
}

impl PausingInjector {
    fn pause(&mut self) {
        self.paused = true;
        let (lock, changed) = &*self.entered;
        *lock.lock().unwrap() = true;
        changed.notify_all();
        let (lock, changed) = &*self.release;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = changed.wait(released).unwrap();
        }
    }
}

impl Injector for PausingInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        if pressed && !self.pause_on_sync && !self.paused {
            self.pause();
        }
        self.inner.key(evdev_code, pressed)
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.inner.button(evdev_code, pressed)
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        self.inner.wheel(axis, delta)
    }

    fn sync(&mut self) -> Result<()> {
        if self.pause_on_sync && !self.paused {
            self.pause();
        }
        self.inner.sync()
    }

    fn describe(&self) -> &str {
        "pausing-recorder"
    }
}

#[test]
fn cancel_while_final_call_is_in_flight_releases_held_input() {
    let km = keymap();
    for (label, pause_on_sync) in [("final key call", false), ("final sync call", true)] {
        let recorder = TimedRecorder::new();
        let cancel = CancelToken::new();
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let events = vec![MacroEvent::key(4, true)];

        let stats = thread::scope(|scope| {
            let entered_worker = entered.clone();
            let release_worker = release.clone();
            let handle = scope.spawn(|| {
                let mut injector = PausingInjector {
                    inner: recorder.clone(),
                    pause_on_sync,
                    entered: entered_worker,
                    release: release_worker,
                    paused: false,
                };
                let mut wait = FakeWait::default();
                let mut runner =
                    Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel.clone());
                runner.execute(&events, &PlaybackOptions::default(), &mut |_| false)
            });
            {
                let (lock, changed) = &*entered;
                let mut ready = lock.lock().unwrap();
                while !*ready {
                    ready = changed.wait(ready).unwrap();
                }
            }
            cancel.cancel();
            {
                let (lock, changed) = &*release;
                *lock.lock().unwrap() = true;
                changed.notify_all();
            }
            handle.join().unwrap()
        });

        let stats = stats.unwrap();
        assert!(
            stats.cancelled,
            "{label}: cancellation before execution finished must win: {stats:?}"
        );
        assert_eq!(stats.injected, 1, "{label}: press was injected: {stats:?}");
        let keys: Vec<(i32, bool)> = recorder
            .events()
            .into_iter()
            .filter_map(|item| match item.event {
                MockEvent::Key { code, pressed } => Some((code, pressed)),
                _ => None,
            })
            .collect();
        assert_eq!(
            keys,
            vec![(KEY_A, true), (KEY_A, false)],
            "{label}: held input must be released on cancel"
        );
        assert!(
            recorder.down_keys().is_empty(),
            "{label}: no key remains held"
        );
    }
}

struct CancelOnFailureInjector {
    inner: TimedRecorder,
    cancel: CancelToken,
    key_calls: usize,
    fail_on_call: usize,
    closed_error: bool,
}

impl Injector for CancelOnFailureInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.key_calls += 1;
        if self.key_calls == self.fail_on_call {
            self.cancel.cancel();
            if self.closed_error {
                return Err(anyhow::Error::new(macro_daemon::inject::RunClosed));
            }
            bail!(
                "simulated device write failure on key call {}",
                self.key_calls
            );
        }
        self.inner.key(evdev_code, pressed)
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.inner.button(evdev_code, pressed)
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        self.inner.wheel(axis, delta)
    }

    fn sync(&mut self) -> Result<()> {
        self.inner.sync()
    }

    fn describe(&self) -> &str {
        "cancel-on-failure"
    }
}

#[test]
fn device_error_survives_concurrent_cancel_while_closed_run_is_a_stop() {
    let km = keymap();
    let events = vec![MacroEvent::key(4, true), MacroEvent::key(5, true)];

    let recorder = TimedRecorder::new();
    let cancel = CancelToken::new();
    let mut injector = CancelOnFailureInjector {
        inner: recorder.clone(),
        cancel: cancel.clone(),
        key_calls: 0,
        fail_on_call: 2,
        closed_error: false,
    };
    let mut wait = FakeWait::default();
    let error = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel);
        runner
            .execute(&events, &PlaybackOptions::default(), &mut |_| false)
            .unwrap_err()
            .to_string()
    };
    assert!(
        error.contains("simulated device write failure"),
        "a real injector error must not be hidden by a concurrent stop: {error}"
    );
    assert!(
        recorder.down_keys().is_empty(),
        "cleanup release still runs on the error path"
    );

    let recorder = TimedRecorder::new();
    let cancel = CancelToken::new();
    let mut injector = CancelOnFailureInjector {
        inner: recorder.clone(),
        cancel: cancel.clone(),
        key_calls: 0,
        fail_on_call: 2,
        closed_error: true,
    };
    let mut wait = FakeWait::default();
    let stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait).with_cancel(cancel);
        runner
            .execute(&events, &PlaybackOptions::default(), &mut |_| false)
            .unwrap()
    };
    assert!(stats.cancelled);
    assert_eq!(stats.injected, 1);
    assert!(
        recorder.down_keys().is_empty(),
        "a closed run from a stop barrier still cleans up"
    );
}

#[test]
fn cancelled_flag_tracks_loop_gate_close_iteration_cap_and_fixed_completion() {
    let km = keymap();
    let events = vec![MacroEvent::key(4, true), MacroEvent::key(4, false)];

    let mut injector = TimedRecorder::new();
    let mut wait = FakeWait::default();
    let looping = PlaybackOptions {
        playback_type: PlaybackType::RepeatWhilePressed,
        num_repeat: 1,
        repeat_delay: 0,
        direction: 1,
    };
    let gate_stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner.execute(&events, &looping, &mut |_| false).unwrap()
    };
    assert!(
        gate_stats.cancelled,
        "closed loop gate stops early: {gate_stats:?}"
    );
    assert_eq!(gate_stats.iterations, 1);

    let mut injector = MockInjector::new();
    let mut wait = FakeWait::default();
    let cap_stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner
            .execute(&[MacroEvent::key(4, true)], &looping, &mut |_| true)
            .unwrap()
    };
    assert_eq!(cap_stats.iterations, 10_000);
    assert!(
        cap_stats.cancelled,
        "iteration cap stops early: {cap_stats:?}"
    );

    let mut injector = TimedRecorder::new();
    let mut wait = FakeWait::default();
    let fixed = PlaybackOptions {
        playback_type: PlaybackType::RepeatNTimes,
        num_repeat: 2,
        repeat_delay: 0,
        direction: 1,
    };
    let fixed_stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner.execute(&events, &fixed, &mut |_| false).unwrap()
    };
    assert_eq!(fixed_stats.iterations, 2);
    assert!(
        !fixed_stats.cancelled,
        "natural fixed-count completion is not cancelled: {fixed_stats:?}"
    );
}
