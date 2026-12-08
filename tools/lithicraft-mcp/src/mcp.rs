//! Stdio MCP (JSON-RPC 2.0) server loop and tool dispatch.
//!
//! The transport is newline-delimited JSON: one message per line in, one message
//! per line out. Stdout carries protocol messages only; diagnostics belong on
//! stderr. The server implements the `initialize` / `tools/list` / `tools/call`
//! / `ping` subset of MCP `2025-06-18` needed by a local agent-driven smoke test,
//! and it exposes a single tool whose arguments are a scene enum and a bounded
//! image size. No argument selects a command, path, URL or socket.

use std::io::{self, BufRead, Write};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use serde_json::{Map, Value, json};

use crate::base64;
use crate::output::{OutputDir, OutputSink};
use crate::render_slice::{self, SceneKind};

/// MCP revision this server implements.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const SERVER_NAME: &str = "lithicraft-mcp";
/// Hard cap on one request line; a real `tools/call` is well under 1 KiB.
pub const DEFAULT_MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Hard cap on one response line, including the inline screenshot.
pub const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

const INSTRUCTIONS: &str = "Local, opt-in MCP over stdio for Lithicraft's \
    synthetic render smoke slice. It renders the client's two synthetic scenes \
    through the real wgpu/Metal renderer and returns a PNG plus structured \
    result. There is no network access, game server, player identity, stock \
    asset or Bedrock compatibility claim; tool inputs are limited to a scene \
    name and a bounded image size.";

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

/// Counters for one serving session, returned when stdin closes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub requests: u64,
    pub notifications: u64,
    pub oversized_lines: u64,
}

#[derive(Default)]
struct Session {
    initialized: bool,
    renders: u64,
    render_stuck: bool,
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
    let mut session = Session::default();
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
                match dispatch(&bytes, &mut session, options, &output_sink) {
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
    session: &mut Session,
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
            session.initialized = true;
        }
        return None;
    };
    if method != "initialize" && method != "ping" && !session.initialized {
        return Some(error_response(
            id,
            -32002,
            "server is not initialized; send initialize first".to_owned(),
        ));
    }
    match method {
        "initialize" => Some(match initialize(session, &params) {
            Ok(result) => success_response(id, result),
            Err(message) => error_response(id, -32602, message),
        }),
        "ping" => Some(success_response(id, json!({}))),
        "tools/list" => Some(success_response(id, tools())),
        "tools/call" => Some(match call_tool(session, &params, options, output_sink) {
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

fn initialize(session: &mut Session, params: &Value) -> Result<Value, String> {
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
    session.initialized = true;
    Ok(json!({
        "protocolVersion": negotiated,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    }))
}

fn tools() -> Value {
    json!({
        "tools": [{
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
        }]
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
    session: &mut Session,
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
    if name != "render_scene" {
        return Err(CallError::Protocol(format!(
            "unknown tool {name:?}; this server exposes only `render_scene`"
        )));
    }
    let arguments = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err(CallError::Protocol(
                "tools/call params.arguments must be an object".to_owned(),
            ));
        }
    };
    for key in arguments.keys() {
        if !matches!(key.as_str(), "scene" | "width" | "height") {
            return Err(CallError::Protocol(format!(
                "unknown argument {key:?}; render_scene accepts only `scene`, `width` and `height`"
            )));
        }
    }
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
        &arguments,
        "width",
        render_slice::DEFAULT_WIDTH,
        render_slice::MIN_WIDTH,
        render_slice::MAX_WIDTH,
    )?;
    let height = bounded_size(
        &arguments,
        "height",
        render_slice::DEFAULT_HEIGHT,
        render_slice::MIN_HEIGHT,
        render_slice::MAX_HEIGHT,
    )?;
    render_result(session, options, output_sink, kind, width, height)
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
    let number = value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|number| *number >= 0.0 && number.fract() == 0.0)
                .map(|number| number as u64)
        })
        .ok_or_else(|| {
            CallError::Protocol(format!("arguments.{key} must be a non-negative integer"))
        })?;
    if number < u64::from(min) || number > u64::from(max) {
        return Err(CallError::Protocol(format!(
            "arguments.{key} must be between {min} and {max}, got {number}"
        )));
    }
    Ok(number as u32)
}

fn render_result(
    session: &mut Session,
    options: &Options,
    output_sink: &OutputSink,
    kind: SceneKind,
    width: u32,
    height: u32,
) -> Result<Value, CallError> {
    if session.render_stuck {
        return Err(CallError::Tool(
            "a previous render exceeded its deadline and could not be cancelled; restart the MCP server before rendering again"
                .to_owned(),
        ));
    }
    let outcome = match run_worker(options.call_timeout, move || {
        render_slice::render(kind, width, height).map_err(|error| format!("{error:#}"))
    }) {
        Ok(outcome) => outcome,
        Err(WorkerError::Timeout) => {
            session.render_stuck = true;
            return Err(CallError::Tool(format!(
                "render did not finish within the {:?} deadline; the worker thread was abandoned",
                options.call_timeout
            )));
        }
        Err(WorkerError::Failed(message)) => return Err(CallError::Tool(message)),
    };

    session.renders += 1;
    let sequence = session.renders;
    let (saved_path, save_error) = match output_sink.save(
        outcome.scene.name(),
        outcome.width,
        outcome.height,
        sequence,
        &outcome.png,
    ) {
        Ok(path) => (Some(path.display().to_string()), None),
        Err(message) => (None, Some(message)),
    };
    let encoded = base64::encode(&outcome.png);
    if encoded.len() > MAX_RESPONSE_BYTES / 2 {
        return Err(CallError::Tool(format!(
            "encoded PNG is {} bytes, above the inline image limit",
            encoded.len()
        )));
    }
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
    let structured = json!({
        "ok": true,
        "scene": outcome.scene.name(),
        "width": outcome.width,
        "height": outcome.height,
        "adapter": outcome.adapter,
        "backend": outcome.backend,
        "marker_pixels": outcome.stats.count,
        "marker_bbox": marker_bbox,
        "self_check": "passed",
        "mesh_vertices": outcome.vertices,
        "mesh_triangles": outcome.triangles,
        "png_bytes": outcome.png.len(),
        "png_base64_bytes": encoded.len(),
        "png_fnv1a64": format!("{:016x}", fnv1a64(&outcome.png)),
        "saved_path": saved_path,
        "save_error": save_error,
        "duration_ms": outcome.elapsed.as_millis() as u64,
    });
    let destination = match structured["saved_path"].as_str() {
        Some(path) => format!("; saved to {path}"),
        None => format!(
            "; not saved ({})",
            structured["save_error"].as_str().unwrap_or("no path")
        ),
    };
    let summary = format!(
        "rendered scene `{}` at {}x{} on {} ({}) in {} ms; marker {} px; PNG {} bytes{}",
        outcome.scene.name(),
        outcome.width,
        outcome.height,
        outcome.adapter,
        outcome.backend,
        outcome.elapsed.as_millis(),
        outcome.stats.count,
        outcome.png.len(),
        destination
    );
    // The spec asks tools with an `outputSchema` to also serialize the
    // structured result into a text block for older clients.
    let structured_text = structured.to_string();
    Ok(json!({
        "content": [
            { "type": "text", "text": summary },
            { "type": "text", "text": structured_text },
            { "type": "image", "data": encoded, "mimeType": "image/png" }
        ],
        "structuredContent": structured
    }))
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
        assert_eq!(tools.len(), 1);
        let tool = &tools[0];
        assert_eq!(tool["name"], "render_scene");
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

        assert_eq!(messages[2]["result"], json!({}));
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
