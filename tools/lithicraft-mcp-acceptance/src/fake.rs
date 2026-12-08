//! Test double for the acceptance runner's own end-to-end tests.
//!
//! This is **not** the Lithicraft MCP server, renders nothing, and must never be
//! used as acceptance evidence. It speaks just enough of the same stdio protocol
//! (handshake, `tools/list`, the five session tools) to exercise the runner's
//! framing, verification and failure reporting on a machine with no GPU. Every
//! measurement it returns is synthetic and labelled as such by its adapter name.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::fnv::{fnv1a64, hex};
use crate::run::{CANVAS_HEIGHT, CANVAS_WIDTH, TARGET};

pub const FAKE_SERVER_NAME: &str = "lithicraft-mcp-acceptance-fake";

/// A 67-byte 1x1 grayscale PNG generated for this file; no third-party asset.
const PIXEL_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR42mNgAAAAAgAB5Sfe/AAAAABJRU5ErkJggg==";

/// Deliberate defects the integration tests inject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    None,
    /// Every host reports the same launch and session ids.
    DuplicateIds,
    /// The reported frame digest does not match the inline bytes.
    BadDigest,
    /// Never answer anything, so the run has to hit its budget.
    Stall,
}

impl Fault {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "none" => Some(Fault::None),
            "duplicate-ids" => Some(Fault::DuplicateIds),
            "bad-digest" => Some(Fault::BadDigest),
            "stall" => Some(Fault::Stall),
            _ => None,
        }
    }
}

pub fn serve(out_dir: Option<PathBuf>, fault: Fault) -> io::Result<()> {
    let mut server = FakeServer::new(out_dir, fault);
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if fault == Fault::Stall {
            // Read the request, answer nothing, and stay alive: the runner must
            // end this itself by reaching its own budget.
            thread::sleep(Duration::from_secs(600));
        }
        let Some(response) = server.handle(line.trim_end_matches(['\r', '\n'])) else {
            continue;
        };
        writeln!(output, "{}", serde_json::to_string(&response)?)?;
        output.flush()?;
    }
}

#[derive(Clone, Debug)]
struct Live {
    id: String,
    marker_slab: u64,
    revision: u64,
    frames: u64,
}

#[derive(Clone, Debug)]
enum Slot {
    Empty,
    Open(Live),
    Closed(Live),
}

struct FakeServer {
    out_dir: Option<PathBuf>,
    fault: Fault,
    launch_id: String,
    session_counter: u64,
    slot: Slot,
}

impl FakeServer {
    fn new(out_dir: Option<PathBuf>, fault: Fault) -> Self {
        let pid = u64::from(std::process::id());
        let launch_id = match fault {
            Fault::DuplicateIds => "0000000000000000".to_owned(),
            _ => format!("{:016x}", (pid << 32) | 0x5eed_0000),
        };
        Self {
            out_dir,
            fault,
            launch_id,
            session_counter: 1,
            slot: Slot::Empty,
        }
    }

    /// Returns the response to write, or `None` for a notification.
    fn handle(&mut self, line: &str) -> Option<Value> {
        let message: Value = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => {
                return Some(error_response(
                    Value::Null,
                    -32700,
                    format!("parse error: {error}"),
                ));
            }
        };
        // A message without an id is a notification: no response.
        let id = message.get("id")?.clone();
        let method = message.get("method").and_then(Value::as_str)?;
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => success_response(id, self.initialize_result()),
            "ping" => success_response(id, json!({})),
            "tools/list" => success_response(id, tools()),
            "tools/call" => self.call_tool(id, &params),
            other => error_response(id, -32601, format!("unknown method {other:?}")),
        })
    }

    fn initialize_result(&self) -> Value {
        json!({
            "protocolVersion": crate::run::PROTOCOL_VERSION,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": FAKE_SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
            "instructions": "Synthetic test double; renders nothing.",
        })
    }

    fn call_tool(&mut self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return error_response(id, -32602, "tools/call needs a tool name".to_owned());
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        match name {
            "session_open" => match expect_no_arguments(name, &arguments) {
                Err(problem) => error_response(id, -32602, problem),
                Ok(()) => success_response(id, tool_result(self.open())),
            },
            "session_state" => match expect_no_arguments(name, &arguments) {
                Err(problem) => error_response(id, -32602, problem),
                Ok(()) => success_response(id, tool_result(self.document())),
            },
            "session_close" => match expect_no_arguments(name, &arguments) {
                Err(problem) => error_response(id, -32602, problem),
                Ok(()) => success_response(id, tool_result(self.close())),
            },
            "session_input" => match bounded_argument(&arguments, "marker_slab", 0, 3) {
                Err(problem) => error_response(id, -32602, problem),
                Ok(slab) => success_response(id, tool_result(self.input(slab))),
            },
            "session_frame" => match frame_arguments(&arguments) {
                Err(problem) => error_response(id, -32602, problem),
                Ok((width, height)) => success_response(id, self.frame(width, height)),
            },
            "render_scene" => success_response(id, self.render_scene()),
            other => error_response(id, -32602, format!("unknown tool {other:?}")),
        }
    }

    fn open(&mut self) -> Value {
        if matches!(self.slot, Slot::Open(_)) {
            return tool_error("session is already open");
        }
        let id = match self.fault {
            Fault::DuplicateIds => "1111111111111111".to_owned(),
            _ => format!(
                "{:016x}",
                (u64::from(std::process::id()) << 32) | 0x1000_0000 | self.session_counter
            ),
        };
        self.session_counter += 1;
        self.slot = Slot::Open(Live {
            id,
            marker_slab: 3,
            revision: 0,
            frames: 0,
        });
        self.document()
    }

    fn close(&mut self) -> Value {
        match std::mem::replace(&mut self.slot, Slot::Empty) {
            Slot::Open(live) => {
                self.slot = Slot::Closed(live);
                self.document()
            }
            other => {
                self.slot = other;
                tool_error("no open session to close")
            }
        }
    }

    fn input(&mut self, slab: u64) -> Value {
        match &mut self.slot {
            Slot::Open(live) => {
                live.marker_slab = slab;
                live.revision += 1;
                self.document()
            }
            _ => tool_error("session is not open"),
        }
    }

    fn document(&self) -> Value {
        let (state, live) = match &self.slot {
            Slot::Empty => ("none", None),
            Slot::Open(live) => ("open", Some(live)),
            Slot::Closed(live) => ("closed", Some(live)),
        };
        json!({
            "launch_id": self.launch_id,
            "session_id": live.map(|live| live.id.as_str()),
            "state": state,
            "target": TARGET,
            "marker_slab": live.map(|live| live.marker_slab),
            "revision": live.map_or(0, |live| live.revision),
            "frames": live.map_or(0, |live| live.frames),
        })
    }

    fn frame(&mut self, width: u64, height: u64) -> Value {
        let slab = match &mut self.slot {
            Slot::Open(live) => {
                live.frames += 1;
                live.marker_slab
            }
            _ => return tool_error("session is not open"),
        };
        let mut bytes = base64::engine::general_purpose::STANDARD
            .decode(PIXEL_PNG_BASE64)
            .expect("embedded PNG is base64");
        // Deterministic in the slab and the size, like the real deterministic
        // fixture: the frame counter must not change the picture.
        bytes.extend_from_slice(format!(";synthetic-slab={slab};{width}x{height}").as_bytes());
        let reported_digest = match self.fault {
            Fault::BadDigest => "0000000000000000".to_owned(),
            _ => hex(fnv1a64(&bytes)),
        };
        let (saved_path, save_error) = self.save(&bytes, slab, width, height);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);

        let mut document = self.document();
        if let Some(object) = document.as_object_mut() {
            for (key, value) in [
                ("ok", json!(true)),
                ("width", json!(width)),
                ("height", json!(height)),
                ("adapter", json!("acceptance-test-double")),
                ("backend", json!("none")),
                ("marker_pixels", json!(42)),
                ("marker_bbox", Value::Null),
                ("self_check", json!("passed")),
                ("mesh_vertices", json!(0)),
                ("mesh_triangles", json!(0)),
                ("png_bytes", json!(bytes.len())),
                ("png_base64_bytes", json!(encoded.len())),
                ("png_fnv1a64", json!(reported_digest)),
                ("saved_path", json!(saved_path)),
                ("save_error", json!(save_error)),
                ("duration_ms", json!(1)),
            ] {
                object.insert(key.to_owned(), value);
            }
        }
        image_tool_result(document, encoded)
    }

    /// The double has no stateless scene; the acceptance never calls this.
    fn render_scene(&self) -> Value {
        tool_error("the test double has no stateless scene; call session_frame")
    }

    fn save(
        &self,
        bytes: &[u8],
        slab: u64,
        width: u64,
        height: u64,
    ) -> (Option<String>, Option<String>) {
        let Some(out_dir) = &self.out_dir else {
            return (None, Some("no output directory was configured".to_owned()));
        };
        let (frames, session) = match &self.slot {
            Slot::Open(live) | Slot::Closed(live) => (live.frames, live.id.clone()),
            Slot::Empty => (0, "none".to_owned()),
        };
        let path = out_dir.join(format!(
            "render-fake-session-{}-{session}-slab{slab}-{width}x{height}-frame-{frames:04}.png",
            self.launch_id
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(bytes))
        {
            Ok(()) => (Some(path.display().to_string()), None),
            Err(error) => (
                None,
                Some(format!("could not save {}: {error}", path.display())),
            ),
        }
    }
}

fn success_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_result(document: Value) -> Value {
    let summary = format!(
        "synthetic test double: state {} revision {}",
        document.get("state").and_then(Value::as_str).unwrap_or("?"),
        document
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0)
    );
    let echoed = serde_json::to_string(&document).unwrap_or_default();
    json!({
        "content": [
            {"type": "text", "text": summary},
            {"type": "text", "text": echoed},
        ],
        "structuredContent": document,
    })
}

fn image_tool_result(document: Value, encoded: String) -> Value {
    let mut result = tool_result(document);
    if let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) {
        content.push(json!({"type": "image", "data": encoded, "mimeType": "image/png"}));
    }
    result
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": message}],
        "isError": true,
    })
}

fn expect_no_arguments(tool: &str, arguments: &Value) -> Result<(), String> {
    match arguments.as_object() {
        Some(entries) if entries.is_empty() => Ok(()),
        Some(_) => Err(format!("{tool} accepts no arguments")),
        None => Err(format!("{tool} arguments must be an object")),
    }
}

fn bounded_argument(arguments: &Value, key: &str, min: u64, max: u64) -> Result<u64, String> {
    let Some(entries) = arguments.as_object() else {
        return Err("arguments must be an object".to_owned());
    };
    if entries.keys().any(|name| name != key) {
        return Err(format!("unknown argument; {key} is the only one accepted"));
    }
    let value = arguments
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{key} must be an integer"))?;
    if !(min..=max).contains(&value) {
        return Err(format!("{key} must be {min}..={max}"));
    }
    Ok(value)
}

fn frame_arguments(arguments: &Value) -> Result<(u64, u64), String> {
    let Some(entries) = arguments.as_object() else {
        return Err("arguments must be an object".to_owned());
    };
    if entries
        .keys()
        .any(|name| name != "width" && name != "height")
    {
        return Err("session_frame accepts only width and height".to_owned());
    }
    let width = arguments
        .get("width")
        .map_or(Ok(u64::from(CANVAS_WIDTH)), |value| {
            value
                .as_u64()
                .ok_or_else(|| "width must be an integer".to_owned())
        })?;
    let height = arguments
        .get("height")
        .map_or(Ok(u64::from(CANVAS_HEIGHT)), |value| {
            value
                .as_u64()
                .ok_or_else(|| "height must be an integer".to_owned())
        })?;
    if !(256..=1920).contains(&width) || !(240..=1080).contains(&height) {
        return Err("frame size is outside 256..=1920 by 240..=1080".to_owned());
    }
    Ok((width, height))
}

fn tools() -> Value {
    let schema = |properties: Value| json!({"type": "object", "additionalProperties": false, "properties": properties});
    json!({
        "tools": [
            {
                "name": "render_scene",
                "inputSchema": schema(json!({
                    "scene": {"type": "string"},
                    "width": {"type": "integer"},
                    "height": {"type": "integer"},
                })),
            },
            {"name": "session_open", "inputSchema": schema(json!({}))},
            {"name": "session_state", "inputSchema": schema(json!({}))},
            {
                "name": "session_input",
                "inputSchema": schema(json!({"marker_slab": {"type": "integer"}})),
            },
            {
                "name": "session_frame",
                "inputSchema": schema(json!({
                    "width": {"type": "integer"},
                    "height": {"type": "integer"},
                })),
            },
            {"name": "session_close", "inputSchema": schema(json!({}))},
        ],
    })
}
