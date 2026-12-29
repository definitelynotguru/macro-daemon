//! Layered playback diagnostics: plan, simulated preview, observed engine, receiver.
use std::thread;
use std::time::{Duration, Instant};

use macro_daemon::clock::{CancelToken, FakeWait, RealWait};
use macro_daemon::config::{MacroEvent, PlaybackOptions, PlaybackType};
use macro_daemon::diagnostics::{
    project_receiver_hold_ms, receiver_verdict, HeldInput, InputAction, ReceiverDelivery,
    ReceiverSample, ReceiverTiming, RunFinish, RunMeta, RunMonitor, SimulatedPreview, TimingPlan,
    TimingSource, ENGINE_BOUNDARY, MAX_RETAINED_EVENTS, MAX_RETAINED_HOLDS,
};
use macro_daemon::engine::Runner;
use macro_daemon::inject::{Injector, MockEvent, MockInjector, SharedInjector, WheelAxis};
use macro_daemon::keymap::Keymap;

fn play_once() -> PlaybackOptions {
    PlaybackOptions {
        playback_type: PlaybackType::PlayOnce,
        ..PlaybackOptions::default()
    }
}

fn hold_events(usage: u16, hold_ms: u32) -> Vec<MacroEvent> {
    vec![
        MacroEvent::key(usage, true),
        MacroEvent::delay(hold_ms),
        MacroEvent::key(usage, false),
    ]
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

fn run_meta(label: &str, playback: PlaybackType, planned_ms: u64) -> RunMeta {
    RunMeta {
        label: label.to_string(),
        binding_key: format!("binding-{label}"),
        playback,
        planned_ms,
    }
}

#[test]
fn sources_are_named_separately() {
    assert_eq!(TimingSource::Plan.as_str(), "plan");
    assert_eq!(TimingSource::SimulatedPreview.as_str(), "simulated_preview");
    assert_eq!(TimingSource::ObservedEngine.as_str(), "observed_engine");
    assert_eq!(TimingSource::ObservedReceiver.as_str(), "observed_receiver");
    assert_eq!(TimingSource::ObservedEngine.to_string(), "observed_engine");
    let json = serde_json::to_value(TimingSource::SimulatedPreview).unwrap();
    assert_eq!(json, serde_json::json!("simulated_preview"));
}

#[test]
fn timing_plan_counts_repeat_runs_and_delays_without_execution() {
    let events = hold_events(8, 100);
    let once = TimingPlan::from_events(&events, &play_once());
    assert_eq!(once.single_run_ms, 100);
    assert_eq!(once.runs, 1);
    assert_eq!(once.repeat_delay_ms, 0);
    assert_eq!(once.total_ms, 100);
    assert_eq!(once.event_offsets_ms, vec![0, 100, 100]);

    let repeat = TimingPlan::from_events(
        &events,
        &PlaybackOptions {
            playback_type: PlaybackType::RepeatNTimes,
            num_repeat: 3,
            repeat_delay: 20,
            direction: 1,
        },
    );
    assert_eq!(repeat.single_run_ms, 100);
    assert_eq!(repeat.runs, 3);
    assert_eq!(repeat.repeat_delay_ms, 20);
    assert_eq!(repeat.total_ms, 340);
    assert_eq!(repeat.event_offsets_ms, vec![0, 100, 100]);
}

#[test]
fn simulated_preview_is_labeled_and_has_no_observed_timing() {
    let events = hold_events(8, 250);
    let opts = play_once();
    let plan = TimingPlan::from_events(&events, &opts);
    let keymap = Keymap::load_embedded().unwrap();
    let mut injector = MockInjector::new();
    let mut wait = FakeWait::default();
    let mut runner = Runner::new(&mut injector, &keymap, &mut wait);
    let stats = runner.execute(&events, &opts, &mut |_| false).unwrap();
    assert!(runner.last_observation().is_none());

    let preview = SimulatedPreview::from_stats("hold-e", &stats, plan);
    assert_eq!(preview.source, TimingSource::SimulatedPreview);
    assert_eq!(preview.injected, 2);
    assert_eq!(preview.planned_ms, 250);
    let summary = preview.summary();
    assert!(summary.contains("simulated preview of hold-e"), "{summary}");
    assert!(summary.contains("2 injected, 250 planned ms"), "{summary}");
    assert!(summary.contains("MockInjector + FakeWait"), "{summary}");
    assert!(
        summary.contains("engine and receiver timing not observed"),
        "{summary}"
    );
    assert!(!summary.contains("observed "), "{summary}");
    assert_eq!(key_events(&injector.events), vec![(18, true), (18, false)]);
    assert_eq!(wait.total(), Duration::from_millis(500));
    let json = serde_json::to_value(&preview).unwrap();
    assert_eq!(json["source"], "simulated_preview");
    assert_eq!(json["injected"], 2);
    assert_eq!(json["planned_ms"], 250);
    assert!(json.get("observed_ms").is_none());
}

#[test]
fn delayed_first_press_shortens_only_the_receiver_measurement() {
    let engine_hold_ms = 400.083;
    let nominal = ReceiverDelivery {
        press_ms: 0.126,
        release_ms: 0.095,
    };
    let delayed_press = ReceiverDelivery {
        press_ms: 8.660,
        release_ms: 0.062,
    };
    let nominal_receiver = project_receiver_hold_ms(engine_hold_ms, nominal);
    assert!(
        (nominal_receiver - 400.052).abs() < 1e-9,
        "{nominal_receiver}"
    );
    let delayed_receiver = project_receiver_hold_ms(engine_hold_ms, delayed_press);
    assert!(
        (delayed_receiver - 391.485).abs() < 1e-9,
        "{delayed_receiver}"
    );
    assert_eq!(
        engine_hold_ms, 400.083,
        "the engine measurement is a separate value and does not change"
    );
}

#[test]
fn receiver_values_are_optional_and_unavailable_never_passes() {
    let unavailable = ReceiverTiming::unavailable("no receiver attached");
    assert!(!unavailable.is_observed());
    assert_eq!(receiver_verdict(&unavailable, 400.0, 10.0), None);
    let json = serde_json::to_value(&unavailable).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"status": "unavailable", "reason": "no receiver attached"})
    );
    assert!(json.get("hold_ms").is_none());
    assert!(json.get("pass").is_none());

    let empty = ReceiverTiming::Observed {
        source: TimingSource::ObservedReceiver,
        boundary: "fixture receiver".to_string(),
        samples: Vec::new(),
    };
    assert_eq!(receiver_verdict(&empty, 400.0, 10.0), None);

    let observed = ReceiverTiming::Observed {
        source: TimingSource::ObservedReceiver,
        boundary: "separate-process pipe receiver".to_string(),
        samples: vec![ReceiverSample {
            input: HeldInput::Key { evdev: 18 },
            hold_ms: 391.485,
            press_delivery_ms: Some(8.660),
            release_delivery_ms: Some(0.062),
        }],
    };
    assert!(observed.is_observed());
    assert_eq!(receiver_verdict(&observed, 400.0, 10.0), Some(true));
    assert_eq!(receiver_verdict(&observed, 400.0, 5.0), Some(false));
    let json = serde_json::to_value(&observed).unwrap();
    assert_eq!(json["status"], "observed");
    assert_eq!(json["source"], "observed_receiver");
    assert_eq!(json["samples"][0]["hold_ms"], 391.485);
    assert_eq!(json["samples"][0]["press_delivery_ms"], 8.66);
    assert_eq!(json["samples"][0]["release_delivery_ms"], 0.062);
}

#[test]
fn live_monitor_shows_active_run_and_held_key_then_clears() {
    let monitor = RunMonitor::new();
    let tracker = monitor.start_run(run_meta("hold-e", PlaybackType::PlayOnce, 250));
    let handle = thread::spawn(move || {
        let keymap = Keymap::load_embedded().unwrap();
        let mut injector = MockInjector::new();
        let mut wait = RealWait;
        let mut runner = Runner::new(&mut injector, &keymap, &mut wait).with_monitor(tracker);
        let events = hold_events(8, 250);
        let stats = runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap();
        let observation = runner.last_observation().cloned();
        drop(runner);
        (injector, stats, observation)
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    let live = loop {
        let snapshot = monitor.snapshot();
        if snapshot
            .held_inputs
            .iter()
            .any(|held| held.input == HeldInput::Key { evdev: 18 })
        {
            break snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "held key never appeared in live snapshot: {snapshot:?}"
        );
        thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(live.active_runs.len(), 1, "{live:?}");
    let active = &live.active_runs[0];
    assert_eq!(active.label, "hold-e");
    assert_eq!(active.binding_key, "binding-hold-e");
    assert_eq!(active.playback, "playOnce");
    assert_eq!(active.planned_ms, 250);
    assert_eq!(active.iteration, 1);
    assert_eq!(active.injected, 1);
    assert_eq!(active.held_inputs, vec![HeldInput::Key { evdev: 18 }]);
    assert!(active.elapsed_ms >= 0.0);
    assert_eq!(live.held_inputs.len(), 1);
    let held = &live.held_inputs[0];
    assert_eq!(held.input, HeldInput::Key { evdev: 18 });
    assert_eq!(held.owner_runs, vec![active.run_id]);
    assert!(!held.intentional);
    assert!(held.held_ms >= 0.0);

    let (injector, stats, observation) = handle.join().unwrap();
    assert_eq!(stats.injected, 2);
    assert_eq!(key_events(&injector.events), vec![(18, true), (18, false)]);
    let after = monitor.snapshot();
    assert!(after.active_runs.is_empty(), "{after:?}");
    assert!(after.held_inputs.is_empty(), "{after:?}");

    let observation = observation.expect("monitored run yields an observation");
    assert_eq!(observation.source, TimingSource::ObservedEngine);
    assert_eq!(observation.boundary, ENGINE_BOUNDARY);
    assert_eq!(observation.planned_ms, 250);
    assert!(observation.elapsed_ms >= 0.0);
    assert_eq!(observation.iterations, 1);
    assert_eq!(observation.injected, 2);
    assert_eq!(observation.skipped, 0);
    assert!(!observation.cancelled);
    assert_eq!(observation.error, None);
    assert!(observation.held_at_end.is_empty());
    assert_eq!(observation.events.len(), 2);
    assert_eq!(observation.events[0].plan_index, Some(0));
    assert_eq!(observation.events[0].planned_offset_ms, Some(0));
    assert_eq!(
        observation.events[0].action,
        InputAction::Key {
            evdev: 18,
            pressed: true
        }
    );
    assert_eq!(observation.events[1].plan_index, Some(2));
    assert_eq!(observation.events[1].planned_offset_ms, Some(250));
    assert!(
        observation.events[1].observed_ms > observation.events[0].observed_ms,
        "{:?}",
        observation.events
    );
    assert_eq!(observation.holds.len(), 1);
    let hold = &observation.holds[0];
    assert_eq!(hold.input, HeldInput::Key { evdev: 18 });
    assert_eq!(hold.press_iteration, 1);
    assert_eq!(hold.release_iteration, 1);
    assert_eq!(hold.planned_hold_ms, Some(250.0));
    assert!(hold.press_ms >= 0.0, "{hold:?}");
    assert!(hold.release_ms > hold.press_ms, "{hold:?}");
    assert!(
        hold.duration_ms >= 220.0,
        "observed hold must wait at least near the 250 ms plan: {hold:?}"
    );
    assert!((hold.release_ms - hold.press_ms - hold.duration_ms).abs() < 0.002);

    let finished = monitor.finished(observation.run_id).unwrap();
    assert_eq!(finished, observation);
    assert_eq!(monitor.recent_finished().len(), 1);
}

#[test]
fn intentional_hold_stays_visible_after_run_finishes_until_released() {
    let monitor = RunMonitor::new();
    let keymap = Keymap::load_embedded().unwrap();
    let mut injector = MockInjector::new();
    let mut wait = RealWait;
    let down = vec![MacroEvent::key(8, true)];
    let tracker = monitor.start_run(run_meta("down-only", PlaybackType::PlayOnce, 0));
    let mut runner = Runner::new(&mut injector, &keymap, &mut wait).with_monitor(tracker);
    runner.execute(&down, &play_once(), &mut |_| false).unwrap();
    let observation = runner.last_observation().cloned().unwrap();
    assert_eq!(observation.held_at_end, vec![HeldInput::Key { evdev: 18 }]);
    assert!(observation.holds.is_empty());

    let after_down = monitor.snapshot();
    assert!(after_down.active_runs.is_empty());
    assert_eq!(after_down.held_inputs.len(), 1);
    assert_eq!(
        after_down.held_inputs[0].input,
        HeldInput::Key { evdev: 18 }
    );
    assert!(after_down.held_inputs[0].intentional);
    assert!(after_down.held_inputs[0].owner_runs.is_empty());

    let up = vec![MacroEvent::key(8, false)];
    let tracker = monitor.start_run(run_meta("release", PlaybackType::PlayOnce, 0));
    let mut runner = Runner::new(&mut injector, &keymap, &mut wait).with_monitor(tracker);
    runner.execute(&up, &play_once(), &mut |_| false).unwrap();
    drop(runner);
    let after_up = monitor.snapshot();
    assert!(after_up.held_inputs.is_empty(), "{after_up:?}");
    assert!(after_up.active_runs.is_empty());
}

#[test]
fn shared_hold_ownership_keeps_remaining_owner_visible_until_last_release() {
    let monitor = RunMonitor::new();
    let now = Instant::now();
    let first = monitor.start_run(run_meta("first", PlaybackType::PlayOnce, 100));
    let second = monitor.start_run(run_meta("second", PlaybackType::PlayOnce, 100));
    let input = HeldInput::Key { evdev: 18 };
    let action = |pressed| InputAction::Key { evdev: 18, pressed };

    first.begin_iteration(1);
    first.record_event(1, 0, 0, now, action(true));
    second.begin_iteration(1);
    second.record_event(1, 0, 0, now, action(true));
    let both = monitor.snapshot();
    assert_eq!(both.held_inputs.len(), 1);
    assert_eq!(
        both.held_inputs[0].owner_runs,
        vec![first.run_id(), second.run_id()]
    );
    assert!(!both.held_inputs[0].intentional);

    second.record_event(1, 1, 0, now, action(false));
    second.finish(Default::default(), None);
    let after_second = monitor.snapshot();
    assert_eq!(after_second.active_runs.len(), 1);
    let held = &after_second.held_inputs[0];
    assert_eq!(held.input, input);
    assert_eq!(held.owner_runs, vec![first.run_id()]);
    assert!(!held.intentional);

    first.finish(Default::default(), None);
    let intentional = monitor.snapshot();
    assert!(intentional.active_runs.is_empty());
    assert_eq!(intentional.held_inputs.len(), 1);
    assert!(intentional.held_inputs[0].intentional);
    assert!(intentional.held_inputs[0].owner_runs.is_empty());

    let release = monitor.start_run(run_meta("release", PlaybackType::PlayOnce, 0));
    release.begin_iteration(1);
    release.record_event(1, 0, 0, now, action(false));
    release.finish(Default::default(), None);
    assert!(monitor.snapshot().held_inputs.is_empty());
}

#[test]
fn clear_held_models_stop_barrier_and_cancel_records_cleanup_release() {
    let monitor = RunMonitor::new();
    let cancel = CancelToken::new();
    let tracker = monitor.start_run(run_meta("long-hold", PlaybackType::PlayOnce, 2000));
    let cancel_worker = cancel.clone();
    let handle = thread::spawn(move || {
        let keymap = Keymap::load_embedded().unwrap();
        let mut injector = MockInjector::new();
        let mut wait = RealWait;
        let mut runner = Runner::new(&mut injector, &keymap, &mut wait)
            .with_cancel(cancel_worker)
            .with_monitor(tracker);
        let events = hold_events(8, 2000);
        let stats = runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap();
        let observation = runner.last_observation().cloned();
        drop(runner);
        (injector, stats, observation)
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = monitor.snapshot();
        if !snapshot.held_inputs.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "held key never appeared");
        thread::sleep(Duration::from_millis(2));
    }
    monitor.clear_held();
    assert!(
        monitor.snapshot().held_inputs.is_empty(),
        "stop barrier clears physical held inputs immediately"
    );
    cancel.cancel();

    let (injector, stats, observation) = handle.join().unwrap();
    assert!(stats.cancelled);
    assert!(monitor.snapshot().held_inputs.is_empty());
    assert!(monitor.snapshot().active_runs.is_empty());
    let observation = observation.expect("cancelled run observation");
    assert!(observation.cancelled);
    assert!(observation.error.is_none());
    assert!(observation.held_at_end.is_empty());
    assert_eq!(observation.holds.len(), 1);
    let cleanup = observation.events.last().unwrap();
    assert_eq!(cleanup.plan_index, None);
    assert_eq!(cleanup.planned_offset_ms, None);
    assert_eq!(
        cleanup.action,
        InputAction::Key {
            evdev: 18,
            pressed: false
        }
    );
    let cleanup_release_ms = observation
        .cleanup_release_ms
        .expect("cleanup release time from run start");
    assert!(cleanup_release_ms >= 0.0);
    assert!(cleanup_release_ms <= observation.elapsed_ms);
    assert_eq!(key_events(&injector.events), vec![(18, true), (18, false)]);
}

#[test]
fn bounded_retention_preserves_totals_and_caps_histories() {
    let monitor = RunMonitor::new();
    let tracker = monitor.start_run(run_meta("long-loop", PlaybackType::PlayOnce, 0));
    tracker.begin_iteration(1);
    let cycles = MAX_RETAINED_HOLDS + 100;
    let mut at = Instant::now();
    for cycle in 0..cycles {
        at += Duration::from_millis(1);
        tracker.record_event(
            1,
            cycle * 2,
            0,
            at,
            InputAction::Key {
                evdev: 18,
                pressed: true,
            },
        );
        at += Duration::from_millis(1);
        tracker.record_event(
            1,
            cycle * 2 + 1,
            0,
            at,
            InputAction::Key {
                evdev: 18,
                pressed: false,
            },
        );
    }
    let expected_events = (cycles * 2) as u64;
    let expected_holds = cycles as u64;
    let observation = tracker
        .finish(
            RunFinish {
                iterations: 1,
                injected: expected_events as u32,
                skipped: 0,
                cancelled: false,
            },
            None,
        )
        .expect("finished observation");
    assert_eq!(observation.events_total, expected_events);
    assert_eq!(observation.holds_total, expected_holds);
    assert_eq!(observation.cleanup_release_ms, None);
    assert_eq!(observation.events.len(), MAX_RETAINED_EVENTS);
    assert_eq!(observation.holds.len(), MAX_RETAINED_HOLDS);
    assert_eq!(observation.events.first().unwrap().sequence, 0);
    assert_eq!(
        observation.events.last().unwrap().sequence,
        MAX_RETAINED_EVENTS - 1
    );
    assert_eq!(observation.injected, expected_events as u32);
    let finished = monitor.finished(observation.run_id).unwrap();
    assert_eq!(finished.events_total, expected_events);
    assert_eq!(finished.holds_total, expected_holds);
    assert_eq!(finished.events.len(), MAX_RETAINED_EVENTS);
    assert_eq!(finished.holds.len(), MAX_RETAINED_HOLDS);
}

#[test]
fn settle_held_keeps_failed_releases_visible_until_later_release() {
    let monitor = RunMonitor::new();
    let now = Instant::now();
    let first = monitor.start_run(run_meta("first", PlaybackType::PlayOnce, 0));
    first.begin_iteration(1);
    first.record_event(
        1,
        0,
        0,
        now,
        InputAction::Key {
            evdev: 18,
            pressed: true,
        },
    );
    monitor.settle_held(&[HeldInput::Key { evdev: 18 }]);
    let retained = monitor.snapshot();
    assert!(retained.active_runs.is_empty(), "{retained:?}");
    assert_eq!(retained.held_inputs.len(), 1);
    assert_eq!(retained.held_inputs[0].input, HeldInput::Key { evdev: 18 });
    assert!(retained.held_inputs[0].intentional);
    assert!(retained.held_inputs[0].owner_runs.is_empty());

    let observation = first
        .finish(
            RunFinish {
                iterations: 1,
                injected: 1,
                skipped: 0,
                cancelled: true,
            },
            None,
        )
        .expect("stopping run still publishes its observation");
    assert!(observation.cancelled);
    let after_finish = monitor.snapshot();
    assert_eq!(after_finish.held_inputs.len(), 1);
    assert!(after_finish.held_inputs[0].intentional);

    let release = monitor.start_run(run_meta("release", PlaybackType::PlayOnce, 0));
    release.begin_iteration(1);
    release.record_event(
        1,
        0,
        0,
        now,
        InputAction::Key {
            evdev: 18,
            pressed: false,
        },
    );
    release.finish(RunFinish::default(), None);
    assert!(monitor.snapshot().held_inputs.is_empty());
}

#[test]
fn runtime_status_write_failure_does_not_block_or_abort_run() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("status-parent");
    let path = parent.join("status.json");
    std::fs::write(&parent, "not a directory").unwrap();
    let monitor = RunMonitor::with_status_file(Some(path.clone()));
    let tracker = monitor.start_run(run_meta("blocked-writer", PlaybackType::PlayOnce, 10));
    tracker.begin_iteration(1);
    let now = Instant::now();
    tracker.record_event(
        1,
        0,
        0,
        now,
        InputAction::Key {
            evdev: 18,
            pressed: true,
        },
    );
    tracker.record_event(
        1,
        1,
        10,
        now + Duration::from_millis(10),
        InputAction::Key {
            evdev: 18,
            pressed: false,
        },
    );
    let observation = tracker
        .finish(
            RunFinish {
                iterations: 1,
                injected: 2,
                skipped: 0,
                cancelled: false,
            },
            None,
        )
        .expect("observation despite writer failure");
    monitor.flush_status();
    assert_eq!(observation.events_total, 2);
    assert_eq!(observation.holds_total, 1);
    assert!(!path.exists());
}

#[test]
fn write_snapshot_rejects_directory_and_symlink_destinations() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_monitor = RunMonitor::with_status_file(Some(tmp.path().to_path_buf()));
    assert!(dir_monitor.write_snapshot().is_err());

    #[cfg(unix)]
    {
        let victim = tmp.path().join("victim.json");
        std::fs::write(&victim, "do not overwrite").unwrap();
        let link = tmp.path().join("status-link.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let link_monitor = RunMonitor::with_status_file(Some(link));
        let error = link_monitor.write_snapshot().unwrap_err();
        assert!(error.to_string().contains("regular file"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&victim).unwrap(),
            "do not overwrite"
        );
    }
}

struct FailingSyncInjector {
    keys: Vec<(i32, bool)>,
    fail_next_sync: bool,
}

impl Injector for FailingSyncInjector {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> anyhow::Result<()> {
        self.keys.push((evdev_code, pressed));
        Ok(())
    }

    fn button(&mut self, _evdev_code: i32, _pressed: bool) -> anyhow::Result<()> {
        Ok(())
    }

    fn wheel(&mut self, _axis: WheelAxis, _delta: i32) -> anyhow::Result<()> {
        Ok(())
    }

    fn sync(&mut self) -> anyhow::Result<()> {
        if self.fail_next_sync {
            self.fail_next_sync = false;
            anyhow::bail!("simulated sync failure");
        }
        Ok(())
    }

    fn describe(&self) -> &str {
        "failing-sync"
    }
}

#[test]
fn error_path_observation_counters_match_recorded_events() {
    let monitor = RunMonitor::new();
    let tracker = monitor.start_run(run_meta("sync-failure", PlaybackType::PlayOnce, 0));
    let keymap = Keymap::load_embedded().unwrap();
    let mut injector = FailingSyncInjector {
        keys: Vec::new(),
        fail_next_sync: true,
    };
    let mut wait = RealWait;
    let events = hold_events(8, 0);
    let mut runner = Runner::new(&mut injector, &keymap, &mut wait).with_monitor(tracker);
    let error = runner
        .execute(&events, &play_once(), &mut |_| false)
        .unwrap_err();
    assert!(error.to_string().contains("simulated sync failure"), "{error}");
    let observation = runner.last_observation().cloned().expect("error observation");
    assert!(observation.error.is_some());
    assert_eq!(observation.iterations, 1);
    assert_eq!(observation.injected, 1);
    assert_eq!(observation.events_total, 2);
    assert_eq!(observation.events[0].iteration, 1);
    assert_eq!(
        observation.events[0].action,
        InputAction::Key {
            evdev: 18,
            pressed: true
        }
    );
    assert_eq!(injector.keys, vec![(18, true), (18, false)]);
}


#[test]
fn actual_stop_barrier_with_failed_release_keeps_stuck_key_and_skips_fake_cleanup() {
    struct FailingReleaseDevice;
    impl Injector for FailingReleaseDevice {
        fn key(&mut self, evdev_code: i32, pressed: bool) -> anyhow::Result<()> {
            if !pressed && evdev_code == 18 {
                anyhow::bail!("simulated release failure");
            }
            Ok(())
        }
        fn button(&mut self, _evdev_code: i32, _pressed: bool) -> anyhow::Result<()> {
            Ok(())
        }
        fn wheel(&mut self, _axis: WheelAxis, _delta: i32) -> anyhow::Result<()> {
            Ok(())
        }
        fn sync(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn describe(&self) -> &str {
            "failing-release"
        }
    }

    let monitor = RunMonitor::new();
    let keymap = Keymap::load_embedded().unwrap();
    let shared = std::sync::Arc::new(SharedInjector::new(Box::new(FailingReleaseDevice)));
    let cancel = CancelToken::new();
    let tracker = monitor.start_run(run_meta("stuck", PlaybackType::PlayOnce, 500));
    let worker_cancel = cancel.clone();
    let worker_shared = std::sync::Arc::clone(&shared);
    let worker_tracker = tracker.clone();
    let handle = thread::spawn(move || {
        let mut injection = worker_shared.run();
        let mut wait = RealWait;
        let mut runner = Runner::new(&mut injection, &keymap, &mut wait)
            .with_cancel(worker_cancel)
            .with_monitor(worker_tracker);
        let events = hold_events(8, 2_000);
        let stats = runner.execute(&events, &play_once(), &mut |_| false).unwrap();
        let observation = runner.last_observation().cloned();
        (stats, observation)
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if !monitor.snapshot().held_inputs.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "press never appeared");
        thread::sleep(Duration::from_millis(2));
    }
    cancel.cancel();
    shared.release_all();
    let remaining: Vec<HeldInput> = shared
        .remaining_held()
        .into_iter()
        .map(HeldInput::from)
        .collect();
    assert_eq!(remaining, vec![HeldInput::Key { evdev: 18 }]);
    monitor.settle_held(&remaining);

    let (stats, observation) = handle.join().unwrap();
    assert!(stats.cancelled);
    let observation = observation.expect("cancelled observation");
    assert_eq!(observation.held_at_end, vec![HeldInput::Key { evdev: 18 }]);
    assert_eq!(observation.events_total, 1, "no cleanup release was emitted");
    assert_eq!(observation.holds_total, 0);
    assert_eq!(observation.events[0].plan_index, Some(0));
    let live = monitor.snapshot();
    assert!(live.active_runs.is_empty());
    assert_eq!(live.held_inputs.len(), 1);
    assert_eq!(live.held_inputs[0].input, HeldInput::Key { evdev: 18 });
    assert!(live.held_inputs[0].intentional);
}

#[test]
fn new_run_cleanup_release_after_failed_barrier_clears_held_key() {
    let monitor = RunMonitor::new();
    let now = Instant::now();
    let first = monitor.start_run(run_meta("first", PlaybackType::PlayOnce, 0));
    first.begin_iteration(1);
    first.record_event(
        1,
        0,
        0,
        now,
        InputAction::Key {
            evdev: 18,
            pressed: true,
        },
    );
    monitor.settle_held(&[HeldInput::Key { evdev: 18 }]);
    first.finish(
        RunFinish {
            iterations: 1,
            injected: 1,
            skipped: 0,
            cancelled: true,
        },
        None,
    );
    assert!(monitor.snapshot().held_inputs[0].intentional);

    let second = monitor.start_run(run_meta("second", PlaybackType::PlayOnce, 0));
    second.begin_iteration(1);
    second.record_event(
        1,
        0,
        0,
        now,
        InputAction::Key {
            evdev: 18,
            pressed: true,
        },
    );
    let held = monitor.snapshot();
    assert_eq!(held.held_inputs[0].owner_runs, vec![second.run_id()]);
    assert!(!held.held_inputs[0].intentional);

    second.record_cleanup_release(1, now, HeldInput::Key { evdev: 18 });
    let observation = second
        .finish(
            RunFinish {
                iterations: 1,
                injected: 1,
                skipped: 0,
                cancelled: true,
            },
            None,
        )
        .expect("second run finishes");
    assert!(observation.held_at_end.is_empty());
    assert_eq!(observation.events_total, 2);
    assert!(monitor.snapshot().held_inputs.is_empty());
}


#[test]
fn stale_cleanup_from_stopping_run_cannot_drop_failed_shared_hold() {
    let monitor = RunMonitor::new();
    let now = Instant::now();
    let first = monitor.start_run(run_meta("first", PlaybackType::PlayOnce, 0));
    let second = monitor.start_run(run_meta("second", PlaybackType::PlayOnce, 0));
    first.begin_iteration(1);
    second.begin_iteration(1);
    for tracker in [&first, &second] {
        tracker.record_event(
            1,
            0,
            0,
            now,
            InputAction::Key {
                evdev: 18,
                pressed: true,
            },
        );
    }
    monitor.settle_held(&[HeldInput::Key { evdev: 18 }]);

    first.record_cleanup_release(1, now, HeldInput::Key { evdev: 18 });
    let live = monitor.snapshot();
    assert!(live.active_runs.is_empty(), "{live:?}");
    assert_eq!(live.held_inputs.len(), 1, "{live:?}");
    assert_eq!(live.held_inputs[0].input, HeldInput::Key { evdev: 18 });
    assert!(live.held_inputs[0].intentional);

    let second_observation = second
        .finish(
            RunFinish {
                iterations: 1,
                injected: 1,
                skipped: 0,
                cancelled: true,
            },
            None,
        )
        .expect("second finishes");
    assert_eq!(
        second_observation.held_at_end,
        vec![HeldInput::Key { evdev: 18 }]
    );
    let first_observation = first
        .finish(
            RunFinish {
                iterations: 1,
                injected: 1,
                skipped: 0,
                cancelled: true,
            },
            None,
        )
        .expect("first finishes");
    assert_eq!(
        first_observation.held_at_end,
        vec![HeldInput::Key { evdev: 18 }]
    );
    assert_eq!(first_observation.events_total, 1);
    assert_eq!(second_observation.events_total, 1);

    let after = monitor.snapshot();
    assert_eq!(after.held_inputs.len(), 1, "{after:?}");
    assert_eq!(after.held_inputs[0].input, HeldInput::Key { evdev: 18 });
    assert!(after.held_inputs[0].intentional);
}

#[test]
fn external_release_clears_failed_marker_and_keeps_stopping_cleanup_observed() {
    let monitor = RunMonitor::new();
    let now = Instant::now();
    let stopping = monitor.start_run(run_meta("stopping", PlaybackType::PlayOnce, 0));
    stopping.begin_iteration(1);
    stopping.record_event(
        1,
        0,
        0,
        now,
        InputAction::Key {
            evdev: 18,
            pressed: true,
        },
    );

    monitor.settle_held(&[HeldInput::Key { evdev: 18 }]);
    let barrier = monitor.snapshot();
    assert_eq!(barrier.held_inputs.len(), 1);
    assert!(barrier.held_inputs[0].intentional);

    monitor.release_inputs(&[HeldInput::Key { evdev: 18 }]);
    assert!(monitor.snapshot().held_inputs.is_empty());

    stopping.record_cleanup_release(
        1,
        now + Duration::from_millis(25),
        HeldInput::Key { evdev: 18 },
    );
    let observation = stopping
        .finish(
            RunFinish {
                iterations: 1,
                injected: 1,
                skipped: 0,
                cancelled: true,
            },
            None,
        )
        .expect("stopping run publishes its observation");
    assert_eq!(observation.events_total, 2);
    assert_eq!(observation.events.len(), 2);
    assert_eq!(
        observation.events[1].action,
        InputAction::Key {
            evdev: 18,
            pressed: false
        }
    );
    assert_eq!(observation.events[1].plan_index, None);
    assert_eq!(observation.holds_total, 1);
    assert_eq!(observation.holds.len(), 1);
    assert_eq!(observation.holds[0].input, HeldInput::Key { evdev: 18 });
    assert_eq!(observation.holds[0].duration_ms, 25.0);
    assert!(observation.held_at_end.is_empty());
}

struct FailOnceDeviceState {
    fail_next_release: bool,
    events: Vec<MockEvent>,
}

struct FailOnceDevice {
    state: std::sync::Arc<std::sync::Mutex<FailOnceDeviceState>>,
}

impl Injector for FailOnceDevice {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> anyhow::Result<()> {
        let mut state = self.state.lock().unwrap();
        if !pressed && evdev_code == 18 && state.fail_next_release {
            state.fail_next_release = false;
            anyhow::bail!("simulated release failure");
        }
        state.events.push(MockEvent::Key {
            code: evdev_code,
            pressed,
        });
        Ok(())
    }

    fn button(&mut self, _evdev_code: i32, _pressed: bool) -> anyhow::Result<()> {
        Ok(())
    }

    fn wheel(&mut self, _axis: WheelAxis, _delta: i32) -> anyhow::Result<()> {
        Ok(())
    }

    fn sync(&mut self) -> anyhow::Result<()> {
        self.state.lock().unwrap().events.push(MockEvent::Sync);
        Ok(())
    }

    fn describe(&self) -> &str {
        "fail-once"
    }
}

#[test]
fn stopping_run_cleanup_is_observed_after_shared_release_clears_failed_hold() {
    let monitor = RunMonitor::new();
    let keymap = Keymap::load_embedded().unwrap();
    let device_state = std::sync::Arc::new(std::sync::Mutex::new(FailOnceDeviceState {
        fail_next_release: true,
        events: Vec::new(),
    }));
    let shared = std::sync::Arc::new(SharedInjector::new(Box::new(FailOnceDevice {
        state: device_state.clone(),
    })));
    let cancel = CancelToken::new();
    let tracker = monitor.start_run(run_meta("stopping", PlaybackType::PlayOnce, 60_000));
    let worker_cancel = cancel.clone();
    let worker_shared = std::sync::Arc::clone(&shared);
    let worker_tracker = tracker.clone();
    let handle = thread::spawn(move || {
        let mut injection = worker_shared.run();
        let mut wait = RealWait;
        let mut runner = Runner::new(&mut injection, &keymap, &mut wait)
            .with_cancel(worker_cancel)
            .with_monitor(worker_tracker);
        let events = hold_events(8, 60_000);
        let stats = runner
            .execute(&events, &play_once(), &mut |_| false)
            .unwrap();
        let observation = runner.last_observation().cloned();
        (stats, observation)
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if !monitor.snapshot().held_inputs.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "press never appeared");
        thread::sleep(Duration::from_millis(2));
    }

    shared.release_all();
    let remaining: Vec<HeldInput> = shared
        .remaining_held()
        .into_iter()
        .map(HeldInput::from)
        .collect();
    assert_eq!(remaining, vec![HeldInput::Key { evdev: 18 }]);
    monitor.settle_held(&remaining);
    assert!(monitor.snapshot().held_inputs[0].intentional);

    let mut later = shared.run();
    later.key(18, true).unwrap();
    later.sync().unwrap();
    later.key(18, false).unwrap();
    later.sync().unwrap();
    monitor.release_inputs(&[HeldInput::Key { evdev: 18 }]);
    assert!(monitor.snapshot().held_inputs.is_empty());
    cancel.cancel();

    let (stats, observation) = handle.join().unwrap();
    assert!(stats.cancelled);
    let observation = observation.expect("cancelled observation");
    let key_events = |events: &[MockEvent]| {
        events
            .iter()
            .filter_map(|event| match event {
                MockEvent::Key { code, pressed } => Some((*code, *pressed)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        key_events(&device_state.lock().unwrap().events),
        vec![(18, true), (18, true), (18, false)],
        "the later run emitted the only physical key-up"
    );
    assert_eq!(observation.events_total, 2);
    assert_eq!(observation.events.len(), 2);
    assert_eq!(
        observation.events[1].action,
        InputAction::Key {
            evdev: 18,
            pressed: false
        }
    );
    assert_eq!(observation.events[1].plan_index, None);
    assert_eq!(observation.holds_total, 1);
    assert_eq!(observation.holds.len(), 1);
    assert_eq!(observation.holds[0].input, HeldInput::Key { evdev: 18 });
    assert!(observation.held_at_end.is_empty());
}

#[test]
fn release_inputs_clears_only_the_released_failed_marker() {
    let monitor = RunMonitor::new();
    let now = Instant::now();
    let stopping = monitor.start_run(run_meta("stopping", PlaybackType::PlayOnce, 0));
    stopping.begin_iteration(1);
    for (index, evdev) in [18, 30].into_iter().enumerate() {
        stopping.record_event(
            1,
            index,
            index as u64,
            now,
            InputAction::Key {
                evdev,
                pressed: true,
            },
        );
    }
    monitor.settle_held(&[HeldInput::Key { evdev: 18 }, HeldInput::Key { evdev: 30 }]);
    monitor.release_inputs(&[HeldInput::Key { evdev: 18 }]);
    let held = monitor.snapshot();
    assert_eq!(held.held_inputs.len(), 1);
    assert_eq!(held.held_inputs[0].input, HeldInput::Key { evdev: 30 });
    assert!(held.held_inputs[0].intentional);

    stopping.record_cleanup_release(
        1,
        now + Duration::from_millis(25),
        HeldInput::Key { evdev: 18 },
    );
    stopping.record_cleanup_release(
        1,
        now + Duration::from_millis(26),
        HeldInput::Key { evdev: 30 },
    );
    let observation = stopping
        .finish(
            RunFinish {
                iterations: 1,
                injected: 2,
                skipped: 0,
                cancelled: true,
            },
            None,
        )
        .expect("stopping run publishes its observation");
    assert_eq!(observation.events_total, 3);
    assert_eq!(observation.events.len(), 3);
    assert_eq!(
        observation
            .events
            .iter()
            .filter(|event| event.plan_index.is_none())
            .map(|event| event.action)
            .collect::<Vec<_>>(),
        vec![InputAction::Key {
            evdev: 18,
            pressed: false
        }]
    );
    assert_eq!(observation.holds_total, 1);
    assert_eq!(observation.holds.len(), 1);
    assert_eq!(observation.holds[0].input, HeldInput::Key { evdev: 18 });
    assert_eq!(observation.held_at_end, vec![HeldInput::Key { evdev: 30 }]);
    let after = monitor.snapshot();
    assert_eq!(after.held_inputs.len(), 1);
    assert_eq!(after.held_inputs[0].input, HeldInput::Key { evdev: 30 });
    assert!(after.held_inputs[0].intentional);
}
