//! Stdio MCP (JSON-RPC 2.0) server loop and tool dispatch.
//!
//! The transport is newline-delimited JSON: one message per line in, one message
//! per line out. Stdout carries protocol messages only; diagnostics belong on
//! stderr. The server implements the `initialize` / `tools/list` / `tools/call`
//! / `ping` subset of MCP `2025-06-18` needed by a local agent-driven smoke test.
//!
//! One server process is one host, and a controller launches its own host on its
//! own stdio. That is how independent controllers stay independent: there is no
//! hub, no shared registry and no network, only this process's session slot. The
//! tools are the stateless `render_scene` smoke and five typed session messages
//! (`session_open`, `session_state`, `session_input`, `session_frame`,
//! `session_close`) over the fixed synthetic fixture. No argument selects a
//! command, path, URL, socket, target or credential.

use std::io::{self, BufRead, Write};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use serde_json::{Map, Value, json};

use crate::base64;
use crate::output::{OutputDir, OutputSink};
use crate::render_slice::{self, RenderOutcome, SceneKind};
use crate::scene::Scene;
use crate::session::{self, HostSessions};

/// MCP revision this server implements.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const SERVER_NAME: &str = "lithicraft-mcp";
/// Hard cap on one request line; a real `tools/call` is well under 1 KiB.
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Hard cap on one response line, including the inline screenshot.
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

const INSTRUCTIONS: &str = "Local, opt-in MCP over stdio for Lithicraft's \
    synthetic render smoke slice. One server process is one controller host: it \
    exposes the stateless `render_scene` tool and one bounded synthetic-fixture \
    session (`session_open`, `session_state`, `session_input`, `session_frame`, \
    `session_close`). Both render through the client's real wgpu/Metal renderer \
    and return a PNG plus structured result. There is no network access, game \
    server, shared world, player identity, stock asset or Bedrock compatibility \
    claim; inputs are a scene or slab choice and a bounded image size.";

/// Server-side configuration, fixed by the operator's command line at startup.
/// Nothing here can be set by an MCP caller.
#[derive(Clone, Debug)]
pub struct Options {
    /// Where the server may write PNG evidence. Chosen by the operator;
    /// callers cannot name paths.
    pub out_dir: OutputDir,
    /// Wall-clock deadline for one render. On expiry the worker thread is
    /// abandoned and further renders are refused until the server restarts.
    pub call_timeout: Duration,
    /// Maximum bytes in one request line.
    pub max_request_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            out_dir: OutputDir::Private,
            call_timeout: Duration::from_secs(30),
            max_request_bytes: DEFAULT_MAX_REQUEST_BYTES,
        }
    }
}

/// Counters for one serving host, returned when stdin closes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub launch_id: String,
    pub requests: u64,
    pub notifications: u64,
    pub oversized_lines: u64,
}

/// Everything one host process owns: handshake flags, render bookkeeping and
/// the single bounded controller session.
#[derive(Default)]
struct ServerState {
    initialized: bool,
    renders: u64,
    render_stuck: bool,
    host: HostSessions,
}

/// Serves MCP on `input`/`output` until `input` reaches EOF.
pub fn serve(
    input: &mut impl BufRead,
    output: &mut impl Write,
    options: &Options,
) -> anyhow::Result<Report> {
    // Resolve the output location once, before any protocol traffic. A private
    // directory that cannot be created is a startup failure, not a per-call one.
    let output_sink = OutputSink::prepare(options.out_dir.clone())
        .context("preparing the PNG output directory")?;
    let mut state = ServerState::default();
    let mut report = Report::default();
    loop {
        let line = read_line(input, options.max_request_bytes).context("reading stdin")?;
        match line {
            Line::Eof => break,
            Line::Oversize => {
                report.oversized_lines += 1;
                let message = format!(
                    "request line exceeds the {} byte limit; closing the session",
                    options.max_request_bytes
                );
                write_message(output, &error_response(Value::Null, -32600, message))
                    .context("writing response")?;
                break;
            }
            Line::Message(bytes) => {
                if bytes.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                match dispatch(&bytes, &mut state, options, &output_sink) {
                    Some(response) => {
                        report.requests += 1;
                        write_message(output, &response).context("writing response")?;
                    }
                    None => report.notifications += 1,
                }
            }
        }
    }
    output.flush().context("flushing stdout")?;
    report.launch_id = state.host.launch_id().to_owned();
    Ok(report)
}

enum Line {
    Eof,
    Message(Vec<u8>),
    Oversize,
}

/// Reads one newline-terminated line without ever buffering more than
/// `limit + 1` bytes. A line longer than `limit` is reported as [`Line::Oversize`]
/// and the caller closes the session, because the rest of that line cannot be
/// trusted to be a message boundary.
fn read_line(input: &mut impl BufRead, limit: usize) -> io::Result<Line> {
    let mut buffer = Vec::new();
    loop {
        enum Step {
            Eof,
            Chunk { length: usize, ends_line: bool },
        }
        let step = {
            let available = input.fill_buf()?;
            if available.is_empty() {
                Step::Eof
            } else if let Some(index) = available.iter().position(|&byte| byte == b'\n') {
                Step::Chunk {
                    length: index,
                    ends_line: true,
                }
            } else {
                Step::Chunk {
                    length: available.len(),
                    ends_line: false,
                }
            }
        };
        match step {
            Step::Eof => {
                return Ok(if buffer.is_empty() {
                    Line::Eof
                } else {
                    // A final line without a trailing newline.
                    Line::Message(buffer)
                });
            }
            Step::Chunk { length, ends_line } => {
                if buffer.len() + length > limit {
                    input.consume(length + usize::from(ends_line));
                    return Ok(Line::Oversize);
                }
                buffer.extend_from_slice(&input.fill_buf()?[..length]);
                input.consume(length + usize::from(ends_line));
                if ends_line {
                    return Ok(Line::Message(buffer));
                }
            }
        }
    }
}

fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let fallback = error_response(
            id,
            -32603,
            format!("response exceeds the {MAX_RESPONSE_BYTES} byte limit"),
        );
        bytes = serde_json::to_vec(&fallback).map_err(io::Error::other)?;
    }
    bytes.push(b'\n');
    output.write_all(&bytes)?;
    output.flush()
}

/// Handles one JSON-RPC message. `None` means it was a notification, so nothing
/// is written back.
fn dispatch(
    line: &[u8],
    state: &mut ServerState,
    options: &Options,
    output_sink: &OutputSink,
) -> Option<Value> {
    let message: Value = match serde_json::from_slice(line) {
        Ok(value) => value,
        Err(error) => {
            return Some(error_response(
                Value::Null,
                -32700,
                format!("parse error: {error}"),
            ));
        }
    };
    let Some(object) = message.as_object() else {
        return Some(error_response(
            Value::Null,
            -32600,
            "request must be a JSON object".to_owned(),
        ));
    };
    let id = object.get("id").cloned();
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32600,
            "jsonrpc must be \"2.0\"".to_owned(),
        ));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            -32600,
            "request has no string method".to_owned(),
        ));
    };
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    // Notifications never get a response, however malformed the contents.
    let Some(id) = id else {
        if method == "notifications/initialized" {
            state.initialized = true;
        }
        return None;
    };
    if method != "initialize" && method != "ping" && !state.initialized {
        return Some(error_response(
            id,
            -32002,
            "server is not initialized; send initialize first".to_owned(),
        ));
    }
    match method {
        "initialize" => Some(match initialize(state, &params) {
            Ok(result) => success_response(id, result),
            Err(message) => error_response(id, -32602, message),
        }),
        "ping" => Some(success_response(id, json!({}))),
        "tools/list" => Some(success_response(id, tools())),
        "tools/call" => Some(match call_tool(state, &params, options, output_sink) {
            Ok(result) => success_response(id, result),
            Err(CallError::Protocol(message)) => error_response(id, -32602, message),
            Err(CallError::Tool(message)) => success_response(id, tool_error(&message)),
        }),
        other => Some(error_response(
            id,
            -32601,
            format!("method not found: {other}"),
        )),
    }
}

fn initialize(state: &mut ServerState, params: &Value) -> Result<Value, String> {
    if !params.is_object() && !params.is_null() {
        return Err("initialize params must be an object".to_owned());
    }
    // Echo the client's version when it is the one we implement; otherwise
    // answer with ours, as the spec directs for unsupported versions.
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(PROTOCOL_VERSION);
    let negotiated = if requested == PROTOCOL_VERSION {
        requested
    } else {
        PROTOCOL_VERSION
    };
    state.initialized = true;
    Ok(json!({
        "protocolVersion": negotiated,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    }))
}

fn tools() -> Value {
    json!({
        "tools": [
            render_scene_tool(),
            session_open_tool(),
            session_state_tool(),
            session_input_tool(),
            session_frame_tool(),
            session_close_tool(),
        ]
    })
}

fn render_scene_tool() -> Value {
    json!({
            "name": "render_scene",
            "title": "Render a synthetic Lithicraft scene",
            "description": "Renders one of Lithicraft's two existing synthetic smoke scenes through the client's own wgpu/Metal renderer and returns the PNG plus a structured result. Local and opt-in: the only inputs are a scene name (an enum) and a bounded image size; there is no command, path, URL or network option.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scene": {
                        "type": "string",
                        "enum": ["default", "marker-moved"],
                        "description": "`default` is the magenta-marker smoke image; `marker-moved` draws the cyan marker on the lowest slab."
                    },
                    "width": {
                        "type": "integer",
                        "minimum": render_slice::MIN_WIDTH,
                        "maximum": render_slice::MAX_WIDTH,
                        "default": render_slice::DEFAULT_WIDTH,
                        "description": "Render width in pixels."
                    },
                    "height": {
                        "type": "integer",
                        "minimum": render_slice::MIN_HEIGHT,
                        "maximum": render_slice::MAX_HEIGHT,
                        "default": render_slice::DEFAULT_HEIGHT,
                        "description": "Render height in pixels."
                    }
                },
                "required": ["scene"],
                "additionalProperties": false
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "ok": { "type": "boolean" },
                    "scene": { "type": "string", "enum": ["default", "marker-moved"] },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "adapter": { "type": "string" },
                    "backend": { "type": "string" },
                    "marker_pixels": { "type": "integer" },
                    "marker_bbox": {
                        "type": ["object", "null"],
                        "properties": {
                            "min_x": { "type": "integer" },
                            "min_y": { "type": "integer" },
                            "max_x": { "type": "integer" },
                            "max_y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "self_check": { "type": "string", "enum": ["passed"] },
                    "mesh_vertices": { "type": "integer" },
                    "mesh_triangles": { "type": "integer" },
                    "png_bytes": { "type": "integer" },
                    "png_base64_bytes": { "type": "integer" },
                    "png_fnv1a64": { "type": "string" },
                    "saved_path": { "type": ["string", "null"] },
                    "save_error": { "type": ["string", "null"] },
                    "duration_ms": { "type": "integer" }
                },
                "required": [
                    "ok", "scene", "width", "height", "adapter", "backend",
                    "marker_pixels", "marker_bbox", "self_check", "mesh_vertices",
                    "mesh_triangles", "png_bytes", "png_base64_bytes", "png_fnv1a64",
                    "saved_path", "save_error", "duration_ms"
                ]
            },
            "annotations": { "destructiveHint": false, "openWorldHint": false }
    })
}

fn session_state_properties() -> Map<String, Value> {
    let mut properties = Map::new();
    properties.insert(
        "launch_id".to_owned(),
        json!({ "type": "string", "description": "Opaque per-host launch id; compare it, do not parse it." }),
    );
    properties.insert(
        "session_id".to_owned(),
        json!({ "type": ["string", "null"], "description": "Opaque session id, or null when no session exists." }),
    );
    properties.insert(
        "state".to_owned(),
        json!({ "type": "string", "enum": ["none", "open", "closed"] }),
    );
    properties.insert(
        "target".to_owned(),
        json!({ "type": "string", "enum": [session::TARGET] }),
    );
    properties.insert(
        "marker_slab".to_owned(),
        json!({ "type": ["integer", "null"], "description": "Index of the fixture slab carrying the marker." }),
    );
    properties.insert("revision".to_owned(), json!({ "type": "integer" }));
    properties.insert("frames".to_owned(), json!({ "type": "integer" }));
    properties
}

fn session_state_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": session_state_properties(),
        "required": [
            "launch_id", "session_id", "state", "target",
            "marker_slab", "revision", "frames"
        ]
    })
}

fn session_frame_output_schema() -> Value {
    let mut properties = session_state_properties();
    for (key, value) in [
        ("ok", json!({ "type": "boolean" })),
        ("width", json!({ "type": "integer" })),
        ("height", json!({ "type": "integer" })),
        ("adapter", json!({ "type": "string" })),
        ("backend", json!({ "type": "string" })),
        ("marker_pixels", json!({ "type": "integer" })),
        (
            "marker_bbox",
            json!({
                "type": ["object", "null"],
                "properties": {
                    "min_x": { "type": "integer" },
                    "min_y": { "type": "integer" },
                    "max_x": { "type": "integer" },
                    "max_y": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                }
            }),
        ),
        (
            "self_check",
            json!({ "type": "string", "enum": ["passed"] }),
        ),
        ("mesh_vertices", json!({ "type": "integer" })),
        ("mesh_triangles", json!({ "type": "integer" })),
        ("png_bytes", json!({ "type": "integer" })),
        ("png_base64_bytes", json!({ "type": "integer" })),
        ("png_fnv1a64", json!({ "type": "string" })),
        ("saved_path", json!({ "type": ["string", "null"] })),
        ("save_error", json!({ "type": ["string", "null"] })),
        ("duration_ms", json!({ "type": "integer" })),
    ] {
        properties.insert(key.to_owned(), value);
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": [
            "ok", "launch_id", "session_id", "state", "target",
            "marker_slab", "revision", "frames", "width", "height",
            "adapter", "backend", "marker_pixels", "marker_bbox",
            "self_check", "mesh_vertices", "mesh_triangles", "png_bytes",
            "png_base64_bytes", "png_fnv1a64", "saved_path", "save_error",
            "duration_ms"
        ]
    })
}

fn session_open_tool() -> Value {
    json!({
        "name": "session_open",
        "title": "Open this host's synthetic-fixture session",
        "description": "Opens the one bounded controller session this stdio host owns. The host is this process only: there is no shared world, hub or network. The target is fixed (the synthetic render fixture); this tool takes no address, path, command or credential. Returns opaque launch and session ids plus the typed state.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        },
        "outputSchema": session_state_output_schema(),
        "annotations": { "destructiveHint": false, "openWorldHint": false }
    })
}

fn session_state_tool() -> Value {
    json!({
        "name": "session_state",
        "title": "Read this host's session state",
        "description": "Reports the single session slot of this stdio host: none, open or closed; the opaque launch and session ids; the selected marker slab; the number of accepted inputs and of completed frames. It reads state and changes nothing.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        },
        "outputSchema": session_state_output_schema(),
        "annotations": { "destructiveHint": false, "openWorldHint": false, "readOnlyHint": true }
    })
}

fn session_input_tool() -> Value {
    json!({
        "name": "session_input",
        "title": "Type a bounded input into the session",
        "description": "Applies one typed input to the open session: which slab of the fixed synthetic fixture carries the marker (0 through the last slab). The scene stays deterministic and the marker keeps the default colour, so the renderer's own marker check still applies. No raw bytes, arbitrary geometry, command, path, address or credential.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "marker_slab": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": session::marker_slab_count().saturating_sub(1),
                    "description": "Index of the fixture slab that should carry the marker."
                }
            },
            "required": ["marker_slab"],
            "additionalProperties": false
        },
        "outputSchema": session_state_output_schema(),
        "annotations": { "destructiveHint": false, "openWorldHint": false }
    })
}

fn session_frame_tool() -> Value {
    json!({
        "name": "session_frame",
        "title": "Render this session's fixture frame",
        "description": "Renders the open session's deterministic fixture viewpoint through the client's own wgpu/Metal renderer and returns the PNG plus typed session state. The screenshot is per session: the evidence file name carries the opaque launch and session ids. Only a bounded image size can be chosen.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "width": {
                    "type": "integer",
                    "minimum": render_slice::MIN_WIDTH,
                    "maximum": render_slice::MAX_WIDTH,
                    "default": render_slice::DEFAULT_WIDTH,
                    "description": "Render width in pixels."
                },
                "height": {
                    "type": "integer",
                    "minimum": render_slice::MIN_HEIGHT,
                    "maximum": render_slice::MAX_HEIGHT,
                    "default": render_slice::DEFAULT_HEIGHT,
                    "description": "Render height in pixels."
                }
            },
            "additionalProperties": false
        },
        "outputSchema": session_frame_output_schema(),
        "annotations": { "destructiveHint": false, "openWorldHint": false }
    })
}

fn session_close_tool() -> Value {
    json!({
        "name": "session_close",
        "title": "Close this host's session",
        "description": "Closes the open session. The host keeps the closed state until session_open starts a new session with a fresh opaque id in the same launch. Closing when nothing is open is an error, not a silent no-op.",
        "inputSchema": {
            "type": "object",
            "properties": {},
            "additionalProperties": false
        },
        "outputSchema": session_state_output_schema(),
        "annotations": { "destructiveHint": false, "openWorldHint": false }
    })
}

#[derive(Debug)]
enum CallError {
    /// The request itself is malformed or names something this server does not
    /// provide; reported as a JSON-RPC error.
    Protocol(String),
    /// The call was well formed but the render failed or timed out; reported as a
    /// tool result with `isError: true`.
    Tool(String),
}

fn call_tool(
    state: &mut ServerState,
    params: &Value,
    options: &Options,
    output_sink: &OutputSink,
) -> Result<Value, CallError> {
    let params = params
        .as_object()
        .ok_or_else(|| CallError::Protocol("tools/call params must be an object".to_owned()))?;
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| CallError::Protocol("tools/call params.name must be a string".to_owned()))?;
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err(CallError::Protocol(
                "tools/call params.arguments must be an object".to_owned(),
            ));
        }
    };
    match name {
        "render_scene" => render_scene_call(state, &arguments, options, output_sink),
        "session_open" => {
            reject_unknown(&arguments, &[], "session_open accepts no arguments")?;
            state_tool_result(state.host.open().map_err(CallError::Tool)?)
        }
        "session_state" => {
            reject_unknown(&arguments, &[], "session_state accepts no arguments")?;
            state_tool_result(state.host.state_document())
        }
        "session_input" => {
            reject_unknown(
                &arguments,
                &["marker_slab"],
                "session_input accepts only `marker_slab`",
            )?;
            let marker_slab = marker_slab_argument(&arguments)?;
            state_tool_result(state.host.input(marker_slab).map_err(CallError::Tool)?)
        }
        "session_frame" => session_frame_call(state, &arguments, options, output_sink),
        "session_close" => {
            reject_unknown(&arguments, &[], "session_close accepts no arguments")?;
            state_tool_result(state.host.close().map_err(CallError::Tool)?)
        }
        other => Err(CallError::Protocol(format!(
            "unknown tool {other:?}; this server exposes `render_scene`, `session_open`, `session_state`, `session_input`, `session_frame` and `session_close`"
        ))),
    }
}

fn reject_unknown(
    arguments: &Map<String, Value>,
    allowed: &[&str],
    detail: &str,
) -> Result<(), CallError> {
    for key in arguments.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(CallError::Protocol(format!(
                "unknown argument {key:?}; {detail}"
            )));
        }
    }
    Ok(())
}

fn render_scene_call(
    state: &mut ServerState,
    arguments: &Map<String, Value>,
    options: &Options,
    output_sink: &OutputSink,
) -> Result<Value, CallError> {
    reject_unknown(
        arguments,
        &["scene", "width", "height"],
        "render_scene accepts only `scene`, `width` and `height`",
    )?;
    let scene_name = arguments
        .get("scene")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CallError::Protocol("arguments.scene is required and must be a string".to_owned())
        })?;
    let kind = SceneKind::parse(scene_name).ok_or_else(|| {
        CallError::Protocol(format!(
            "arguments.scene must be one of {:?}, got {scene_name:?}",
            SceneKind::ALL.map(SceneKind::name)
        ))
    })?;
    let width = bounded_size(
        arguments,
        "width",
        render_slice::DEFAULT_WIDTH,
        render_slice::MIN_WIDTH,
        render_slice::MAX_WIDTH,
    )?;
    let height = bounded_size(
        arguments,
        "height",
        render_slice::DEFAULT_HEIGHT,
        render_slice::MIN_HEIGHT,
        render_slice::MAX_HEIGHT,
    )?;
    render_result(state, options, output_sink, kind, width, height)
}

fn marker_slab_argument(arguments: &Map<String, Value>) -> Result<u8, CallError> {
    let Some(value) = arguments.get("marker_slab") else {
        return Err(CallError::Protocol(
            "arguments.marker_slab is required and must be an integer".to_owned(),
        ));
    };
    let number = integer_value(value, "marker_slab")?;
    let max = u64::from(session::marker_slab_count().saturating_sub(1));
    if number > max {
        return Err(CallError::Protocol(format!(
            "arguments.marker_slab must be between 0 and {max}, got {number}"
        )));
    }
    Ok(number as u8)
}

fn integer_value(value: &Value, key: &str) -> Result<u64, CallError> {
    value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|number| *number >= 0.0 && number.fract() == 0.0)
                .map(|number| number as u64)
        })
        .ok_or_else(|| {
            CallError::Protocol(format!("arguments.{key} must be a non-negative integer"))
        })
}

fn bounded_size(
    arguments: &Map<String, Value>,
    key: &str,
    default: u32,
    min: u32,
    max: u32,
) -> Result<u32, CallError> {
    let Some(value) = arguments.get(key) else {
        return Ok(default);
    };
    let number = integer_value(value, key)?;
    if number < u64::from(min) || number > u64::from(max) {
        return Err(CallError::Protocol(format!(
            "arguments.{key} must be between {min} and {max}, got {number}"
        )));
    }
    Ok(number as u32)
}

fn render_result(
    state: &mut ServerState,
    options: &Options,
    output_sink: &OutputSink,
    kind: SceneKind,
    width: u32,
    height: u32,
) -> Result<Value, CallError> {
    let outcome = execute_render(state, options, kind.build(), kind.name(), width, height)?;
    state.renders += 1;
    let sequence = state.renders;
    let (saved_path, save_error) = match output_sink.save(
        kind.name(),
        outcome.width,
        outcome.height,
        sequence,
        &outcome.png,
    ) {
        Ok(path) => (Some(path.display().to_string()), None),
        Err(message) => (None, Some(message)),
    };
    let encoded = encode_inline(&outcome.png)?;
    let mut structured = Map::new();
    structured.insert("ok".to_owned(), json!(true));
    structured.insert("scene".to_owned(), json!(kind.name()));
    structured.extend(render_measurements(&outcome, encoded.len()));
    structured.insert("saved_path".to_owned(), json!(saved_path));
    structured.insert("save_error".to_owned(), json!(save_error));
    let structured = Value::Object(structured);
    let destination = match structured["saved_path"].as_str() {
        Some(path) => format!("; saved to {path}"),
        None => format!(
            "; not saved ({})",
            structured["save_error"].as_str().unwrap_or("no path")
        ),
    };
    let summary = format!(
        "rendered scene `{}` at {}x{} on {} ({}) in {} ms; marker {} px; PNG {} bytes{}",
        kind.name(),
        outcome.width,
        outcome.height,
        outcome.adapter,
        outcome.backend,
        outcome.elapsed.as_millis(),
        outcome.stats.count,
        outcome.png.len(),
        destination
    );
    Ok(image_tool_result(structured, encoded, summary))
}

fn session_frame_call(
    state: &mut ServerState,
    arguments: &Map<String, Value>,
    options: &Options,
    output_sink: &OutputSink,
) -> Result<Value, CallError> {
    reject_unknown(
        arguments,
        &["width", "height"],
        "session_frame accepts only `width` and `height`",
    )?;
    let width = bounded_size(
        arguments,
        "width",
        render_slice::DEFAULT_WIDTH,
        render_slice::MIN_WIDTH,
        render_slice::MAX_WIDTH,
    )?;
    let height = bounded_size(
        arguments,
        "height",
        render_slice::DEFAULT_HEIGHT,
        render_slice::MIN_HEIGHT,
        render_slice::MAX_HEIGHT,
    )?;
    let frame = state.host.begin_frame().map_err(CallError::Tool)?;
    let label = format!("fixture slab {}", frame.marker_slab);
    let scene = session::scene_for_marker_slab(frame.marker_slab);
    let outcome = execute_render(state, options, scene, &label, width, height)?;
    let (saved_path, save_error) = match output_sink.save_session_frame(
        state.host.launch_id(),
        &frame.session_id,
        frame.marker_slab,
        outcome.width,
        outcome.height,
        frame.frames + 1,
        &outcome.png,
    ) {
        Ok(path) => (Some(path.display().to_string()), None),
        Err(message) => (None, Some(message)),
    };
    let encoded = encode_inline(&outcome.png)?;
    let session_document = state
        .host
        .complete_frame(&frame.session_id)
        .map_err(CallError::Tool)?;
    let mut structured = session_document.as_object().cloned().unwrap_or_default();
    structured.insert("ok".to_owned(), json!(true));
    structured.extend(render_measurements(&outcome, encoded.len()));
    structured.insert("saved_path".to_owned(), json!(saved_path));
    structured.insert("save_error".to_owned(), json!(save_error));
    let structured = Value::Object(structured);
    let destination = match structured["saved_path"].as_str() {
        Some(path) => format!("; saved to {path}"),
        None => format!(
            "; not saved ({})",
            structured["save_error"].as_str().unwrap_or("no path")
        ),
    };
    let summary = format!(
        "session {} frame on fixture slab {} at {}x{} on {} ({}) in {} ms; marker {} px; PNG {} bytes{}",
        frame.session_id,
        frame.marker_slab,
        outcome.width,
        outcome.height,
        outcome.adapter,
        outcome.backend,
        outcome.elapsed.as_millis(),
        outcome.stats.count,
        outcome.png.len(),
        destination
    );
    Ok(image_tool_result(structured, encoded, summary))
}

/// Runs one render on its worker thread under the operator's deadline.
fn execute_render(
    state: &mut ServerState,
    options: &Options,
    scene: Scene,
    label: &str,
    width: u32,
    height: u32,
) -> Result<RenderOutcome, CallError> {
    if state.render_stuck {
        return Err(CallError::Tool(
            "a previous render exceeded its deadline and could not be cancelled; restart the MCP server before rendering again"
                .to_owned(),
        ));
    }
    let label = label.to_owned();
    match run_worker(options.call_timeout, move || {
        render_slice::render_scene(&scene, &label, width, height)
            .map_err(|error| format!("{error:#}"))
    }) {
        Ok(outcome) => Ok(outcome),
        Err(WorkerError::Timeout) => {
            state.render_stuck = true;
            Err(CallError::Tool(format!(
                "render did not finish within the {:?} deadline; the worker thread was abandoned",
                options.call_timeout
            )))
        }
        Err(WorkerError::Failed(message)) => Err(CallError::Tool(message)),
    }
}

fn encode_inline(png: &[u8]) -> Result<String, CallError> {
    let encoded = base64::encode(png);
    if encoded.len() > MAX_RESPONSE_BYTES / 2 {
        return Err(CallError::Tool(format!(
            "encoded PNG is {} bytes, above the inline image limit",
            encoded.len()
        )));
    }
    Ok(encoded)
}

/// Measurement fields shared by `render_scene` and `session_frame`.
fn render_measurements(outcome: &RenderOutcome, encoded_len: usize) -> Map<String, Value> {
    let marker_bbox = outcome.stats.bbox.map(|bbox| {
        json!({
            "min_x": bbox.min_x,
            "min_y": bbox.min_y,
            "max_x": bbox.max_x,
            "max_y": bbox.max_y,
            "width": bbox.width(),
            "height": bbox.height(),
        })
    });
    let mut fields = Map::new();
    fields.insert("width".to_owned(), json!(outcome.width));
    fields.insert("height".to_owned(), json!(outcome.height));
    fields.insert("adapter".to_owned(), json!(outcome.adapter));
    fields.insert("backend".to_owned(), json!(outcome.backend));
    fields.insert("marker_pixels".to_owned(), json!(outcome.stats.count));
    fields.insert("marker_bbox".to_owned(), json!(marker_bbox));
    fields.insert("self_check".to_owned(), json!("passed"));
    fields.insert("mesh_vertices".to_owned(), json!(outcome.vertices));
    fields.insert("mesh_triangles".to_owned(), json!(outcome.triangles));
    fields.insert("png_bytes".to_owned(), json!(outcome.png.len()));
    fields.insert("png_base64_bytes".to_owned(), json!(encoded_len));
    fields.insert(
        "png_fnv1a64".to_owned(),
        json!(format!("{:016x}", fnv1a64(&outcome.png))),
    );
    fields.insert(
        "duration_ms".to_owned(),
        json!(outcome.elapsed.as_millis() as u64),
    );
    fields
}

fn state_tool_result(document: Value) -> Result<Value, CallError> {
    let marker_slab = match document["marker_slab"].as_u64() {
        Some(slab) => slab.to_string(),
        None => "none".to_owned(),
    };
    let summary = format!(
        "session {} on {}: state {}, marker slab {}, revision {}, frames {}",
        document["session_id"].as_str().unwrap_or("none"),
        document["target"].as_str().unwrap_or(session::TARGET),
        document["state"].as_str().unwrap_or("unknown"),
        marker_slab,
        document["revision"].as_u64().unwrap_or(0),
        document["frames"].as_u64().unwrap_or(0),
    );
    Ok(json!({
        "content": [
            { "type": "text", "text": summary },
            { "type": "text", "text": document.to_string() },
        ],
        "structuredContent": document
    }))
}

/// Tools with an `outputSchema` also serialize the structured result into a
/// text block for older clients.
fn image_tool_result(structured: Value, encoded: String, summary: String) -> Value {
    json!({
        "content": [
            { "type": "text", "text": summary },
            { "type": "text", "text": structured.to_string() },
            { "type": "image", "data": encoded, "mimeType": "image/png" }
        ],
        "structuredContent": structured
    })
}

/// FNV-1a 64-bit, reported so runs can be compared without shipping a hash
/// dependency. It is a change detector, not a cryptographic digest.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

enum WorkerError {
    Timeout,
    Failed(String),
}

/// Runs `work` on its own thread and waits at most `deadline` for it.
///
/// A GPU call cannot be cancelled, so on timeout the thread is abandoned. The
/// caller must stop issuing renders afterwards; the session tracks that.
fn run_worker<T: Send + 'static>(
    deadline: Duration,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, WorkerError> {
    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("lithicraft-render".to_owned())
        .spawn(move || {
            let _ = sender.send(work());
        })
        .map_err(|error| WorkerError::Failed(format!("could not start render worker: {error}")))?;
    match receiver.recv_timeout(deadline) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(message)) => Err(WorkerError::Failed(message)),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(WorkerError::Timeout),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(WorkerError::Failed(
            "render worker exited without a result".to_owned(),
        )),
    }
}

fn success_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_response(id: Value, code: i64, message: String) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_error(message: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": message }], "isError": true })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::Instant;

    use super::*;

    const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#;
    const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

    fn options() -> Options {
        Options {
            out_dir: OutputDir::Exact(
                std::env::temp_dir().join(format!("lithicraft-mcp-unit-{}", std::process::id())),
            ),
            ..Options::default()
        }
    }

    fn run(input: &str, options: &Options) -> (Vec<Value>, Report) {
        let mut output = Vec::new();
        let mut reader = Cursor::new(input.as_bytes().to_vec());
        let report = serve(&mut reader, &mut output, options).expect("serve");
        let text = String::from_utf8(output).expect("utf-8 stdout");
        let messages = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON message per line"))
            .collect();
        (messages, report)
    }

    fn call(id: u64, arguments: &str) -> String {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"render_scene","arguments":{arguments}}}}}"#
        )
    }

    #[test]
    fn handshake_lists_tools_and_answers_ping_without_answering_notifications() {
        let input = format!(
            "{INITIALIZE}\n{INITIALIZED}\n{}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#
        );
        let (messages, report) = run(&input, &options());
        assert_eq!(messages.len(), 3, "the notification must not be answered");
        assert_eq!(report.notifications, 1);
        assert_eq!(report.requests, 3);

        let initialize = &messages[0];
        assert_eq!(initialize["id"], 1);
        assert_eq!(initialize["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(initialize["result"]["serverInfo"]["name"], SERVER_NAME);
        assert_eq!(
            initialize["result"]["capabilities"]["tools"]["listChanged"],
            false
        );

        let list = &messages[1];
        let tools = list["result"]["tools"].as_array().expect("tools array");
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "render_scene",
                "session_open",
                "session_state",
                "session_input",
                "session_frame",
                "session_close"
            ]
        );

        let tool = tool_by_name(tools, "render_scene");
        assert!(
            tool["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["scene"]));
        let properties = schema["properties"].as_object().expect("properties");
        let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        assert_eq!(keys, ["height", "scene", "width"]);
        for forbidden in ["command", "args", "path", "url", "host", "port"] {
            assert!(
                properties.get(forbidden).is_none(),
                "schema exposes a caller-controlled {forbidden}"
            );
        }
        assert_eq!(
            properties["scene"]["enum"],
            json!(["default", "marker-moved"])
        );
        assert_eq!(properties["width"]["minimum"], render_slice::MIN_WIDTH);
        assert_eq!(properties["height"]["maximum"], render_slice::MAX_HEIGHT);

        // Every session tool is closed, and none accepts a target, command,
        // path, address or credential. The session target is an output value.
        for name in [
            "session_open",
            "session_state",
            "session_input",
            "session_frame",
            "session_close",
        ] {
            let tool = tool_by_name(tools, name);
            let input = &tool["inputSchema"];
            assert_eq!(input["additionalProperties"], false, "{name}");
            let properties = input["properties"].as_object().expect("input properties");
            for forbidden in [
                "command", "args", "path", "url", "host", "port", "target", "token", "username",
                "password",
            ] {
                assert!(
                    properties.get(forbidden).is_none(),
                    "{name} input schema exposes {forbidden}"
                );
            }
            let output = tool["outputSchema"]["properties"]
                .as_object()
                .expect("output properties");
            assert_eq!(output["target"]["enum"], json!([session::TARGET]), "{name}");
        }
        let input = &tool_by_name(tools, "session_input")["inputSchema"];
        assert_eq!(input["required"], json!(["marker_slab"]));
        assert_eq!(input["properties"]["marker_slab"]["minimum"], 0);
        assert_eq!(
            input["properties"]["marker_slab"]["maximum"],
            session::marker_slab_count() - 1
        );
        let frame_input = &tool_by_name(tools, "session_frame")["inputSchema"];
        let frame_keys: Vec<&str> = frame_input["properties"]
            .as_object()
            .expect("frame properties")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(frame_keys, ["height", "width"]);

        assert_eq!(messages[2]["result"], json!({}));
    }

    fn tool_by_name<'a>(tools: &'a [Value], name: &str) -> &'a Value {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("no tool named {name}"))
    }

    fn tool_call(id: u64, name: &str, arguments: &str) -> String {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#
        )
    }

    #[test]
    fn session_tools_report_typed_state_and_refuse_misuse_without_a_render() {
        let started = Instant::now();
        let input = format!(
            "{INITIALIZE}\n{INITIALIZED}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
            tool_call(2, "session_state", "{}"),
            tool_call(3, "session_frame", "{}"),
            tool_call(4, "session_input", r#"{"marker_slab":0}"#),
            tool_call(5, "session_close", "{}"),
            tool_call(6, "session_open", "{}"),
            tool_call(7, "session_open", "{}"),
            tool_call(8, "session_input", r#"{"marker_slab":4}"#),
            tool_call(9, "session_input", r#"{"marker_slab":0}"#),
            tool_call(
                10,
                "session_input",
                r#"{"marker_slab":1,"command":"echo hi"}"#
            ),
            tool_call(11, "session_state", "{}"),
            tool_call(12, "session_close", "{}"),
            tool_call(13, "session_frame", "{}"),
            tool_call(14, "session_open", "{}"),
        );
        let (messages, _) = run(&input, &options());
        assert_eq!(messages.len(), 14);

        let none = &messages[1]["result"]["structuredContent"];
        assert_eq!(none["state"], "none");
        assert_eq!(none["session_id"], Value::Null);
        assert_eq!(none["target"], session::TARGET);

        for index in [2, 3, 4] {
            assert_eq!(
                messages[index]["result"]["isError"], true,
                "message {index}"
            );
        }

        let opened = &messages[5]["result"]["structuredContent"];
        assert_eq!(opened["state"], "open");
        assert_eq!(opened["revision"], 0);
        assert_eq!(opened["frames"], 0);
        assert_eq!(
            opened["marker_slab"].as_u64(),
            Some(u64::from(session::default_marker_slab()))
        );
        let launch_id = opened["launch_id"].as_str().expect("launch id");
        assert_eq!(launch_id.len(), 16);
        let first_session = opened["session_id"].as_str().expect("session id");
        assert_eq!(first_session.len(), 16);
        assert_ne!(first_session, launch_id);
        assert_eq!(messages[6]["result"]["isError"], true, "second open");

        assert_eq!(messages[7]["error"]["code"], -32602);
        assert!(
            messages[7]["error"]["message"]
                .as_str()
                .is_some_and(|text| text.contains("marker_slab"))
        );

        let changed = &messages[8]["result"]["structuredContent"];
        assert_eq!(changed["marker_slab"], 0);
        assert_eq!(changed["revision"], 1);
        assert_eq!(changed["frames"], 0);

        assert_eq!(messages[9]["error"]["code"], -32602);
        assert!(
            messages[9]["error"]["message"]
                .as_str()
                .is_some_and(|text| text.contains("unknown argument"))
        );

        let state = &messages[10]["result"]["structuredContent"];
        assert_eq!(state["state"], "open");
        assert_eq!(state["session_id"], first_session);
        assert_eq!(state["marker_slab"], 0);
        assert_eq!(state["revision"], 1);

        let closed = &messages[11]["result"]["structuredContent"];
        assert_eq!(closed["state"], "closed");
        assert_eq!(closed["session_id"], first_session);
        assert_eq!(messages[12]["result"]["isError"], true, "closed frame");

        let reopened = &messages[13]["result"]["structuredContent"];
        assert_eq!(reopened["state"], "open");
        assert_eq!(reopened["launch_id"], launch_id);
        assert_ne!(reopened["session_id"], first_session);
        assert_eq!(reopened["revision"], 0);

        assert!(
            started.elapsed() < Duration::from_secs(2),
            "session state tools must not start a render"
        );
    }

    #[test]
    fn initialize_negotiates_the_protocol_version() {
        let unknown = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"1999-01-01","capabilities":{},"clientInfo":{"name":"old","version":"0"}}}"#;
        let (messages, _) = run(&format!("{unknown}\n"), &options());
        assert_eq!(messages[0]["result"]["protocolVersion"], PROTOCOL_VERSION);
    }

    #[test]
    fn requests_before_initialize_are_rejected() {
        let input = r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#;
        let (messages, _) = run(&format!("{input}\n"), &options());
        assert_eq!(messages[0]["error"]["code"], -32002);
    }

    #[test]
    fn malformed_messages_get_standard_errors() {
        let input = format!(
            "not json\n{}\n{}\n{}\n",
            r#"[]"#, r#"{"id":1,"method":"ping"}"#, r#"{"jsonrpc":"2.0","id":2,"params":{}}"#
        );
        let (messages, _) = run(&input, &options());
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["error"]["code"], -32700);
        assert_eq!(messages[0]["id"], Value::Null);
        assert_eq!(messages[1]["error"]["code"], -32600);
        assert_eq!(messages[2]["error"]["code"], -32600);
        assert_eq!(messages[3]["error"]["code"], -32600);
    }

    #[test]
    fn unknown_methods_and_tools_are_refused() {
        let input = format!(
            "{INITIALIZE}\n{}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_command","arguments":{}}}"#
        );
        let (messages, _) = run(&input, &options());
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["error"]["code"], -32601);
        assert_eq!(messages[2]["error"]["code"], -32602);
        assert!(
            messages[2]["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("render_scene"))
        );
    }

    #[test]
    fn tool_arguments_are_an_allowlist_and_fail_before_any_render() {
        let started = Instant::now();
        let input = format!(
            "{INITIALIZE}\n{}\n{}\n{}\n{}\n{}\n",
            call(2, r#"{"scene":"default","command":"rm -rf /"}"#),
            call(3, r#"{}"#),
            call(4, r#"{"scene":"../default"}"#),
            call(5, r#"{"scene":"default","width":99999}"#),
            call(6, r#"{"scene":"marker-moved","height":"540"}"#),
        );
        let (messages, _) = run(&input, &options());
        assert_eq!(messages.len(), 6);
        for (index, expected) in [
            "unknown argument",
            "arguments.scene is required",
            "must be one of",
            "arguments.width must be between",
            "arguments.height must be a non-negative integer",
        ]
        .iter()
        .enumerate()
        {
            let error = &messages[index + 1]["error"];
            assert_eq!(error["code"], -32602, "message {index}");
            assert!(
                error["message"]
                    .as_str()
                    .is_some_and(|text| text.contains(expected)),
                "message {index}: {error}"
            );
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "argument validation must not start a render"
        );
    }

    #[test]
    fn sizes_accept_integral_numbers_only() {
        let mut arguments = Map::new();
        arguments.insert("width".to_owned(), json!(640.0));
        assert_eq!(
            bounded_size(&arguments, "width", 960, 256, 1920).unwrap(),
            640
        );
        for bad in [json!(640.5), json!(-640), json!("640"), json!(true)] {
            arguments.insert("width".to_owned(), bad.clone());
            assert!(
                bounded_size(&arguments, "width", 960, 256, 1920).is_err(),
                "{bad} should be rejected"
            );
        }
        arguments.remove("width");
        assert_eq!(
            bounded_size(&arguments, "width", 960, 256, 1920).unwrap(),
            960
        );
    }

    #[test]
    fn oversized_request_lines_close_the_session() {
        let options = Options {
            max_request_bytes: 64,
            ..options()
        };
        let input = format!(
            "{INITIALIZE}\n{}\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#
        );
        let (messages, report) = run(&input, &options);
        assert_eq!(report.oversized_lines, 1);
        assert_eq!(
            messages.len(),
            1,
            "the session must stop after an oversized line"
        );
        assert_eq!(messages[0]["error"]["code"], -32600);
        assert_eq!(messages[0]["id"], Value::Null);
    }

    #[test]
    fn worker_deadline_expires_without_blocking_the_server() {
        let started = Instant::now();
        let result: Result<u32, WorkerError> = run_worker(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(7)
        });
        assert!(matches!(result, Err(WorkerError::Timeout)));
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[test]
    fn worker_returns_the_work_result() {
        let result: Result<u32, WorkerError> = run_worker(Duration::from_secs(5), || Ok(42));
        assert!(matches!(result, Ok(42)));
        let failed: Result<u32, WorkerError> =
            run_worker(Duration::from_secs(5), || Err("boom".to_owned()));
        assert!(matches!(failed, Err(WorkerError::Failed(message)) if message == "boom"));
    }

    #[test]
    fn fnv1a64_matches_the_reference_value() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
