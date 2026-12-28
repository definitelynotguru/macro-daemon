//! Opt-in device-scoped bindings: stable identity matching, global shadowing, validation, and
//! simulated two-device trigger resolution.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use macro_daemon::config::{DeviceIdentity, DeviceSelector, TriggerKey};
use macro_daemon::keymap::Keymap;
use macro_daemon::preflight;
use macro_daemon::resolver::{TriggerAction, TriggerPlan, TriggerResolver};
use macro_daemon::runtime::{ConfigSource, RuntimeState};
use macro_daemon::trigger::{self, InputSample, TRIGGER_EXTRA_BUTTON, TRIGGER_KEYBOARD};
use serde_json::{json, Value};

const HID_V: u16 = 25;
const HID_A: u16 = 4;
const HID_LEFTCTRL: u16 = 224;
const HID_CAPSLOCK: u16 = 57;

fn keyboard_identity(name: &str, phys: &str) -> DeviceIdentity {
    DeviceIdentity {
        name: name.to_string(),
        uniq: None,
        phys: Some(phys.to_string()),
        vendor: 0x046d,
        product: 0xc31c,
    }
}

fn device_a() -> DeviceIdentity {
    keyboard_identity("Keyboard A", "usb-0000:00:14.0-1/input0")
}

fn device_b() -> DeviceIdentity {
    keyboard_identity("Keyboard B", "usb-0000:00:14.0-2/input0")
}

fn device_c() -> DeviceIdentity {
    keyboard_identity("Keyboard C", "usb-0000:00:14.0-3/input0")
}

fn key_obj(hid: u16) -> Value {
    json!({"hidCode": hid, "page": 1, "type": 2})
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

fn binding_json(id: &str, macro_id: &str, trigger: Value) -> Value {
    json!({
        "type": "customAction",
        "id": id,
        "macro_id": macro_id,
        "trigger_data": trigger,
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    })
}

fn with_device(mut binding: Value, device: Value) -> Value {
    binding["device"] = device;
    binding
}

fn profile_json(macros: Value, bindings: Value) -> Value {
    json!({
        "version": 1,
        "profile": {"name": "default", "apps": []},
        "macros": macros,
        "bindings": bindings
    })
}

fn sample_on(device: Option<&DeviceIdentity>, hid: u16, pressed: bool) -> InputSample {
    InputSample {
        page: 1,
        hid_code: hid,
        trigger_type: TRIGGER_KEYBOARD,
        pressed,
        direction: 1,
        device: device.cloned(),
    }
}

fn mouse_sample_on(device: &DeviceIdentity, button: u16, pressed: bool) -> InputSample {
    InputSample {
        page: 0,
        hid_code: button,
        trigger_type: TRIGGER_EXTRA_BUTTON,
        pressed,
        direction: 1,
        device: Some(device.clone()),
    }
}

fn resolver_for(profile: &Value) -> TriggerResolver {
    let file = preflight::parse_profile(&profile.to_string())
        .unwrap_or_else(|err| panic!("profile should validate: {err:#}"));
    TriggerResolver::new(TriggerPlan::from_profile(Some(&file), 0))
}

fn validation_warnings(profile: &Value) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let profiles_dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles_dir).unwrap();
    let config_path = tmp.path().join("daemon.json");
    std::fs::write(
        &config_path,
        serde_json::to_string(&json!({
            "devices": [],
            "profiles_dir": profiles_dir.display().to_string(),
            "default_profile": "default"
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        profiles_dir.join("default.json"),
        serde_json::to_string_pretty(profile).unwrap(),
    )
    .unwrap();
    let keymap = Keymap::load_embedded().unwrap();
    let source = ConfigSource::new(Some(config_path), None, vec![]);
    RuntimeState::load(&source, &keymap, None)
        .unwrap()
        .warnings
        .iter()
        .map(ToString::to_string)
        .collect()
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

fn device_binding_profile() -> Value {
    let bindings = json!([
        binding_json("b-global", "m-global", key_obj(HID_V)),
        with_device(
            binding_json("b-a", "m-a", key_obj(HID_V)),
            json!("Keyboard A")
        ),
        with_device(
            binding_json("b-b", "m-b", key_obj(HID_V)),
            json!({"name": "Keyboard B", "phys": "usb-0000:00:14.0-2/input0"})
        )
    ]);
    profile_json(
        json!([
            macro_json("m-global", key_events(8)),
            macro_json("m-a", key_events(4)),
            macro_json("m-b", key_events(5))
        ]),
        bindings,
    )
}

#[test]
fn device_scoped_plain_bindings_shadow_global_per_device() {
    let profile = device_binding_profile();
    let mut resolver = resolver_for(&profile);

    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, true), 0),
        vec![fire(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, false), 5),
        vec![release_binding(1)]
    );

    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, true), 10),
        vec![fire(2)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, false), 15),
        vec![release_binding(2)]
    );

    assert_eq!(
        resolver.handle(&sample_on(Some(&device_c()), HID_V, true), 20),
        vec![fire(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_c()), HID_V, false), 25),
        vec![release_binding(0)]
    );

    // Same name as Keyboard B but plugged into another port does not satisfy the phys field.
    let other_port = keyboard_identity("Keyboard B", "usb-0000:00:14.0-9/input0");
    assert_eq!(
        resolver.handle(&sample_on(Some(&other_port), HID_V, true), 30),
        vec![fire(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&other_port), HID_V, false), 35),
        vec![release_binding(0)]
    );

    // Samples without device identity only reach global bindings.
    assert_eq!(
        resolver.handle(&sample_on(None, HID_V, true), 40),
        vec![fire(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(None, HID_V, false), 45),
        vec![release_binding(0)]
    );

    // Pressing the same key on two keyboards at once keeps independent held state and gates.
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, true), 100),
        vec![fire(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, true), 105),
        vec![fire(2)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, false), 110),
        vec![release_binding(2)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, false), 115),
        vec![release_binding(1)]
    );

    let file = preflight::parse_profile(&profile.to_string()).unwrap();
    let serialized = serde_json::to_string(&file).unwrap();
    assert!(
        serialized.contains(r#""device":"Keyboard A""#),
        "{serialized}"
    );
    let roundtrip: Value = serde_json::from_str(&serialized).unwrap();
    assert!(roundtrip["bindings"][0].get("device").is_none());
    assert_eq!(roundtrip["bindings"][1]["device"], json!("Keyboard A"));
    assert_eq!(
        roundtrip["bindings"][2]["device"],
        json!({"name": "Keyboard B", "phys": "usb-0000:00:14.0-2/input0"})
    );
    let reparsed = preflight::parse_profile(&serialized).unwrap();
    assert_eq!(reparsed.bindings, file.bindings);
}

#[test]
fn runtime_matching_bindings_is_device_aware_and_shadows_global() {
    let tmp = tempfile::tempdir().unwrap();
    let profiles_dir = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles_dir).unwrap();
    let daemon_path = tmp.path().join("daemon.json");
    std::fs::write(
        &daemon_path,
        serde_json::to_string_pretty(&json!({
            "devices": [],
            "profiles_dir": profiles_dir.display().to_string(),
            "default_profile": "default",
            "jitter_ms": 0,
            "focus_poll_ms": 500,
            "debounce_ms": 5,
            "grab": false
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        profiles_dir.join("default.json"),
        serde_json::to_string_pretty(&device_binding_profile()).unwrap(),
    )
    .unwrap();
    let keymap = Keymap::load_embedded().unwrap();
    let source = ConfigSource::new(Some(daemon_path), None, vec![]);
    let runtime = RuntimeState::load(&source, &keymap, None).unwrap();

    let a = runtime.matching_bindings(&sample_on(Some(&device_a()), HID_V, true));
    assert_eq!(a.len(), 1);
    assert_eq!(a[0].binding.id.as_deref(), Some("b-a"));
    let b = runtime.matching_bindings(&sample_on(Some(&device_b()), HID_V, true));
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].binding.id.as_deref(), Some("b-b"));
    let c = runtime.matching_bindings(&sample_on(Some(&device_c()), HID_V, true));
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].binding.id.as_deref(), Some("b-global"));
    assert!(runtime
        .matching_bindings(&sample_on(Some(&device_a()), HID_A, true))
        .is_empty());
}

#[test]
fn uniq_selector_distinguishes_same_model_keyboards() {
    let mut a = keyboard_identity("USB Keyboard", "usb-0000:00:14.0-1/input0");
    a.uniq = Some("serial-aaa".into());
    let mut b = keyboard_identity("USB Keyboard", "usb-0000:00:14.0-2/input0");
    b.uniq = Some("serial-bbb".into());
    let profile = profile_json(
        json!([
            macro_json("m-a", key_events(8)),
            macro_json("m-b", key_events(9))
        ]),
        json!([
            with_device(
                binding_json("b-a", "m-a", key_obj(HID_V)),
                json!({"uniq": "serial-aaa"})
            ),
            with_device(
                binding_json("b-b", "m-b", key_obj(HID_V)),
                json!({"uniq": "serial-bbb"})
            )
        ]),
    );
    let mut resolver = resolver_for(&profile);
    assert_eq!(
        resolver.handle(&sample_on(Some(&a), HID_V, true), 0),
        vec![fire(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&a), HID_V, false), 5),
        vec![release_binding(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&b), HID_V, true), 10),
        vec![fire(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&b), HID_V, false), 15),
        vec![release_binding(1)]
    );
    let other = keyboard_identity("Other Keyboard", "usb-0000:00:14.0-3/input0");
    assert!(resolver
        .handle(&sample_on(Some(&other), HID_V, true), 20)
        .is_empty());
}

#[test]
fn device_qualifier_validation_rejects_malformed_and_event_paths() {
    let valid_cases = [
        json!("Keyboard A"),
        json!({"name": "Keyboard A"}),
        json!({"vendor": 0x046d}),
        json!({"vendor": 0x046d, "product": 0xc31c}),
        json!({"phys": "usb-0000:00:14.0-1/input0"}),
        json!({"name": "Keyboard A", "uniq": "serial-aaa"}),
    ];
    for selector in valid_cases {
        let mut profile = device_binding_profile();
        profile["bindings"][1] =
            with_device(binding_json("b-a", "m-a", key_obj(HID_V)), selector.clone());
        let file = preflight::parse_profile(&profile.to_string())
            .unwrap_or_else(|err| panic!("selector {selector} should validate: {err:#}"));
        assert!(file.bindings[1].device.is_some());
    }

    let invalid_cases: Vec<(Value, &str)> = vec![
        (json!(""), "must not be empty"),
        (json!("   "), "must not be empty"),
        (json!("/dev/input/event10"), "must not be a /dev/input path"),
        (json!("/dev/input"), "must not be a /dev/input path"),
        (
            json!({"name": "Keyboard\tA"}),
            "must not contain control characters",
        ),
        (json!({"name": ""}), "must not be empty"),
        (json!({"name": 7}), "must be a non-empty string"),
        (
            json!({"phys": "/dev/input/by-id/usb-Keyboard"} ),
            "must not be a /dev/input path",
        ),
        (json!({"vendor": 70000}), "must be an integer 0..=65535"),
        (json!({"product": "0xc31c"}), "must be an integer 0..=65535"),
        (
            json!({}),
            "must set at least one of name, uniq, phys, vendor, product",
        ),
        (
            json!({"name": "Keyboard A", "extra": true}),
            "unknown field `extra`",
        ),
        (json!(42), "must be a string or object"),
        (json!(null), "must be a string or object"),
    ];
    for (selector, needle) in invalid_cases {
        let mut profile = device_binding_profile();
        profile["bindings"][1] =
            with_device(binding_json("b-a", "m-a", key_obj(HID_V)), selector.clone());
        let err = preflight::parse_profile(&profile.to_string())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("bindings[1].device"),
            "selector {selector}: {err}"
        );
        assert!(err.contains(needle), "selector {selector}: {err}");
    }
}

#[test]
fn device_scoped_tap_hold_and_disjoint_conflict_checks() {
    let tap_hold = |id: &str, device: Value| {
        with_device(
            json!({
                "type": "customAction",
                "id": id,
                "trigger_data": {
                    "kind": "tap_hold",
                    "hidCode": HID_CAPSLOCK,
                    "page": 1,
                    "type": 2,
                    "tapping_term_ms": 400,
                    "tap": {"macro_id": "m-tap-a"},
                    "hold": {"hidCode": HID_LEFTCTRL, "page": 1, "type": 2}
                },
                "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
            }),
            device,
        )
    };
    let mut tap_b = tap_hold("b-caps-b", json!("Keyboard B"));
    tap_b["trigger_data"]["tap"] = json!({"macro_id": "m-tap-b"});
    let profile = profile_json(
        json!([
            macro_json("m-tap-a", key_events(8)),
            macro_json("m-tap-b", key_events(9))
        ]),
        json!([tap_hold("b-caps-a", json!("Keyboard A")), tap_b]),
    );
    let file = preflight::parse_profile(&profile.to_string()).expect("disjoint tap-holds validate");
    assert_eq!(file.bindings.len(), 2);
    let mut resolver = resolver_for(&profile);
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, true), 0),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, false), 50),
        vec![TriggerAction::TapMacro {
            binding_index: 0,
            macro_id: "m-tap-a".into(),
        }]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, true), 100),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, false), 150),
        vec![TriggerAction::TapMacro {
            binding_index: 1,
            macro_id: "m-tap-b".into(),
        }]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_c()), HID_CAPSLOCK, true), 200),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_c()), HID_CAPSLOCK, false), 250),
        vec![]
    );

    // Overlapping scopes still conflict: same device, global, or intersecting selectors.
    let mut same_device = profile.clone();
    same_device["bindings"][1] = tap_hold("b-caps-b", json!("Keyboard A"));
    let err = preflight::parse_profile(&same_device.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("duplicate tap_hold trigger"), "{err}");

    let mut global_plus_specific = profile.clone();
    global_plus_specific["bindings"]
        .as_array_mut()
        .unwrap()
        .push(tap_hold("b-caps-global", Value::Null));
    global_plus_specific["bindings"][2]
        .as_object_mut()
        .unwrap()
        .remove("device");
    let err = preflight::parse_profile(&global_plus_specific.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("duplicate tap_hold trigger"), "{err}");

    let mut plain_disjoint = profile.clone();
    plain_disjoint["bindings"]
        .as_array_mut()
        .unwrap()
        .push(with_device(
            binding_json("b-plain-b", "m-tap-b", key_obj(HID_CAPSLOCK)),
            json!("Keyboard A"),
        ));
    // Tap-hold owns Keyboard A CapsLock, so a plain Keyboard A binding still conflicts.
    let err = preflight::parse_profile(&plain_disjoint.to_string())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("single-key trigger conflicts with tap_hold"),
        "{err}"
    );

    let mut plain_other_device = profile.clone();
    plain_other_device["bindings"]
        .as_array_mut()
        .unwrap()
        .push(with_device(
            binding_json("b-plain-b", "m-tap-b", key_obj(HID_CAPSLOCK)),
            json!("Keyboard C"),
        ));
    preflight::parse_profile(&plain_other_device.to_string())
        .expect("disjoint device scope avoids the tap-hold conflict");

    let mut global_plain = profile.clone();
    global_plain["bindings"]
        .as_array_mut()
        .unwrap()
        .push(binding_json(
            "b-plain-global",
            "m-tap-b",
            key_obj(HID_CAPSLOCK),
        ));
    let err = preflight::parse_profile(&global_plain.to_string())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("single-key trigger conflicts with tap_hold"),
        "{err}"
    );

    let chord = |device: Value| {
        with_device(
            binding_json(
                "b-chord",
                "m-tap-b",
                json!({
                    "kind": "chord",
                    "keys": [key_obj(HID_CAPSLOCK), key_obj(HID_V)],
                    "timeout_ms": 100
                }),
            ),
            device,
        )
    };
    let mut chord_on_same = profile.clone();
    chord_on_same["bindings"]
        .as_array_mut()
        .unwrap()
        .push(chord(json!("Keyboard A")));
    let err = preflight::parse_profile(&chord_on_same.to_string())
        .unwrap_err()
        .to_string();
    assert!(err.contains("chord key conflicts with tap_hold"), "{err}");

    let mut chord_other_device = profile.clone();
    chord_other_device["bindings"]
        .as_array_mut()
        .unwrap()
        .push(chord(json!("Keyboard C")));
    preflight::parse_profile(&chord_other_device.to_string())
        .expect("a chord scoped to another device does not conflict with the tap-hold");
}

#[test]
fn overlapping_partial_selectors_conflict_while_disjoint_vendor_scopes_do_not() {
    let tap = |device: Value| {
        with_device(
            json!({
                "type": "customAction",
                "id": "b-caps",
                "trigger_data": {
                    "kind": "tap_hold",
                    "hidCode": HID_CAPSLOCK,
                    "page": 1,
                    "type": 2,
                    "tapping_term_ms": 400,
                    "tap": {"macro_id": "m-tap"},
                    "hold": {"hidCode": HID_LEFTCTRL, "page": 1, "type": 2}
                },
                "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
            }),
            device,
        )
    };
    let plain = |device: Value| {
        with_device(
            binding_json("b-plain", "m-plain", key_obj(HID_CAPSLOCK)),
            device,
        )
    };
    let profile = |tap_device: Value, plain_device: Value| {
        profile_json(
            json!([
                macro_json("m-tap", key_events(8)),
                macro_json("m-plain", key_events(9))
            ]),
            json!([tap(tap_device), plain(plain_device)]),
        )
    };

    for (tap_device, plain_device) in [
        (json!({"vendor": 0x046d}), json!({"name": "Keyboard A"})),
        (
            json!({"name": "Keyboard A"}),
            json!({"name": "Keyboard A", "phys": "usb-0000:00:14.0-1/input0"}),
        ),
    ] {
        let err = preflight::parse_profile(&profile(tap_device, plain_device).to_string())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("single-key trigger conflicts with tap_hold"),
            "{err}"
        );
    }

    for (tap_device, plain_device) in [
        (json!({"vendor": 0x046d}), json!({"vendor": 0x1234})),
        (
            json!({"name": "Keyboard A"}),
            json!({"name": "Keyboard B", "phys": "usb-0000:00:14.0-2/input0"}),
        ),
    ] {
        preflight::parse_profile(&profile(tap_device, plain_device).to_string())
            .expect("disjoint selectors do not conflict");
    }
}

#[test]
fn device_scoped_chord_routes_and_defers_only_on_its_device() {
    let chord = json!({
        "kind": "chord",
        "keys": [key_obj(HID_LEFTCTRL), key_obj(HID_V)],
        "timeout_ms": 100
    });
    let profile = profile_json(
        json!([
            macro_json("m-chord-a", key_events(8)),
            macro_json("m-v", key_events(9))
        ]),
        json!([
            with_device(
                binding_json("b-chord-a", "m-chord-a", chord),
                json!("Keyboard A")
            ),
            binding_json("b-v-global", "m-v", key_obj(HID_V))
        ]),
    );
    let mut resolver = resolver_for(&profile);
    // On Keyboard A, lone V waits for the scoped chord window, then fires the global V binding.
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, true), 0),
        vec![]
    );
    assert_eq!(resolver.advance(100), vec![]);
    assert_eq!(resolver.advance(101), vec![fire(1)]);
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, false), 110),
        vec![release_binding(1)]
    );

    // The scoped chord fires on Keyboard A and suppresses global V there.
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_LEFTCTRL, true), 200),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, true), 250),
        vec![fire(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_V, false), 260),
        vec![release_binding(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_LEFTCTRL, false), 270),
        vec![]
    );

    // On Keyboard B the scoped chord does not apply, so global V fires immediately.
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_LEFTCTRL, true), 300),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, true), 310),
        vec![fire(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, false), 320),
        vec![release_binding(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_LEFTCTRL, false), 330),
        vec![]
    );

    // Keys from two devices do not complete a device-scoped chord.
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_LEFTCTRL, true), 400),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, true), 410),
        vec![fire(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_V, false), 420),
        vec![release_binding(1)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_LEFTCTRL, false), 430),
        vec![]
    );
}

#[test]
fn global_chords_still_span_separate_keyboard_and_mouse_devices() {
    let chord = json!({
        "kind": "chord",
        "keys": [
            key_obj(HID_A),
            {"hidCode": 6, "page": 0, "type": 0}
        ],
        "timeout_ms": 50
    });
    let profile = profile_json(
        json!([macro_json("m-chord", key_events(8))]),
        json!([binding_json("b-chord", "m-chord", chord)]),
    );
    let mouse = DeviceIdentity {
        name: "Mouse".into(),
        uniq: None,
        phys: Some("usb-0000:00:14.0-4/input0".into()),
        vendor: 0x046d,
        product: 0xc077,
    };
    let mut resolver = resolver_for(&profile);
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_A, true), 0),
        vec![]
    );
    assert_eq!(
        resolver.handle(&mouse_sample_on(&mouse, 6, true), 10),
        vec![fire(0)]
    );
    assert_eq!(
        resolver.handle(&mouse_sample_on(&mouse, 6, false), 20),
        vec![release_binding(0)]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_A, false), 30),
        vec![]
    );
}

#[test]
fn list_devices_selector_is_valid_config_text_and_matches_the_device() {
    let identity = DeviceIdentity {
        name: "Keyboard B".into(),
        uniq: Some("serial-bbb".into()),
        phys: Some("usb-0000:00:14.0-2/input0".into()),
        vendor: 0x046d,
        product: 0xc31c,
    };
    let line = trigger::format_device_entry(Path::new("/dev/input/event11"), &identity);
    let columns: Vec<&str> = line.split('\t').collect();
    assert_eq!(columns.len(), 3, "{line}");
    assert_eq!(columns[0], "/dev/input/event11");
    assert_eq!(columns[1], "Keyboard B");

    let selector_value: Value = serde_json::from_str(columns[2]).expect("selector column is JSON");
    let selector: DeviceSelector =
        serde_json::from_value(selector_value.clone()).expect("selector column parses");
    assert!(selector.matches(&identity));

    let profile = profile_json(
        json!([macro_json("m-b", key_events(8))]),
        json!([with_device(
            binding_json("b-b", "m-b", key_obj(HID_V)),
            selector_value
        )]),
    );
    let mut resolver = resolver_for(&profile);
    assert_eq!(
        resolver.handle(&sample_on(Some(&identity), HID_V, true), 0),
        vec![fire(0)]
    );

    let other_port = keyboard_identity("Keyboard B", "usb-0000:00:14.0-7/input0");
    assert!(resolver
        .handle(&sample_on(Some(&other_port), HID_V, true), 10)
        .is_empty());

    let name_profile = profile_json(
        json!([macro_json("m-name", key_events(8))]),
        json!([with_device(
            binding_json("b-name", "m-name", key_obj(HID_V)),
            json!(columns[1])
        )]),
    );
    let file = preflight::parse_profile(&name_profile.to_string()).expect("name column validates");
    assert!(file.bindings[0].matches_device(Some(&identity)));
    let other_name = keyboard_identity("Keyboard D", "usb-0000:00:14.0-8/input0");
    assert!(!file.bindings[0].matches_device(Some(&other_name)));
}

#[test]
fn list_devices_escapes_controls_and_omits_invalid_selector_fields() {
    let identity = DeviceIdentity {
        name: "Keyboard\tA\nB".into(),
        uniq: Some("serial\u{7}1".into()),
        phys: Some("/dev/input/event10".into()),
        vendor: 0x046d,
        product: 0xc31c,
    };
    let line = trigger::format_device_entry(Path::new("/dev/input/event11"), &identity);
    assert!(!line.contains('\n') && !line.contains('\r'), "{line:?}");
    let columns: Vec<&str> = line.split('\t').collect();
    assert_eq!(columns.len(), 3, "{line:?}");
    assert!(
        columns
            .iter()
            .all(|column| !column.chars().any(char::is_control)),
        "{line:?}"
    );
    assert_eq!(columns[0], "/dev/input/event11");
    assert_eq!(columns[1], r"Keyboard\tA\nB");

    let selector_value: Value = serde_json::from_str(columns[2]).expect("selector column is JSON");
    let selector: DeviceSelector =
        serde_json::from_value(selector_value).expect("selector column parses");
    selector.validate().expect("listed selector validates");
    assert!(selector.matches(&identity));
    assert_eq!(selector.name, None);
    assert_eq!(selector.uniq, None);
    assert_eq!(selector.phys, None);
    assert_eq!(selector.vendor, Some(identity.vendor));
    assert_eq!(selector.product, Some(identity.product));
}

#[test]
fn cli_validate_accepts_device_scopes_and_reports_malformed_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        tmp.path().join("daemon.json"),
        serde_json::to_string_pretty(&json!({
            "devices": [],
            "profiles_dir": "profiles",
            "default_profile": "default",
            "toggle_hotkey": "KEY_F11",
            "grab": false
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        profiles.join("default.json"),
        serde_json::to_string_pretty(&device_binding_profile()).unwrap(),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
            .current_dir(tmp.path())
            .arg("--config")
            .arg("daemon.json")
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&["--validate"]);
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("default"), "{text}");
    assert!(text.contains("bindings=3"), "{text}");
    assert!(text.contains("device=\"Keyboard A\""), "{text}");
    assert!(
        text.contains("device={\"name\":\"Keyboard B\",\"phys\":\"usb-0000:00:14.0-2/input0\"}"),
        "{text}"
    );

    let mut bad = device_binding_profile();
    bad["bindings"][1] = with_device(binding_json("b-a", "m-a", key_obj(HID_V)), json!(""));
    std::fs::write(
        profiles.join("default.json"),
        serde_json::to_string_pretty(&bad).unwrap(),
    )
    .unwrap();
    let out = run(&["--validate"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("bindings[1].device"), "{err}");
    assert!(err.contains("must not be empty"), "{err}");
}

fn mcp_tool(name: &str, arguments: Value) -> Value {
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments}
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_macro-mcp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("macro-mcp starts");
    writeln!(child.stdin.as_mut().unwrap(), "{message}").unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_else(|| panic!("no response: {}", String::from_utf8_lossy(&output.stderr)));
    let response: Value = serde_json::from_str(line).unwrap();
    if let Some(error) = response.get("error") {
        return json!({"isError": true, "response": response, "error": error});
    }
    let result = &response["result"];
    let body = result["content"][0]["text"].as_str().unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    json!({
        "isError": result["isError"].as_bool().unwrap_or(true),
        "text": body,
        "json": parsed,
        "response": response,
    })
}

#[test]
fn mcp_bind_does_not_displace_device_scoped_binding_on_same_key() {
    let tmp = tempfile::tempdir().unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    let scoped_macro = macro_json("hold-KEY_V", key_events(HID_A));
    let initial = profile_json(
        json!([scoped_macro.clone()]),
        json!([with_device(
            binding_json("trig-KEY_V", "hold-KEY_V", key_obj(HID_V)),
            json!("Keyboard A")
        )]),
    );
    let path = profiles.join("default.json");
    std::fs::write(&path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();
    let args = |hold_key: &str, hold_ms: u32| {
        json!({
            "profile": "default",
            "profiles_dir": profiles.display().to_string(),
            "trigger": "V",
            "hold_key": hold_key,
            "hold_ms": hold_ms
        })
    };

    let first = mcp_tool("bind_hold", args("E", 100));
    assert_eq!(first["isError"], false, "{first}");
    assert_eq!(first["json"]["written"], true, "{first}");
    assert_eq!(first["json"]["binding_id"], "trig-KEY_V-2", "{first}");
    assert_eq!(first["json"]["macro_id"], "hold-KEY_V-2", "{first}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let bindings = saved["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 2, "{saved}");
    assert!(bindings.iter().any(|binding| binding["id"] == "trig-KEY_V"
        && binding["macro_id"] == "hold-KEY_V"
        && binding["device"] == "Keyboard A"));
    assert!(bindings
        .iter()
        .any(|binding| binding["id"] == "trig-KEY_V-2"
            && binding["macro_id"] == "hold-KEY_V-2"
            && binding.get("device").is_none()));
    let macros = saved["macros"].as_array().unwrap();
    assert_eq!(macros.len(), 2, "{saved}");
    assert!(macros.contains(&scoped_macro), "{saved}");
    let after_first = std::fs::read(&path).unwrap();

    let repeat = mcp_tool("bind_hold", args("E", 100));
    assert_eq!(repeat["isError"], false, "{repeat}");
    assert_eq!(repeat["json"]["binding_id"], "trig-KEY_V-2", "{repeat}");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        after_first,
        "repeat bind must stay byte-identical and keep the scoped binding"
    );

    let updated = mcp_tool("bind_hold", args("R", 75));
    assert_eq!(updated["isError"], false, "{updated}");
    assert_eq!(updated["json"]["binding_id"], "trig-KEY_V-2", "{updated}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let bindings = saved["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 2, "{saved}");
    assert!(bindings
        .iter()
        .any(|binding| binding["id"] == "trig-KEY_V" && binding["device"] == "Keyboard A"));
    assert!(bindings.iter().any(|binding| {
        binding["id"] == "trig-KEY_V-2"
            && binding["macro_id"] == "hold-KEY_V-2"
            && binding.get("device").is_none()
    }));
    let macros = saved["macros"].as_array().unwrap();
    assert_eq!(macros.len(), 2, "{saved}");
    assert!(macros.contains(&scoped_macro), "{saved}");
    let global_macro = macros
        .iter()
        .find(|row| row["id"] == "hold-KEY_V-2")
        .unwrap();
    assert_eq!(global_macro["events"][0]["code"], 21);

    let updated_bytes = std::fs::read(&path).unwrap();
    let repeat_updated = mcp_tool("bind_hold", args("R", 75));
    assert_eq!(repeat_updated["isError"], false, "{repeat_updated}");
    assert_eq!(std::fs::read(&path).unwrap(), updated_bytes);
}

#[test]
fn mcp_bind_hold_rejects_global_plain_conflict_with_scoped_tap_hold() {
    let tmp = tempfile::tempdir().unwrap();
    let profiles = tmp.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    let tap_macro = macro_json("m-tap", key_events(HID_A));
    let initial = profile_json(
        json!([tap_macro.clone()]),
        json!([with_device(
            json!({
                "type": "customAction",
                "id": "b-v-tap",
                "trigger_data": {
                    "kind": "tap_hold",
                    "hidCode": HID_V,
                    "page": 1,
                    "type": 2,
                    "tapping_term_ms": 400,
                    "tap": {"macro_id": "m-tap"},
                    "hold": {"hidCode": HID_LEFTCTRL, "page": 1, "type": 2}
                },
                "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
            }),
            json!("Keyboard A"),
        )]),
    );
    let path = profiles.join("default.json");
    std::fs::write(&path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();
    let before = std::fs::read(&path).unwrap();

    let result = mcp_tool(
        "bind_hold",
        json!({
            "profile": "default",
            "profiles_dir": profiles.display().to_string(),
            "trigger": "V",
            "hold_key": "E",
            "hold_ms": 100
        }),
    );
    assert_eq!(result["isError"], true, "{result}");
    assert!(
        result["text"]
            .as_str()
            .unwrap_or_default()
            .contains("single-key trigger conflicts with tap_hold"),
        "{result}"
    );
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "rejected bind must leave the scoped tap-hold untouched"
    );
}

#[test]
fn device_scoped_chord_shadows_identical_global_chord_in_either_order() {
    let chord = json!({
        "kind": "chord",
        "keys": [key_obj(HID_LEFTCTRL), key_obj(HID_V)],
        "timeout_ms": 100
    });
    for scoped_first in [false, true] {
        let global = binding_json("b-global", "m-global", chord.clone());
        let scoped = with_device(
            binding_json("b-scoped", "m-scoped", chord.clone()),
            json!("Keyboard A"),
        );
        let (bindings, scoped_index, global_index) = if scoped_first {
            (json!([scoped, global]), 0, 1)
        } else {
            (json!([global, scoped]), 1, 0)
        };
        let profile = profile_json(
            json!([
                macro_json("m-global", key_events(8)),
                macro_json("m-scoped", key_events(9))
            ]),
            bindings,
        );
        let mut resolver = resolver_for(&profile);
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_a()), HID_LEFTCTRL, true), 0),
            vec![]
        );
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_a()), HID_V, true), 20),
            vec![fire(scoped_index)],
            "scoped chord shadows the identical global chord (scoped_first={scoped_first})"
        );
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_a()), HID_V, false), 30),
            vec![release_binding(scoped_index)]
        );
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_a()), HID_LEFTCTRL, false), 35),
            vec![]
        );

        assert_eq!(
            resolver.handle(&sample_on(Some(&device_b()), HID_LEFTCTRL, true), 100),
            vec![]
        );
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_b()), HID_V, true), 120),
            vec![fire(global_index)],
            "global chord still fires on devices outside the scope"
        );
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_b()), HID_V, false), 130),
            vec![release_binding(global_index)]
        );
        assert_eq!(
            resolver.handle(&sample_on(Some(&device_b()), HID_LEFTCTRL, false), 135),
            vec![]
        );
    }
}

#[test]
fn overlap_warnings_are_device_scope_aware() {
    let macros = json!([
        macro_json("m-a", key_events(8)),
        macro_json("m-b", key_events(9))
    ]);
    let plain = |id: &str, device: Option<Value>| {
        let binding = binding_json(id, "m-a", key_obj(HID_V));
        match device {
            Some(device) => with_device(binding, device),
            None => binding,
        }
    };
    let chord = |id: &str, keys: &[u16], device: Option<Value>| {
        let binding = binding_json(
            id,
            "m-a",
            json!({
                "kind": "chord",
                "keys": keys.iter().map(|hid| key_obj(*hid)).collect::<Vec<_>>(),
                "timeout_ms": 100
            }),
        );
        match device {
            Some(device) => with_device(binding, device),
            None => binding,
        }
    };

    for bindings in [
        json!([
            plain("b-a", Some(json!("Keyboard A"))),
            plain("b-b", Some(json!("Keyboard B")))
        ]),
        json!([
            plain(
                "b-port-a",
                Some(json!({"name": "USB Keyboard", "phys": "usb-0000:00:14.0-1/input0"}))
            ),
            plain(
                "b-port-b",
                Some(json!({"name": "USB Keyboard", "phys": "usb-0000:00:14.0-2/input0"}))
            )
        ]),
        json!([
            plain("b-global", None),
            plain("b-a", Some(json!("Keyboard A")))
        ]),
    ] {
        let profile = profile_json(macros.clone(), bindings);
        preflight::parse_profile(&profile.to_string())
            .expect("scope-aware plain bindings validate");
        let warnings = validation_warnings(&profile);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    let overlapping_plain = profile_json(
        macros.clone(),
        json!([
            plain("b-name", Some(json!("Keyboard A"))),
            plain("b-vendor", Some(json!({"vendor": 0x046d})))
        ]),
    );
    let warnings = validation_warnings(&overlapping_plain);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("b-name"), "{}", warnings[0]);
    assert!(warnings[0].contains("b-vendor"), "{}", warnings[0]);
    assert!(
        warnings[0].contains("both bindings fire together"),
        "{}",
        warnings[0]
    );

    let global_plain = profile_json(
        macros.clone(),
        json!([plain("b-global-a", None), plain("b-global-b", None)]),
    );
    let warnings = validation_warnings(&global_plain);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains("both bindings fire together"),
        "{}",
        warnings[0]
    );

    for bindings in [
        json!([
            chord(
                "b-chord-a",
                &[HID_LEFTCTRL, HID_V],
                Some(json!("Keyboard A"))
            ),
            chord(
                "b-chord-b",
                &[HID_LEFTCTRL, HID_V],
                Some(json!("Keyboard B"))
            )
        ]),
        json!([
            chord("b-chord-global", &[HID_LEFTCTRL, HID_V], None),
            chord(
                "b-chord-a",
                &[HID_LEFTCTRL, HID_V],
                Some(json!("Keyboard A"))
            )
        ]),
        json!([
            chord(
                "b-chord-a",
                &[HID_LEFTCTRL, HID_V],
                Some(json!("Keyboard A"))
            ),
            chord("b-chord-global", &[HID_LEFTCTRL, HID_V], None)
        ]),
    ] {
        let profile = profile_json(macros.clone(), bindings);
        preflight::parse_profile(&profile.to_string()).expect("scope-aware chords validate");
        let warnings = validation_warnings(&profile);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    let overlapping_chords = profile_json(
        macros.clone(),
        json!([
            chord("b-name", &[HID_LEFTCTRL, HID_V], Some(json!("Keyboard A"))),
            chord(
                "b-vendor",
                &[HID_LEFTCTRL, HID_V],
                Some(json!({"vendor": 0x046d}))
            )
        ]),
    );
    let warnings = validation_warnings(&overlapping_chords);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("wins ties"), "{}", warnings[0]);

    let nested = profile_json(
        macros.clone(),
        json!([
            chord("b-global-short", &[HID_LEFTCTRL, HID_V], None),
            chord(
                "b-scoped-long",
                &[HID_LEFTCTRL, HID_V, HID_A],
                Some(json!("Keyboard A"))
            )
        ]),
    );
    let warnings = validation_warnings(&nested);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("overlaps"), "{}", warnings[0]);
}

#[test]
fn scoped_tap_hold_holds_release_and_reset_only_on_matching_device() {
    let tap_hold = with_device(
        json!({
            "type": "customAction",
            "id": "b-caps",
            "trigger_data": {
                "kind": "tap_hold",
                "hidCode": HID_CAPSLOCK,
                "page": 1,
                "type": 2,
                "tapping_term_ms": 400,
                "tap": {"hidCode": 41, "page": 1, "type": 2},
                "hold": {"hidCode": HID_LEFTCTRL, "page": 1, "type": 2}
            },
            "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
        }),
        json!("Keyboard A"),
    );
    let profile = profile_json(json!([]), json!([tap_hold]));
    let mut resolver = resolver_for(&profile);
    assert!(resolver
        .handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, true), 0)
        .is_empty());
    assert!(resolver.advance(399).is_empty());
    assert_eq!(
        resolver.advance(400),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: TriggerKey::key(HID_LEFTCTRL),
            device: Some(device_a()),
        }]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, false), 500),
        vec![TriggerAction::HoldKeyUp {
            binding_index: 0,
            key: TriggerKey::key(HID_LEFTCTRL),
            device: Some(device_a()),
        }]
    );

    assert!(resolver
        .handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, true), 600)
        .is_empty());
    assert_eq!(
        resolver.advance(1000),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: TriggerKey::key(HID_LEFTCTRL),
            device: Some(device_a()),
        }]
    );
    assert_eq!(
        resolver.reset(),
        vec![TriggerAction::HoldKeyUp {
            binding_index: 0,
            key: TriggerKey::key(HID_LEFTCTRL),
            device: Some(device_a()),
        }]
    );
    assert!(resolver.advance(1500).is_empty());

    assert!(resolver
        .handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, true), 1600)
        .is_empty());
    assert!(resolver.advance(2000).is_empty());
    assert!(resolver
        .handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, false), 2010)
        .is_empty());
}

#[test]
fn simultaneous_tap_hold_activations_keep_device_identity_for_cleanup() {
    let hold_macro = json!({
        "type": "customAction",
        "id": "b-caps",
        "trigger_data": {
            "kind": "tap_hold",
            "hidCode": HID_CAPSLOCK,
            "page": 1,
            "type": 2,
            "tapping_term_ms": 400,
            "tap": {"hidCode": 41, "page": 1, "type": 2},
            "hold": {"macro_id": "m-hold"}
        },
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    });
    let profile = profile_json(
        json!([macro_json("m-hold", key_events(8))]),
        json!([hold_macro]),
    );
    let mut resolver = resolver_for(&profile);
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, true), 0),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, true), 50),
        vec![]
    );
    assert_eq!(resolver.advance(399), vec![]);
    assert_eq!(
        resolver.advance(400),
        vec![TriggerAction::HoldMacroStart {
            binding_index: 0,
            macro_id: "m-hold".into(),
            device: Some(device_a()),
        }]
    );
    assert_eq!(
        resolver.advance(450),
        vec![TriggerAction::HoldMacroStart {
            binding_index: 0,
            macro_id: "m-hold".into(),
            device: Some(device_b()),
        }]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, false), 500),
        vec![TriggerAction::HoldMacroStop {
            binding_index: 0,
            device: Some(device_a()),
        }]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, false), 520),
        vec![TriggerAction::HoldMacroStop {
            binding_index: 0,
            device: Some(device_b()),
        }]
    );
    assert_eq!(resolver.advance(1000), vec![]);

    let hold_key = json!({
        "type": "customAction",
        "id": "b-caps-key",
        "trigger_data": {
            "kind": "tap_hold",
            "hidCode": HID_CAPSLOCK,
            "page": 1,
            "type": 2,
            "tapping_term_ms": 400,
            "tap": {"hidCode": 41, "page": 1, "type": 2},
            "hold": {"hidCode": HID_LEFTCTRL, "page": 1, "type": 2}
        },
        "playback_options_data": {"type": 0, "num_repeat": 1, "repeat_delay": 15}
    });
    let key_profile = profile_json(json!([]), json!([hold_key]));
    let mut resolver = resolver_for(&key_profile);
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_a()), HID_CAPSLOCK, true), 0),
        vec![]
    );
    assert_eq!(
        resolver.handle(&sample_on(Some(&device_b()), HID_CAPSLOCK, true), 10),
        vec![]
    );
    assert_eq!(
        resolver.advance(400),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: TriggerKey::key(HID_LEFTCTRL),
            device: Some(device_a()),
        }]
    );
    assert_eq!(
        resolver.advance(410),
        vec![TriggerAction::HoldKeyDown {
            binding_index: 0,
            key: TriggerKey::key(HID_LEFTCTRL),
            device: Some(device_b()),
        }]
    );
    let cleanup = resolver.reset();
    assert_eq!(
        cleanup,
        vec![
            TriggerAction::HoldKeyUp {
                binding_index: 0,
                key: TriggerKey::key(HID_LEFTCTRL),
                device: Some(device_a()),
            },
            TriggerAction::HoldKeyUp {
                binding_index: 0,
                key: TriggerKey::key(HID_LEFTCTRL),
                device: Some(device_b()),
            }
        ]
    );
}
