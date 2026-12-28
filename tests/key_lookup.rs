//! Offline key lookup through the real CLI binary.
use std::path::Path;
use std::process::{Command, Output};

fn daemon(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_macro-daemon"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("macro-daemon runs")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn lookup(dir: &Path, query: &str) -> Output {
    daemon(dir, &["--key", query])
}

#[test]
fn lookup_resolves_keypad_and_top_row_without_config_or_devices() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let out = lookup(dir, "Numpad 4");
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert_eq!(
        stdout(&out).trim(),
        "Keypad 4: hid=0x5c (92), page=1, evdev=KEY_KP4 (75)"
    );
    assert!(stderr(&out).is_empty(), "{}", stderr(&out));

    let out = lookup(dir, "4");
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        stdout(&out),
        stderr(&out)
    );
    assert_eq!(
        stdout(&out).trim(),
        "4: hid=0x21 (33), page=1, evdev=KEY_4 (5)"
    );

    let out = lookup(dir, "E");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "E: hid=0x08 (8), page=1, evdev=KEY_E (18)"
    );

    for query in ["Keypad 4", "Num Pad 4", "KEY_KP4", "0x5c", "92"] {
        let out = lookup(dir, query);
        assert!(
            out.status.success(),
            "query={query} stdout={} stderr={}",
            stdout(&out),
            stderr(&out)
        );
        assert!(
            stdout(&out).contains("Keypad 4: hid=0x5c (92), page=1, evdev=KEY_KP4 (75)"),
            "query={query} stdout={}",
            stdout(&out)
        );
    }

    let out = daemon(dir, &["--lookup-key", "F9"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "F9: hid=0x42 (66), page=1, evdev=KEY_F9 (67)"
    );

    let out = lookup(dir, "54");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "KEY_COMMA: hid=0x36 (54), page=1, evdev=KEY_COMMA (51)"
    );

    assert_eq!(
        std::fs::read_dir(dir).unwrap().count(),
        0,
        "lookup never writes files or requires a config"
    );
}

#[test]
fn lookup_resolves_modifier_spellings() {
    let tmp = tempfile::tempdir().unwrap();
    let expected = "LeftControl: hid=0xe0 (224), page=1, evdev=KEY_LEFTCTRL (29)";
    for query in [
        "LeftCtrl",
        "Left Ctrl",
        "LeftControl",
        "L Ctrl",
        "KEY_LEFTCTRL",
    ] {
        let out = lookup(tmp.path(), query);
        assert!(
            out.status.success(),
            "query={query} stdout={} stderr={}",
            stdout(&out),
            stderr(&out)
        );
        assert_eq!(stdout(&out).trim(), expected, "query={query}");
    }

    let out = lookup(tmp.path(), "Right Shift");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stdout(&out).trim(),
        "RightShift: hid=0xe5 (229), page=1, evdev=KEY_RIGHTSHIFT (54)"
    );
}

#[test]
fn ambiguous_lookup_lists_every_candidate_and_exits_nonzero() {
    let tmp = tempfile::tempdir().unwrap();
    let out = lookup(tmp.path(), "Ctrl");
    assert_eq!(out.status.code(), Some(1), "stderr={}", stderr(&out));
    assert!(stdout(&out).is_empty(), "{}", stdout(&out));
    let text = stderr(&out);
    assert!(text.contains("`Ctrl` matches 2 keys"), "{text}");
    assert!(
        text.contains("LeftControl: hid=0xe0 (224), page=1, evdev=KEY_LEFTCTRL (29)"),
        "{text}"
    );
    assert!(
        text.contains("RightControl: hid=0xe4 (228), page=1, evdev=KEY_RIGHTCTRL (97)"),
        "{text}"
    );

    let out = lookup(tmp.path(), "Shift");
    assert_eq!(out.status.code(), Some(1));
    let text = stderr(&out);
    assert!(text.contains("KEY_LEFTSHIFT"), "{text}");
    assert!(text.contains("KEY_RIGHTSHIFT"), "{text}");
}

#[test]
fn unknown_lookup_exits_nonzero_with_supported_forms() {
    let tmp = tempfile::tempdir().unwrap();
    for query in ["NotAKey", "", "   ", "0xFE"] {
        let out = lookup(tmp.path(), query);
        assert_eq!(
            out.status.code(),
            Some(1),
            "query={query:?} stderr={}",
            stderr(&out)
        );
        assert!(stdout(&out).is_empty(), "query={query:?}");
        let text = stderr(&out);
        assert!(text.contains("unknown key"), "{text}");
        assert!(text.contains("`Numpad 4`"), "{text}");
        assert!(text.contains("`0x5c`"), "{text}");
    }
}

#[test]
fn lookup_is_discoverable_and_exclusive_with_other_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let out = daemon(dir, &["--help"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("--key <QUERY>"), "{text}");
    assert!(text.contains("--lookup-key"), "{text}");
    assert!(text.contains("embedded keymap"), "{text}");

    for args in [
        &["--key", "E", "--validate"][..],
        &["--key", "E", "--dry-run"][..],
        &["--init", "--key", "E"][..],
    ] {
        let out = daemon(dir, args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={args:?} stdout={} stderr={}",
            stdout(&out),
            stderr(&out)
        );
    }
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
}
