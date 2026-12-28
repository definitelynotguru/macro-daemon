//! Safe first-run scaffolding for a local macro-daemon configuration.
//!
//! `--init` writes a starter daemon config and one default profile, validates the exact bytes
//! through the shared preflight before writing, refuses any existing target path, and re-reads
//! the written files to confirm the generated set loads as a runnable configuration.
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::config::{
    binding_types, Binding, DaemonConfig, Macro, MacroEvent, PlaybackOptions, ProfileFile,
    ProfileMeta, ProfileSet, TriggerData, CONFIG_VERSION,
};
use crate::keymap::Keymap;
use crate::preflight;

pub const DEFAULT_CONFIG: &str = "daemon.json";
pub const DEFAULT_PROFILES_DIR: &str = "profiles";
pub const STARTER_PROFILE_FILE: &str = "default.json";

/// The two files written by [`scaffold`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scaffold {
    pub config_path: PathBuf,
    pub profile_path: PathBuf,
}

struct Starter {
    profile: ProfileFile,
    config_json: String,
    profile_json: String,
}

fn starter_config(profiles_dir: &Path) -> DaemonConfig {
    DaemonConfig {
        profiles_dir: profiles_dir.to_path_buf(),
        default_profile: "default".to_string(),
        toggle_hotkey: Some("KEY_F11".to_string()),
        ..DaemonConfig::default()
    }
}

fn starter_profile() -> ProfileFile {
    ProfileFile {
        version: CONFIG_VERSION,
        profile: ProfileMeta {
            name: "default".to_string(),
            apps: Vec::new(),
        },
        macros: vec![Macro {
            id: "m-hold-e".to_string(),
            name: "numpad4-hold-e".to_string(),
            events: vec![
                MacroEvent::key(8, true),
                MacroEvent::delay(400),
                MacroEvent::key(8, false),
            ],
            recording_options: None,
            cloud_last_updated_at: String::new(),
            is_deleted: 0,
            is_new: 0,
        }],
        bindings: vec![Binding {
            binding_type: binding_types::CUSTOM_ACTION.to_string(),
            id: Some("b-kp4".to_string()),
            config_id: None,
            macro_id: Some("m-hold-e".to_string()),
            trigger_data: TriggerData::key(92),
            playback_options_data: PlaybackOptions::default(),
            os_macro_type: String::new(),
            transparent_macro_data: None,
            is_passthrough: false,
        }],
    }
}

fn starter(profiles_dir: &Path) -> Result<Starter> {
    let config_json = format!(
        "{}\n",
        serde_json::to_string_pretty(&starter_config(profiles_dir))
            .context("serializing starter daemon config")?
    );
    let profile_json = format!(
        "{}\n",
        serde_json::to_string_pretty(&starter_profile()).context("serializing starter profile")?
    );

    let parsed_config = preflight::parse_daemon_config(&config_json)
        .context("starter daemon config failed preflight")?;
    let parsed_profile =
        preflight::parse_profile(&profile_json).context("starter profile failed preflight")?;
    let mut profiles = ProfileSet::default();
    profiles
        .profiles
        .insert(parsed_profile.profile.name.clone(), parsed_profile.clone());
    let keymap = Keymap::load_embedded()?;
    preflight::check_daemon(&parsed_config, &profiles, &keymap)
        .context("starter configuration failed daemon preflight")?;

    Ok(Starter {
        profile: parsed_profile,
        config_json,
        profile_json,
    })
}

/// Write starter files at `config_path` and `profiles_dir/default.json`.
///
/// Refuses to run when either target path already exists or when the target directories cannot
/// accept the starter set, and leaves existing files untouched in every failure case.
pub fn scaffold(config_path: &Path, profiles_dir: &Path) -> Result<Scaffold> {
    let profile_path = profiles_dir.join(STARTER_PROFILE_FILE);
    if config_path == profile_path {
        bail!(
            "config path and starter profile path are both `{}`; --init left every path unchanged",
            config_path.display()
        );
    }
    let starter = starter(profiles_dir)?;

    let config_exists = path_entry_exists(config_path)?;
    let profiles_meta = match std::fs::metadata(profiles_dir) {
        Ok(meta) => Some(meta),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(err).with_context(|| format!("checking {}", profiles_dir.display()))
        }
    };
    let profile_exists = match &profiles_meta {
        Some(meta) if meta.is_dir() => path_entry_exists(&profile_path)?,
        _ => false,
    };

    let mut existing = Vec::new();
    if config_exists {
        existing.push(config_path.display().to_string());
    }
    if profile_exists {
        existing.push(profile_path.display().to_string());
    }
    if !existing.is_empty() {
        let paths = existing
            .iter()
            .map(|path| format!("`{path}`"))
            .collect::<Vec<_>>()
            .join(", ");
        bail!("refusing to overwrite existing {paths}; --init left every path unchanged");
    }

    match profiles_meta {
        Some(meta) if meta.is_dir() => {
            ProfileSet::validate_replacement(profiles_dir, &profile_path, &starter.profile)
                .with_context(|| {
                    format!(
                        "validating the starter profile against existing profiles in {}",
                        profiles_dir.display()
                    )
                })?;
        }
        Some(_) => bail!(
            "profiles directory `{}` exists and is not a directory; --init left every path unchanged",
            profiles_dir.display()
        ),
        None => {}
    }

    if let Some(parent) = config_path.parent() {
        if !parent.as_os_str().is_empty() {
            match std::fs::metadata(parent) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => bail!(
                    "config directory `{}` exists and is not a directory; --init left every path unchanged",
                    parent.display()
                ),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(err).with_context(|| format!("checking {}", parent.display()))
                }
            }
        }
    }

    std::fs::create_dir_all(profiles_dir)
        .with_context(|| format!("creating profiles directory {}", profiles_dir.display()))?;
    if let Some(parent) = config_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating config directory {}", parent.display()))?;
        }
    }

    let mut created = Vec::new();
    write_new_file(config_path, starter.config_json.as_bytes())?;
    created.push(config_path.to_path_buf());
    if let Err(err) = write_new_file(&profile_path, starter.profile_json.as_bytes()) {
        cleanup_created(&created);
        return Err(err);
    }
    created.push(profile_path.clone());

    if let Err(err) = verify_written(config_path) {
        cleanup_created(&created);
        return Err(err.context("generated starter configuration failed validation"));
    }

    Ok(Scaffold {
        config_path: config_path.to_path_buf(),
        profile_path,
    })
}

fn path_entry_exists(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("checking {}", path.display())),
    }
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            bail!("refusing to overwrite existing `{}`", path.display());
        }
        Err(err) => return Err(err).with_context(|| format!("creating {}", path.display())),
    };
    if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(err).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

fn cleanup_created(paths: &[PathBuf]) {
    for path in paths.iter().rev() {
        let _ = std::fs::remove_file(path);
    }
}

fn verify_written(config_path: &Path) -> Result<()> {
    let cfg = DaemonConfig::load(config_path)?;
    let profiles = ProfileSet::load_dir(&cfg.profiles_dir).with_context(|| {
        format!(
            "loading generated profiles from {}",
            cfg.profiles_dir.display()
        )
    })?;
    let keymap = Keymap::load_embedded()?;
    preflight::check_daemon(&cfg, &profiles, &keymap)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{ConfigSource, RuntimeState};

    #[test]
    fn scaffolded_files_load_through_runtime_preflight() {
        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join(DEFAULT_CONFIG);
        let profiles_dir = tmp.path().join(DEFAULT_PROFILES_DIR);
        let scaffold = scaffold(&config_path, &profiles_dir).unwrap();
        assert_eq!(scaffold.config_path, config_path);
        assert_eq!(
            scaffold.profile_path,
            profiles_dir.join(STARTER_PROFILE_FILE)
        );

        let source = ConfigSource::new(Some(config_path), None, Vec::new());
        let keymap = Keymap::load_embedded().unwrap();
        let runtime = RuntimeState::load(&source, &keymap, None).unwrap();
        assert_eq!(runtime.selection.profile, "default");
        assert_eq!(runtime.cfg.toggle_hotkey.as_deref(), Some("KEY_F11"));
        assert!(runtime.cfg.devices.is_empty());
        assert!(runtime.warnings.is_empty());
        let profile = runtime.active_profile().expect("default profile loads");
        assert_eq!(profile.macros.len(), 1);
        assert_eq!(profile.bindings.len(), 1);
        assert_eq!(profile.macros[0].events.len(), 3);
        assert_eq!(profile.bindings[0].trigger_data.hid_code, 92);
        assert_eq!(profile.bindings[0].macro_id.as_deref(), Some("m-hold-e"));
    }
}
