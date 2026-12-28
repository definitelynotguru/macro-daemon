//! Pure checks for the opt-in Chromium receiver example. No browser launches here.

use macro_daemon::clock::FakeWait;
use macro_daemon::config::{PlaybackOptions, PlaybackType};
use macro_daemon::engine::Runner;
use macro_daemon::inject::{MockEvent, MockInjector};
use macro_daemon::keymap::Keymap;

use macro_e2e::browser::{
    browser_key_for_evdev, e_hold_events, observed_holds, score_holds, summarize_holds,
    BridgeTiming, BrowserKeyEvent, EVDEV_KEY_E, HID_KEY_E, HOLD_TOLERANCE_MS,
};

fn dom_event(event_type: &str, code: &str, key: &str, time_stamp: f64) -> BrowserKeyEvent {
    BrowserKeyEvent {
        event_type: event_type.to_string(),
        key: key.to_string(),
        code: code.to_string(),
        repeat: false,
        is_trusted: true,
        time_stamp,
    }
}

fn timing(engine_hold_ms: f64) -> BridgeTiming {
    BridgeTiming {
        engine_hold_ms,
        press_command_ms: 0.4,
        release_command_ms: 0.3,
    }
}

#[test]
fn key_e_hold_events_flow_through_engine_as_evdev_18() {
    let keymap = Keymap::load_embedded().unwrap();
    assert_eq!(
        keymap.lookup(1, HID_KEY_E).map(|key| key.evdev),
        Some(EVDEV_KEY_E)
    );
    let mut mock = MockInjector::new();
    let mut wait = FakeWait::default();
    let mut runner = Runner::new(&mut mock, &keymap, &mut wait);
    runner
        .execute(
            &e_hold_events(400),
            &PlaybackOptions {
                playback_type: PlaybackType::PlayOnce,
                ..PlaybackOptions::default()
            },
            &mut |_| true,
        )
        .unwrap();
    let keys: Vec<(i32, bool)> = mock
        .events
        .iter()
        .filter_map(|event| match event {
            MockEvent::Key { code, pressed } => Some((*code, *pressed)),
            _ => None,
        })
        .collect();
    assert_eq!(keys, vec![(EVDEV_KEY_E, true), (EVDEV_KEY_E, false)]);

    let browser_key = browser_key_for_evdev(EVDEV_KEY_E).expect("KEY_E maps to KeyE");
    assert_eq!(browser_key.key, "e");
    assert_eq!(browser_key.code, "KeyE");
    assert_eq!(browser_key.windows_virtual_key_code, 69);
    assert!(
        browser_key_for_evdev(30).is_none(),
        "KEY_A must not be forwarded as E"
    );
}

#[test]
fn observed_holds_pair_keydown_and_keyup_timestamps() {
    let events = vec![
        dom_event("keydown", "KeyE", "e", 100.0),
        dom_event("keyup", "KeyE", "e", 500.25),
        dom_event("keydown", "KeyE", "e", 600.0),
        dom_event("keyup", "KeyE", "e", 1001.0),
    ];
    let holds = observed_holds(&events, 2).unwrap();
    assert_eq!(holds, vec![400.25, 401.0]);
}

#[test]
fn observed_holds_rejects_malformed_sequences() {
    let good_down = dom_event("keydown", "KeyE", "e", 100.0);
    let good_up = dom_event("keyup", "KeyE", "e", 500.0);

    let missing_release = vec![good_down.clone()];
    assert!(observed_holds(&missing_release, 1)
        .unwrap_err()
        .to_string()
        .contains("expected 2 KeyE events"));

    let extra_pair = vec![
        good_down.clone(),
        good_up.clone(),
        good_down.clone(),
        good_up.clone(),
    ];
    assert!(observed_holds(&extra_pair, 1).is_err());

    let mut wrong_code = good_down.clone();
    wrong_code.code = "KeyA".to_string();
    assert!(observed_holds(&[wrong_code, good_up.clone()], 1)
        .unwrap_err()
        .to_string()
        .contains("expected code KeyE"));

    let mut wrong_order = good_down.clone();
    wrong_order.event_type = "keyup".to_string();
    assert!(observed_holds(&[wrong_order, good_up.clone()], 1)
        .unwrap_err()
        .to_string()
        .contains("expected keydown"));

    let mut untrusted = good_up.clone();
    untrusted.is_trusted = false;
    assert!(observed_holds(&[good_down.clone(), untrusted], 1)
        .unwrap_err()
        .to_string()
        .contains("isTrusted=false"));

    let mut repeated = good_up.clone();
    repeated.repeat = true;
    assert!(observed_holds(&[good_down.clone(), repeated], 1)
        .unwrap_err()
        .to_string()
        .contains("repeat=true"));

    let mut backwards = good_up.clone();
    backwards.time_stamp = 99.0;
    assert!(observed_holds(&[good_down.clone(), backwards], 1).is_err());

    let non_monotonic = vec![
        dom_event("keydown", "KeyE", "e", 100.0),
        dom_event("keyup", "KeyE", "e", 500.0),
        dom_event("keydown", "KeyE", "e", 450.0),
        dom_event("keyup", "KeyE", "e", 850.0),
    ];
    assert!(observed_holds(&non_monotonic, 2)
        .unwrap_err()
        .to_string()
        .contains("not monotonic"));
}

#[test]
fn score_holds_reports_error_bridge_delta_and_tolerance() {
    let timings = vec![timing(400.1), timing(399.8), timing(400.0)];
    let observed = vec![400.3, 392.0, 408.0];
    let scored = score_holds(400.0, HOLD_TOLERANCE_MS, &timings, &observed).unwrap();
    assert_eq!(scored.len(), 3);
    assert_eq!(scored[0].index, 0);
    assert_eq!(scored[0].browser_hold_ms, 400.3);
    assert_eq!(scored[0].error_ms, 0.3);
    assert_eq!(scored[0].abs_error_ms, 0.3);
    assert_eq!(scored[0].bridge_delta_ms, 0.2);
    assert!(scored[0].within_tolerance);
    assert_eq!(scored[1].error_ms, -8.0);
    assert!(scored[1].within_tolerance);
    assert_eq!(scored[2].error_ms, 8.0);
    assert!(scored[2].within_tolerance);
    assert_eq!(scored[0].press_command_ms, 0.4);
    assert_eq!(scored[0].release_command_ms, 0.3);

    let outside = score_holds(400.0, HOLD_TOLERANCE_MS, &[timing(400.0)], &[389.5]).unwrap();
    assert!(!outside[0].within_tolerance);
    assert_eq!(outside[0].abs_error_ms, 10.5);

    assert!(score_holds(400.0, HOLD_TOLERANCE_MS, &timings, &[400.0]).is_err());
    assert!(score_holds(400.0, HOLD_TOLERANCE_MS, &[], &[]).is_err());
}

#[test]
fn summary_reports_distribution_and_tolerance_count() {
    let timings: Vec<BridgeTiming> = (0..30).map(|i| timing(400.0 + f64::from(i % 3))).collect();
    let mut observed: Vec<f64> = (0..30).map(|i| 400.0 + f64::from(i % 5) * 0.25).collect();
    observed[0] = 380.0;
    observed[1] = 415.0;
    let scored = score_holds(400.0, HOLD_TOLERANCE_MS, &timings, &observed).unwrap();
    let cold = &scored[..1];
    let warm = &scored[1..];
    let cold_summary = summarize_holds(cold);
    let warm_summary = summarize_holds(warm);

    assert_eq!(cold_summary.count, 1);
    assert_eq!(cold_summary.within_tolerance, 0);
    assert_eq!(cold_summary.browser_hold_ms.median, 380.0);

    assert_eq!(warm_summary.count, 29);
    assert_eq!(warm_summary.within_tolerance, 28);
    assert_eq!(warm_summary.error_ms.min, 0.0);
    assert_eq!(warm_summary.error_ms.max, 15.0);
    assert_eq!(warm_summary.browser_hold_ms.min, 400.0);
    assert_eq!(warm_summary.browser_hold_ms.max, 415.0);
    assert_eq!(warm_summary.engine_hold_ms.min, 400.0);
    assert_eq!(warm_summary.engine_hold_ms.max, 402.0);
}

#[test]
fn delayed_first_press_shortens_only_the_browser_receiver_hold() {
    let engine_hold = 400.0;
    let normal = macro_daemon::diagnostics::ReceiverDelivery {
        press_ms: 0.1,
        release_ms: 0.1,
    };
    let delayed = macro_daemon::diagnostics::ReceiverDelivery {
        press_ms: 25.1,
        release_ms: 0.1,
    };
    let normal_hold = macro_daemon::diagnostics::project_receiver_hold_ms(engine_hold, normal);
    let delayed_hold = macro_daemon::diagnostics::project_receiver_hold_ms(engine_hold, delayed);
    assert!((normal_hold - 400.0).abs() < 1e-9, "{normal_hold}");
    assert!((delayed_hold - 375.0).abs() < 1e-9, "{delayed_hold}");

    let scored = score_holds(
        400.0,
        HOLD_TOLERANCE_MS,
        &[timing(engine_hold)],
        &[delayed_hold],
    )
    .unwrap();
    assert_eq!(scored[0].engine_hold_ms, 400.0);
    assert_eq!(scored[0].browser_hold_ms, 375.0);
    assert_eq!(scored[0].bridge_delta_ms, -25.0);
    assert!(!scored[0].within_tolerance);
}

#[test]
fn receiver_page_uses_event_timestamps_and_no_page_timer() {
    let html = include_str!("../examples/browser-hold.html");
    for needle in ["keydown", "keyup", "timeStamp", "KeyE", "__browserHold"] {
        assert!(html.contains(needle), "receiver page lacks {needle}");
    }
    for forbidden in [
        "setTimeout",
        "setInterval",
        "requestAnimationFrame",
        "performance.now",
        "Date.now",
    ] {
        assert!(
            !html.contains(forbidden),
            "receiver page must not use a page timer: found {forbidden}"
        );
    }
}
