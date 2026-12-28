//! Hardware readiness. Kept separate from configuration validity so a valid profile set still
//! validates on a machine with no `/dev/uinput` or input devices.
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
    let discovered = cfg.devices.is_empty();
    let paths = if discovered {
        let found = trigger::discover_devices(Some(trigger::VIRTUAL_DEVICE_NAME));
        if found.is_empty() {
            return Component::not_ready(
                "no readable input devices; add your user to the `input` group, or pass -d /dev/input/eventN",
            );
        }
        found
    } else {
        cfg.devices.clone()
    };
    let mut ready = Vec::new();
    let mut problems = Vec::new();
    for path in &paths {
        match trigger::check_device(path, cfg.grab) {
            Ok(name) => ready.push(format!("{} ({name})", path.display())),
            Err(err) => problems.push(err),
        }
    }
    if problems.is_empty() {
        let kind = if discovered {
            "readable input device(s)"
        } else {
            "configured device(s)"
        };
        Component::ready(format!("{} {kind}: {}", ready.len(), ready.join(", ")))
    } else {
        Component::not_ready(problems.join("; "))
    }
}

fn check_focus() -> Component {
    const PROBES: [&str; 4] = ["hyprctl", "swaymsg", "xdotool", "xprop"];
    match PROBES.into_iter().find(|probe| on_path(probe)) {
        Some(probe) => Component::ready(format!("{probe} found on PATH")),
        None => Component::not_ready(
            "no focus probe available (hyprctl / swaymsg / xdotool / xprop); per-application rules stay on the current profile",
        ),
    }
}

fn on_path(program: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
            && candidate
                .metadata()
                .map(|meta| meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    })
}

fn flatten(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
