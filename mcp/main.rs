//! Stdio MCP. Newline-delimited JSON-RPC, plus a Content-Length frame for older clients.
//! stdout is protocol only.
use std::io::{self, BufRead, Write};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

mod tools;

const PROTOCOL_VERSION: &str = "2024-11-05";

fn main() {
    if let Err(err) = serve() {
        eprintln!("macro-mcp: {err:#}");
        std::process::exit(1);
    }
}

fn serve() -> Result<()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    loop {
        let Some((message, wire)) = read_message(&mut reader)? else {
            return Ok(());
        };
        dispatch(&message, wire);
    }
}

#[derive(Clone, Copy)]
enum Wire {
    Line,
    Framed,
}

fn read_message(reader: &mut impl BufRead) -> Result<Option<(Value, Wire)>> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.to_ascii_lowercase().starts_with("content-length:") {
            return read_framed(reader, trimmed).map(|message| Some((message, Wire::Framed)));
        }
        match serde_json::from_str(trimmed) {
            Ok(message) => return Ok(Some((message, Wire::Line))),
            Err(err) => eprintln!("macro-mcp: ignoring invalid JSON: {err}"),
        }
    }
}

fn read_framed(reader: &mut impl BufRead, first: &str) -> Result<Value> {
    let mut length = content_length(first)?;
    let mut header = String::new();
    loop {
        header.clear();
        let n = reader.read_line(&mut header)?;
        if n == 0 {
            bail!("truncated MCP frame");
        }
        let trimmed = header.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().context("Content-Length")?;
        }
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body).context("parsing framed JSON-RPC body")
}

fn content_length(header: &str) -> Result<usize> {
    let value = header
        .split_once(':')
        .map(|(_, value)| value.trim())
        .context("Content-Length header")?;
    value.parse().context("Content-Length")
}

fn dispatch(message: &Value, wire: Wire) {
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let Some(id) = message.get("id").cloned() else {
        return;
    };
    let result = match method {
        "initialize" => Ok(initialize()),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(tool_list()),
        "tools/call" => tool_call(message),
        other => Err(json!({
            "code": -32601,
            "message": format!("unknown method {other}"),
        })),
    };
    let response = match result {
        Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    };
    write_message(&response, wire);
}

fn initialize() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": "macro-daemon-mcp",
            "version": env!("CARGO_PKG_VERSION"),
        },
    })
}

#[derive(Clone, Copy)]
enum ArgKind {
    String,
    Bool,
    Integer { min: u64, max: u64 },
    Steps,
}

struct ArgSpec {
    name: &'static str,
    kind: ArgKind,
    required: bool,
    description: &'static str,
}

struct ToolSpec {
    name: &'static str,
    description: &'static str,
    args: &'static [ArgSpec],
}

const RESOLVE_KEY_ARGS: &[ArgSpec] = &[ArgSpec {
    name: "name",
    kind: ArgKind::String,
    required: true,
    description: "Key name such as E, Numpad 4, KEY_KP4, or KP4.",
}];

const BIND_HOLD_ARGS: &[ArgSpec] = &[
    ArgSpec {
        name: "profiles_dir",
        kind: ArgKind::String,
        required: true,
        description: "Profiles directory containing <profile>.json.",
    },
    ArgSpec {
        name: "profile",
        kind: ArgKind::String,
        required: true,
        description: "Profile file stem. The written profile.name matches this name.",
    },
    ArgSpec {
        name: "trigger",
        kind: ArgKind::String,
        required: true,
        description: "Trigger key name, resolved through the embedded keymap.",
    },
    ArgSpec {
        name: "hold_key",
        kind: ArgKind::String,
        required: true,
        description: "Key held by the macro, resolved through the embedded keymap.",
    },
    ArgSpec {
        name: "hold_ms",
        kind: ArgKind::Integer { min: 0, max: 60_000 },
        required: true,
        description: "Hold duration in milliseconds.",
    },
    ArgSpec {
        name: "replace",
        kind: ArgKind::Bool,
        required: false,
        description: "Replace a different binding already on the trigger. Without it, a conflict is an error.",
    },
    ArgSpec {
        name: "preview",
        kind: ArgKind::Bool,
        required: false,
        description: "Return the proposed file, old binding, new events, affected macros, and a preview_token without writing. A conflicting binding reports requires_replace and the replacement plan; preview with replace:true for a confirmable token.",
    },
    ArgSpec {
        name: "preview_token",
        kind: ArgKind::String,
        required: false,
        description: "Token from a preview without requires_replace. Rejected as stale if the file bytes or request changed.",
    },
];

const BIND_SEQUENCE_ARGS: &[ArgSpec] = &[
    ArgSpec {
        name: "profiles_dir",
        kind: ArgKind::String,
        required: true,
        description: "Profiles directory containing <profile>.json.",
    },
    ArgSpec {
        name: "profile",
        kind: ArgKind::String,
        required: true,
        description: "Profile file stem. The written profile.name matches this name.",
    },
    ArgSpec {
        name: "trigger",
        kind: ArgKind::String,
        required: true,
        description: "Trigger key name, resolved through the embedded keymap.",
    },
    ArgSpec {
        name: "steps",
        kind: ArgKind::Steps,
        required: true,
        description: "Ordered steps: either {\"key\":\"E\",\"action\":\"down\"|\"up\"|\"tap\"} or {\"delay_ms\":400}. Keys resolve through the embedded keymap. Every pressed key must be released. At most 32 steps and 60000 ms total delay.",
    },
    ArgSpec {
        name: "replace",
        kind: ArgKind::Bool,
        required: false,
        description: "Replace a different binding already on the trigger. Without it, a conflict is an error.",
    },
    ArgSpec {
        name: "preview",
        kind: ArgKind::Bool,
        required: false,
        description: "Return the proposed file, old binding, new events, affected macros, and a preview_token without writing. A conflicting binding reports requires_replace and the replacement plan; preview with replace:true for a confirmable token.",
    },
    ArgSpec {
        name: "preview_token",
        kind: ArgKind::String,
        required: false,
        description: "Token from a preview without requires_replace. Rejected as stale if the file bytes or request changed.",
    },
];

const VALIDATE_ARGS: &[ArgSpec] = &[ArgSpec {
    name: "profiles_dir",
    kind: ArgKind::String,
    required: true,
    description: "Profiles directory to load and validate as one set.",
}];

const HOLD_PROOF_ARGS: &[ArgSpec] = &[
    ArgSpec {
        name: "hold_ms",
        kind: ArgKind::Integer {
            min: 0,
            max: 60_000,
        },
        required: true,
        description: "Target hold duration in milliseconds.",
    },
    ArgSpec {
        name: "iters",
        kind: ArgKind::Integer { min: 1, max: 30 },
        required: true,
        description: "Number of engine iterations to run.",
    },
];

const SAVED_HOLD_PROOF_ARGS: &[ArgSpec] = &[
    ArgSpec {
        name: "profiles_dir",
        kind: ArgKind::String,
        required: true,
        description: "Profiles directory containing <profile>.json.",
    },
    ArgSpec {
        name: "profile",
        kind: ArgKind::String,
        required: true,
        description: "Saved profile name to load from profiles_dir.",
    },
    ArgSpec {
        name: "macro_id",
        kind: ArgKind::String,
        required: true,
        description:
            "Saved macro id to prove. The macro must have a playOnce customAction binding.",
    },
    ArgSpec {
        name: "iters",
        kind: ArgKind::Integer { min: 1, max: 30 },
        required: true,
        description:
            "Number of engine iterations to run, bounded to 30 and to 60000 ms of total scheduled time.",
    },
];

const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "resolve_key",
        description: "Resolve a key name through the daemon keymap. Accepts keycap labels, evdev names, aliases, and HID usages such as E, Numpad 4, KEY_KP4, KP4, Spacebar, LeftControl, and 0x5c. Unknown names are an error, not a guess.",
        args: RESOLVE_KEY_ARGS,
    },
    ToolSpec {
        name: "bind_hold",
        description: "Write or update one profile so a trigger press plays a macro that holds another key for hold_ms milliseconds. The file is the daemon's ProfileFile JSON. Use preview:true to inspect the proposed file, old binding, new events, and affected macros before writing. Replacing a different binding on the same trigger requires replace:true. Pass preview_token from a preview to reject stale state.",
        args: BIND_HOLD_ARGS,
    },
    ToolSpec {
        name: "bind_sequence",
        description: "Write or update one profile so a trigger press plays an ordered sequence of named key down, up, and tap steps and millisecond delays. Keys resolve through the embedded keymap by label, evdev name, alias, or HID usage; there is no command execution. Bounded to 32 steps and 60000 ms total delay. Rejects unknown keys or fields and unbalanced presses. Uses the same preview, replace/preview_token, collision, locking, and validation rules as bind_hold.",
        args: BIND_SEQUENCE_ARGS,
    },
    ToolSpec {
        name: "validate",
        description: "Load every profile in a directory the way macro-daemon --validate does. Fails when ProfileSet::load_dir fails, including duplicate internal profile names. Legal trigger overlaps are returned as warnings without failing.",
        args: VALIDATE_ARGS,
    },
    ToolSpec {
        name: "hold_proof",
        description: "Run a synthetic KEY_E hold through the daemon engine and return min, median, and max. Engine-level only. This does not inject through /dev/uinput.",
        args: HOLD_PROOF_ARGS,
    },
    ToolSpec {
        name: "saved_hold_proof",
        description: "Load a saved profile and measure a keyboard-key hold using the macro's real stored events and stored key, not a synthetic key. Requires a playOnce customAction binding referencing the macro and stored events of exactly [key down, delay, key up] or timestamped [key down, key up]. Rejects other shapes, mixed timing, and runs over 60000 ms total scheduled time. Engine-level only. This does not inject through /dev/uinput.",
        args: SAVED_HOLD_PROOF_ARGS,
    },
];

fn tool_list() -> Value {
    let tools: Vec<Value> = TOOLS
        .iter()
        .map(|tool| {
            let mut properties = serde_json::Map::new();
            let mut required = Vec::new();
            for arg in tool.args {
                let mut property = serde_json::Map::new();
                match arg.kind {
                    ArgKind::String => {
                        property.insert("type".to_string(), json!("string"));
                    }
                    ArgKind::Bool => {
                        property.insert("type".to_string(), json!("boolean"));
                    }
                    ArgKind::Integer { min, max } => {
                        property.insert("type".to_string(), json!("integer"));
                        property.insert("minimum".to_string(), json!(min));
                        property.insert("maximum".to_string(), json!(max));
                    }
                    ArgKind::Steps => {
                        property.insert("type".to_string(), json!("array"));
                        property.insert("minItems".to_string(), json!(1));
                        property.insert(
                            "maxItems".to_string(),
                            json!(tools::MAX_SEQUENCE_STEPS),
                        );
                        property.insert(
                            "items".to_string(),
                            json!({
                                "oneOf": [
                                    {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["key", "action"],
                                        "properties": {
                                            "key": {"type": "string", "description": "Key name resolved through the embedded keymap, such as E or LeftCtrl."},
                                            "action": {"type": "string", "enum": ["down", "up", "tap"], "description": "Key action. `tap` expands to a press and release."}
                                        }
                                    },
                                    {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["delay_ms"],
                                        "properties": {
                                            "delay_ms": {"type": "integer", "minimum": 0, "maximum": tools::MAX_HOLD_MS, "description": "Wait before the next step, in milliseconds."}
                                        }
                                    }
                                ]
                            }),
                        );
                    }
                }
                if !arg.description.is_empty() {
                    property.insert("description".to_string(), json!(arg.description));
                }
                properties.insert(arg.name.to_string(), Value::Object(property));
                if arg.required {
                    required.push(json!(arg.name));
                }
            }
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": {
                    "type": "object",
                    "properties": Value::Object(properties),
                    "required": required,
                    "additionalProperties": false
                }
            })
        })
        .collect();
    json!({ "tools": tools })
}

fn tool_call(message: &Value) -> Result<Value, Value> {
    let name = message
        .pointer("/params/name")
        .and_then(Value::as_str)
        .ok_or_else(|| rpc_error(-32602, "tools/call requires params.name"))?;
    let arguments = message
        .pointer("/params/arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    match dispatch_tool(name, &arguments) {
        Ok(value) => Ok(tool_result(&value, false)),
        Err(err) => Ok(tool_result(&json!(format!("{err:#}")), true)),
    }
}

fn dispatch_tool(name: &str, arguments: &Value) -> Result<Value> {
    let Some(tool) = TOOLS.iter().find(|tool| tool.name == name) else {
        bail!("unknown tool {name}");
    };
    validate_arguments(tool, arguments)?;
    match name {
        "resolve_key" => call_resolve(arguments),
        "bind_hold" => call_bind(arguments),
        "bind_sequence" => call_bind_sequence(arguments),
        "validate" => call_validate(arguments),
        "hold_proof" => call_proof(arguments),
        "saved_hold_proof" => call_saved_proof(arguments),
        other => bail!("unknown tool {other}"),
    }
}

fn validate_arguments(tool: &ToolSpec, arguments: &Value) -> Result<()> {
    let Some(object) = arguments.as_object() else {
        bail!("{} arguments must be a JSON object", tool.name);
    };
    for key in object.keys() {
        if !tool.args.iter().any(|arg| arg.name == key) {
            let allowed: Vec<&str> = tool.args.iter().map(|arg| arg.name).collect();
            bail!(
                "unknown argument `{key}` for {} (allowed: {})",
                tool.name,
                allowed.join(", ")
            );
        }
    }
    for arg in tool.args {
        match object.get(arg.name) {
            None if arg.required => bail!("{} requires argument `{}`", tool.name, arg.name),
            None => {}
            Some(value) => validate_arg(tool.name, arg, value)?,
        }
    }
    Ok(())
}

fn validate_arg(tool: &str, arg: &ArgSpec, value: &Value) -> Result<()> {
    match arg.kind {
        ArgKind::String if !value.is_string() => {
            bail!("{tool} argument `{}` must be a string", arg.name);
        }
        ArgKind::Bool if !value.is_boolean() => {
            bail!("{tool} argument `{}` must be a boolean", arg.name);
        }
        ArgKind::Integer { min, max } => {
            let Some(number) = value.as_u64() else {
                bail!(
                    "{tool} argument `{}` must be an integer from {min} to {max}",
                    arg.name
                );
            };
            if number < min || number > max {
                bail!(
                    "{tool} argument `{}` must be between {min} and {max}, got {number}",
                    arg.name
                );
            }
        }
        ArgKind::Steps if !value.is_array() => {
            bail!(
                "{tool} argument `{}` must be an array of step objects",
                arg.name
            );
        }
        _ => {}
    }
    Ok(())
}

fn call_resolve(arguments: &Value) -> Result<Value> {
    let name = arguments
        .get("name")
        .and_then(Value::as_str)
        .context("resolve_key requires name")?;
    let key = tools::resolve_key(name)?;
    Ok(serde_json::to_value(key)?)
}

fn call_bind(arguments: &Value) -> Result<Value> {
    let hold_ms = required_u32(arguments, "hold_ms")?;
    tools::bind_hold(tools::BindHold {
        profiles_dir: required_string(arguments, "profiles_dir")?.into(),
        profile: required_string(arguments, "profile")?,
        trigger: required_string(arguments, "trigger")?,
        hold_key: required_string(arguments, "hold_key")?,
        hold_ms,
        replace: optional_bool(arguments, "replace"),
        preview: optional_bool(arguments, "preview"),
        preview_token: arguments
            .get("preview_token")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn call_bind_sequence(arguments: &Value) -> Result<Value> {
    let steps_value = arguments.get("steps").context("missing steps")?;
    let steps = tools::parse_sequence_steps(steps_value)?;
    tools::bind_sequence(tools::BindSequence {
        profiles_dir: required_string(arguments, "profiles_dir")?.into(),
        profile: required_string(arguments, "profile")?,
        trigger: required_string(arguments, "trigger")?,
        steps,
        replace: optional_bool(arguments, "replace"),
        preview: optional_bool(arguments, "preview"),
        preview_token: arguments
            .get("preview_token")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn optional_bool(arguments: &Value, key: &str) -> bool {
    arguments.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn call_validate(arguments: &Value) -> Result<Value> {
    let dir = required_string(arguments, "profiles_dir")?;
    tools::validate_profiles(std::path::Path::new(&dir))
}

fn call_proof(arguments: &Value) -> Result<Value> {
    let hold_ms = required_u32(arguments, "hold_ms")?;
    let iters = required_u32(arguments, "iters")? as usize;
    tools::hold_proof(hold_ms, iters)
}

fn call_saved_proof(arguments: &Value) -> Result<Value> {
    let iters = required_u32(arguments, "iters")? as usize;
    tools::saved_hold_proof(
        std::path::Path::new(&required_string(arguments, "profiles_dir")?),
        &required_string(arguments, "profile")?,
        &required_string(arguments, "macro_id")?,
        iters,
    )
}

fn required_string(arguments: &Value, key: &str) -> Result<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .with_context(|| format!("{key} must be a string"))
}

fn required_u32(arguments: &Value, key: &str) -> Result<u32> {
    let value = arguments
        .get(key)
        .with_context(|| format!("missing {key}"))?;
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .with_context(|| format!("{key} must be an integer"))
}

fn tool_result(value: &Value, is_error: bool) -> Value {
    let text = if is_error {
        value.as_str().unwrap_or("error").to_string()
    } else {
        serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
    };
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": is_error,
    })
}

fn rpc_error(code: i32, message: impl Into<String>) -> Value {
    json!({"code": code, "message": message.into()})
}

fn write_message(message: &Value, wire: Wire) {
    let Ok(body) = serde_json::to_string(message) else {
        return;
    };
    let mut out = io::stdout().lock();
    let wrote = match wire {
        Wire::Line => writeln!(out, "{body}"),
        Wire::Framed => write!(out, "Content-Length: {}\r\n\r\n{body}", body.len()),
    };
    if wrote.is_ok() {
        let _ = out.flush();
    }
}
