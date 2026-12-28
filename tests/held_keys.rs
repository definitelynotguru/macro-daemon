//! Held-key ownership, cleanup on exit, and unmatched-press warnings.
use std::collections::BTreeSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::{bail, Result};

use macro_daemon::clock::{FakeWait, Wait};
use macro_daemon::config::{EventType, MacroEvent, PlaybackOptions, PlaybackType};
use macro_daemon::engine::{unmatched_presses, PressKind, Runner};
use macro_daemon::inject::{Injector, MockEvent, MockInjector, SharedInjector, WheelAxis};
use macro_daemon::keymap::Keymap;

const KEY_LEFTCTRL: i32 = 29;
const KEY_A: i32 = 30;
const KEY_B: i32 = 48;

fn keymap() -> Keymap {
    Keymap::load_embedded().unwrap()
}

fn play_once() -> PlaybackOptions {
    PlaybackOptions::default()
}

fn key_events(events: &[MockEvent]) -> Vec<(i32, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            MockEvent::Key { code, pressed } => Some((*code, *pressed)),
            _ => None,
        })
        .collect()
}

fn held_codes(events: &[MockEvent]) -> Vec<i32> {
    let mut down = BTreeSet::new();
    for event in events {
        if let MockEvent::Key { code, pressed } = event {
            if *pressed {
                down.insert(*code);
            } else {
                down.remove(code);
            }
        }
    }
    down.into_iter().collect()
}

#[derive(Default)]
struct FailingInjector {
    inner: MockInjector,
    key_calls: usize,
    fail_key_call: Option<usize>,
    fail_up_code: Option<i32>,
}

impl Injector for FailingInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.key_calls += 1;
        if self.fail_key_call == Some(self.key_calls) {
            bail!(
                "simulated injector failure on key call {} (code {} pressed {})",
                self.key_calls,
                evdev_code,
                pressed
            );
        }
        if !pressed && self.fail_up_code == Some(evdev_code) {
            bail!("simulated release failure for code {evdev_code}");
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
        "failing"
    }
}

#[test]
fn injector_error_releases_previously_pressed_keys_in_reverse_order() {
    let km = keymap();
    let events = vec![
        MacroEvent::key(4, true),  // A down
        MacroEvent::key(5, true),  // B down
        MacroEvent::key(6, true),  // C down fails
        MacroEvent::key(4, false), // not reached
        MacroEvent::key(5, false), // not reached
    ];
    let mut injector = FailingInjector {
        fail_key_call: Some(3),
        ..Default::default()
    };
    let mut wait = FakeWait::default();
    let error = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap_err()
            .to_string()
    };
    assert!(
        error.contains("simulated injector failure on key call 3"),
        "original error must be returned: {error}"
    );
    assert_eq!(
        key_events(&injector.inner.events),
        vec![(KEY_A, true), (KEY_B, true), (KEY_B, false), (KEY_A, false)],
        "held keys release in reverse press order"
    );
    assert!(held_codes(&injector.inner.events).is_empty());
}

#[test]
fn failed_release_during_cleanup_still_attempts_remaining_keys() {
    let km = keymap();
    let events = vec![
        MacroEvent::key(4, true), // A down
        MacroEvent::key(5, true), // B down
        MacroEvent::key(6, true), // C down fails
    ];
    let mut injector = FailingInjector {
        fail_key_call: Some(3),
        fail_up_code: Some(KEY_B),
        ..Default::default()
    };
    let mut wait = FakeWait::default();
    let error = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap_err()
            .to_string()
    };
    assert!(error.contains("simulated injector failure on key call 3"));
    assert_eq!(
        key_events(&injector.inner.events),
        vec![(KEY_A, true), (KEY_B, true), (KEY_A, false)],
        "B's failed release must not skip A's release"
    );
}

#[test]
fn injector_error_releases_held_mouse_button() {
    let km = keymap();
    let events = vec![
        MacroEvent::new(EventType::MouseButton, 0, 1, 1),
        MacroEvent::key(6, true), // C down fails
    ];
    let mut injector = FailingInjector {
        fail_key_call: Some(1),
        ..Default::default()
    };
    let mut wait = FakeWait::default();
    let error = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap_err()
            .to_string()
    };
    assert!(error.contains("simulated injector failure on key call 1"));
    assert_eq!(
        injector.inner.events,
        vec![
            MockEvent::Button {
                code: 0x110,
                pressed: true
            },
            MockEvent::Sync,
            MockEvent::Button {
                code: 0x110,
                pressed: false
            },
            MockEvent::Sync,
        ]
    );
}

#[test]
fn normal_completion_keeps_intentional_unmatched_press() {
    let km = keymap();
    let mut injector = MockInjector::new();
    let mut wait = FakeWait::default();
    let events = vec![MacroEvent::key(4, true), MacroEvent::delay(100)];
    {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        let stats = runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap();
        assert_eq!(stats.injected, 1);
        assert_eq!(stats.iterations, 1);
    }
    assert_eq!(key_events(&injector.events), vec![(KEY_A, true)]);
    assert_eq!(held_codes(&injector.events), vec![KEY_A]);
}

#[test]
fn gate_stop_releases_keys_held_by_the_looping_run() {
    let km = keymap();
    let mut injector = MockInjector::new();
    let mut wait = FakeWait::default();
    let events = vec![MacroEvent::key(4, true)];
    let opts = PlaybackOptions {
        playback_type: PlaybackType::RepeatWhilePressed,
        num_repeat: 1,
        repeat_delay: 0,
        direction: 1,
    };
    {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        let stats = runner.execute(&events, &opts, &mut |_| false).unwrap();
        assert_eq!(stats.iterations, 1);
    }
    assert_eq!(
        key_events(&injector.events),
        vec![(KEY_A, true), (KEY_A, false)],
        "stopping a held loop releases its owned press"
    );
    assert!(held_codes(&injector.events).is_empty());
}

#[test]
fn unmatched_presses_reports_presses_left_down_across_pages_and_buttons() {
    let km = keymap();
    let events = vec![MacroEvent::key(4, true), MacroEvent::delay(100)];
    let unmatched = unmatched_presses(&events, &km);
    assert_eq!(unmatched.len(), 1);
    assert_eq!(unmatched[0].kind, PressKind::Key);
    assert_eq!(unmatched[0].evdev, KEY_A);
    assert_eq!(unmatched[0].page, 1);
    assert_eq!(unmatched[0].code, 4);
    assert_eq!(unmatched[0].name, "KEY_A");
    assert!(unmatched[0].to_string().contains("KEY_A"));

    let balanced = vec![
        MacroEvent::key(4, true),
        MacroEvent::delay(400),
        MacroEvent::key(4, false),
    ];
    assert!(unmatched_presses(&balanced, &km).is_empty());

    let consumer = vec![MacroEvent::new(EventType::KeyboardKey, 12, 0x00E2, 1)];
    let consumer_unmatched = unmatched_presses(&consumer, &km);
    assert_eq!(consumer_unmatched.len(), 1);
    assert_eq!(consumer_unmatched[0].evdev, 113);
    assert!(consumer_unmatched[0].name.contains("0x00e2"));

    let button = vec![
        MacroEvent::new(EventType::MouseButton, 0, 1, 1),
        MacroEvent::new(EventType::MouseButton, 0, 1, 0),
        MacroEvent::new(EventType::MouseButton, 0, 2, 1),
    ];
    let button_unmatched = unmatched_presses(&button, &km);
    assert_eq!(button_unmatched.len(), 1);
    assert_eq!(button_unmatched[0].kind, PressKind::Button);
    assert_eq!(button_unmatched[0].evdev, 0x111);

    let unmapped = vec![MacroEvent::new(EventType::KeyboardKey, 1, 0xFE, 1)];
    assert!(unmatched_presses(&unmapped, &km).is_empty());
}

#[test]
fn cli_validate_warns_about_unmatched_press_without_rejecting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    let profile = r#"{
      "version": 1,
      "profile": { "name": "unmatched", "apps": [] },
      "macros": [
        { "id": "m-stuck", "name": "stuck-down", "events": [
          { "type": 2, "page": 1, "code": 4, "extraData": 1, "timestamp": 0 },
          { "type": 4, "page": 0, "code": 0, "extraData": 100, "timestamp": 0 }
        ] }
      ],
      "bindings": [{
        "type": "customAction", "id": "b-stuck", "macro_id": "m-stuck",
        "trigger_data": { "hidCode": 66, "page": 1, "type": 2, "direction": 1 },
        "playback_options_data": { "type": 0, "num_repeat": 1, "repeat_delay": 15 }
      }]
    }"#;
    std::fs::write(dir.join("unmatched.json"), profile).unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .args(["--profiles", dir.to_str().unwrap(), "--validate"])
        .output()
        .expect("macro-daemon runs");
    assert!(
        out.status.success(),
        "unmatched press is a warning, not a validation failure: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("warning:"), "missing warning: {stdout}");
    assert!(stdout.contains("m-stuck"), "missing macro id: {stdout}");
    assert!(stdout.contains("KEY_A"), "missing key name: {stdout}");
    assert!(stdout.contains("evdev 30"), "missing evdev code: {stdout}");
}

#[derive(Clone, Default)]
struct RecorderState {
    events: Vec<MockEvent>,
    down: BTreeSet<i32>,
}

#[derive(Clone)]
struct SharedRecorder {
    state: Arc<Mutex<RecorderState>>,
    fail_on_key: Arc<Mutex<Option<(i32, bool)>>>,
}

impl SharedRecorder {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RecorderState::default())),
            fail_on_key: Arc::new(Mutex::new(None)),
        }
    }

    fn fail_on(&self, code: i32, pressed: bool) {
        *self.fail_on_key.lock().unwrap() = Some((code, pressed));
    }

    fn clear_failure(&self) {
        *self.fail_on_key.lock().unwrap() = None;
    }

    fn events(&self) -> Vec<MockEvent> {
        self.state.lock().unwrap().events.clone()
    }

    fn down(&self) -> Vec<i32> {
        self.state.lock().unwrap().down.iter().copied().collect()
    }
}

impl Injector for SharedRecorder {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        if *self.fail_on_key.lock().unwrap() == Some((evdev_code, pressed)) {
            bail!("simulated injector failure for code {evdev_code} pressed {pressed}");
        }
        let mut state = self.state.lock().unwrap();
        state.events.push(MockEvent::Key {
            code: evdev_code,
            pressed,
        });
        if pressed {
            state.down.insert(evdev_code);
        } else {
            state.down.remove(&evdev_code);
        }
        Ok(())
    }

    fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.events.push(MockEvent::Button {
            code: evdev_code,
            pressed,
        });
        if pressed {
            state.down.insert(evdev_code);
        } else {
            state.down.remove(&evdev_code);
        }
        Ok(())
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        self.state
            .lock()
            .unwrap()
            .events
            .push(MockEvent::Wheel { axis, delta });
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.state.lock().unwrap().events.push(MockEvent::Sync);
        Ok(())
    }

    fn describe(&self) -> &str {
        "recorder"
    }
}

#[derive(Default)]
struct Latch {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Latch {
    fn new() -> Self {
        Self::default()
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }

    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
    }
}

struct ControlledWait {
    entered: Arc<Latch>,
    release: Arc<Latch>,
}

impl Wait for ControlledWait {
    fn wait(&mut self, _duration: Duration) {
        self.entered.open();
        self.release.wait();
    }
}

fn wait_macro() -> Vec<MacroEvent> {
    vec![
        MacroEvent::key(224, true), // KEY_LEFTCTRL down
        MacroEvent::delay(50),
        MacroEvent::key(224, false),
    ]
}

#[test]
fn overlapping_runs_suppress_intermediate_release_until_last_owner() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let a_entered = Arc::new(Latch::new());
    let a_release = Arc::new(Latch::new());
    let b_entered = Arc::new(Latch::new());
    let b_release = Arc::new(Latch::new());
    let events = wait_macro();

    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            let mut injection = shared.run();
            let mut wait = ControlledWait {
                entered: a_entered.clone(),
                release: a_release.clone(),
            };
            let mut runner = Runner::new(&mut injection, &km, &mut wait);
            runner
                .execute(&events, &play_once(), &mut |_| false)
                .unwrap();
        });

        a_entered.wait();
        assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

        let b = scope.spawn(|| {
            let mut injection = shared.run();
            let mut wait = ControlledWait {
                entered: b_entered.clone(),
                release: b_release.clone(),
            };
            let mut runner = Runner::new(&mut injection, &km, &mut wait);
            runner
                .execute(&events, &play_once(), &mut |_| false)
                .unwrap();
        });

        b_entered.wait();
        assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

        a_release.open();
        a.join().unwrap();
        assert_eq!(
            key_events(&recorder.events()),
            vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, true)],
            "first owner releasing must not release the shared modifier"
        );
        assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

        b_release.open();
        b.join().unwrap();
    });

    assert_eq!(
        key_events(&recorder.events()),
        vec![
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, false)
        ],
        "only the last owner releases the shared modifier"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn injector_error_in_one_owner_does_not_release_another_owners_key() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    recorder.fail_on(KEY_B, true);
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let a_entered = Arc::new(Latch::new());
    let a_release = Arc::new(Latch::new());
    let a_events = vec![
        MacroEvent::key(224, true), // Ctrl down
        MacroEvent::delay(50),
        MacroEvent::key(5, true), // B down (fails later)
    ];

    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            let mut injection = shared.run();
            let mut wait = ControlledWait {
                entered: a_entered.clone(),
                release: a_release.clone(),
            };
            let mut runner = Runner::new(&mut injection, &km, &mut wait);
            runner
                .execute(&a_events, &play_once(), &mut |_| false)
                .unwrap_err()
        });

        a_entered.wait();
        let b_events = vec![
            MacroEvent::key(224, true), // Ctrl down
            MacroEvent::key(5, true),   // B down fails
        ];
        let mut b_inject = shared.run();
        let mut b_wait = FakeWait::default();
        let b_error = {
            let mut runner = Runner::new(&mut b_inject, &km, &mut b_wait);
            runner
                .execute(&b_events, &play_once(), &mut |_| false)
                .unwrap_err()
                .to_string()
        };
        assert!(b_error.contains("simulated injector failure"), "{b_error}");
        assert_eq!(
            key_events(&recorder.events()),
            vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, true)],
            "failed run's cleanup must not release Ctrl held by the live run"
        );
        assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

        a_release.open();
        let a_error = a.join().unwrap();
        assert!(a_error.to_string().contains("simulated injector failure"));
    });

    assert_eq!(
        key_events(&recorder.events()),
        vec![
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, false)
        ],
        "last owner releases Ctrl during its own cleanup"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn intentional_hold_release_all_and_shutdown_barrier() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));

    {
        let mut injection = shared.run();
        let mut wait = FakeWait::default();
        let mut runner = Runner::new(&mut injection, &km, &mut wait);
        let events = vec![MacroEvent::key(224, true)];
        runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap();
    }
    assert_eq!(key_events(&recorder.events()), vec![(KEY_LEFTCTRL, true)]);
    assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

    shared.release_all();
    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)],
        "disable or shutdown releases an intentionally held key"
    );
    assert!(recorder.down().is_empty());

    let mut active = shared.run();
    active.key(KEY_A, true).unwrap();
    shared.release_all();
    assert!(active.key(KEY_A, true).is_err(), "closed run cannot press");
    active.key(KEY_A, false).unwrap();
    assert_eq!(
        key_events(&recorder.events()),
        vec![
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, false),
            (KEY_A, true),
            (KEY_A, false)
        ],
        "release_all releases active presses and blocks later presses"
    );

    let mut pending = shared.run();
    shared.release_all();
    assert!(
        pending.key(KEY_A, true).is_err(),
        "a run handle created before disable is closed too"
    );

    let mut fresh = shared.run();
    fresh.key(KEY_B, true).unwrap();
    fresh.key(KEY_B, false).unwrap();
    assert_eq!(
        key_events(&recorder.events()),
        vec![
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, false),
            (KEY_A, true),
            (KEY_A, false),
            (KEY_B, true),
            (KEY_B, false)
        ],
        "a fresh run works after disable or reload"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn release_all_mid_hold_releases_and_prevents_repress() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let entered = Arc::new(Latch::new());
    let release = Arc::new(Latch::new());
    let events = vec![
        MacroEvent::key(224, true),
        MacroEvent::delay(50),
        MacroEvent::key(4, true),
        MacroEvent::key(4, false),
        MacroEvent::key(224, false),
    ];

    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            let mut injection = shared.run();
            let mut wait = ControlledWait {
                entered: entered.clone(),
                release: release.clone(),
            };
            let mut runner = Runner::new(&mut injection, &km, &mut wait);
            runner
                .execute(&events, &play_once(), &mut |_| false)
                .unwrap_err()
                .to_string()
        });

        entered.wait();
        assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);
        shared.release_all();
        assert_eq!(
            key_events(&recorder.events()),
            vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)]
        );

        release.open();
        let error = thread.join().unwrap();
        assert!(error.contains("no longer active"), "{error}");
    });

    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)],
        "shutdown or disable releases the held key and blocks later presses"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn release_only_event_clears_finished_hold_while_active_owner_waits() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));

    {
        let mut hold = shared.run();
        let mut wait = FakeWait::default();
        let mut runner = Runner::new(&mut hold, &km, &mut wait);
        runner
            .execute(&[MacroEvent::key(224, true)], &play_once(), &mut |_| false)
            .unwrap();
    }
    assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

    let entered = Arc::new(Latch::new());
    let release = Arc::new(Latch::new());
    let events = wait_macro();

    std::thread::scope(|scope| {
        let active = scope.spawn(|| {
            let mut injection = shared.run();
            let mut wait = ControlledWait {
                entered: entered.clone(),
                release: release.clone(),
            };
            let mut runner = Runner::new(&mut injection, &km, &mut wait);
            runner
                .execute(&events, &play_once(), &mut |_| false)
                .unwrap();
        });

        entered.wait();
        assert_eq!(
            key_events(&recorder.events()),
            vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, true)]
        );

        {
            let mut release_only = shared.run();
            let mut wait = FakeWait::default();
            let mut runner = Runner::new(&mut release_only, &km, &mut wait);
            runner
                .execute(&[MacroEvent::key(224, false)], &play_once(), &mut |_| false)
                .unwrap();
        }
        assert_eq!(
            key_events(&recorder.events()),
            vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, true)],
            "physical release waits while an active owner still holds Ctrl"
        );

        release.open();
        active.join().unwrap();
    });

    assert_eq!(
        key_events(&recorder.events()),
        vec![
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, false)
        ],
        "after the release-only macro ended the finished hold, the active owner's release emits up"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn intentional_hold_ends_when_later_balanced_macro_releases_key() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));

    {
        let mut hold = shared.run();
        let mut wait = FakeWait::default();
        let mut runner = Runner::new(&mut hold, &km, &mut wait);
        runner
            .execute(&[MacroEvent::key(224, true)], &play_once(), &mut |_| false)
            .unwrap();
    }
    {
        let events = vec![
            MacroEvent::key(224, true),
            MacroEvent::key(5, true),
            MacroEvent::key(5, false),
            MacroEvent::key(224, false),
        ];
        let mut chord = shared.run();
        let mut wait = FakeWait::default();
        let mut runner = Runner::new(&mut chord, &km, &mut wait);
        runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap();
    }
    assert_eq!(
        key_events(&recorder.events()),
        vec![
            (KEY_LEFTCTRL, true),
            (KEY_LEFTCTRL, true),
            (KEY_B, true),
            (KEY_B, false),
            (KEY_LEFTCTRL, false)
        ],
        "a completed run must not suppress a later balanced macro's key-up"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn release_only_run_spares_live_owners_key() {
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let mut owner = shared.run();
    owner.key(KEY_LEFTCTRL, true).unwrap();
    let mut other = shared.run();
    other.key(KEY_LEFTCTRL, false).unwrap();
    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_LEFTCTRL, true)],
        "release-only event must not lift a live owner's key"
    );
    assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);
    owner.key(KEY_LEFTCTRL, false).unwrap();
    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)]
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn release_all_releases_held_mouse_button() {
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let mut run = shared.run();
    run.button(0x110, true).unwrap();
    shared.release_all();
    assert_eq!(
        recorder.events(),
        vec![
            MockEvent::Button {
                code: 0x110,
                pressed: true
            },
            MockEvent::Button {
                code: 0x110,
                pressed: false
            },
            MockEvent::Sync
        ]
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn closed_run_release_fails_when_barrier_left_input_down() {
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let mut run = shared.run();
    run.key(KEY_A, true).unwrap();
    recorder.fail_on(KEY_A, false);
    shared.release_all();
    assert_eq!(recorder.down(), vec![KEY_A], "failed release stays pending");
    let error = run.key(KEY_A, false).unwrap_err();
    assert!(
        error.to_string().contains("no longer active"),
        "closed run must not report a failed physical release as emitted: {error}"
    );
    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_A, true)],
        "no key-up was emitted after the failed barrier release"
    );
}

#[test]
fn release_all_retries_failed_release_on_next_barrier() {
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
    let mut run = shared.run();
    run.key(KEY_A, true).unwrap();
    recorder.fail_on(KEY_A, false);
    shared.release_all();
    assert_eq!(recorder.down(), vec![KEY_A], "failed release stays pending");
    recorder.clear_failure();
    shared.release_all();
    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_A, true), (KEY_A, false)],
        "a later barrier retries the failed key-up"
    );
    assert!(recorder.down().is_empty());
}

#[test]
fn iteration_cap_releases_held_keys() {
    let km = keymap();
    let mut injector = MockInjector::new();
    let mut wait = FakeWait::default();
    let events = vec![MacroEvent::key(4, true)];
    let opts = PlaybackOptions {
        playback_type: PlaybackType::RepeatWhilePressed,
        num_repeat: 1,
        repeat_delay: 0,
        direction: 1,
    };
    let stats = {
        let mut runner = Runner::new(&mut injector, &km, &mut wait);
        runner.execute(&events, &opts, &mut |_| true).unwrap()
    };
    assert_eq!(stats.iterations, 10_000);
    let keys = key_events(&injector.events);
    assert_eq!(keys.last(), Some(&(KEY_A, false)));
    assert!(held_codes(&injector.events).is_empty());
}

#[test]
fn release_only_macro_clears_an_intentional_hold() {
    let km = keymap();
    let recorder = SharedRecorder::new();
    let shared = Arc::new(SharedInjector::new(Box::new(recorder.clone())));

    {
        let mut injection = shared.run();
        let mut wait = FakeWait::default();
        let mut runner = Runner::new(&mut injection, &km, &mut wait);
        runner
            .execute(&[MacroEvent::key(224, true)], &play_once(), &mut |_| false)
            .unwrap();
    }
    assert_eq!(recorder.down(), vec![KEY_LEFTCTRL]);

    {
        let mut injection = shared.run();
        let mut wait = FakeWait::default();
        let mut runner = Runner::new(&mut injection, &km, &mut wait);
        runner
            .execute(&[MacroEvent::key(224, false)], &play_once(), &mut |_| false)
            .unwrap();
    }
    assert_eq!(
        key_events(&recorder.events()),
        vec![(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)]
    );
    assert!(recorder.down().is_empty());
}
