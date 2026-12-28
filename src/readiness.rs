//! Hardware readiness. Kept separate from configuration validity so a valid profile set still
//! validates on a machine with no `/dev/uinput` or input devices.
use crate::apprule::detect_active_app;
use crate::config::DaemonConfig;
use crate::inject;
use crate::trigger;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Component {
    Ready(String),
    NotReady(String),
}

impl Component {
    pub fn ready(detail: impl Into<String>) -> Self {
        Self::Ready(detail.into())
    }

    pub fn not_ready(detail: impl Into<String>) -> Self {
        Self::NotReady(detail.into())
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Ready(detail) | Self::NotReady(detail) => detail,
        }
    }
}

/// What the daemon needs from the host to actually inject and read keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Readiness {
    pub uinput: Component,
    pub triggers: Component,
    pub focus: Component,
}

impl Readiness {
    /// True when the daemon could start: `/dev/uinput` usable and at least one trigger device.
    /// A missing focus probe only disables per-app rules, so it is reported but not required.
    pub fn daemon_can_start(&self) -> bool {
        self.uinput.is_ready() && self.triggers.is_ready()
    }
}

pub fn check(cfg: &DaemonConfig) -> Readiness {
    Readiness {
        uinput: check_uinput(),
        triggers: check_triggers(cfg),
        focus: check_focus(),
    }
}

fn check_uinput() -> Component {
    match inject::check_uinput() {
        Ok(()) => Component::ready("/dev/uinput is writable"),
        Err(err) => Component::not_ready(flatten(&err)),
    }
}

fn check_triggers(cfg: &DaemonConfig) -> Component {
    if cfg.devices.is_empty() {
        let found = trigger::discover_devices(Some(trigger::VIRTUAL_DEVICE_NAME));
        if found.is_empty() {
            return Component::not_ready(
                "no readable input devices; add your user to the `input` group, or pass -d /dev/input/eventN",
            );
        }
        let names = trigger::open_device_names(&found)
            .into_iter()
            .map(|(path, name)| format!("{} ({name})", path.display()))
            .collect::<Vec<_>>()
            .join(", ");
        return Component::ready(format!("{} readable input device(s): {names}", found.len()));
    }
    let mut ready = Vec::new();
    let mut problems = Vec::new();
    for path in &cfg.devices {
        match trigger::check_device(path) {
            Ok(name) => ready.push(format!("{} ({name})", path.display())),
            Err(err) => problems.push(err),
        }
    }
    if problems.is_empty() {
        Component::ready(format!(
            "{} configured device(s): {}",
            ready.len(),
            ready.join(", ")
        ))
    } else {
        Component::not_ready(problems.join("; "))
    }
}

fn check_focus() -> Component {
    match detect_active_app() {
        Some(app) => Component::ready(format!("focus probe active: {}", app.display())),
        None => Component::not_ready(
            "no focus probe available (hyprctl / swaymsg / xdotool / xprop); per-application rules stay on the current profile",
        ),
    }
}

fn flatten(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
