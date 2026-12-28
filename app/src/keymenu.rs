use macro_daemon::keymap::{Keymap, PAGE_KEYBOARD};

use crate::schema::key_name;

/// Key choices for the trigger picker, as `(hid_usage, label)` pairs. Usage
/// ids match `assets/keymap.json` on page 1 (keyboard), so picking a pill
/// binds the key its label names.
pub const KEY_CHOICES: [(u16, &str); 8] = [
    (0, "pick key"),
    (62, "F5"),
    (74, "Home"),
    (30, "1"),
    (32, "3"),
    (224, "L Ctrl"),
    (226, "L Alt"),
    (225, "L Shift"),
];

pub const KEY_PAGE: u8 = PAGE_KEYBOARD;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChoice {
    pub code: u16,
    pub label: String,
}

impl KeyChoice {
    pub fn key(&self) -> String {
        format!("key-option-{}", self.code)
    }
}

/// Search the embedded keyboard keymap for the picker.
///
/// Exact label matches rank first, then prefix matches, then substrings, each group sorted by
/// label and usage so the list is stable. `numpad` is accepted as an alias for `keypad`, so
/// "numpad 4" and "keypad 4" both find HID 92 (the top-row 4 is HID 33).
pub fn key_choices(keymap: &Keymap, query: &str) -> Vec<KeyChoice> {
    let raw = query.trim().to_lowercase();
    let query = if raw.contains("numpad") {
        raw.replace("numpad", "keypad")
    } else {
        raw
    };
    let mut ranked: Vec<(u8, KeyChoice)> = Vec::new();
    for key in keymap.keys().filter(|key| key.page == KEY_PAGE) {
        let label = key_name(key.page, key.code, keymap);
        let lower = label.to_lowercase();
        let rank = if query.is_empty() {
            1
        } else if lower == query {
            0
        } else if lower.starts_with(&query) {
            1
        } else if lower.contains(&query) {
            2
        } else {
            continue;
        };
        ranked.push((rank, KeyChoice { code: key.code, label }));
    }
    ranked.sort_by(|(left_rank, left), (right_rank, right)| {
        left_rank
            .cmp(right_rank)
            .then_with(|| left.label.to_lowercase().cmp(&right.label.to_lowercase()))
            .then_with(|| left.code.cmp(&right.code))
    });
    ranked.into_iter().map(|(_, choice)| choice).collect()
}
