//! CLI + daemon lifecycle.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use clap::Parser;

use macro_daemon::apprule;
use macro_daemon::clock::{CancelToken, Jitter};
use macro_daemon::config::{
    binding_types, Binding, DaemonConfig, MacroEvent, PlaybackOptions, PlaybackType, ProfileSet,
    TriggerData,
};
use macro_daemon::engine::{plan_offsets, Runner};
use macro_daemon::init;
use macro_daemon::inject::{Injector, MockInjector, SharedInjector, UinputInjector};
use macro_daemon::keymap::{Key, KeySearchError, Keymap};
use macro_daemon::preflight;
use macro_daemon::readiness;
use macro_daemon::runtime::{ConfigSource, RuntimeState};
use macro_daemon::trigger::{self, InputSample};

const MAX_CONCURRENT_MACROS: usize = 4;

#[derive(Parser, Debug)]
#[command(
    name = "macro-daemon",
    about = "Vendor-neutral macro daemon (evdev triggers, uinput injection)",
    version
)]
struct Cli {
    /// Path to daemon config (JSON). Defaults to ./daemon.json when present.
    #[arg(short, long)]
    config: Option<PathBuf>,

    /// Override the profiles directory.
    #[arg(long)]
    profiles: Option<PathBuf>,

    /// Create starter daemon.json and profiles/default.json, then exit. Never overwrites.
    #[arg(
        long,
        conflicts_with_all = [
            "key",
            "validate",
            "list_devices",
            "dry_run",
            "doctor",
            "trace",
            "explain_app",
            "devices",
        ]
    )]
    init: bool,

    /// Look up a key in the embedded keymap by label, name, or HID usage, then exit.
    #[arg(
        long,
        visible_alias = "lookup-key",
        value_name = "QUERY",
        conflicts_with_all = [
            "init",
            "validate",
            "list_devices",
            "dry_run",
            "doctor",
            "trace",
            "explain_app",
            "devices",
        ]
    )]
    key: Option<String>,

    /// evdev device nodes to read triggers from (repeatable). Overrides the config.
    #[arg(short = 'd', long = "device")]
    devices: Vec<PathBuf>,

    /// Validate configuration and exit.
    #[arg(long)]
    validate: bool,

    /// List readable input devices and exit.
    #[arg(long)]
    list_devices: bool,

    /// Execute nothing for real: log what would be injected.
    #[arg(long)]
    dry_run: bool,

    /// Check configuration validity and device readiness separately, then exit.
    #[arg(long)]
    doctor: bool,

    /// Print a timed trace of one macro (`PROFILE:MACRO_ID`) and exit.
    #[arg(long, value_name = "PROFILE:MACRO")]
    trace: Option<String>,

    /// Explain which profile and app rule win for an executable path, then exit.
    #[arg(long, value_name = "PATH")]
    explain_app: Option<PathBuf>,

    /// Log filter (tracing EnvFilter syntax).
    #[arg(long, default_value = "info")]
    log: String,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(&cli.log)),
        )
        .with_target(false)
        .init();

    if let Some(query) = &cli.key {
        return lookup_key(query);
    }

    if cli.init {
        return run_init(&cli);
    }

    let source = config_source(&cli);
    let (cfg, implicit_config_loaded) = source.load_startup()?;

    if cli.list_devices {
        list_devices();
        return Ok(());
    }

    if cli.doctor {
        return doctor(&cfg);
    }

    let profiles = ProfileSet::load_dir(&cfg.profiles_dir)
        .with_context(|| format!("loading profiles from {}", cfg.profiles_dir.display()))?;

    if let Some(app) = &cli.explain_app {
        return explain_app(&cfg, &profiles, app);
    }

    if let Some(spec) = cli.trace {
        return trace_macro(&cfg, &profiles, &spec);
    }

    if cli.validate {
        return validate_report(&cfg, &profiles);
    }

    daemon(cfg, profiles, cli.dry_run, source, implicit_config_loaded)
}

fn config_source(cli: &Cli) -> ConfigSource {
    ConfigSource::new(
        cli.config.clone(),
        cli.profiles.clone(),
        cli.devices.clone(),
    )
}

fn lookup_key(query: &str) -> Result<()> {
    let keymap = Keymap::load_embedded()?;
    match keymap.search(query) {
        Ok(key) => {
            println!("{}", describe_key(&key));
            Ok(())
        }
        Err(KeySearchError::Ambiguous(keys)) => {
            let mut message = format!(
                "key `{}` matches {} keys; use a more specific name:",
                query.trim(),
                keys.len()
            );
            for key in &keys {
                message.push_str(&format!("\n  {}", describe_key(key)));
            }
            bail!("{message}");
        }
        Err(KeySearchError::Unknown) => bail!(
            "unknown key `{}`; try a label or name (`Numpad 4`, `4`, `E`, `LeftCtrl`, `KEY_KP4`) or a HID usage (`0x5c`, `92`)",
            query.trim()
        ),
    }
}

fn describe_key(key: &Key) -> String {
    let label = key.label.as_deref().unwrap_or(&key.name);
    format!(
        "{label}: hid=0x{:02x} ({}), page={}, evdev={} ({})",
        key.code, key.code, key.page, key.name, key.evdev
    )
}

fn run_init(cli: &Cli) -> Result<()> {
    let config = cli
        .config
        .clone()
        .unwrap_or_else(|| PathBuf::from(init::DEFAULT_CONFIG));
    let profiles = cli
        .profiles
        .clone()
        .unwrap_or_else(|| PathBuf::from(init::DEFAULT_PROFILES_DIR));
    let scaffold = init::scaffold(&config, &profiles)?;
    println!("created {}", scaffold.config_path.display());
    println!("created {}", scaffold.profile_path.display());
    if scaffold.config_path == Path::new(init::DEFAULT_CONFIG) {
        println!("starter configuration validated; run `macro-daemon --validate` to inspect it");
    } else {
        println!(
            "starter configuration validated; run `macro-daemon --config {} --validate` to inspect it",
            scaffold.config_path.display()
        );
    }
    Ok(())
}

fn explain_app(cfg: &DaemonConfig, profiles: &ProfileSet, app: &std::path::Path) -> Result<()> {
    let keymap = Keymap::load_embedded()?;
    let check = preflight::check_daemon(cfg, profiles, &keymap)?;
    for warning in &check.warnings {
        eprintln!("warning: {warning}");
    }
    let explanation = profiles.explain_app(Some(app), &cfg.default_profile);
    println!("app: {}", app.display());
    println!("selected profile: {}", explanation.selection.profile);
    println!("winning rule: {}", explanation.selection.rule_label());
    if explanation.matches.is_empty() {
        println!("matching rules: none");
    } else {
        println!("matching rules (highest precedence first):");
        for rule in &explanation.matches {
            println!("  {}: {} ({})", rule.profile, rule.rule, rule.kind.label());
        }
    }
    Ok(())
}

fn list_devices() {
    let found = trigger::discover_devices(Some(trigger::VIRTUAL_DEVICE_NAME));
    if found.is_empty() {
        eprintln!(
            "no readable input devices found.\n\
             Add your user to the `input` group and log back in:\n  \
             sudo usermod -aG input $USER"
        );
        return;
    }
    for (path, name) in trigger::open_device_names(&found) {
        println!("{}\t{}", path.display(), name);
    }
}

fn validate_report(cfg: &DaemonConfig, profiles: &ProfileSet) -> Result<()> {
    let keymap = Keymap::load_embedded()?;
    let check = preflight::check_daemon(cfg, profiles, &keymap)?;
    for warning in &check.warnings {
        eprintln!("warning: {warning}");
    }
    println!("profiles dir: {}", cfg.profiles_dir.display());
    let keymap = Keymap::load_embedded().ok();
    for (name, prof) in &profiles.profiles {
        let apps = if prof.profile.apps.is_empty() {
            String::from("-")
        } else {
            prof.profile.apps.join(", ")
        };
        println!(
            "  {:<16} macros={:<3} bindings={:<3} apps={}",
            name,
            prof.macros.len(),
            prof.bindings.len(),
            apps
        );
        for b in &prof.bindings {
            let opts = &b.playback_options_data;
            println!(
                "      {:<22} trigger hid=0x{:02x} page={} type={} dir={:<2}  playback={} (client {} / wire {}) repeats={} delay={}ms",
                b.binding_type,
                b.trigger_data.hid_code,
                b.trigger_data.page,
                b.trigger_data.trigger_type,
                b.trigger_data.direction,
                opts.playback_type,
                opts.playback_type.to_client(),
                opts.playback_type.to_wire(),
                opts.num_repeat,
                opts.repeat_delay
            );
        }
        if let Some(keymap) = &keymap {
            for macro_def in &prof.macros {
                if macro_def.is_deleted != 0 {
                    continue;
                }
                for press in macro_daemon::engine::unmatched_presses(&macro_def.events, keymap) {
                    println!(
                        "      warning: macro `{}` ({}) leaves {} pressed at end; intentional holds are kept and released on error, cancel, disable, reload, or shutdown",
                        macro_def.id, macro_def.name, press
                    );
                }
            }
        }
    }
    println!(
        "default profile: {}",
        profiles.select_for(None, &cfg.default_profile)
    );
    print_readiness(
        "device readiness (separate from file validity):",
        &readiness::check(cfg),
    );
    Ok(())
}

fn doctor(cfg: &DaemonConfig) -> Result<()> {
    let keymap = Keymap::load_embedded()?;
    let profiles = ProfileSet::load_dir(&cfg.profiles_dir)
        .with_context(|| format!("loading profiles from {}", cfg.profiles_dir.display()));
    let mut config_ok = true;
    match profiles {
        Ok(profiles) => match preflight::check_daemon(cfg, &profiles, &keymap) {
            Ok(check) => {
                println!("config: OK");
                println!("  profiles dir: {}", cfg.profiles_dir.display());
                println!("  profiles: {}", profiles.profiles.len());
                println!(
                    "  default profile: {}",
                    profiles.select_for(None, &cfg.default_profile)
                );
                if let Some(spec) = &cfg.toggle_hotkey {
                    println!("  toggle hotkey: {spec}");
                }
                for warning in &check.warnings {
                    println!("  warning: {warning}");
                }
            }
            Err(err) => {
                config_ok = false;
                println!("config: FAIL");
                println!("  error: {err:#}");
            }
        },
        Err(err) => {
            config_ok = false;
            println!("config: FAIL");
            println!("  error: {err:#}");
        }
    }
    let state = readiness::check(cfg);
    print_readiness("device readiness:", &state);
    if !config_ok {
        bail!("configuration is not valid");
    }
    if !state.daemon_can_start() {
        bail!("device readiness check failed");
    }
    Ok(())
}

fn print_readiness(header: &str, state: &readiness::Readiness) {
    println!("{header}");
    println!(
        "  uinput:   {}: {}",
        status_label(state.uinput.is_ready()),
        state.uinput.detail()
    );
    println!(
        "  triggers: {}: {}",
        status_label(state.triggers.is_ready()),
        state.triggers.detail()
    );
    println!(
        "  focus:    {}: {}",
        status_label(state.focus.is_ready()),
        state.focus.detail()
    );
}

fn status_label(ready: bool) -> &'static str {
    if ready {
        "ready"
    } else {
        "not ready"
    }
}

// ---------------------------------------------------------------------------
// Trace mode
// ---------------------------------------------------------------------------

fn trace_macro(_cfg: &DaemonConfig, profiles: &ProfileSet, spec: &str) -> Result<()> {
    let (profile_name, macro_id) = spec
        .split_once(':')
        .context("--trace expects PROFILE:MACRO_ID")?;
    let prof = profiles
        .profiles
        .get(profile_name)
        .with_context(|| format!("no profile named `{profile_name}`"))?;
    let mac = prof
        .macro_by_id(macro_id)
        .with_context(|| format!("no macro `{macro_id}` in profile `{profile_name}`"))?;

    let binding = prof
        .bindings
        .iter()
        .find(|b| b.macro_id.as_deref() == Some(macro_id))
        .cloned()
        .unwrap_or_else(|| Binding {
            binding_type: binding_types::CUSTOM_ACTION.into(),
            id: None,
            config_id: None,
            macro_id: Some(macro_id.to_string()),
            trigger_data: TriggerData::key(0),
            playback_options_data: PlaybackOptions::default(),
            os_macro_type: String::new(),
            is_passthrough: false,
            transparent_macro_data: None,
        });

    let opts = binding.playback_options_data;
    let keymap = Keymap::load_embedded()?;
    let plan = plan_offsets(&mac.events);

    println!(
        "macro `{}` ({}) from profile `{}`",
        mac.name, mac.id, profile_name
    );
    println!(
        "playback: {}  client#{} wire#{}  num_repeat={} repeat_delay={}ms",
        opts.playback_type,
        opts.playback_type.to_client(),
        opts.playback_type.to_wire(),
        opts.num_repeat,
        opts.repeat_delay
    );
    println!();

    let runs = match opts.playback_type {
        PlaybackType::PlayOnce => 1u32,
        PlaybackType::RepeatNTimes => u32::from(opts.num_repeat.max(1)),
        _ => 1,
    };

    let mut t_total = 0u64;
    for run in 0..runs {
        if run > 0 && opts.playback_type.uses_repeat_delay() {
            println!("  +{:>5}ms  [repeat_delay]", u64::from(opts.repeat_delay));
            t_total += u64::from(opts.repeat_delay);
        }
        for (i, ev) in mac.events.iter().enumerate() {
            let at = plan.get(i).copied().unwrap_or(0);
            println!(
                "  +{:>5}ms  run{}  type={} page={} code=0x{:02x} extra={} -> {}",
                at,
                run + 1,
                ev.event_type,
                ev.page,
                ev.code,
                ev.extra_data,
                describe_event(&keymap, ev)
            );
            t_total = t_total.max(at);
        }
    }
    println!();
    println!(
        "runs={runs}  single_run_ms={}  total_ms≈{}",
        plan.last().copied().unwrap_or(0),
        t_total
    );
    Ok(())
}

fn describe_event(km: &Keymap, ev: &MacroEvent) -> String {
    use macro_daemon::config::EventType;
    match ev.event_type {
        EventType::KeyboardKey => {
            if ev.page == macro_daemon::keymap::PAGE_CONSUMER {
                match macro_daemon::keymap::consumer_usage_to_evdev(ev.code) {
                    Some(c) => format!("consumer evdev {c} {}", updown(ev.extra_data)),
                    None => "consumer usage unmapped (skipped)".into(),
                }
            } else {
                match km.lookup(ev.page, ev.code) {
                    Some(k) => format!("{} ({}) {}", k.name, k.evdev, updown(ev.extra_data)),
                    None => format!("unmapped HID 0x{:02x} (skipped)", ev.code),
                }
            }
        }
        EventType::MouseButton | EventType::MouseExtraButton => {
            match macro_daemon::keymap::mouse_button_code(ev.code) {
                Some(c) => format!("BTN 0x{c:x} {}", updown(ev.extra_data)),
                None => "bad button code (skipped)".into(),
            }
        }
        EventType::MouseWheel => format!("REL_WHEEL {}", signed_tiny(ev.extra_data)),
        EventType::MouseTilt => format!("REL_HWHEEL {}", signed_tiny(ev.extra_data)),
        EventType::Delay => format!("sleep {}ms", ev.extra_data),
        EventType::RepeatMarker => "engine metadata (ignored)".into(),
    }
}

fn updown(v: u32) -> &'static str {
    if v != 0 {
        "down"
    } else {
        "up"
    }
}

fn signed_tiny(v: u32) -> i32 {
    match v {
        255 => -1,
        other => other as i32,
    }
}

// ---------------------------------------------------------------------------
// Daemon
// ---------------------------------------------------------------------------

fn daemon(
    cfg: DaemonConfig,
    profiles: ProfileSet,
    dry_run: bool,
    config_source: ConfigSource,
    implicit_config_loaded: bool,
) -> Result<()> {
    let keymap = Arc::new(Keymap::load_embedded()?);
    tracing::info!(keys = keymap.len(), "keymap loaded");

    let mut runtime =
        RuntimeState::from_loaded(cfg, profiles, &keymap, None, implicit_config_loaded)?;
    for warning in &runtime.warnings {
        tracing::warn!(warning = %warning, "configuration warning");
    }
    tracing::info!(
        profile = %runtime.selection.profile,
        winning_rule = %runtime.selection.rule_label(),
        "active profile"
    );
    tracing::info!(
        "SIGHUP reloads profiles_dir, default_profile, jitter_ms, toggle_hotkey, \
         focus_poll_ms and debounce_ms; devices and grab require a restart"
    );

    let injector: Arc<SharedInjector> = if dry_run {
        tracing::warn!("dry-run: no events will be injected");
        Arc::new(SharedInjector::new(Box::new(MockInjector::new())))
    } else {
        let dev = UinputInjector::create(trigger::VIRTUAL_DEVICE_NAME)?;
        tracing::info!(device = dev.describe(), "uinput device created");
        Arc::new(SharedInjector::new(Box::new(dev)))
    };

    let mut devices = runtime.cfg.devices.clone();
    if devices.is_empty() {
        devices = trigger::discover_devices(Some(trigger::VIRTUAL_DEVICE_NAME));
        if devices.is_empty() && !dry_run {
            bail!(
                "no trigger devices. List candidates with --list-devices, then pass \
                 -d /dev/input/eventN (needs membership in the `input` group)"
            );
        }
        if devices.is_empty() {
            tracing::warn!("dry-run with no trigger devices; nothing can fire");
        } else {
            tracing::info!(count = devices.len(), "auto-discovered trigger devices");
        }
    }
    for d in &devices {
        if !d.exists() {
            bail!("trigger device {} does not exist", d.display());
        }
        if let Ok(dev) = evdev::Device::open(d) {
            if dev.name() == Some(trigger::VIRTUAL_DEVICE_NAME) {
                bail!(
                    "refusing to read {}: it is this daemon's own virtual device",
                    d.display()
                );
            }
        }
    }

    // Shared runtime state.
    let held: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> = Arc::new(Mutex::new(HashMap::new()));
    let toggles: Arc<Mutex<HashMap<String, bool>>> = Arc::new(Mutex::new(HashMap::new()));
    let runs: RunRegistry = Arc::new(Mutex::new(HashMap::new()));
    let next_run = Arc::new(AtomicU64::new(1));
    let last_fire: Arc<Mutex<HashMap<String, Instant>>> = Arc::new(Mutex::new(HashMap::new()));
    let inflight = Arc::new(AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let stop = Arc::new(AtomicBool::new(false));
    let reload = Arc::new(AtomicBool::new(false));
    let mut current_app: Option<PathBuf> = None;

    spawn_signal_thread(stop.clone(), reload.clone())?;

    // Focus watcher: per-application profile switching (MACRO_SPEC.md §D.4).
    let (focus_tx, focus_rx) = std::sync::mpsc::channel();
    let (focus_wake_tx, focus_wake_rx) = std::sync::mpsc::channel::<()>();
    let focus_poll_ms = Arc::new(AtomicU64::new(runtime.cfg.focus_poll_ms));
    apprule::spawn_watcher(focus_poll_ms.clone(), focus_wake_rx, focus_tx, stop.clone());

    // Trigger readers.
    let (tx, rx) = std::sync::mpsc::channel::<InputSample>();
    for dev in &devices {
        trigger::spawn_reader(dev.clone(), runtime.cfg.grab, (*keymap).clone(), tx.clone())?;
    }
    drop(tx);

    tracing::info!("running (SIGHUP reloads profiles, Ctrl-C stops)");

    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }

        if reload.swap(false, Ordering::SeqCst) {
            match runtime.reload(&config_source, &keymap, current_app.as_deref()) {
                Ok(outcome) => {
                    tracing::info!(
                        from = %outcome.previous_profile,
                        profile = %outcome.state.selection.profile,
                        app = %display_app(current_app.as_deref()),
                        winning_rule = %outcome.state.selection.rule_label(),
                        "profiles reloaded (SIGHUP)"
                    );
                    for warning in &outcome.state.warnings {
                        tracing::warn!(warning = %warning, "configuration warning");
                    }
                    if !outcome.restart_only.is_empty() {
                        let fields = outcome
                            .restart_only
                            .iter()
                            .map(|setting| setting.field())
                            .collect::<Vec<_>>()
                            .join(", ");
                        tracing::warn!(
                            fields = %fields,
                            "restart-only settings changed; keeping running values until restart"
                        );
                    }
                    runtime = outcome.state;
                    focus_poll_ms.store(runtime.cfg.focus_poll_ms, Ordering::Relaxed);
                    let _ = focus_wake_tx.send(());
                    stop_active_macros(&held, &toggles, &runs, &injector);
                }
                Err(e) => {
                    let error = format!("{e:#}");
                    tracing::error!(
                        error = %error,
                        "reload failed; keeping previous config and profiles"
                    );
                }
            }
        }

        while let Ok(app) = focus_rx.try_recv() {
            current_app = app;
            if let Some(change) = runtime.apply_focus(current_app.as_deref()) {
                if change.profile_changed() {
                    tracing::info!(
                        from = %change.previous.profile,
                        to = %change.current.profile,
                        app = %display_app(current_app.as_deref()),
                        winning_rule = %change.current.rule_label(),
                        "profile switch"
                    );
                    // Bindings from the profile we left are gone; close their loops now or they
                    // keep running until the iteration cap.
                    stop_active_macros(&held, &toggles, &runs, &injector);
                }
            }
        }

        let sample = match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(s) => s,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };

        if let Some((page, hid)) = runtime.hotkey {
            if sample.is_hotkey(page, hid) {
                let was = enabled.fetch_xor(true, Ordering::SeqCst);
                let now_enabled = !was;
                tracing::warn!(enabled = now_enabled, "daemon toggled by hotkey");
                if !now_enabled {
                    stop_active_macros(&held, &toggles, &runs, &injector);
                }
                continue;
            }
        }

        if !enabled.load(Ordering::Relaxed) {
            continue;
        }

        let Some(profile) = runtime.active_profile().cloned() else {
            continue;
        };

        for matched in runtime.matching_bindings(&sample) {
            let idx = matched.index;
            let binding = matched.binding;
            let key = matched.gate_key;

            if !sample.pressed {
                release_binding(&held, &runs, &key);
                continue;
            }

            // Debounce: skip re-triggers inside the configured window.
            {
                let mut lf = last_fire.lock().unwrap();
                let now = Instant::now();
                if let Some(prev) = lf.get(&key) {
                    if now.duration_since(*prev) < Duration::from_millis(runtime.cfg.debounce_ms) {
                        continue;
                    }
                }
                lf.insert(key.clone(), now);
            }

            match binding.binding_type.as_str() {
                binding_types::CUSTOM_ACTION => {
                    let Some(mac) = binding
                        .macro_id
                        .as_deref()
                        .and_then(|id| profile.macro_by_id(id))
                        .cloned()
                    else {
                        tracing::error!(binding = idx, "customAction without a resolvable macro");
                        continue;
                    };
                    fire(
                        &runtime.cfg,
                        &keymap,
                        &injector,
                        &inflight,
                        &held,
                        &toggles,
                        &runs,
                        &next_run,
                        key,
                        mac.events,
                        binding.playback_options_data,
                        mac.name,
                    );
                }
                binding_types::TRANSPARENT_MACRO => {
                    let Some(data) = binding.transparent_macro_data else {
                        tracing::error!(binding = idx, "transparentMacro without data");
                        continue;
                    };
                    let event_type = match data.macro_type {
                        0 => macro_daemon::config::EventType::MouseButton,
                        2 => macro_daemon::config::EventType::KeyboardKey,
                        other => {
                            tracing::warn!(kind = other, "unsupported transparent macro kind");
                            continue;
                        }
                    };
                    let pressed = MacroEvent {
                        event_type,
                        page: data.page,
                        code: data.hid_code,
                        extra_data: 1,
                        timestamp: 0,
                    };
                    let release = MacroEvent {
                        extra_data: 0,
                        ..pressed
                    };
                    fire(
                        &runtime.cfg,
                        &keymap,
                        &injector,
                        &inflight,
                        &held,
                        &toggles,
                        &runs,
                        &next_run,
                        key,
                        vec![pressed, release],
                        PlaybackOptions {
                            playback_type: PlaybackType::PlayOnce,
                            ..Default::default()
                        },
                        format!("transparent#{idx}"),
                    );
                }
                binding_types::OS_MACRO_ACTION | binding_types::TEXT_MACRO => {
                    // §D.3: the original converts these into HID events. We have no
                    // text→HID mapping (that needs a Windows keyboard layout), so refuse
                    // loudly rather than silently doing nothing.
                    tracing::warn!(
                        binding = idx,
                        kind = %binding.binding_type,
                        "[SPEC-GAP] MACRO_SPEC.md §B.1: text/OS macro expansion not implemented"
                    );
                }
                other => {
                    tracing::debug!(binding = idx, kind = other, "unhandled binding type");
                }
            }
        }
    }

    tracing::info!("shutting down");
    stop_active_macros(&held, &toggles, &runs, &injector);
    Ok(())
}

#[derive(Clone)]
struct ActiveRun {
    key: String,
    gate: Option<Arc<AtomicBool>>,
    interrupt_on_release: bool,
    cancel: CancelToken,
}

type RunRegistry = Arc<Mutex<HashMap<u64, ActiveRun>>>;

fn display_app(app: Option<&std::path::Path>) -> String {
    app.map(|path| path.display().to_string())
        .unwrap_or_default()
}

fn stop_active_macros(
    held: &Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    toggles: &Arc<Mutex<HashMap<String, bool>>>,
    runs: &RunRegistry,
    injector: &SharedInjector,
) {
    for (_, flag) in held.lock().unwrap().drain() {
        flag.store(false, Ordering::SeqCst);
    }
    let active: Vec<ActiveRun> = {
        let mut registry = runs.lock().unwrap();
        registry.drain().map(|(_, run)| run).collect()
    };
    for run in &active {
        if let Some(flag) = &run.gate {
            flag.store(false, Ordering::SeqCst);
        }
        run.cancel.cancel();
    }
    toggles.lock().unwrap().clear();
    injector.release_all();
}

fn cancel_runs_for_key(runs: &RunRegistry, key: &str) {
    let registry = runs.lock().unwrap();
    for run in registry.values() {
        if run.key == key && run.gate.is_some() {
            if let Some(flag) = &run.gate {
                flag.store(false, Ordering::SeqCst);
            }
            run.cancel.cancel();
        }
    }
}

fn release_binding(
    held: &Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    runs: &RunRegistry,
    key: &str,
) {
    if let Some(flag) = held.lock().unwrap().get(key) {
        flag.store(false, Ordering::SeqCst);
    }
    let registry = runs.lock().unwrap();
    for run in registry.values() {
        if run.key == key && run.gate.is_some() {
            if let Some(flag) = &run.gate {
                flag.store(false, Ordering::SeqCst);
            }
            if run.interrupt_on_release {
                run.cancel.cancel();
            }
        }
    }
}

fn remove_own_run(runs: &RunRegistry, run_id: u64) {
    runs.lock().unwrap().remove(&run_id);
}

#[allow(clippy::too_many_arguments)]
fn fire(
    cfg: &DaemonConfig,
    keymap: &Arc<Keymap>,
    injector: &Arc<SharedInjector>,
    inflight: &Arc<AtomicUsize>,
    held: &Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    toggles: &Arc<Mutex<HashMap<String, bool>>>,
    runs: &RunRegistry,
    next_run: &Arc<AtomicU64>,
    key: String,
    events: Vec<MacroEvent>,
    opts: PlaybackOptions,
    label: String,
) {
    if inflight.fetch_add(1, Ordering::SeqCst) >= MAX_CONCURRENT_MACROS {
        inflight.fetch_sub(1, Ordering::SeqCst);
        tracing::warn!(macro = %label, "too many concurrent macros; trigger ignored");
        return;
    }

    // Decide the loop gate before spawning, so the flag is set the instant the trigger fires.
    let gate_flag: Option<Arc<AtomicBool>> = match opts.playback_type {
        PlaybackType::PlayOnce | PlaybackType::RepeatNTimes => None,
        PlaybackType::RepeatWhilePressed
        | PlaybackType::ToggleHold
        | PlaybackType::HoldWhilePressed => {
            let flag = Arc::new(AtomicBool::new(true));
            held.lock().unwrap().insert(key.clone(), flag.clone());
            Some(flag)
        }
        PlaybackType::ToggleRepeat => {
            let mut map = toggles.lock().unwrap();
            let entry = map.entry(key.clone()).or_insert(false);
            *entry = !*entry;
            let on = *entry;
            tracing::info!(macro = %label, on, "toggleRepeat");
            if !on {
                // Second press: clear the gate and stop the running loop now.
                if let Some(flag) = held.lock().unwrap().get(&key) {
                    flag.store(false, Ordering::SeqCst);
                }
                cancel_runs_for_key(runs, &key);
                inflight.fetch_sub(1, Ordering::SeqCst);
                return;
            }
            let flag = Arc::new(AtomicBool::new(true));
            held.lock().unwrap().insert(key.clone(), flag.clone());
            Some(flag)
        }
    };

    let run_id = next_run.fetch_add(1, Ordering::Relaxed);
    let cancel = CancelToken::new();
    let interrupt_on_release = matches!(
        opts.playback_type,
        PlaybackType::RepeatWhilePressed | PlaybackType::HoldWhilePressed
    );
    runs.lock().unwrap().insert(
        run_id,
        ActiveRun {
            key: key.clone(),
            gate: gate_flag.clone(),
            interrupt_on_release,
            cancel: cancel.clone(),
        },
    );

    let keymap = keymap.clone();
    let inflight = inflight.clone();
    let held_worker = held.clone();
    let runs_worker = runs.clone();
    let jitter = Jitter {
        max_ms: cfg.jitter_ms,
    };
    let run_key = key.clone();
    let opts_copy = opts;
    // The closure needs its own handles: `label`/`inflight` are still used below for the
    // spawn-failure path.
    let label_worker = label.clone();
    let inflight_worker = inflight.clone();
    let mut injection = injector.run();

    let spawn = thread::Builder::new()
        .name(format!("macro:{}", label))
        .spawn(move || {
            // Claim ownership per emission, not per run: a looping macro sleeps between
            // events and must not hold the device for its whole lifetime.
            let mut wait = macro_daemon::clock::RealWait;
            let mut runner = Runner::new(&mut injection, &keymap, &mut wait)
                .with_jitter(jitter)
                .with_cancel(cancel);

            let worker_gate = gate_flag.clone();
            let mut gate = move |_iteration: u32| -> bool {
                match &gate_flag {
                    Some(f) => f.load(Ordering::SeqCst),
                    None => false,
                }
            };

            match runner.execute(&events, &opts_copy, &mut gate) {
                Ok(stats) => tracing::info!(
                    macro = %label_worker,
                    iterations = stats.iterations,
                    injected = stats.injected,
                    skipped = stats.skipped,
                    planned_ms = stats.planned_ms,
                    cancelled = stats.cancelled,
                    "macro finished"
                ),
                Err(e) => tracing::error!(macro = %label_worker, error = %e, "macro failed"),
            }

            remove_own_gate(&held_worker, &run_key, worker_gate.as_ref());
            remove_own_run(&runs_worker, run_id);
            inflight_worker.fetch_sub(1, Ordering::SeqCst);
        });

    if let Err(e) = spawn {
        remove_own_run(runs, run_id);
        inflight.fetch_sub(1, Ordering::SeqCst);
        tracing::error!(macro = %label, error = %e, "could not spawn macro thread");
    }
}

fn remove_own_gate(
    held: &Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    key: &str,
    gate_flag: Option<&Arc<AtomicBool>>,
) {
    let Some(flag) = gate_flag else {
        return;
    };
    let mut map = held.lock().unwrap();
    if map
        .get(key)
        .is_some_and(|current| Arc::ptr_eq(current, flag))
    {
        map.remove(key);
    }
}

fn spawn_signal_thread(stop: Arc<AtomicBool>, reload: Arc<AtomicBool>) -> Result<()> {
    // `signal_hook::flag` installs a plain handler that flips an atomic — no iterator thread,
    // no self-pipe, nothing that can wedge or take the process down with it.
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::flag;

    flag::register(SIGHUP, reload.clone()).context("registering SIGHUP")?;
    flag::register(SIGINT, stop.clone()).context("registering SIGINT")?;
    flag::register(SIGTERM, stop.clone()).context("registering SIGTERM")?;
    tracing::debug!("signal handlers installed (SIGHUP=reload, SIGINT/SIGTERM=stop)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_active_macros_clears_gates_and_toggles() {
        let held: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let toggles: Arc<Mutex<HashMap<String, bool>>> = Arc::new(Mutex::new(HashMap::new()));
        let runs: RunRegistry = Arc::new(Mutex::new(HashMap::new()));
        let flag = Arc::new(AtomicBool::new(true));
        let cancel = CancelToken::new();
        held.lock().unwrap().insert("b1".into(), flag.clone());
        toggles.lock().unwrap().insert("b1".into(), true);
        runs.lock().unwrap().insert(
            1,
            ActiveRun {
                key: "b1".into(),
                gate: Some(flag.clone()),
                interrupt_on_release: true,
                cancel: cancel.clone(),
            },
        );
        let injector = SharedInjector::new(Box::new(MockInjector::new()));

        stop_active_macros(&held, &toggles, &runs, &injector);

        assert!(!flag.load(Ordering::SeqCst), "loop gates must close");
        assert!(cancel.is_cancelled(), "active runs must be cancelled");
        assert!(held.lock().unwrap().is_empty());
        assert!(runs.lock().unwrap().is_empty());
        assert!(
            toggles.lock().unwrap().is_empty(),
            "toggleRepeat must reset"
        );
    }

    #[test]
    fn stale_worker_only_removes_its_own_gate() {
        let held: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let old = Arc::new(AtomicBool::new(false));
        let new = Arc::new(AtomicBool::new(true));
        held.lock().unwrap().insert("b1".into(), new.clone());

        remove_own_gate(&held, "b1", Some(&old));
        assert!(
            held.lock()
                .unwrap()
                .get("b1")
                .is_some_and(|current| Arc::ptr_eq(current, &new)),
            "a stale worker must not remove the restarted loop's gate"
        );

        remove_own_gate(&held, "b1", Some(&new));
        assert!(held.lock().unwrap().is_empty());
    }

    use std::collections::BTreeSet;
    use std::sync::Condvar;

    use macro_daemon::inject::{MockEvent, WheelAxis};

    #[derive(Default)]
    struct RecordingState {
        events: Vec<(Instant, MockEvent)>,
        down_keys: BTreeSet<i32>,
    }

    #[derive(Clone)]
    struct ThreadRecorder {
        state: Arc<Mutex<RecordingState>>,
        changed: Arc<Condvar>,
    }

    impl ThreadRecorder {
        fn new() -> Self {
            Self {
                state: Arc::new(Mutex::new(RecordingState::default())),
                changed: Arc::new(Condvar::new()),
            }
        }

        fn events(&self) -> Vec<(Instant, MockEvent)> {
            self.state.lock().unwrap().events.clone()
        }

        fn down_keys(&self) -> Vec<i32> {
            self.state
                .lock()
                .unwrap()
                .down_keys
                .iter()
                .copied()
                .collect()
        }

        fn wait_for_down(&self, code: i32, timeout: Duration) {
            let deadline = Instant::now() + timeout;
            let mut state = self.state.lock().unwrap();
            while !state.down_keys.contains(&code) {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    panic!("timed out waiting for key {code} down: {:?}", state.events);
                };
                let (next, _) = self.changed.wait_timeout(state, remaining).unwrap();
                state = next;
            }
        }

        fn wait_for_up(&self, code: i32, after: Instant, timeout: Duration) {
            let deadline = Instant::now() + timeout;
            let mut state = self.state.lock().unwrap();
            let released = |state: &RecordingState| {
                state.events.iter().any(|(at, event)| {
                    *at >= after
                        && matches!(
                            event,
                            MockEvent::Key {
                                code: event_code,
                                pressed: false
                            } if *event_code == code
                        )
                })
            };
            while !released(&state) {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    panic!("timed out waiting for key {code} up: {:?}", state.events);
                };
                let (next, _) = self.changed.wait_timeout(state, remaining).unwrap();
                state = next;
            }
        }
    }

    impl Injector for ThreadRecorder {
        fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
            let at = Instant::now();
            let mut state = self.state.lock().unwrap();
            state.events.push((
                at,
                MockEvent::Key {
                    code: evdev_code,
                    pressed,
                },
            ));
            if pressed {
                state.down_keys.insert(evdev_code);
            } else {
                state.down_keys.remove(&evdev_code);
            }
            self.changed.notify_all();
            Ok(())
        }

        fn button(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
            let at = Instant::now();
            let mut state = self.state.lock().unwrap();
            state.events.push((
                at,
                MockEvent::Button {
                    code: evdev_code,
                    pressed,
                },
            ));
            self.changed.notify_all();
            Ok(())
        }

        fn wheel(&mut self, axis: WheelAxis, delta: i32) -> Result<()> {
            let at = Instant::now();
            let mut state = self.state.lock().unwrap();
            state.events.push((at, MockEvent::Wheel { axis, delta }));
            self.changed.notify_all();
            Ok(())
        }

        fn sync(&mut self) -> Result<()> {
            let at = Instant::now();
            let mut state = self.state.lock().unwrap();
            state.events.push((at, MockEvent::Sync));
            self.changed.notify_all();
            Ok(())
        }

        fn describe(&self) -> &str {
            "thread-recorder"
        }
    }

    struct FireFixture {
        cfg: DaemonConfig,
        keymap: Arc<Keymap>,
        injector: Arc<SharedInjector>,
        inflight: Arc<AtomicUsize>,
        held: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
        toggles: Arc<Mutex<HashMap<String, bool>>>,
        runs: RunRegistry,
        next_run: Arc<AtomicU64>,
        recorder: ThreadRecorder,
    }

    impl FireFixture {
        fn new() -> Self {
            let recorder = ThreadRecorder::new();
            let injector = Arc::new(SharedInjector::new(Box::new(recorder.clone())));
            Self {
                cfg: DaemonConfig::default(),
                keymap: Arc::new(Keymap::load_embedded().unwrap()),
                injector,
                inflight: Arc::new(AtomicUsize::new(0)),
                held: Arc::new(Mutex::new(HashMap::new())),
                toggles: Arc::new(Mutex::new(HashMap::new())),
                runs: Arc::new(Mutex::new(HashMap::new())),
                next_run: Arc::new(AtomicU64::new(1)),
                recorder,
            }
        }

        fn fire(&self, key: &str, events: Vec<MacroEvent>, opts: PlaybackOptions, label: &str) {
            fire(
                &self.cfg,
                &self.keymap,
                &self.injector,
                &self.inflight,
                &self.held,
                &self.toggles,
                &self.runs,
                &self.next_run,
                key.to_string(),
                events,
                opts,
                label.to_string(),
            );
        }

        fn wait_for_idle(&self, timeout: Duration) -> Instant {
            let deadline = Instant::now() + timeout;
            while self.inflight.load(Ordering::SeqCst) != 0 {
                assert!(
                    Instant::now() < deadline,
                    "worker did not exit within {timeout:?}; inflight={} held={:?} runs={}",
                    self.inflight.load(Ordering::SeqCst),
                    self.held.lock().unwrap().keys().collect::<Vec<_>>(),
                    self.runs.lock().unwrap().len()
                );
                thread::sleep(Duration::from_millis(1));
            }
            Instant::now()
        }
    }

    fn key_a_wait_events() -> Vec<MacroEvent> {
        vec![
            MacroEvent::key(4, true),
            MacroEvent::delay(2000),
            MacroEvent::key(4, false),
        ]
    }

    #[test]
    fn stop_active_macros_stops_play_once_during_wait_before_worker_exit() {
        let fixture = FireFixture::new();
        fixture.fire(
            "b-play",
            key_a_wait_events(),
            PlaybackOptions {
                playback_type: PlaybackType::PlayOnce,
                ..Default::default()
            },
            "play-once",
        );
        fixture.recorder.wait_for_down(30, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
        let cancel_at = Instant::now();
        stop_active_macros(
            &fixture.held,
            &fixture.toggles,
            &fixture.runs,
            &fixture.injector,
        );
        let stop_returned = Instant::now();
        fixture
            .recorder
            .wait_for_up(30, cancel_at, Duration::from_millis(100));
        let release_at = fixture
            .recorder
            .events()
            .into_iter()
            .find_map(|(at, event)| {
                (at >= cancel_at
                    && matches!(
                        event,
                        MockEvent::Key {
                            code: 30,
                            pressed: false
                        }
                    ))
                .then_some(at)
            })
            .expect("release event present");
        assert!(
            release_at <= stop_returned + Duration::from_millis(5),
            "stop barrier releases synchronously: release {release_at:?} vs barrier return {stop_returned:?}"
        );
        assert!(fixture.recorder.down_keys().is_empty());
        assert!(fixture.held.lock().unwrap().is_empty());
        assert!(fixture.runs.lock().unwrap().is_empty());

        let exit_at = fixture.wait_for_idle(Duration::from_millis(500));
        assert!(
            exit_at >= release_at,
            "worker exit ({exit_at:?}) is separate from release ({release_at:?})"
        );
        let after: Vec<_> = fixture
            .recorder
            .events()
            .into_iter()
            .filter(|(at, _)| *at > cancel_at)
            .filter_map(|(_, event)| match event {
                MockEvent::Key { .. } | MockEvent::Button { .. } | MockEvent::Wheel { .. } => {
                    Some(event)
                }
                MockEvent::Sync => None,
            })
            .collect();
        assert_eq!(
            after,
            vec![MockEvent::Key {
                code: 30,
                pressed: false
            }],
            "a stopped playOnce run emits no new presses"
        );
    }

    #[test]
    fn stop_active_macros_stops_loop_mode_during_wait_without_later_press() {
        let fixture = FireFixture::new();
        let events = vec![
            MacroEvent::key(4, true),
            MacroEvent::delay(2000),
            MacroEvent::key(4, false),
            MacroEvent::key(5, true),
            MacroEvent::key(5, false),
        ];
        fixture.fire(
            "b-loop",
            events,
            PlaybackOptions {
                playback_type: PlaybackType::RepeatWhilePressed,
                num_repeat: 1,
                repeat_delay: 0,
                direction: 1,
            },
            "while-held",
        );
        fixture.recorder.wait_for_down(30, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
        let cancel_at = Instant::now();
        stop_active_macros(
            &fixture.held,
            &fixture.toggles,
            &fixture.runs,
            &fixture.injector,
        );
        fixture
            .recorder
            .wait_for_up(30, cancel_at, Duration::from_millis(100));
        fixture.wait_for_idle(Duration::from_millis(500));
        assert!(fixture.recorder.down_keys().is_empty());
        assert!(
            fixture
                .recorder
                .events()
                .iter()
                .all(|(_, event)| !matches!(event, MockEvent::Key { code: 48, .. })),
            "the rest of the macro must never run after a stop"
        );
    }

    #[test]
    fn toggle_repeat_second_press_stops_running_loop() {
        let fixture = FireFixture::new();
        let opts = PlaybackOptions {
            playback_type: PlaybackType::ToggleRepeat,
            num_repeat: 1,
            repeat_delay: 0,
            direction: 1,
        };
        fixture.fire("b-toggle", key_a_wait_events(), opts, "toggle");
        fixture.recorder.wait_for_down(30, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
        let off_at = Instant::now();
        fixture.fire("b-toggle", key_a_wait_events(), opts, "toggle");
        fixture
            .recorder
            .wait_for_up(30, off_at, Duration::from_millis(100));
        fixture.wait_for_idle(Duration::from_millis(500));
        assert!(fixture.recorder.down_keys().is_empty());
        assert_eq!(
            fixture.toggles.lock().unwrap().get("b-toggle"),
            Some(&false)
        );
        assert!(fixture.held.lock().unwrap().is_empty());
        assert!(fixture.runs.lock().unwrap().is_empty());
    }

    #[test]
    fn stale_worker_only_removes_its_own_run() {
        let runs: RunRegistry = Arc::new(Mutex::new(HashMap::new()));
        let keep = CancelToken::new();
        runs.lock().unwrap().insert(
            1,
            ActiveRun {
                key: "b1".into(),
                gate: None,
                interrupt_on_release: false,
                cancel: CancelToken::new(),
            },
        );
        runs.lock().unwrap().insert(
            2,
            ActiveRun {
                key: "b1".into(),
                gate: None,
                interrupt_on_release: false,
                cancel: keep.clone(),
            },
        );
        remove_own_run(&runs, 1);
        let registry = runs.lock().unwrap();
        assert!(!registry.contains_key(&1));
        assert!(registry.contains_key(&2));
        assert!(!keep.is_cancelled());
    }

    #[test]
    fn release_binding_stops_looping_run_but_not_fixed_run() {
        let fixture = FireFixture::new();
        fixture.fire(
            "b-loop",
            key_a_wait_events(),
            PlaybackOptions {
                playback_type: PlaybackType::RepeatWhilePressed,
                num_repeat: 1,
                repeat_delay: 0,
                direction: 1,
            },
            "loop",
        );
        fixture.recorder.wait_for_down(30, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
        let release_at = Instant::now();
        release_binding(&fixture.held, &fixture.runs, "b-loop");
        fixture
            .recorder
            .wait_for_up(30, release_at, Duration::from_millis(100));
        fixture.wait_for_idle(Duration::from_millis(500));
        assert!(fixture.recorder.down_keys().is_empty());

        let fixture = FireFixture::new();
        fixture.fire(
            "b-fixed",
            key_a_wait_events(),
            PlaybackOptions {
                playback_type: PlaybackType::PlayOnce,
                ..Default::default()
            },
            "fixed",
        );
        fixture.recorder.wait_for_down(30, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
        release_binding(&fixture.held, &fixture.runs, "b-fixed");
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            fixture.recorder.down_keys(),
            vec![30],
            "releasing a trigger must not cancel a fixed-count run"
        );
        assert_eq!(fixture.runs.lock().unwrap().len(), 1);
        stop_active_macros(
            &fixture.held,
            &fixture.toggles,
            &fixture.runs,
            &fixture.injector,
        );
        fixture.wait_for_idle(Duration::from_millis(500));
        assert!(fixture.recorder.down_keys().is_empty());
    }

    #[test]
    fn releasing_toggle_repeat_trigger_finishes_current_pass_before_stopping() {
        let fixture = FireFixture::new();
        let events = vec![
            MacroEvent::key(4, true),
            MacroEvent::delay(200),
            MacroEvent::key(4, false),
        ];
        fixture.fire(
            "b-toggle-release",
            events,
            PlaybackOptions {
                playback_type: PlaybackType::ToggleRepeat,
                num_repeat: 1,
                repeat_delay: 0,
                direction: 1,
            },
            "toggle-release",
        );
        fixture.recorder.wait_for_down(30, Duration::from_secs(2));
        thread::sleep(Duration::from_millis(20));
        release_binding(&fixture.held, &fixture.runs, "b-toggle-release");
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            fixture.recorder.down_keys(),
            vec![30],
            "releasing a toggleRepeat trigger must not cut the active pass short"
        );
        assert_eq!(fixture.inflight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fixture.toggles.lock().unwrap().get("b-toggle-release"),
            Some(&true),
            "release leaves the toggle on for the next press"
        );
        fixture
            .recorder
            .wait_for_up(30, Instant::now(), Duration::from_millis(300));
        fixture.wait_for_idle(Duration::from_millis(500));
        assert!(fixture.recorder.down_keys().is_empty());
    }

    #[test]
    fn cancel_runs_for_key_only_stops_looping_runs() {
        let runs: RunRegistry = Arc::new(Mutex::new(HashMap::new()));
        let loop_flag = Arc::new(AtomicBool::new(true));
        let loop_cancel = CancelToken::new();
        let fixed_cancel = CancelToken::new();
        let other_cancel = CancelToken::new();
        runs.lock().unwrap().insert(
            1,
            ActiveRun {
                key: "b1".into(),
                gate: Some(loop_flag.clone()),
                interrupt_on_release: true,
                cancel: loop_cancel.clone(),
            },
        );
        runs.lock().unwrap().insert(
            2,
            ActiveRun {
                key: "b1".into(),
                gate: None,
                interrupt_on_release: false,
                cancel: fixed_cancel.clone(),
            },
        );
        runs.lock().unwrap().insert(
            3,
            ActiveRun {
                key: "b2".into(),
                gate: Some(Arc::new(AtomicBool::new(true))),
                interrupt_on_release: false,
                cancel: other_cancel.clone(),
            },
        );

        cancel_runs_for_key(&runs, "b1");

        assert!(!loop_flag.load(Ordering::SeqCst));
        assert!(loop_cancel.is_cancelled(), "looping run stops on release");
        assert!(
            !fixed_cancel.is_cancelled(),
            "releasing a trigger must not stop a fixed-count run"
        );
        assert!(!other_cancel.is_cancelled(), "other bindings keep running");
        assert_eq!(runs.lock().unwrap().len(), 3);
    }
}
