//! Live daemon state: daemon config, profiles, focused-app selection, and SIGHUP reload.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::{Binding, DaemonConfig, ProfileFile, ProfileSet, Selection};
use crate::keymap::Keymap;
use crate::preflight::{self, Finding};
use crate::trigger::InputSample;

/// Where daemon.json is read from, plus CLI overrides that stay authoritative on reload.
#[derive(Debug, Clone)]
pub struct ConfigSource {
    /// Explicit `--config` path.
    pub config: Option<PathBuf>,
    /// Implicit `./daemon.json` used when `--config` is absent.
    pub default_config: PathBuf,
    /// `--profiles` override; persists across reload.
    pub profiles_override: Option<PathBuf>,
    /// `-d/--device` override; startup-only like `devices`.
    pub devices_override: Option<Vec<PathBuf>>,
}

impl ConfigSource {
    pub fn new(config: Option<PathBuf>, profiles: Option<PathBuf>, devices: Vec<PathBuf>) -> Self {
        Self {
            config,
            default_config: PathBuf::from("daemon.json"),
            profiles_override: profiles,
            devices_override: if devices.is_empty() {
                None
            } else {
                Some(devices)
            },
        }
    }

    /// Load startup config plus whether the implicit `./daemon.json` was read.
    pub fn load_startup(&self) -> Result<(DaemonConfig, bool)> {
        self.load_inner(false)
    }

    fn load_inner(&self, implicit_required: bool) -> Result<(DaemonConfig, bool)> {
        let (mut cfg, implicit_loaded) = match &self.config {
            Some(path) => (DaemonConfig::load(path)?, false),
            None => {
                let exists = match std::fs::symlink_metadata(&self.default_config) {
                    Ok(_) => true,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                    Err(err) => {
                        return Err(err).with_context(|| {
                            format!("checking daemon config {}", self.default_config.display())
                        })
                    }
                };
                if implicit_required && !exists {
                    anyhow::bail!(
                        "daemon config {} disappeared since startup",
                        self.default_config.display()
                    );
                }
                if exists {
                    (DaemonConfig::load(&self.default_config)?, true)
                } else {
                    (DaemonConfig::default(), false)
                }
            }
        };
        if let Some(dir) = &self.profiles_override {
            cfg.profiles_dir = dir.clone();
        }
        if let Some(devices) = &self.devices_override {
            cfg.devices = devices.clone();
        }
        Ok((cfg, implicit_loaded))
    }
}

/// Daemon settings that only take effect at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartOnly {
    Devices,
    Grab,
}

impl RestartOnly {
    pub fn field(self) -> &'static str {
        match self {
            RestartOnly::Devices => "devices",
            RestartOnly::Grab => "grab",
        }
    }
}

/// The daemon's live configuration and focused-app selection.
#[derive(Debug, Clone)]
pub struct RuntimeState {
    pub cfg: DaemonConfig,
    pub profiles: ProfileSet,
    pub hotkey: Option<(u8, u16)>,
    pub selection: Selection,
    pub warnings: Vec<Finding>,
    implicit_config_loaded: bool,
}

/// A focused-app selection change.
#[derive(Debug, Clone)]
pub struct FocusChange {
    pub previous: Selection,
    pub current: Selection,
}

impl FocusChange {
    pub fn profile_changed(&self) -> bool {
        self.previous.profile != self.current.profile
    }
}

/// The validated replacement produced by a successful reload.
#[derive(Debug, Clone)]
pub struct ReloadOutcome {
    pub state: RuntimeState,
    pub previous_profile: String,
    pub restart_only: Vec<RestartOnly>,
}

/// One binding in the active profile matched by a physical input sample.
pub struct MatchedBinding<'a> {
    pub index: usize,
    pub binding: &'a Binding,
    pub gate_key: String,
}

impl RuntimeState {
    /// Validate and select startup state from an already loaded config and profiles.
    pub fn from_loaded(
        cfg: DaemonConfig,
        profiles: ProfileSet,
        keymap: &Keymap,
        app: Option<&Path>,
        implicit_config_loaded: bool,
    ) -> Result<Self> {
        let check = preflight::check_daemon(&cfg, &profiles, keymap)?;
        Ok(Self::assemble(
            cfg,
            profiles,
            check.hotkey,
            check.warnings,
            app,
            implicit_config_loaded,
        ))
    }

    /// Load daemon config, profiles, and preflight checks, selecting for `app`.
    pub fn load(source: &ConfigSource, keymap: &Keymap, app: Option<&Path>) -> Result<Self> {
        let (cfg, implicit_loaded) = source.load_startup()?;
        let profiles = load_profiles(&cfg)?;
        Self::from_loaded(cfg, profiles, keymap, app, implicit_loaded)
    }

    fn assemble(
        cfg: DaemonConfig,
        profiles: ProfileSet,
        hotkey: Option<(u8, u16)>,
        warnings: Vec<Finding>,
        app: Option<&Path>,
        implicit_config_loaded: bool,
    ) -> Self {
        let selection = profiles.explain_app(app, &cfg.default_profile).selection;
        Self {
            cfg,
            profiles,
            hotkey,
            selection,
            warnings,
            implicit_config_loaded,
        }
    }

    /// Re-read daemon.json and profiles as one atomic candidate.
    ///
    /// Any read, parse, directory, duplicate-name or preflight failure returns `Err`; the
    /// caller keeps this state unchanged. Live settings apply on success, while `devices`
    /// and `grab` keep their running values and are reported in `restart_only` when changed.
    pub fn reload(
        &self,
        source: &ConfigSource,
        keymap: &Keymap,
        app: Option<&Path>,
    ) -> Result<ReloadOutcome> {
        let (loaded, implicit_loaded) = source.load_inner(self.implicit_config_loaded)?;
        let profiles = load_profiles(&loaded)?;
        preflight::check_daemon(&loaded, &profiles, keymap)?;
        let restart_only = restart_only_changes(&self.cfg, &loaded);
        let mut cfg = loaded;
        cfg.devices = self.cfg.devices.clone();
        cfg.grab = self.cfg.grab;
        let check = preflight::check_daemon(&cfg, &profiles, keymap)
            .context("validating reloaded config with running devices and grab")?;
        let state = Self::assemble(
            cfg,
            profiles,
            check.hotkey,
            check.warnings,
            app,
            implicit_loaded,
        );
        let previous_profile = self.selection.profile.clone();
        Ok(ReloadOutcome {
            state,
            previous_profile,
            restart_only,
        })
    }

    /// Re-evaluate focused-app selection after focus changes.
    pub fn apply_focus(&mut self, app: Option<&Path>) -> Option<FocusChange> {
        let selection = self
            .profiles
            .explain_app(app, &self.cfg.default_profile)
            .selection;
        let previous = std::mem::replace(&mut self.selection, selection);
        if previous == self.selection {
            None
        } else {
            Some(FocusChange {
                previous,
                current: self.selection.clone(),
            })
        }
    }

    pub fn active_profile(&self) -> Option<&ProfileFile> {
        self.profiles.profiles.get(&self.selection.profile)
    }

    /// Bindings in the active profile matched by a sample, with stable gate keys.
    ///
    /// This direct match only covers plain single-key triggers. Chords and tap-hold triggers are
    /// stateful and resolve through [`crate::resolver::TriggerResolver`] built from
    /// [`RuntimeState::trigger_plan`]. Device-scoped bindings admit only samples from a matching
    /// source device, and shadow global bindings on the same key for that device.
    pub fn matching_bindings(&self, sample: &InputSample) -> Vec<MatchedBinding<'_>> {
        let Some(profile) = self.active_profile() else {
            return Vec::new();
        };
        let mut matching: Vec<(usize, &Binding, bool)> = profile
            .bindings
            .iter()
            .enumerate()
            .filter(|(_, binding)| {
                sample.matches(&binding.trigger_data)
                    && binding.matches_device(sample.device.as_ref())
            })
            .map(|(index, binding)| (index, binding, binding.device.is_some()))
            .collect();
        let specific_matches = matching.iter().any(|(_, _, scoped)| *scoped);
        matching.retain(|(_, _, scoped)| !specific_matches || *scoped);
        matching
            .into_iter()
            .map(|(index, binding, _)| MatchedBinding {
                index,
                binding,
                gate_key: crate::config::gate_key(
                    binding.id.as_deref(),
                    index,
                    binding.trigger_data.gate_code(),
                ),
            })
            .collect()
    }

    /// Compile the active profile's bindings for the trigger resolver.
    pub fn trigger_plan(&self) -> crate::resolver::TriggerPlan {
        crate::resolver::TriggerPlan::from_profile(self.active_profile(), self.cfg.debounce_ms)
    }
}

fn load_profiles(cfg: &DaemonConfig) -> Result<ProfileSet> {
    ProfileSet::load_dir(&cfg.profiles_dir)
        .with_context(|| format!("loading profiles from {}", cfg.profiles_dir.display()))
}

fn restart_only_changes(running: &DaemonConfig, loaded: &DaemonConfig) -> Vec<RestartOnly> {
    let mut changes = Vec::new();
    if running.devices != loaded.devices {
        changes.push(RestartOnly::Devices);
    }
    if running.grab != loaded.grab {
        changes.push(RestartOnly::Grab);
    }
    changes
}
