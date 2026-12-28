//! Opt-in Chromium receiver example for the 400 ms hold.
//!
//! The real `macro_daemon` engine plays the Numpad 4 -> E hold macro and its
//! KEY_E injector calls are forwarded to headless Chromium as CDP
//! `Input.dispatchKeyEvent` keydown/keyup events. The receiver page records
//! DOM events and their `event.timeStamp`; the harness scores the browser
//! observed hold against the requested duration with no page timer.

use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use clap::{error::ErrorKind, Parser};
use serde_json::{json, Value};

use macro_daemon::clock::RealWait;
use macro_daemon::config::{PlaybackOptions, PlaybackType};
use macro_daemon::engine::Runner;
use macro_daemon::inject::{Injector, WheelAxis};
use macro_daemon::keymap::Keymap;

use macro_e2e::browser::{
    browser_key_for_evdev, e_hold_events, observed_holds, score_holds, summarize_holds,
    BridgeTiming, BrowserKeyEvent, HOLD_TOLERANCE_MS,
};

const COLD_HOLDS: usize = 1;
const BROWSER_ENV: &str = "MACRO_E2E_BROWSER";
const RECEIVER_HTML: &str = include_str!("browser-hold.html");

#[derive(Parser, Debug)]
#[command(
    name = "browser-hold-example",
    about = "Drive Chromium keydown/keyup from the real macro engine and score observed holds"
)]
struct Cli {
    /// Hold duration authored into the macro, in milliseconds.
    #[arg(long, default_value_t = 400)]
    hold_ms: u32,

    /// Number of warm holds after the single cold attempt.
    #[arg(long, default_value_t = 30)]
    warm_holds: usize,

    /// Machine-readable output: one JSON object on stdout, nothing else.
    #[arg(long)]
    json: bool,

    /// Browser binary to launch (defaults to MACRO_E2E_BROWSER, then PATH lookup).
    #[arg(long)]
    browser: Option<PathBuf>,

    /// Write a PNG screenshot of the receiver page after the holds finish.
    #[arg(long)]
    snapshot: Option<PathBuf>,

    /// Delay the first press call by this many ms before sending it to Chromium.
    #[arg(long, default_value_t = 0)]
    delay_first_press_ms: u64,
}

struct Failure {
    code: &'static str,
    error: anyhow::Error,
}

impl Failure {
    fn new(code: &'static str, error: anyhow::Error) -> Self {
        Self { code, error }
    }
}

struct BrowserProcess {
    child: Child,
    temp_dir: PathBuf,
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for _ in 0..40 {
            match std::fs::remove_dir_all(&self.temp_dir) {
                Ok(()) => break,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    }
}

struct KeyCall {
    pressed: bool,
    started: Instant,
    finished: Instant,
}

struct CdpInjector<'a> {
    devtools: &'a mut DevTools,
    calls: Vec<KeyCall>,
    delay_first_press_ms: u64,
    first_press_pending: bool,
}

impl<'a> CdpInjector<'a> {
    fn new(devtools: &'a mut DevTools, delay_first_press_ms: u64) -> Self {
        Self {
            devtools,
            calls: Vec::new(),
            delay_first_press_ms,
            first_press_pending: true,
        }
    }

    fn dispatch(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        let browser_key = browser_key_for_evdev(evdev_code).with_context(|| {
            format!(
                "browser bridge only maps KEY_E (evdev 18); engine asked for evdev {evdev_code}"
            )
        })?;
        let started = Instant::now();
        if pressed && self.first_press_pending {
            self.first_press_pending = false;
            if self.delay_first_press_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.delay_first_press_ms));
            }
        }
        let mut params = json!({
            "type": if pressed { "keyDown" } else { "keyUp" },
            "key": browser_key.key,
            "code": browser_key.code,
            "windowsVirtualKeyCode": browser_key.windows_virtual_key_code,
            "nativeVirtualKeyCode": browser_key.windows_virtual_key_code,
            "autoRepeat": false,
            "isKeypad": false,
        });
        if pressed {
            params["text"] = Value::String(browser_key.key.to_string());
            params["unmodifiedText"] = Value::String(browser_key.key.to_string());
        }
        self.devtools.call("Input.dispatchKeyEvent", params)?;
        let finished = Instant::now();
        self.calls.push(KeyCall {
            pressed,
            started,
            finished,
        });
        Ok(())
    }
}

impl Injector for CdpInjector<'_> {
    fn key(&mut self, evdev_code: i32, pressed: bool) -> Result<()> {
        self.dispatch(evdev_code, pressed)
    }

    fn button(&mut self, _evdev_code: i32, _pressed: bool) -> Result<()> {
        bail!("browser bridge only forwards keyboard events")
    }

    fn wheel(&mut self, _axis: WheelAxis, _delta: i32) -> Result<()> {
        bail!("browser bridge only forwards keyboard events")
    }

    fn sync(&mut self) -> Result<()> {
        Ok(())
    }

    fn describe(&self) -> &str {
        "chromium-cdp"
    }
}

struct DevTools {
    reader: BufReader<TcpStream>,
    next_id: u64,
    session_id: Option<String>,
}

impl DevTools {
    fn connect(port: u16, path: &str) -> Result<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .with_context(|| format!("connecting to DevTools on 127.0.0.1:{port}"))?;
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_secs(20))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        let mut reader = BufReader::new(stream);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        {
            let stream = reader.get_mut();
            stream
                .write_all(request.as_bytes())
                .context("sending websocket handshake")?;
            stream.flush().context("flushing websocket handshake")?;
        }
        let mut status_line = String::new();
        read_http_line(&mut reader, &mut status_line)?;
        if !status_line.starts_with("HTTP/1.1 101") {
            bail!(
                "DevTools websocket handshake failed: {}",
                status_line.trim()
            );
        }
        loop {
            let mut line = String::new();
            read_http_line(&mut reader, &mut line)?;
            if line == "\r\n" || line == "\n" || line.is_empty() {
                break;
            }
        }
        Ok(Self {
            reader,
            next_id: 0,
            session_id: None,
        })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode);
        let len = payload.len();
        if len <= 125 {
            frame.push(0x80 | len as u8);
        } else if len <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u32)
            .unwrap_or(0x9e37_79b9);
        let mask = (nanos ^ self.next_id.wrapping_mul(0x85eb_ca6b) as u32).to_le_bytes();
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(i, byte)| byte ^ mask[i % 4]),
        );
        let stream = self.reader.get_mut();
        stream
            .write_all(&frame)
            .context("writing websocket frame")?;
        stream.flush().context("flushing websocket frame")?;
        Ok(())
    }

    fn read_frame(&mut self) -> Result<(bool, u8, Vec<u8>)> {
        let mut header = [0u8; 2];
        self.reader
            .read_exact(&mut header)
            .context("reading websocket frame header")?;
        let fin = header[0] & 0x80 != 0;
        let opcode = header[0] & 0x0f;
        let masked = header[1] & 0x80 != 0;
        let mut len = usize::from(header[1] & 0x7f);
        if len == 126 {
            let mut ext = [0u8; 2];
            self.reader
                .read_exact(&mut ext)
                .context("reading websocket 16-bit length")?;
            len = usize::from(u16::from_be_bytes(ext));
        } else if len == 127 {
            let mut ext = [0u8; 8];
            self.reader
                .read_exact(&mut ext)
                .context("reading websocket 64-bit length")?;
            let wide = u64::from_be_bytes(ext);
            if wide > 64 * 1024 * 1024 {
                bail!("websocket frame too large ({wide} bytes)");
            }
            len = wide as usize;
        }
        let mask = if masked {
            let mut mask = [0u8; 4];
            self.reader
                .read_exact(&mut mask)
                .context("reading websocket mask")?;
            Some(mask)
        } else {
            None
        };
        let mut payload = vec![0u8; len];
        self.reader
            .read_exact(&mut payload)
            .context("reading websocket payload")?;
        if let Some(mask) = mask {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[i % 4];
            }
        }
        Ok((fin, opcode, payload))
    }

    fn read_text(&mut self) -> Result<String> {
        let mut data = Vec::new();
        let mut collecting = false;
        loop {
            let (fin, opcode, payload) = self.read_frame()?;
            match opcode {
                0x0 if collecting => {
                    data.extend_from_slice(&payload);
                    if fin {
                        break;
                    }
                }
                0x1 => {
                    collecting = true;
                    data.extend_from_slice(&payload);
                    if fin {
                        break;
                    }
                }
                0x8 => bail!("DevTools websocket closed"),
                0x9 => self
                    .send_frame(0xA, &payload)
                    .context("replying to websocket ping")?,
                0xA => {}
                other => bail!("unexpected websocket opcode 0x{other:x}"),
            }
        }
        String::from_utf8(data).context("DevTools frame is not UTF-8")
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session_id) = &self.session_id {
            message["sessionId"] = Value::String(session_id.clone());
        }
        let text = serde_json::to_string(&message)?;
        self.send_frame(0x1, text.as_bytes())?;
        loop {
            let incoming = self.read_text()?;
            let parsed: Value = serde_json::from_str(&incoming)
                .with_context(|| format!("invalid DevTools JSON: {incoming}"))?;
            if parsed.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = parsed.get("error") {
                    bail!("DevTools {method} failed: {error}");
                }
                return Ok(parsed.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    fn evaluate(&mut self, expression: &str) -> Result<Value> {
        let result = self.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true }),
        )?;
        if let Some(details) = result.get("exceptionDetails") {
            bail!("page script failed for {expression:?}: {details}");
        }
        Ok(result
            .get("result")
            .and_then(|result| result.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    fn attach_to_page(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        let target_id = loop {
            let result = self.call("Target.getTargets", json!({}))?;
            if let Some(targets) = result.get("targetInfos").and_then(Value::as_array) {
                let found = targets.iter().find(|target| {
                    target.get("type").and_then(Value::as_str) == Some("page")
                        && target
                            .get("url")
                            .and_then(Value::as_str)
                            .is_some_and(|url| url.starts_with("file://"))
                });
                if let Some(target) = found {
                    if let Some(id) = target.get("targetId").and_then(Value::as_str) {
                        break id.to_string();
                    }
                }
            }
            if Instant::now() > deadline {
                bail!("receiver page target did not appear in Chromium within 15 s");
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let attached = self.call(
            "Target.attachToTarget",
            json!({ "targetId": target_id, "flatten": true }),
        )?;
        let session_id = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .context("Target.attachToTarget returned no sessionId")?
            .to_string();
        self.session_id = Some(session_id);
        self.call("Runtime.enable", json!({}))?;
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": 1000, "height": 720, "deviceScaleFactor": 1, "mobile": false }),
        )?;
        self.wait_for_receiver()
    }

    fn wait_for_receiver(&mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let state = self.evaluate(
                "({ ready: document.readyState, receiver: typeof window.__browserHold === 'object', href: location.href })",
            )?;
            if state.get("receiver").and_then(Value::as_bool) == Some(true)
                && state.get("ready").and_then(Value::as_str) == Some("complete")
            {
                return Ok(());
            }
            if Instant::now() > deadline {
                bail!("receiver page did not become ready within 15 s (last state: {state})");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn read_http_line(reader: &mut BufReader<TcpStream>, out: &mut String) -> Result<()> {
    out.clear();
    loop {
        let mut byte = [0u8; 1];
        reader
            .read_exact(&mut byte)
            .context("reading websocket handshake")?;
        out.push(byte[0] as char);
        if byte[0] == b'\n' {
            return Ok(());
        }
        if out.len() > 8192 {
            bail!("websocket handshake header line too long");
        }
    }
}

fn find_browser(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        if !path.is_file() {
            bail!("browser binary not found: {}", path.display());
        }
        return Ok(path.to_path_buf());
    }
    if let Some(from_env) = std::env::var_os(BROWSER_ENV) {
        let path = PathBuf::from(from_env);
        if !path.is_file() {
            bail!("{BROWSER_ENV} does not point to a file: {}", path.display());
        }
        return Ok(path);
    }
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ] {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    bail!(
        "no Chromium/Chrome binary found on PATH (tried google-chrome, google-chrome-stable, \
         chromium, chromium-browser); pass --browser <path> or set {BROWSER_ENV}"
    )
}

fn unique_temp_dir() -> Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp =
        std::env::temp_dir().join(format!("macro-e2e-browser-{}-{nanos}", std::process::id()));
    std::path::absolute(&temp).with_context(|| format!("resolving temp path {}", temp.display()))
}

fn file_url(path: &Path, hold_ms: u32) -> Result<String> {
    let path = path.to_str().context("temporary path is not valid UTF-8")?;
    let mut url = String::from("file://");
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                url.push(byte as char);
            }
            other => url.push_str(&format!("%{other:02X}")),
        }
    }
    url.push_str(&format!("?hold={hold_ms}"));
    Ok(url)
}

fn launch_browser(browser: &Path, profile_dir: &Path, page_url: &str) -> Result<Child> {
    Command::new(browser)
        .arg("--headless=new")
        .arg("--remote-debugging-port=0")
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-gpu")
        .arg("--disable-dev-shm-usage")
        .arg("--disable-extensions")
        .arg("--disable-background-networking")
        .arg("--disable-component-update")
        .arg("--disable-default-apps")
        .arg("--disable-sync")
        .arg("--disable-translate")
        .arg("--metrics-recording-only")
        .arg("--mute-audio")
        .arg("--hide-scrollbars")
        .arg("--window-size=1000,720")
        .arg(page_url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("launching browser {}", browser.display()))
}

fn wait_for_devtools(process: &mut BrowserProcess) -> Result<(u16, String)> {
    let port_file = process.temp_dir.join("profile").join("DevToolsActivePort");
    let started = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(&port_file) {
            let mut lines = text.lines();
            if let (Some(port), Some(ws_path)) = (lines.next(), lines.next()) {
                if let Ok(port) = port.trim().parse::<u16>() {
                    if !ws_path.trim().is_empty() {
                        return Ok((port, ws_path.trim().to_string()));
                    }
                }
            }
        }
        if let Some(status) = process
            .child
            .try_wait()
            .context("checking browser process status")?
        {
            bail!(
                "browser exited before opening DevTools (status {status}); check that the \
                 selected binary is Chromium/Chrome and supports --headless=new"
            );
        }
        if started.elapsed() > Duration::from_secs(20) {
            bail!(
                "timed out after 20 s waiting for DevToolsActivePort in {}",
                port_file.display()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn bridge_timings(calls: &[KeyCall], expected_holds: usize) -> Result<Vec<BridgeTiming>> {
    let expected_calls = expected_holds
        .checked_mul(2)
        .context("hold count is too large")?;
    if calls.len() != expected_calls {
        bail!(
            "engine issued {} KEY_E injector calls for {expected_holds} holds; expected {expected_calls}",
            calls.len()
        );
    }
    let mut timings = Vec::with_capacity(expected_holds);
    for (index, [down, up]) in calls.as_chunks::<2>().0.iter().enumerate() {
        if !down.pressed || up.pressed {
            bail!("hold {index}: expected press then release injector calls");
        }
        if up.started < down.started {
            bail!("hold {index}: release injector call preceded press");
        }
        timings.push(BridgeTiming {
            engine_hold_ms: up.started.duration_since(down.started).as_secs_f64() * 1000.0,
            press_command_ms: down.finished.duration_since(down.started).as_secs_f64() * 1000.0,
            release_command_ms: up.finished.duration_since(up.started).as_secs_f64() * 1000.0,
        });
    }
    Ok(timings)
}

fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        if matches!(byte, b'\n' | b'\r' | b' ' | b'\t') {
            continue;
        }
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            other => bail!("invalid base64 byte 0x{other:02x}"),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
            buffer &= (1u32 << bits) - 1;
        }
    }
    Ok(out)
}

fn run(cli: &Cli) -> Result<(), Failure> {
    if cli.warm_holds == 0 {
        return Err(Failure::new(
            "invalid_arguments",
            anyhow::anyhow!("--warm-holds must be at least 1"),
        ));
    }
    let total_holds = COLD_HOLDS.checked_add(cli.warm_holds).ok_or_else(|| {
        Failure::new(
            "invalid_arguments",
            anyhow::anyhow!("--warm-holds is too large"),
        )
    })?;
    let requested_ms = f64::from(cli.hold_ms);
    let browser_bin = find_browser(cli.browser.as_deref())
        .map_err(|error| Failure::new("browser_unavailable", error))?;
    let browser_display = browser_bin.display().to_string();
    let temp_dir = unique_temp_dir().map_err(|error| Failure::new("setup_failed", error))?;
    let profile_dir = temp_dir.join("profile");
    let page_path = temp_dir.join("receiver.html");
    if let Err(error) = std::fs::create_dir_all(&profile_dir)
        .with_context(|| format!("creating {}", profile_dir.display()))
        .and_then(|_| {
            std::fs::write(&page_path, RECEIVER_HTML)
                .with_context(|| format!("writing {}", page_path.display()))
        })
    {
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Err(Failure::new("setup_failed", error));
    }
    let page_url = match file_url(&page_path, cli.hold_ms) {
        Ok(url) => url,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return Err(Failure::new("setup_failed", error));
        }
    };
    let child = match launch_browser(&browser_bin, &profile_dir, &page_url) {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return Err(Failure::new("browser_unavailable", error));
        }
    };
    let mut browser = BrowserProcess { child, temp_dir };
    let (port, ws_path) = wait_for_devtools(&mut browser)
        .map_err(|error| Failure::new("browser_unavailable", error))?;
    let mut devtools = DevTools::connect(port, &ws_path)
        .map_err(|error| Failure::new("browser_bridge_failed", error))?;
    devtools
        .attach_to_page()
        .map_err(|error| Failure::new("browser_bridge_failed", error))?;
    let user_agent = devtools
        .evaluate("navigator.userAgent")
        .map_err(|error| Failure::new("browser_bridge_failed", error))?
        .as_str()
        .unwrap_or_default()
        .to_string();
    let keymap =
        Keymap::load_embedded().map_err(|error| Failure::new("measurement_failed", error))?;
    let events = e_hold_events(cli.hold_ms);
    let playback = PlaybackOptions {
        playback_type: PlaybackType::PlayOnce,
        ..PlaybackOptions::default()
    };
    let mut wait = RealWait;
    let calls = {
        let mut injector = CdpInjector::new(&mut devtools, cli.delay_first_press_ms);
        {
            let mut runner = Runner::new(&mut injector, &keymap, &mut wait);
            for _ in 0..total_holds {
                runner
                    .execute(&events, &playback, &mut |_| true)
                    .map_err(|error| Failure::new("measurement_failed", error))?;
            }
        }
        injector.calls
    };
    let timings = bridge_timings(&calls, total_holds)
        .map_err(|error| Failure::new("measurement_failed", error))?;
    let raw_events = devtools
        .evaluate("JSON.stringify(window.__browserHold.events)")
        .map_err(|error| Failure::new("measurement_failed", error))?;
    let raw_events = raw_events
        .as_str()
        .context("receiver returned no event JSON")
        .map_err(|error| Failure::new("measurement_failed", error))?;
    let dom_events: Vec<BrowserKeyEvent> = serde_json::from_str(raw_events)
        .context("parsing DOM events from receiver")
        .map_err(|error| Failure::new("validation_failed", error))?;
    let observed_ms = observed_holds(&dom_events, total_holds)
        .map_err(|error| Failure::new("validation_failed", error))?;
    let scored = score_holds(requested_ms, HOLD_TOLERANCE_MS, &timings, &observed_ms)
        .map_err(|error| Failure::new("measurement_failed", error))?;
    let cold = &scored[..COLD_HOLDS];
    let warm = &scored[COLD_HOLDS..];
    let cold_summary = summarize_holds(cold);
    let warm_summary = summarize_holds(warm);
    let pass = (warm_summary.browser_hold_ms.median - requested_ms).abs() <= HOLD_TOLERANCE_MS;
    let snapshot = if let Some(path) = &cli.snapshot {
        std::thread::sleep(Duration::from_millis(200));
        let shot = devtools
            .call("Page.captureScreenshot", json!({ "format": "png" }))
            .map_err(|error| Failure::new("browser_bridge_failed", error))?;
        let data = shot
            .get("data")
            .and_then(Value::as_str)
            .context("Page.captureScreenshot returned no image data")
            .map_err(|error| Failure::new("browser_bridge_failed", error))?;
        let bytes =
            decode_base64(data).map_err(|error| Failure::new("browser_bridge_failed", error))?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating snapshot directory {}", parent.display()))
                    .map_err(|error| Failure::new("snapshot_failed", error))?;
            }
        }
        std::fs::write(path, bytes)
            .with_context(|| format!("writing snapshot {}", path.display()))
            .map_err(|error| Failure::new("snapshot_failed", error))?;
        Some(path.display().to_string())
    } else {
        None
    };
    drop(devtools);
    drop(browser);

    if cli.json {
        let mut cold_view = serde_json::to_value(&cold_summary)
            .map_err(|error| Failure::new("output_failed", error.into()))?;
        cold_view["samples"] = serde_json::to_value(cold)
            .map_err(|error| Failure::new("output_failed", error.into()))?;
        let mut warm_view = serde_json::to_value(&warm_summary)
            .map_err(|error| Failure::new("output_failed", error.into()))?;
        warm_view["samples"] = serde_json::to_value(warm)
            .map_err(|error| Failure::new("output_failed", error.into()))?;
        println!(
            "{}",
            json!({
                "binary": "browser-hold-example",
                "ok": true,
                "requested_hold_ms": cli.hold_ms,
                "tolerance_ms": HOLD_TOLERANCE_MS,
                "pass": pass,
                "pass_basis": "observed receiver warm median browser hold within tolerance",
                "timing_layers": {
                    "plan": {
                        "source": "plan",
                        "authored_hold_ms": cli.hold_ms,
                        "note": "authored delay between press and release; not a measurement",
                    },
                    "engine": {
                        "source": "observed_engine",
                        "boundary": "Injector::key call entry for press to call entry for release, wall clock in this harness; not device readback",
                    },
                    "receiver": {
                        "source": "observed_receiver",
                        "boundary": "DOM keydown to keyup event.timeStamp in headless Chromium; not evdev/uinput, OS focus, or hardware",
                    },
                },
                "delay_first_press_ms": cli.delay_first_press_ms,
                "protocol": {
                    "cold_attempts": COLD_HOLDS,
                    "warm_holds": cli.warm_holds,
                    "total_holds": total_holds,
                    "order": "one cold attempt first, then consecutive warm holds",
                },
                "measurement_boundary": "engine Injector::key call entry -> CDP Input.dispatchKeyEvent over loopback WebSocket -> DOM keydown/keyup event.timeStamp in headless Chromium; not evdev/uinput, OS focus, or physical hardware",
                "engine_macro": "HID usage 8 (E) -> KEY_E (evdev 18), press, delay, release through Runner::execute",
                "browser": { "path": browser_display, "user_agent": user_agent },
                "snapshot": snapshot,
                "cold": cold_view,
                "warm": warm_view,
            })
        );
    } else {
        println!();
        println!(
            "browser receiver hold timing (opt-in), requested {} ms (tolerance {} ms)",
            cli.hold_ms, HOLD_TOLERANCE_MS
        );
        println!(
            "boundary: engine Injector::key call -> CDP Input.dispatchKeyEvent -> DOM keydown/keyup event.timeStamp (headless Chromium; not hardware)"
        );
        println!(
            "timing layers: plan = authored {} ms; engine = observed Injector::key call boundary; receiver = observed DOM event.timeStamp",
            cli.hold_ms
        );
        println!("pass basis: observed receiver warm median; engine hold is reported separately");
        if cli.delay_first_press_ms > 0 {
            println!(
                "experiment: first press delayed {} ms before CDP dispatch",
                cli.delay_first_press_ms
            );
        }
        println!("macro: HID usage 8 (E) -> KEY_E (evdev 18) through Runner::execute");
        println!("browser: {browser_display}");
        println!("user agent: {user_agent}");
        println!(
            "protocol: {} cold attempt, {} warm holds",
            COLD_HOLDS, cli.warm_holds
        );
        println!();
        println!(
            "{:<6}  {:>2}  {:>8}  {:>42}  {:>40}  {:>17}",
            "group",
            "n",
            "within",
            "browser hold ms (min/median/p95/max)",
            "error ms (min/median/max)",
            "engine median ms"
        );
        for (name, summary) in [("cold", &cold_summary), ("warm", &warm_summary)] {
            let browser = format!(
                "{:.3} / {:.3} / {:.3} / {:.3}",
                summary.browser_hold_ms.min,
                summary.browser_hold_ms.median,
                summary.browser_hold_ms.p95,
                summary.browser_hold_ms.max
            );
            let error = format!(
                "{:+.3} / {:+.3} / {:+.3}",
                summary.error_ms.min, summary.error_ms.median, summary.error_ms.max
            );
            println!(
                "{:<6}  {:>2}  {:>3}/{:<4}  {:>42}  {:>40}  {:>17.3}",
                name,
                summary.count,
                summary.within_tolerance,
                summary.count,
                browser,
                error,
                summary.engine_hold_ms.median
            );
        }
        println!();
        println!(
            "pass: {} (warm |median - {}| = {:.3} ms)",
            if pass { "yes" } else { "no" },
            cli.hold_ms,
            (warm_summary.browser_hold_ms.median - requested_ms).abs()
        );
        println!(
            "cold attempt: browser observed {:.3} ms (error {:+.3} ms), engine hold {:.3} ms",
            cold[0].browser_hold_ms, cold[0].error_ms, cold[0].engine_hold_ms
        );
        if let Some(path) = &snapshot {
            println!("snapshot: {path}");
        }
        println!();
        println!("per-hold observations:");
        println!(
            "{:>3}  {:<5}  {:>10}  {:>11}  {:>9}  {:>11}  {:>12}  {:>14}  {:>10}",
            "#",
            "group",
            "engine_ms",
            "browser_ms",
            "error_ms",
            "bridge_ms",
            "press_cmd_ms",
            "release_cmd_ms",
            "within_10"
        );
        for (index, hold) in scored.iter().enumerate() {
            let group = if index < COLD_HOLDS { "cold" } else { "warm" };
            println!(
                "{:>3}  {:<5}  {:>10.3}  {:>11.3}  {:>9}  {:>11}  {:>12.3}  {:>14.3}  {:>10}",
                hold.index,
                group,
                hold.engine_hold_ms,
                hold.browser_hold_ms,
                format!("{:+.3}", hold.error_ms),
                format!("{:+.3}", hold.bridge_delta_ms),
                hold.press_command_ms,
                hold.release_command_ms,
                if hold.within_tolerance { "yes" } else { "no" }
            );
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            let exit_code = err.exit_code();
            let display = matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            );
            let json = !display && std::env::args_os().skip(1).any(|arg| arg == "--json");
            if json {
                println!(
                    "{}",
                    json!({
                        "binary": "browser-hold-example",
                        "ok": false,
                        "pass": Value::Null,
                        "receiver": {
                            "status": "unavailable",
                            "reason": "invalid_arguments",
                        },
                        "error": {
                            "code": "invalid_arguments",
                            "message": err.to_string().trim(),
                        },
                    })
                );
            } else {
                let _ = err.print();
            }
            return ExitCode::from(exit_code as u8);
        }
    };
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            if cli.json {
                println!(
                    "{}",
                    json!({
                        "binary": "browser-hold-example",
                        "ok": false,
                        "pass": Value::Null,
                        "receiver": {
                            "status": "unavailable",
                            "reason": failure.code,
                        },
                        "error": {
                            "code": failure.code,
                            "message": format!("{:#}", failure.error),
                        },
                    })
                );
            } else {
                eprintln!("Error: {:?}", failure.error);
            }
            ExitCode::FAILURE
        }
    }
}
