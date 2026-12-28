//! Typed chord and tap-hold trigger semantics, boundaries, repeats, and runtime integration.
use std::process::Command;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use macro_daemon::config::TriggerKey;
use macro_daemon::inject::{Injector, MockEvent, SharedInjector, WheelAxis};
use macro_daemon::keymap::Keymap;
use macro_daemon::preflight;
use macro_daemon::resolver::{TriggerAction, TriggerPlan, TriggerResolver};
use macro_daemon::runtime::{ConfigSource, RuntimeState};
use macro_daemon::trigger::{self, InputSample, TRIGGER_KEYBOARD};
use serde_json::{json, Value};

const HID_A: u16 = 4;
const HID_V: u16 = 25;
const HID_ESC: u16 = 41;
const HID_CAPSLOCK: u16 = 57;
const HID_LEFTCTRL: u16 = 224;
const HID_LEFTSHIFT: u16 = 225;

fn key_obj(hid: u16) -> Value {
    json!({"hidCode": hid, "page": 1, "type": 2})
}

fn with_key_fields(base: &mut Value, hid: u16) {
    base["hidCode"] = json!(hid);
    base["page"] = json!(1);
    base["type"] = json!(2);
}

fn binding_json(id: &str, macro_id: &str, trigger: Value) -> Value {
    json!({
        "type": "customAction",
        "id": id,
        "macro_id": macro_id,
        "trigger_data": trigger,
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    })
}

fn chord_trigger(keys: &[u16], timeout_ms: u32) -> Value {
    json!({
        "kind": "chord",
        "keys": keys.iter().map(|hid| key_obj(*hid)).collect::<Vec<_>>(),
        "timeout_ms": timeout_ms
    })
}

fn tap_hold_binding(id: &str, key: u16, term: u32, tap: Value, hold: Value) -> Value {
    let mut trigger = json!({
        "kind": "tap_hold",
        "tapping_term_ms": term,
        "tap": tap,
        "hold": hold
    });
    with_key_fields(&mut trigger, key);
    json!({
        "type": "customAction",
        "id": id,
        "trigger_data": trigger,
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    })
}

fn profile_json(macros: Value, bindings: Value) -> Value {
    json!({
        "version": 1,
        "profile": {"name": "default", "apps": []},
        "macros": macros,
        "bindings": bindings
    })
}

fn macro_json(id: &str, events: Value) -> Value {
    json!({"id": id, "name": id, "events": events})
}

fn key_events(hid: u16) -> Value {
    json!([
        {"type": 2, "page": 1, "code": hid, "extraData": 1, "timestamp": 0},
        {"type": 2, "page": 1, "code": hid, "extraData": 0, "timestamp": 0}
    ])
}

fn resolver_for(profile: &Value, debounce_ms: u64) -> TriggerResolver {
    let file = preflight::parse_profile(&profile.to_string())
        .unwrap_or_else(|err| panic!("profile should validate: {err:#}"));
    TriggerResolver::new(TriggerPlan::from_profile(Some(&file), debounce_ms))
}

fn sample(hid: u16, pressed: bool) -> InputSample {
    InputSample {
        page: 1,
        hid_code: hid,
        trigger_type: TRIGGER_KEYBOARD,
        pressed,
        direction: 1,
        device: None,
    }
}

fn press(resolver: &mut TriggerResolver, hid: u16, at: u64) -> Vec<TriggerAction> {
    resolver.handle(&sample(hid, true), at)
}

fn release(resolver: &mut TriggerResolver, hid: u16, at: u64) -> Vec<TriggerAction> {
    resolver.handle(&sample(hid, false), at)
}

fn fire(index: usize) -> TriggerAction {
    TriggerAction::FireBinding {
        binding_index: index,
    }
}

fn release_binding(index: usize) -> TriggerAction {
    TriggerAction::ReleaseBinding {
        binding_index: index,
    }
}

fn key_target(hid: u16) -> TriggerKey {
    TriggerKey::key(hid)
}

#[test]
fn chord_fires_in_both_key_orders_without_firing_the_single_key_binding() {
    let profile = profile_json(
        json!([
            macro_json("m-e", key_events(8)),
            macro_json("m-v", key_events(25))
        ]),
        json!([
            binding_json("b-chord", "m-e", chord_trigger(&[HID_LEFTCTRL, HID_V], 50)),
            binding_json("b-v", "m-v", key_obj(HID_V))
        ]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 30), vec![fire(0)]);
    assert_eq!(
        press(&mut resolver, HID_V, 35),
        vec![],
        "repeat while held is ignored"
    );
    assert_eq!(release(&mut resolver, HID_V, 60), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 70), vec![]);
    assert_eq!(resolver.next_deadline_ms(), None);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(
        press(&mut resolver, HID_V, 0),
        vec![],
        "lone V waits for the chord window"
    );
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 20), vec![fire(0)]);
    assert_eq!(
        release(&mut resolver, HID_LEFTCTRL, 40),
        vec![release_binding(0)]
    );
    assert_eq!(release(&mut resolver, HID_V, 50), vec![]);
    assert_eq!(resolver.next_deadline_ms(), None);
}

#[test]
fn chord_window_includes_the_boundary_and_a_late_key_cannot_complete() {
    let profile = profile_json(
        json!([
            macro_json("m-e", key_events(8)),
            macro_json("m-v", key_events(25))
        ]),
        json!([
            binding_json("b-chord", "m-e", chord_trigger(&[HID_LEFTCTRL, HID_V], 50)),
            binding_json("b-v", "m-v", key_obj(HID_V))
        ]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 50), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 60), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 61), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(
        press(&mut resolver, HID_V, 51),
        vec![fire(1)],
        "the chord window expired at 50 ms, so the lone key fires immediately"
    );
    assert_eq!(release(&mut resolver, HID_V, 60), vec![release_binding(1)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 61), vec![]);
}

#[test]
fn lone_chord_keys_never_fire_the_chord_and_deferred_singles_fire_after_the_window() {
    let profile = profile_json(
        json!([
            macro_json("m-e", key_events(8)),
            macro_json("m-v", key_events(25)),
            macro_json("m-ctrl", key_events(29))
        ]),
        json!([
            binding_json("b-chord", "m-e", chord_trigger(&[HID_LEFTCTRL, HID_V], 50)),
            binding_json("b-v", "m-v", key_obj(HID_V)),
            binding_json("b-ctrl", "m-ctrl", key_obj(HID_LEFTCTRL))
        ]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_V, 0), vec![]);
    assert_eq!(resolver.advance(49), vec![]);
    assert_eq!(
        resolver.advance(50),
        vec![],
        "the chord window is still open at 50 ms"
    );
    assert_eq!(resolver.advance(51), vec![fire(1)]);
    assert_eq!(release(&mut resolver, HID_V, 80), vec![release_binding(1)]);
    assert_eq!(resolver.next_deadline_ms(), None);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_V, 0), vec![]);
    assert_eq!(
        release(&mut resolver, HID_V, 20),
        vec![fire(1), release_binding(1)],
        "releasing a deferred lone key before the window fires it as a tap"
    );
    assert_eq!(resolver.advance(200), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(resolver.advance(51), vec![fire(2)]);
    assert_eq!(
        release(&mut resolver, HID_LEFTCTRL, 60),
        vec![release_binding(2)]
    );
}

#[test]
fn releasing_the_first_chord_key_before_the_second_cancels_the_chord() {
    let profile = profile_json(
        json!([macro_json("m-e", key_events(8))]),
        json!([binding_json(
            "b-chord",
            "m-e",
            chord_trigger(&[HID_LEFTCTRL, HID_V], 50)
        )]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 30), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 40), vec![]);
    assert_eq!(resolver.advance(200), vec![]);
    assert_eq!(release(&mut resolver, HID_V, 210), vec![]);
    assert_eq!(resolver.next_deadline_ms(), None);

    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 300), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 320), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 330), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 340), vec![]);
}

#[test]
fn deferred_single_deadline_moves_when_the_earliest_chord_key_releases() {
    let profile = profile_json(
        json!([
            macro_json("m-e", key_events(8)),
            macro_json("m-v", key_events(25))
        ]),
        json!([
            binding_json(
                "b-chord",
                "m-e",
                chord_trigger(&[HID_LEFTCTRL, HID_LEFTSHIFT, HID_V], 100)
            ),
            binding_json("b-v", "m-v", key_obj(HID_V))
        ]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTSHIFT, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 50), vec![]);
    assert_eq!(resolver.next_deadline_ms(), Some(101));
    assert_eq!(release(&mut resolver, HID_LEFTSHIFT, 70), vec![]);
    assert_eq!(
        resolver.next_deadline_ms(),
        Some(151),
        "V is still held from 50 ms, so Ctrl may arrive by 150 ms"
    );
    assert_eq!(resolver.advance(101), vec![]);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 120), vec![]);
    assert_eq!(press(&mut resolver, HID_LEFTSHIFT, 130), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 140), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 145), vec![]);
    assert_eq!(release(&mut resolver, HID_LEFTSHIFT, 150), vec![]);
    assert_eq!(resolver.advance(500), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTSHIFT, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 50), vec![]);
    assert_eq!(release(&mut resolver, HID_LEFTSHIFT, 70), vec![]);
    assert_eq!(resolver.advance(150), vec![]);
    assert_eq!(resolver.advance(151), vec![fire(1)]);
    assert_eq!(release(&mut resolver, HID_V, 160), vec![release_binding(1)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 170), vec![]);
}

#[test]
fn repeated_chord_presses_fire_once_per_activation_and_respect_debounce() {
    let profile = profile_json(
        json!([macro_json("m-e", key_events(8))]),
        json!([binding_json(
            "b-chord",
            "m-e",
            chord_trigger(&[HID_LEFTCTRL, HID_V], 100)
        )]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 10), vec![fire(0)]);
    assert_eq!(press(&mut resolver, HID_V, 15), vec![]);
    assert_eq!(release(&mut resolver, HID_V, 20), vec![release_binding(0)]);
    assert_eq!(press(&mut resolver, HID_V, 30), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 40), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 50), vec![]);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 60), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 70), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 80), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 90), vec![]);

    let mut resolver = resolver_for(&profile, 50);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 10), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 20), vec![release_binding(0)]);
    assert_eq!(
        press(&mut resolver, HID_V, 40),
        vec![],
        "re-fired inside debounce_ms is ignored"
    );
    assert_eq!(release(&mut resolver, HID_V, 45), vec![release_binding(0)]);
    assert_eq!(press(&mut resolver, HID_V, 70), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 80), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 90), vec![]);
}

#[test]
fn overlapping_chords_choose_the_longest_complete_match_and_tie_by_binding_order() {
    let profile = profile_json(
        json!([
            macro_json("m-long", key_events(8)),
            macro_json("m-short", key_events(9)),
            macro_json("m-tie", key_events(10))
        ]),
        json!([
            binding_json(
                "b-long",
                "m-long",
                chord_trigger(&[HID_LEFTCTRL, HID_LEFTSHIFT, HID_V], 100)
            ),
            binding_json(
                "b-short",
                "m-short",
                chord_trigger(&[HID_LEFTCTRL, HID_V], 100)
            ),
            binding_json("b-tie", "m-tie", chord_trigger(&[HID_A, HID_V], 100))
        ]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_LEFTSHIFT, 5), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 10), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 20), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTSHIFT, 30), vec![]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 40), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 10), vec![fire(1)]);
    assert_eq!(
        press(&mut resolver, HID_LEFTSHIFT, 20),
        vec![],
        "extending a still-held fired chord waits until that chord breaks"
    );
    assert_eq!(release(&mut resolver, HID_V, 30), vec![release_binding(1)]);
    assert_eq!(release(&mut resolver, HID_LEFTSHIFT, 40), vec![]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 50), vec![]);

    let tie = profile_json(
        json!([
            macro_json("m-first", key_events(8)),
            macro_json("m-second", key_events(9))
        ]),
        json!([
            binding_json("b-first", "m-first", chord_trigger(&[HID_A, HID_V], 100)),
            binding_json("b-second", "m-second", chord_trigger(&[HID_V, HID_A], 100))
        ]),
    );
    let mut resolver = resolver_for(&tie, 0);
    assert_eq!(press(&mut resolver, HID_V, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_A, 10), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_A, 20), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_V, 30), vec![]);
}

#[test]
fn tap_hold_boundaries_399_taps_and_400_or_401_holds() {
    let profile = profile_json(
        json!([]),
        json!([tap_hold_binding(
            "b-caps",
            HID_CAPSLOCK,
            400,
            key_obj(HID_ESC),
            key_obj(HID_LEFTCTRL)
        )]),
    );

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(resolver.next_deadline_ms(), Some(400));
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 100),
        vec![TriggerAction::TapKey {
            binding_index: 0,
            key: key_target(HID_ESC),
        }]
    );
    assert_eq!(resolver.next_deadline_ms(), None);
    assert_eq!(resolver.advance(1000), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 399),
        vec![TriggerAction::TapKey {
            binding_index: 0,
            key: key_target(HID_ESC),
        }]
    );
    assert_eq!(resolver.advance(1000), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 400),
        vec![
            TriggerAction::HoldKeyDown {
                binding_index: 0,
                key: key_target(HID_LEFTCTRL),
                device: None,
            },
            TriggerAction::HoldKeyUp {
                binding_index: 0,
                key: key_target(HID_LEFTCTRL),
                device: None,
            }
        ],
        "releasing at the threshold is a hold, not a tap"
    );
    assert_eq!(resolver.advance(1000), vec![]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(resolver.advance(399), vec![]);
    assert_eq!(
        resolver.advance(400),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
    assert_eq!(resolver.advance(500), vec![]);
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 500),
        vec![TriggerAction::HoldKeyUp {
            binding_index: 0,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
    assert_eq!(resolver.next_deadline_ms(), None);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(
        resolver.advance(401),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 401),
        vec![TriggerAction::HoldKeyUp {
            binding_index: 0,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
}

#[test]
fn tap_hold_repeats_and_cycles_leave_no_stuck_state() {
    let profile = profile_json(
        json!([]),
        json!([tap_hold_binding(
            "b-caps",
            HID_CAPSLOCK,
            400,
            key_obj(HID_ESC),
            key_obj(HID_LEFTCTRL)
        )]),
    );
    let tap = TriggerAction::TapKey {
        binding_index: 0,
        key: key_target(HID_ESC),
    };
    let hold_down = TriggerAction::HoldKeyDown {
        binding_index: 0,
        key: key_target(HID_LEFTCTRL),
        device: None,
    };
    let hold_up = TriggerAction::HoldKeyUp {
        binding_index: 0,
        key: key_target(HID_LEFTCTRL),
        device: None,
    };

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 100), vec![]);
    assert_eq!(release(&mut resolver, HID_CAPSLOCK, 150), vec![tap.clone()]);
    assert_eq!(release(&mut resolver, HID_CAPSLOCK, 160), vec![]);

    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 200), vec![]);
    assert_eq!(release(&mut resolver, HID_CAPSLOCK, 250), vec![tap.clone()]);

    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 300), vec![]);
    assert_eq!(resolver.advance(700), vec![hold_down.clone()]);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 750), vec![]);
    assert_eq!(resolver.advance(900), vec![]);
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 950),
        vec![hold_up.clone()]
    );

    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 1000), vec![]);
    assert_eq!(release(&mut resolver, HID_CAPSLOCK, 1050), vec![tap]);
    assert_eq!(resolver.next_deadline_ms(), None);
    assert_eq!(release(&mut resolver, HID_CAPSLOCK, 1100), vec![]);
}

#[test]
fn tap_hold_macro_targets_emit_once_and_reset_cleans_up_active_holds() {
    let profile = profile_json(
        json!([
            macro_json("m-esc", key_events(HID_ESC)),
            macro_json(
                "m-hold",
                json!([
                    {"type": 2, "page": 1, "code": HID_LEFTCTRL, "extraData": 1, "timestamp": 0}
                ])
            )
        ]),
        json!([tap_hold_binding(
            "b-caps",
            HID_CAPSLOCK,
            400,
            json!({"macro_id": "m-esc"}),
            json!({"macro_id": "m-hold"})
        )]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 100),
        vec![TriggerAction::TapMacro {
            binding_index: 0,
            macro_id: "m-esc".into(),
        }]
    );
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 200), vec![]);
    assert_eq!(resolver.advance(599), vec![]);
    assert_eq!(
        resolver.advance(600),
        vec![TriggerAction::HoldMacroStart {
            binding_index: 0,
            macro_id: "m-hold".into(),
            device: None,
        }]
    );
    assert_eq!(
        release(&mut resolver, HID_CAPSLOCK, 700),
        vec![TriggerAction::HoldMacroStop {
            binding_index: 0,
            device: None
        }]
    );
    assert_eq!(resolver.advance(1000), vec![]);

    let key_profile = profile_json(
        json!([]),
        json!([tap_hold_binding(
            "b-caps",
            HID_CAPSLOCK,
            400,
            key_obj(HID_ESC),
            key_obj(HID_LEFTCTRL)
        )]),
    );
    let mut resolver = resolver_for(&key_profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(
        resolver.reset(),
        vec![],
        "a pending tap is discarded on reset"
    );
    assert_eq!(release(&mut resolver, HID_CAPSLOCK, 50), vec![]);

    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 100), vec![]);
    assert_eq!(
        resolver.advance(500),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
    assert_eq!(
        resolver.reset(),
        vec![TriggerAction::HoldKeyUp {
            binding_index: 0,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
    assert_eq!(resolver.next_deadline_ms(), None);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_CAPSLOCK, 0), vec![]);
    assert_eq!(
        resolver.advance(400),
        vec![TriggerAction::HoldMacroStart {
            binding_index: 0,
            macro_id: "m-hold".into(),
            device: None,
        }]
    );
    assert_eq!(
        resolver.reset(),
        vec![TriggerAction::HoldMacroStop {
            binding_index: 0,
            device: None
        }]
    );
}

#[test]
fn duplicate_plain_key_bindings_both_fire_and_release_on_one_press() {
    let profile = profile_json(
        json!([
            macro_json("m-a", key_events(8)),
            macro_json("m-b", key_events(9))
        ]),
        json!([
            binding_json("b-a", "m-a", key_obj(HID_A)),
            binding_json("b-b", "m-b", key_obj(HID_A)),
        ]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_A, 0), vec![fire(0), fire(1)]);
    assert_eq!(
        release(&mut resolver, HID_A, 10),
        vec![release_binding(0), release_binding(1)]
    );
}

#[test]
fn duplicate_chord_key_set_later_longer_window_fires_after_earlier_window() {
    let profile = profile_json(
        json!([
            macro_json("m-a", key_events(8)),
            macro_json("m-b", key_events(9))
        ]),
        json!([
            binding_json("b-a", "m-a", chord_trigger(&[HID_LEFTCTRL, HID_V], 100)),
            binding_json("b-b", "m-b", chord_trigger(&[HID_LEFTCTRL, HID_V], 200)),
        ]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 50), vec![fire(0)]);

    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 150), vec![fire(1)]);

    let shorter_later = profile_json(
        json!([
            macro_json("m-a", key_events(8)),
            macro_json("m-b", key_events(9))
        ]),
        json!([
            binding_json("b-a", "m-a", chord_trigger(&[HID_LEFTCTRL, HID_V], 200)),
            binding_json("b-b", "m-b", chord_trigger(&[HID_LEFTCTRL, HID_V], 100)),
        ]),
    );
    let mut resolver = resolver_for(&shorter_later, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 50), vec![fire(0)]);

    let mut resolver = resolver_for(&shorter_later, 0);
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 150), vec![fire(0)]);
}

#[test]
fn nested_chord_fires_when_shorter_window_expires() {
    let profile = profile_json(
        json!([
            macro_json("m-short", key_events(8)),
            macro_json("m-long", key_events(9))
        ]),
        json!([
            binding_json("b-short", "m-short", chord_trigger(&[HID_A, HID_V], 10)),
            binding_json(
                "b-long",
                "m-long",
                chord_trigger(&[HID_A, HID_V, HID_LEFTSHIFT], 100)
            ),
        ]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_A, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_LEFTSHIFT, 5), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 50), vec![fire(1)]);
}

#[test]
fn mouse_type_0_and_13_plain_bindings_fire_together_only_on_type_13_sample() {
    let profile = profile_json(
        json!([
            macro_json("m-a", key_events(8)),
            macro_json("m-b", key_events(9))
        ]),
        json!([
            binding_json(
                "b-mouse",
                "m-a",
                json!({"hidCode": 6, "page": 0, "type": 0, "direction": 1})
            ),
            binding_json(
                "b-extra",
                "m-b",
                json!({"hidCode": 6, "page": 0, "type": 13, "direction": 1})
            ),
        ]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(
        resolver.handle(&mouse_sample(6, true), 0),
        vec![fire(0), fire(1)]
    );
    let mut resolver = resolver_for(&profile, 0);
    let type0 = InputSample {
        page: 0,
        hid_code: 6,
        trigger_type: 0,
        pressed: true,
        direction: 1,
        device: None,
    };
    assert_eq!(resolver.handle(&type0, 0), vec![fire(0)]);
}

#[test]
fn ordinary_keys_fire_immediately_and_wheel_pulses_keep_working() {
    let wheel_trigger = json!({"hidCode": 0, "page": 0, "type": 1, "direction": 1});
    let profile = profile_json(
        json!([
            macro_json("m-e", key_events(8)),
            macro_json("m-a", key_events(4)),
            macro_json("m-v", key_events(25)),
            macro_json(
                "m-wheel",
                json!([
                    {"type": 1, "page": 0, "code": 0, "extraData": 1, "timestamp": 0}
                ])
            )
        ]),
        json!([
            binding_json("b-chord", "m-e", chord_trigger(&[HID_LEFTCTRL, HID_V], 100)),
            binding_json("b-a", "m-a", key_obj(HID_A)),
            binding_json("b-v", "m-v", key_obj(HID_V)),
            binding_json("b-wheel", "m-wheel", wheel_trigger)
        ]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_A, 0), vec![fire(1)]);
    assert_eq!(release(&mut resolver, HID_A, 5), vec![release_binding(1)]);

    let wheel = InputSample {
        page: 0,
        hid_code: 0,
        trigger_type: 1,
        pressed: true,
        direction: 1,
        device: None,
    };
    assert_eq!(
        resolver.handle(&wheel, 10),
        vec![fire(3)],
        "wheel pulses are not held and fire immediately"
    );
    assert_eq!(resolver.advance(1000), vec![]);

    let mut debounced = resolver_for(&profile, 10);
    assert_eq!(press(&mut debounced, HID_A, 0), vec![fire(1)]);
    assert_eq!(release(&mut debounced, HID_A, 1), vec![release_binding(1)]);
    assert_eq!(press(&mut debounced, HID_A, 5), vec![]);
    assert_eq!(
        release(&mut debounced, HID_A, 6),
        vec![release_binding(1)],
        "a release still closes any gate for its binding"
    );
    assert_eq!(press(&mut debounced, HID_A, 10), vec![fire(1)]);
    assert_eq!(release(&mut debounced, HID_A, 11), vec![release_binding(1)]);
}

#[test]
fn runtime_state_compiles_active_plans_and_reloads_trigger_changes_atomically() {
    let tmp = tempfile::tempdir().unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    let daemon_path = tmp.path().join("daemon.json");
    std::fs::write(
        &daemon_path,
        serde_json::to_string_pretty(&json!({
            "devices": [],
            "profiles_dir": profiles.display().to_string(),
            "default_profile": "default",
            "jitter_ms": 0,
            "focus_poll_ms": 500,
            "debounce_ms": 5,
            "grab": false
        }))
        .unwrap(),
    )
    .unwrap();
    let profile_path = profiles.join("default.json");
    let profile_v1 = profile_json(
        json!([macro_json("m-e", key_events(8))]),
        json!([binding_json(
            "b-chord",
            "m-e",
            chord_trigger(&[HID_LEFTCTRL, HID_V], 100)
        )]),
    );
    std::fs::write(
        &profile_path,
        serde_json::to_string_pretty(&profile_v1).unwrap(),
    )
    .unwrap();

    let keymap = Keymap::load_embedded().unwrap();
    let source = ConfigSource::new(Some(daemon_path.clone()), None, vec![]);
    let runtime = RuntimeState::load(&source, &keymap, None).expect("valid initial profile");
    assert!(runtime.matching_bindings(&sample(HID_V, true)).is_empty());
    let mut resolver = TriggerResolver::new(runtime.trigger_plan());
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(press(&mut resolver, HID_V, 25), vec![fire(0)]);
    assert_eq!(release(&mut resolver, HID_V, 30), vec![release_binding(0)]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 31), vec![]);

    let profile_v2 = profile_json(
        json!([macro_json("m-e", key_events(8))]),
        json!([binding_json(
            "b-chord",
            "m-e",
            chord_trigger(&[HID_LEFTCTRL, HID_V], 10)
        )]),
    );
    std::fs::write(
        &profile_path,
        serde_json::to_string_pretty(&profile_v2).unwrap(),
    )
    .unwrap();
    let outcome = runtime
        .reload(&source, &keymap, None)
        .expect("valid chord reload");
    let reloaded = outcome.state;
    let mut resolver = TriggerResolver::new(reloaded.trigger_plan());
    assert_eq!(press(&mut resolver, HID_LEFTCTRL, 0), vec![]);
    assert_eq!(
        press(&mut resolver, HID_V, 25),
        vec![],
        "reloaded chord timeout is 10 ms"
    );
    assert_eq!(release(&mut resolver, HID_V, 30), vec![]);
    assert_eq!(release(&mut resolver, HID_LEFTCTRL, 31), vec![]);

    let profile_bad = profile_json(
        json!([]),
        json!([binding_json(
            "b-chord",
            "m-missing",
            chord_trigger(&[HID_LEFTCTRL, HID_V], 50)
        )]),
    );
    std::fs::write(
        &profile_path,
        serde_json::to_string_pretty(&profile_bad).unwrap(),
    )
    .unwrap();
    let error = runtime.reload(&source, &keymap, None).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("bindings[0].macro_id"), "{text}");
    assert!(text.contains("m-missing"), "{text}");
}

#[derive(Clone)]
struct RecordingInjector {
    events: Arc<Mutex<Vec<MockEvent>>>,
}

impl RecordingInjector {
    fn new() -> (Self, Arc<Mutex<Vec<MockEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                events: events.clone(),
            },
            events,
        )
    }
}

impl Injector for RecordingInjector {
    fn key(&mut self, code: i32, pressed: bool) -> Result<()> {
        self.events
            .lock()
            .unwrap()
            .push(MockEvent::Key { code, pressed });
        Ok(())
    }

    fn button(&mut self, code: i32, pressed: bool) -> Result<()> {
        self.events
            .lock()
            .unwrap()
            .push(MockEvent::Button { code, pressed });
        Ok(())
    }

    fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
        self.events
            .lock()
            .unwrap()
            .push(MockEvent::Wheel { axis, delta });
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.events.lock().unwrap().push(MockEvent::Sync);
        Ok(())
    }

    fn describe(&self) -> &str {
        "recording"
    }
}

#[test]
fn key_targets_inject_through_the_shared_device_and_release_cleanly() {
    let keymap = Keymap::load_embedded().unwrap();
    let esc = keymap.lookup(1, HID_ESC).unwrap().evdev;
    let ctrl = keymap.lookup(1, HID_LEFTCTRL).unwrap().evdev;
    let profile = profile_json(
        json!([]),
        json!([tap_hold_binding(
            "b-caps",
            HID_CAPSLOCK,
            400,
            key_obj(HID_ESC),
            key_obj(HID_LEFTCTRL)
        )]),
    );
    let (recorder, events) = RecordingInjector::new();
    let injector = Arc::new(SharedInjector::new(Box::new(recorder)));
    let mut resolver = resolver_for(&profile, 0);

    press(&mut resolver, HID_CAPSLOCK, 0);
    for action in release(&mut resolver, HID_CAPSLOCK, 100) {
        if let TriggerAction::TapKey { key, .. } = action {
            assert!(trigger::emit_key_target(&injector, &keymap, &key, true));
            assert!(trigger::emit_key_target(&injector, &keymap, &key, false));
        } else {
            panic!("expected tap action, got {action:?}");
        }
    }
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            MockEvent::Key {
                code: esc,
                pressed: true
            },
            MockEvent::Sync,
            MockEvent::Key {
                code: esc,
                pressed: false
            },
            MockEvent::Sync
        ]
    );

    events.lock().unwrap().clear();
    press(&mut resolver, HID_CAPSLOCK, 200);
    for action in resolver.advance(600) {
        if let TriggerAction::HoldKeyDown { key, .. } = action {
            assert!(trigger::emit_key_target(&injector, &keymap, &key, true));
        } else {
            panic!("expected hold down, got {action:?}");
        }
    }
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            MockEvent::Key {
                code: ctrl,
                pressed: true
            },
            MockEvent::Sync
        ]
    );
    for action in release(&mut resolver, HID_CAPSLOCK, 700) {
        if let TriggerAction::HoldKeyUp { key, .. } = action {
            assert!(trigger::emit_key_target(&injector, &keymap, &key, false));
        } else {
            panic!("expected hold up, got {action:?}");
        }
    }
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            MockEvent::Key {
                code: ctrl,
                pressed: true
            },
            MockEvent::Sync,
            MockEvent::Key {
                code: ctrl,
                pressed: false
            },
            MockEvent::Sync
        ]
    );
}

fn mouse_sample(button: u16, pressed: bool) -> InputSample {
    InputSample {
        page: 0,
        hid_code: button,
        trigger_type: 13,
        pressed,
        direction: 1,
        device: None,
    }
}

#[test]
fn mouse_button_chords_and_tap_hold_match_type_13_samples() {
    let mut tap = tap_hold_binding(
        "b-mouse-tap",
        7,
        100,
        key_obj(HID_ESC),
        key_obj(HID_LEFTCTRL),
    );
    tap["trigger_data"]["page"] = json!(0);
    tap["trigger_data"]["type"] = json!(0);
    let chord = json!({
        "kind": "chord",
        "keys": [
            {"hidCode": HID_A, "page": 1, "type": 2},
            {"hidCode": 6, "page": 0, "type": 0}
        ],
        "timeout_ms": 50
    });
    let profile = profile_json(
        json!([
            macro_json("m-chord", key_events(8)),
            macro_json("m-tap", key_events(9))
        ]),
        json!([binding_json("b-chord", "m-chord", chord), tap]),
    );
    let mut resolver = resolver_for(&profile, 0);
    assert_eq!(press(&mut resolver, HID_A, 0), vec![]);
    assert_eq!(resolver.handle(&mouse_sample(6, true), 10), vec![fire(0)]);
    assert_eq!(
        resolver.handle(&mouse_sample(6, false), 20),
        vec![release_binding(0)]
    );
    assert_eq!(release(&mut resolver, HID_A, 25), vec![]);

    assert_eq!(resolver.handle(&mouse_sample(7, true), 100), vec![]);
    assert_eq!(
        resolver.handle(&mouse_sample(7, false), 150),
        vec![TriggerAction::TapKey {
            binding_index: 1,
            key: key_target(HID_ESC),
        }]
    );
    assert_eq!(resolver.handle(&mouse_sample(7, true), 200), vec![]);
    assert_eq!(
        resolver.advance(300),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 1,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
    assert_eq!(
        resolver.handle(&mouse_sample(7, false), 320),
        vec![TriggerAction::HoldKeyUp {
            binding_index: 1,
            key: key_target(HID_LEFTCTRL),
            device: None,
        }]
    );
}

#[test]
fn mouse_button_targets_inject_press_release_and_sync() {
    let keymap = Keymap::load_embedded().unwrap();
    let target = TriggerKey {
        hid_code: 1,
        page: 0,
        trigger_type: 0,
        direction: 1,
    };
    let button = macro_daemon::keymap::mouse_button_code(1).unwrap();
    let (recorder, events) = RecordingInjector::new();
    let injector = Arc::new(SharedInjector::new(Box::new(recorder)));
    assert!(trigger::emit_key_target(&injector, &keymap, &target, true));
    assert!(trigger::emit_key_target(&injector, &keymap, &target, false));
    assert_eq!(
        *events.lock().unwrap(),
        vec![
            MockEvent::Button {
                code: button,
                pressed: true
            },
            MockEvent::Sync,
            MockEvent::Button {
                code: button,
                pressed: false
            },
            MockEvent::Sync
        ]
    );
}

#[test]
fn trace_shows_tap_hold_target_macro_playback_as_play_once() {
    let tmp = tempfile::tempdir().unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    let profile = profile_json(
        json!([macro_json("m-hold", key_events(HID_ESC))]),
        json!([{
            "type": "customAction",
            "id": "b-caps",
            "trigger_data": {
                "kind": "tap_hold",
                "hidCode": HID_CAPSLOCK,
                "page": 1,
                "type": 2,
                "tapping_term_ms": 400,
                "tap": {"macro_id": "m-hold"},
                "hold": {"macro_id": "m-hold"}
            },
            "playback_options_data": {"type": 1, "num_repeat": 3, "repeat_delay": 15}
        }]),
    );
    std::fs::write(profiles.join("default.json"), profile.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .arg("--profiles")
        .arg(&profiles)
        .arg("--trace")
        .arg("default:m-hold")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "trace failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("playback: playOnce"), "{text}");
    assert!(text.contains("runs=1"), "{text}");
    assert!(!text.contains("runs=3"), "{text}");
}
