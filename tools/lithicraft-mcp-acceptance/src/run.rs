//! The fixed two-controller acceptance run and its machine-readable report.
//!
//! Two real server processes are launched, each driven over its own stdio with
//! public MCP JSON-RPC only. The script alternates between them so that what one
//! controller does can be checked against what the other one still reports, and
//! it kills one host to show the other keeps serving. Everything the run knows
//! about the server comes from its JSON replies and from the files the server
//! itself says it saved; no server module is linked in.
//!
//! Every host gets its own fresh, runner-created evidence directory, and every
//! file the server names is read back only if it is a regular non-symlink child
//! of that directory, under a size cap. The whole run is bounded by one budget:
//! every wait is clamped to what is left of it.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::client::{Host, Limits, ToolOutcome};
use crate::fnv::{fnv1a64, hex};

pub const SCHEMA: &str = "lithicraft.mcp-acceptance/2";
pub const LABEL: &str = "synthetic";
pub const CLIENT_NAME: &str = "lithicraft-mcp-acceptance";
pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const TARGET: &str = "synthetic-render-fixture";
pub const CANVAS_WIDTH: u32 = 640;
pub const CANVAS_HEIGHT: u32 = 360;

/// Largest saved evidence file the runner will read back from disk.
pub const MAX_EVIDENCE_BYTES: u64 = 8 * 1024 * 1024;

/// The tools this run expects both hosts to list, including the stateless smoke.
pub const EXPECTED_TOOLS: [&str; 6] = [
    "render_scene",
    "session_open",
    "session_state",
    "session_input",
    "session_frame",
    "session_close",
];

/// Input property names that would mean a caller can reach outside the fixture.
pub const FORBIDDEN_INPUT_KEYS: [&str; 14] = [
    "argv",
    "cmd",
    "command",
    "credential",
    "env",
    "environment",
    "host",
    "password",
    "path",
    "port",
    "secret",
    "shell",
    "target",
    "url",
];

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

#[derive(Clone, Debug)]
pub struct Options {
    /// Local executable to launch as a host. Operator-supplied; never a URL.
    pub server: PathBuf,
    /// Parent for this run's fresh evidence tree; the temp directory if `None`.
    pub out_dir: Option<PathBuf>,
    /// Per-request response deadline.
    pub timeout: Duration,
    /// How long a host may take to exit after stdin closes.
    pub grace: Duration,
    /// Total wall-clock budget for the whole run.
    pub budget: Duration,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct FrameRecord {
    pub controller: String,
    pub phase: String,
    pub step: String,
    pub width: u64,
    pub height: u64,
    pub png_fnv1a64: String,
    pub png_bytes: u64,
    pub marker_pixels: u64,
    pub saved_path: Option<String>,
    pub verified: bool,
}

#[derive(Clone, Debug)]
pub struct ControllerRecord {
    pub name: String,
    /// The fresh evidence directory this controller's first host was given.
    pub out_dir: String,
    /// A relaunched host's own directory, when there was one.
    pub relaunch_out_dir: Option<String>,
    pub launch_id: String,
    pub session_id: String,
    pub closed_session_id: Option<String>,
    pub reopened_session_id: Option<String>,
    pub relaunch_id: Option<String>,
    pub final_state: String,
    pub marker_slab: Option<u64>,
    pub revision: u64,
    pub frames: u64,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub server: String,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub protocol_version: Option<String>,
    pub out_dir: String,
    pub width: u32,
    pub height: u32,
    pub budget_ms: u64,
    pub controllers: Vec<ControllerRecord>,
    pub frames: Vec<FrameRecord>,
    pub checks: Vec<Check>,
    pub error: Option<String>,
    pub duration_ms: u64,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.error.is_none() && !self.checks.is_empty() && self.checks.iter().all(|check| check.ok)
    }

    pub fn failures(&self) -> Vec<&str> {
        self.checks
            .iter()
            .filter(|check| !check.ok)
            .map(|check| check.name.as_str())
            .collect()
    }

    pub fn to_json(&self) -> Value {
        let controllers: Vec<Value> = self
            .controllers
            .iter()
            .map(|controller| {
                json!({
                    "name": controller.name,
                    "out_dir": controller.out_dir,
                    "relaunch_out_dir": controller.relaunch_out_dir,
                    "launch_id": controller.launch_id,
                    "session_id": controller.session_id,
                    "closed_session_id": controller.closed_session_id,
                    "reopened_session_id": controller.reopened_session_id,
                    "relaunch_id": controller.relaunch_id,
                    "final_state": controller.final_state,
                    "marker_slab": controller.marker_slab,
                    "revision": controller.revision,
                    "frames": controller.frames,
                })
            })
            .collect();

        let frames: Vec<Value> = self
            .frames
            .iter()
            .map(|frame| {
                json!({
                    "controller": frame.controller,
                    "phase": frame.phase,
                    "step": frame.step,
                    "width": frame.width,
                    "height": frame.height,
                    "png_fnv1a64": frame.png_fnv1a64,
                    "png_bytes": frame.png_bytes,
                    "marker_pixels": frame.marker_pixels,
                    "saved_path": frame.saved_path,
                    "verified": frame.verified,
                })
            })
            .collect();

        let checks: Vec<Value> = self
            .checks
            .iter()
            .map(|check| json!({"name": check.name, "ok": check.ok, "detail": check.detail}))
            .collect();

        json!({
            "schema": SCHEMA,
            "label": LABEL,
            "ok": self.ok(),
            "server": {
                "path": self.server,
                "name": self.server_name,
                "version": self.server_version,
            },
            "protocol_version": self.protocol_version,
            "out_dir": self.out_dir,
            "canvas": {"width": self.width, "height": self.height},
            "budget_ms": self.budget_ms,
            "controllers": controllers,
            "frames": frames,
            "checks": checks,
            "failures": self.failures(),
            "error": self.error,
            "duration_ms": self.duration_ms,
        })
    }
}

/// Runs the whole acceptance and always returns a report.
pub fn run(options: &Options) -> Report {
    let started = Instant::now();
    let limits = Limits::new(options.timeout, options.budget);
    let mut recorder = Recorder::new(options);
    let outcome = execute(options, &mut recorder, limits);
    recorder.finish_frames_check();
    if let Err(problem) = outcome {
        recorder.report.error = Some(problem);
    }
    let elapsed = started.elapsed();
    recorder.report.duration_ms = elapsed.as_millis() as u64;
    let over_budget = elapsed > options.budget;
    recorder.check(
        "within_run_budget",
        !over_budget,
        format!(
            "{} ms elapsed of a {} ms run budget",
            recorder.report.duration_ms, recorder.report.budget_ms
        ),
    );
    recorder.report
}

struct Recorder {
    report: Report,
    saved_paths: Vec<String>,
    frame_problems: Vec<String>,
}

impl Recorder {
    fn new(options: &Options) -> Self {
        Self {
            report: Report {
                server: options.server.display().to_string(),
                server_name: None,
                server_version: None,
                protocol_version: None,
                out_dir: String::new(),
                width: CANVAS_WIDTH,
                height: CANVAS_HEIGHT,
                budget_ms: options.budget.as_millis() as u64,
                controllers: Vec::new(),
                frames: Vec::new(),
                checks: Vec::new(),
                error: None,
                duration_ms: 0,
            },
            saved_paths: Vec::new(),
            frame_problems: Vec::new(),
        }
    }

    fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) -> bool {
        self.report.checks.push(Check {
            name: name.to_owned(),
            ok,
            detail: detail.into(),
        });
        ok
    }

    fn finish_frames_check(&mut self) {
        if self.report.frames.is_empty() {
            return;
        }
        let problems = std::mem::take(&mut self.frame_problems);
        let count = self.report.frames.len();
        let detail = if problems.is_empty() {
            format!(
                "{count} frames: inline PNG signature, recomputed FNV-1a and length match the reported values, and every saved file was a regular child of its host directory with matching bytes"
            )
        } else {
            problems.join("; ")
        };
        self.check("frames_verified", problems.is_empty(), detail);
    }

    fn session_tool(
        &mut self,
        host: &mut Host,
        controller: &'static str,
        tool: &str,
        arguments: Value,
    ) -> Result<Snapshot, String> {
        let outcome = host
            .call_tool(tool, arguments)
            .map_err(|error| format!("{controller}: {tool}: {error}"))?;
        if outcome.is_error {
            return Err(format!(
                "{controller}: {tool} returned a tool error: {}",
                outcome.text
            ));
        }
        snapshot_from(controller, tool, &outcome.structured)
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(
        &mut self,
        host: &mut Host,
        controller: &'static str,
        phase: &'static str,
        step: &str,
        width: u32,
        height: u32,
        host_dir: &Path,
    ) -> Result<FrameOutcome, String> {
        let outcome = host
            .call_tool("session_frame", frame_arguments(width, height))
            .map_err(|error| format!("{controller}/{step}: session_frame: {error}"))?;
        let ToolOutcome {
            is_error,
            text,
            image,
            structured,
        } = outcome;
        if is_error {
            return Err(format!(
                "{controller}/{step}: session_frame returned a tool error: {text}"
            ));
        }

        let snapshot = snapshot_from(controller, "session_frame", &structured)?;
        let mut problems = Vec::new();

        if field_u64(&structured, "width") != Some(u64::from(width))
            || field_u64(&structured, "height") != Some(u64::from(height))
        {
            problems.push(format!(
                "{controller}/{step}: rendered size is not {width}x{height}"
            ));
        }
        if structured.get("self_check").and_then(Value::as_str) != Some("passed") {
            problems.push(format!(
                "{controller}/{step}: marker self-check did not pass"
            ));
        }
        let marker_pixels = field_u64(&structured, "marker_pixels").unwrap_or(0);
        if marker_pixels == 0 {
            problems.push(format!("{controller}/{step}: no marker pixels"));
        }

        let reported_digest = structured
            .get("png_fnv1a64")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut digest = reported_digest.clone();
        let mut png_bytes = 0;
        match image {
            Some(bytes) => {
                png_bytes = bytes.len() as u64;
                if !bytes.starts_with(&PNG_SIGNATURE) {
                    problems.push(format!("{controller}/{step}: inline image is not a PNG"));
                }
                digest = hex(fnv1a64(&bytes));
                if reported_digest != digest {
                    problems.push(format!(
                        "{controller}/{step}: reported digest {reported_digest:?} != recomputed {digest}"
                    ));
                }
                if field_u64(&structured, "png_bytes") != Some(png_bytes) {
                    problems.push(format!(
                        "{controller}/{step}: reported png_bytes {:?} != inline {png_bytes}",
                        field_u64(&structured, "png_bytes")
                    ));
                }
                match structured.get("saved_path").and_then(Value::as_str) {
                    Some(saved) => {
                        if self.saved_paths.iter().any(|path| path == saved) {
                            problems.push(format!(
                                "{controller}/{step}: saved evidence path {saved} is reused by another frame"
                            ));
                        } else {
                            self.saved_paths.push(saved.to_owned());
                        }
                        match read_saved_evidence(host_dir, saved, png_bytes) {
                            Ok(file_bytes) if file_bytes == bytes => {}
                            Ok(file_bytes) => problems.push(format!(
                                "{controller}/{step}: saved file {saved} ({} bytes) differs from inline bytes",
                                file_bytes.len()
                            )),
                            Err(problem) => problems.push(format!(
                                "{controller}/{step}: saved evidence {saved} rejected: {problem}"
                            )),
                        }
                    }
                    None => problems.push(format!(
                        "{controller}/{step}: no saved evidence path (save_error: {:?})",
                        structured.get("save_error").and_then(Value::as_str)
                    )),
                }
            }
            None => problems.push(format!(
                "{controller}/{step}: session_frame returned no inline image"
            )),
        }

        self.report.frames.push(FrameRecord {
            controller: controller.to_owned(),
            phase: phase.to_owned(),
            step: step.to_owned(),
            width: u64::from(width),
            height: u64::from(height),
            png_fnv1a64: digest.clone(),
            png_bytes,
            marker_pixels,
            saved_path: structured
                .get("saved_path")
                .and_then(Value::as_str)
                .map(str::to_owned),
            verified: problems.is_empty(),
        });
        self.frame_problems.extend(problems);

        Ok(FrameOutcome { snapshot, digest })
    }
}

struct FrameOutcome {
    snapshot: Snapshot,
    digest: String,
}

fn execute(options: &Options, recorder: &mut Recorder, limits: Limits) -> Result<(), String> {
    if !options.server.is_file() {
        return Err(format!(
            "server executable {} does not exist; build it with `cargo build --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml` or pass --server",
            options.server.display()
        ));
    }

    let run_dir = prepare_run_dir(options)?;
    recorder.report.out_dir = run_dir.display().to_string();
    let a_dir = host_dir(&run_dir, "controller-a")?;
    let b_dir = host_dir(&run_dir, "controller-b")?;

    let a_args = server_arguments(&a_dir, options.timeout);
    let b_args = server_arguments(&b_dir, options.timeout);
    let mut a = Host::launch("controller A", &options.server, &a_args, limits)
        .map_err(|error| format!("first host: {error}"))?;
    let mut b = Host::launch("controller B", &options.server, &b_args, limits)
        .map_err(|error| format!("second host: {error}"))?;
    recorder.check(
        "two_hosts_launched",
        true,
        format!(
            "two independent hosts launched from {} with their own fresh evidence directories (A {}, B {})",
            options.server.display(),
            a_dir.display(),
            b_dir.display()
        ),
    );

    // Handshake.
    let a_init = initialize(&mut a).map_err(|error| format!("controller A handshake: {error}"))?;
    let b_init = initialize(&mut b).map_err(|error| format!("controller B handshake: {error}"))?;
    recorder.report.server_name = Some(a_init.server_name.clone());
    recorder.report.server_version = Some(a_init.server_version.clone());
    recorder.report.protocol_version = Some(a_init.negotiated.clone());
    let mut problems = Vec::new();
    for (label, init) in [("A", &a_init), ("B", &b_init)] {
        if init.negotiated != PROTOCOL_VERSION {
            problems.push(format!(
                "{label}: negotiated protocol {:?}, expected {PROTOCOL_VERSION}",
                init.negotiated
            ));
        }
        if init.server_name.is_empty() || init.server_version.is_empty() {
            problems.push(format!("{label}: serverInfo is incomplete"));
        }
        if !init.ping_answered {
            problems.push(format!("{label}: ping was not answered"));
        }
    }
    if a_init.server_name != b_init.server_name || a_init.server_version != b_init.server_version {
        problems.push("the two hosts report different serverInfo identities".to_owned());
    }
    recorder.check(
        "handshake_and_ping",
        problems.is_empty(),
        if problems.is_empty() {
            format!(
                "both hosts initialized at {PROTOCOL_VERSION} as {} {} and answered ping",
                a_init.server_name, a_init.server_version
            )
        } else {
            problems.join("; ")
        },
    );

    // Tool surface.
    let a_tools = a
        .request("tools/list", Some(json!({})))
        .map_err(|error| format!("controller A tools/list: {error}"))?;
    let b_tools = b
        .request("tools/list", Some(json!({})))
        .map_err(|error| format!("controller B tools/list: {error}"))?;
    let mut problems = Vec::new();
    let a_names = inspect_tools("A", &a_tools, &mut problems);
    let b_names = inspect_tools("B", &b_tools, &mut problems);
    for expected in EXPECTED_TOOLS {
        if !a_names.iter().any(|name| name == expected) {
            problems.push(format!("A: tools/list is missing {expected}"));
        }
        if !b_names.iter().any(|name| name == expected) {
            problems.push(format!("B: tools/list is missing {expected}"));
        }
    }
    recorder.check(
        "tools_listed",
        problems.is_empty(),
        if problems.is_empty() {
            format!(
                "both hosts list closed input schemas and the same tools: {}",
                a_names.join(", ")
            )
        } else {
            problems.join("; ")
        },
    );

    // Open one session per host.
    let a_open = recorder.session_tool(&mut a, "A", "session_open", json!({}))?;
    let b_open = recorder.session_tool(&mut b, "B", "session_open", json!({}))?;
    let a_launch_id = a_open.launch_id.clone();
    let b_launch_id = b_open.launch_id.clone();
    let a_session_id = a_open
        .session_id
        .clone()
        .ok_or("A: session_open returned no session id")?;
    let b_session_id = b_open
        .session_id
        .clone()
        .ok_or("B: session_open returned no session id")?;

    let mut problems = Vec::new();
    for (label, snapshot) in [("A", &a_open), ("B", &b_open)] {
        if snapshot.state != "open" {
            problems.push(format!("{label}: state {:?} after open", snapshot.state));
        }
        if snapshot.target != TARGET {
            problems.push(format!(
                "{label}: target {:?}, expected {TARGET}",
                snapshot.target
            ));
        }
        if !is_opaque_id(&snapshot.launch_id) {
            problems.push(format!(
                "{label}: launch id {:?} is not 16 hex",
                snapshot.launch_id
            ));
        }
        match snapshot.session_id.as_deref() {
            Some(id) if is_opaque_id(id) => {}
            other => problems.push(format!("{label}: session id {other:?} is not 16 hex")),
        }
        if snapshot.revision != 0 || snapshot.frames != 0 {
            problems.push(format!(
                "{label}: fresh session starts at revision {} frames {}",
                snapshot.revision, snapshot.frames
            ));
        }
        match snapshot.marker_slab {
            Some(slab) if slab <= 3 => {}
            other => problems.push(format!("{label}: marker slab {other:?} is outside 0..=3")),
        }
    }
    if a_launch_id == b_launch_id {
        problems.push("both hosts report the same launch id".to_owned());
    }
    if a_session_id == b_session_id {
        problems.push("both sessions have the same session id".to_owned());
    }
    recorder.check(
        "sessions_opened",
        problems.is_empty(),
        if problems.is_empty() {
            format!(
                "A launch {a_launch_id} session {a_session_id}, B launch {b_launch_id} session {b_session_id}, both target {TARGET}"
            )
        } else {
            problems.join("; ")
        },
    );

    // Controller records exist from the moment the sessions open, so a run that
    // stops early still reports the ids it saw.
    recorder.report.controllers.push(ControllerRecord {
        name: "A".to_owned(),
        out_dir: a_dir.display().to_string(),
        relaunch_out_dir: None,
        launch_id: a_launch_id.clone(),
        session_id: a_session_id.clone(),
        closed_session_id: None,
        reopened_session_id: None,
        relaunch_id: None,
        final_state: a_open.state.clone(),
        marker_slab: a_open.marker_slab,
        revision: a_open.revision,
        frames: a_open.frames,
    });
    recorder.report.controllers.push(ControllerRecord {
        name: "B".to_owned(),
        out_dir: b_dir.display().to_string(),
        relaunch_out_dir: None,
        launch_id: b_launch_id.clone(),
        session_id: b_session_id.clone(),
        closed_session_id: None,
        reopened_session_id: None,
        relaunch_id: None,
        final_state: b_open.state.clone(),
        marker_slab: b_open.marker_slab,
        revision: b_open.revision,
        frames: b_open.frames,
    });

    let default_slab = a_open.marker_slab.unwrap_or(3);
    let a_input_slab = (default_slab + 1) % 4;
    let b_input_slab = (default_slab + 2) % 4;

    // Reading state changes nothing.
    let a_state0 = recorder.session_tool(&mut a, "A", "session_state", json!({}))?;
    let b_state0 = recorder.session_tool(&mut b, "B", "session_state", json!({}))?;
    recorder.check(
        "state_is_read_only",
        a_state0.same_state(&a_open) && b_state0.same_state(&b_open),
        if a_state0.same_state(&a_open) && b_state0.same_state(&b_open) {
            format!(
                "session_state left both sessions as opened: {}",
                a_state0.describe()
            )
        } else {
            format!(
                "A opened {} now {}; B opened {} now {}",
                a_open.describe(),
                a_state0.describe(),
                b_open.describe(),
                b_state0.describe()
            )
        },
    );

    // Default frames on both hosts.
    let a_default = recorder.frame(
        &mut a,
        "A",
        "first",
        "default",
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &a_dir,
    )?;
    let b_default = recorder.frame(
        &mut b,
        "B",
        "first",
        "default",
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &b_dir,
    )?;
    let default_frames_agree = a_default.digest == b_default.digest
        && a_default.snapshot.frames == 1
        && b_default.snapshot.frames == 1
        && a_default.snapshot.session_id == a_open.session_id
        && b_default.snapshot.session_id == b_open.session_id;
    recorder.check(
        "default_frames_agree",
        default_frames_agree,
        format!(
            "A rendered {} as its first frame ({}), B rendered {} as its first frame ({})",
            a_default.digest,
            a_default.snapshot.describe(),
            b_default.digest,
            b_default.snapshot.describe()
        ),
    );

    // B takes an input and renders it.
    let b_input = recorder.session_tool(
        &mut b,
        "B",
        "session_input",
        json!({"marker_slab": b_input_slab}),
    )?;
    let b_slab = recorder.frame(
        &mut b,
        "B",
        "first",
        &format!("slab-{b_input_slab}"),
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &b_dir,
    )?;

    // A takes a different input and renders it after B.
    let a_input = recorder.session_tool(
        &mut a,
        "A",
        "session_input",
        json!({"marker_slab": a_input_slab}),
    )?;
    let a_slab = recorder.frame(
        &mut a,
        "A",
        "first",
        &format!("slab-{a_input_slab}"),
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &a_dir,
    )?;

    let mut problems = Vec::new();
    if a_input.revision != 1 || a_input.marker_slab != Some(a_input_slab) {
        problems.push(format!(
            "A: input left revision {} slab {:?}",
            a_input.revision, a_input.marker_slab
        ));
    }
    if b_input.revision != 1 || b_input.marker_slab != Some(b_input_slab) {
        problems.push(format!(
            "B: input left revision {} slab {:?}",
            b_input.revision, b_input.marker_slab
        ));
    }
    if a_slab.snapshot.frames != 2 || b_slab.snapshot.frames != 2 {
        problems.push(format!(
            "frame counters are A {} B {} after two frames each",
            a_slab.snapshot.frames, b_slab.snapshot.frames
        ));
    }
    if a_slab.digest == a_default.digest {
        problems.push("A: the slab input did not change the frame".to_owned());
    }
    if b_slab.digest == b_default.digest {
        problems.push("B: the slab input did not change the frame".to_owned());
    }
    if a_slab.digest == b_slab.digest {
        problems.push("A and B rendered different slabs to the same frame".to_owned());
    }
    recorder.check(
        "inputs_change_frames",
        problems.is_empty(),
        if problems.is_empty() {
            format!(
                "slab {a_input_slab} on A {} and slab {b_input_slab} on B {} differ from the default {}",
                a_slab.digest, b_slab.digest, a_default.digest
            )
        } else {
            problems.join("; ")
        },
    );

    // B must not have observed anything A did.
    let b_state = recorder.session_tool(&mut b, "B", "session_state", json!({}))?;
    let b_again = recorder.frame(
        &mut b,
        "B",
        "first",
        &format!("slab-{b_input_slab}-again"),
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &b_dir,
    )?;
    let independent = b_state.same_state(&b_slab.snapshot)
        && b_again.digest == b_slab.digest
        && b_again.snapshot.frames == 3;
    recorder.check(
        "hosts_independent",
        independent,
        if independent {
            format!(
                "after A moved to slab {a_input_slab}, B still reports {} and re-renders {}",
                b_state.describe(),
                b_again.digest
            )
        } else {
            format!(
                "B was {} having rendered {}, then {} having rendered {}",
                b_slab.snapshot.describe(),
                b_slab.digest,
                b_state.describe(),
                b_again.digest
            )
        },
    );

    // Close both sessions explicitly.
    let a_closed = recorder.session_tool(&mut a, "A", "session_close", json!({}))?;
    let a_closed_state = recorder.session_tool(&mut a, "A", "session_state", json!({}))?;
    let a_frame_after_close = a
        .call_tool(
            "session_frame",
            frame_arguments(CANVAS_WIDTH, CANVAS_HEIGHT),
        )
        .map_err(|error| format!("A: session_frame after close: {error}"))?;
    let b_closed = recorder.session_tool(&mut b, "B", "session_close", json!({}))?;

    let mut problems = Vec::new();
    for (label, closed, expected_frames, expected_slab, expected_id) in [
        ("A", &a_closed, 2, a_input_slab, a_session_id.as_str()),
        ("B", &b_closed, 3, b_input_slab, b_session_id.as_str()),
    ] {
        if closed.state != "closed" {
            problems.push(format!("{label}: state {:?} after close", closed.state));
        }
        if closed.session_id.as_deref() != Some(expected_id) {
            problems.push(format!(
                "{label}: closed state lost its session id ({:?})",
                closed.session_id
            ));
        }
        if closed.revision != 1 || closed.frames != expected_frames {
            problems.push(format!(
                "{label}: closed state is revision {} frames {}",
                closed.revision, closed.frames
            ));
        }
        if closed.marker_slab != Some(expected_slab) {
            problems.push(format!(
                "{label}: closed state kept slab {:?}",
                closed.marker_slab
            ));
        }
    }
    if !a_closed.same_state(&a_closed_state) {
        problems.push("A: state changed after the close response".to_owned());
    }
    if !a_frame_after_close.is_error || a_frame_after_close.image.is_some() {
        problems.push("A: a frame after close was not refused as a tool error".to_owned());
    }
    recorder.check(
        "close_is_explicit",
        problems.is_empty(),
        if problems.is_empty() {
            format!(
                "both sessions closed with their ids and counters retained; a frame after close was refused ({})",
                a_frame_after_close.text
            )
        } else {
            problems.join("; ")
        },
    );

    // Kill A; B must keep serving on its own.
    a.kill()
        .map_err(|error| format!("killing controller A: {error}"))?;
    let b_reopen = recorder.session_tool(&mut b, "B", "session_open", json!({}))?;
    let b_reopen_session = b_reopen
        .session_id
        .clone()
        .ok_or("B: reopen returned no session id")?;
    let b_reopened_frame = recorder.frame(
        &mut b,
        "B",
        "relaunch",
        "reopened-default",
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &b_dir,
    )?;
    let survives = b_reopen.state == "open"
        && b_reopen.launch_id == b_launch_id
        && b_reopen_session != b_session_id
        && b_reopen.marker_slab == Some(default_slab)
        && b_reopened_frame.snapshot.frames == 1
        && b_reopened_frame.digest == a_default.digest;
    recorder.check(
        "survives_peer_kill",
        survives,
        if survives {
            format!(
                "A was killed; B opened a fresh session {b_reopen_session} in the same launch and rendered the canonical default {}",
                b_reopened_frame.digest
            )
        } else {
            format!(
                "B after A was killed: {} session {:?}, frame {} (frames {})",
                b_reopen.describe(),
                b_reopen.session_id,
                b_reopened_frame.digest,
                b_reopened_frame.snapshot.frames
            )
        },
    );

    // Relaunch A while B is still alive: a new host with its own evidence
    // directory, not a reconnect.
    let a2_dir = host_dir(&run_dir, "controller-a-relaunch")?;
    let a2_args = server_arguments(&a2_dir, options.timeout);
    let mut a2 = Host::launch("controller A relaunch", &options.server, &a2_args, limits)
        .map_err(|error| format!("relaunching controller A: {error}"))?;
    initialize(&mut a2).map_err(|error| format!("controller A relaunch handshake: {error}"))?;
    let a2_open = recorder.session_tool(&mut a2, "A", "session_open", json!({}))?;
    let a2_session = a2_open
        .session_id
        .clone()
        .ok_or("A relaunch: session_open returned no session id")?;
    let a2_frame = recorder.frame(
        &mut a2,
        "A",
        "relaunch",
        "default",
        CANVAS_WIDTH,
        CANVAS_HEIGHT,
        &a2_dir,
    )?;
    let fresh = a2_open.launch_id != a_launch_id
        && a2_session != a_session_id
        && a2_open.state == "open"
        && a2_frame.snapshot.frames == 1
        && a2_frame.digest == a_default.digest;
    recorder.check(
        "relaunch_is_fresh",
        fresh,
        if fresh {
            format!(
                "relaunched A reports launch {} session {} in a new directory {} and renders the canonical default {}",
                a2_open.launch_id,
                a2_session,
                a2_dir.display(),
                a2_frame.digest
            )
        } else {
            format!(
                "relaunched A reports launch {} session {} frame {} ({}), old launch {a_launch_id}",
                a2_open.launch_id,
                a2_session,
                a2_frame.digest,
                a2_open.describe()
            )
        },
    );

    // Close and let both hosts exit on EOF.
    recorder.session_tool(&mut a2, "A", "session_close", json!({}))?;
    recorder.session_tool(&mut b, "B", "session_close", json!({}))?;
    let a2_status = a2.close_stdin_and_wait(options.grace);
    let b_status = b.close_stdin_and_wait(options.grace);
    let mut problems = Vec::new();
    match &a2_status {
        Ok(status) if status.success() => {}
        Ok(status) => problems.push(format!("relaunched A exited with {status}")),
        Err(problem) => problems.push(problem.clone()),
    }
    match &b_status {
        Ok(status) if status.success() => {}
        Ok(status) => problems.push(format!("B exited with {status}")),
        Err(problem) => problems.push(problem.clone()),
    }
    recorder.check(
        "clean_exit_on_eof",
        problems.is_empty(),
        if problems.is_empty() {
            "both hosts exited successfully after stdin closed".to_owned()
        } else {
            problems.join("; ")
        },
    );

    // Each record reports the initial session's closed state, plus where the
    // later host (A) or the reopened session (B) landed.
    {
        let record = &mut recorder.report.controllers[0];
        record.relaunch_out_dir = Some(a2_dir.display().to_string());
        record.closed_session_id = a_closed.session_id.clone();
        record.reopened_session_id = Some(a2_session.clone());
        record.relaunch_id = Some(a2_open.launch_id.clone());
        record.final_state = a_closed.state.clone();
        record.marker_slab = a_closed.marker_slab;
        record.revision = a_closed.revision;
        record.frames = a_closed.frames;
    }
    {
        let record = &mut recorder.report.controllers[1];
        record.closed_session_id = b_closed.session_id.clone();
        record.reopened_session_id = Some(b_reopen_session.clone());
        record.final_state = b_closed.state.clone();
        record.marker_slab = b_closed.marker_slab;
        record.revision = b_closed.revision;
        record.frames = b_closed.frames;
    }

    Ok(())
}

struct Initialize {
    negotiated: String,
    server_name: String,
    server_version: String,
    ping_answered: bool,
}

fn initialize(host: &mut Host) -> Result<Initialize, String> {
    let result = host.request(
        "initialize",
        Some(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": CLIENT_NAME, "version": env!("CARGO_PKG_VERSION")},
        })),
    )?;
    let negotiated = result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{}: initialize has no protocolVersion", host.name()))?
        .to_owned();
    let server_info = result
        .get("serverInfo")
        .ok_or_else(|| format!("{}: initialize has no serverInfo", host.name()))?;
    let server_name = server_info
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let server_version = server_info
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    host.notify("notifications/initialized")?;
    let pong = host.request("ping", None)?;
    let ping_answered = pong.as_object().is_some();

    Ok(Initialize {
        negotiated,
        server_name,
        server_version,
        ping_answered,
    })
}

/// Returns the tool names and records schema problems.
fn inspect_tools(label: &str, result: &Value, problems: &mut Vec<String>) -> Vec<String> {
    let mut names = Vec::new();
    let Some(tools) = result.get("tools").and_then(Value::as_array) else {
        problems.push(format!("{label}: tools/list has no tools array"));
        return names;
    };
    for tool in tools {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("<unnamed>")
            .to_owned();
        match tool.get("inputSchema") {
            None => problems.push(format!("{label}: {name} has no inputSchema")),
            Some(schema) => {
                if schema.get("additionalProperties").and_then(Value::as_bool) != Some(false) {
                    problems.push(format!(
                        "{label}: {name} inputSchema is not closed (additionalProperties is not false)"
                    ));
                }
                if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                    for key in properties.keys() {
                        if FORBIDDEN_INPUT_KEYS.contains(&key.as_str()) {
                            problems.push(format!(
                                "{label}: {name} exposes a caller-supplied {key:?} input"
                            ));
                        }
                    }
                }
            }
        }
        names.push(name);
    }
    names
}

fn frame_arguments(width: u32, height: u32) -> Value {
    json!({"width": width, "height": height})
}

fn snapshot_from(controller: &str, tool: &str, structured: &Value) -> Result<Snapshot, String> {
    let launch_id = field_str(structured, "launch_id")
        .ok_or_else(|| format!("{controller}: {tool} result has no launch_id"))?
        .to_owned();
    let session_id = match structured.get("session_id") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| format!("{controller}: {tool} session_id is not a string"))?
                .to_owned(),
        ),
    };
    let state = field_str(structured, "state")
        .ok_or_else(|| format!("{controller}: {tool} result has no state"))?
        .to_owned();
    let target = field_str(structured, "target")
        .ok_or_else(|| format!("{controller}: {tool} result has no target"))?
        .to_owned();
    let marker_slab = match structured.get("marker_slab") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .ok_or_else(|| format!("{controller}: {tool} marker_slab is not an integer"))?,
        ),
    };
    let revision = field_u64(structured, "revision")
        .ok_or_else(|| format!("{controller}: {tool} result has no revision"))?;
    let frames = field_u64(structured, "frames")
        .ok_or_else(|| format!("{controller}: {tool} result has no frames"))?;
    Ok(Snapshot {
        launch_id,
        session_id,
        state,
        target,
        marker_slab,
        revision,
        frames,
    })
}

fn field_str<'a>(document: &'a Value, key: &str) -> Option<&'a str> {
    document.get(key).and_then(Value::as_str)
}

fn field_u64(document: &Value, key: &str) -> Option<u64> {
    document.get(key).and_then(Value::as_u64)
}

fn is_opaque_id(text: &str) -> bool {
    text.len() == 16
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The opaque arguments a host is launched with: a directory and a deadline.
fn server_arguments(dir: &Path, timeout: Duration) -> Vec<OsString> {
    vec![
        OsString::from("--out-dir"),
        dir.as_os_str().to_owned(),
        OsString::from("--timeout-seconds"),
        timeout.as_secs().clamp(1, 120).to_string().into(),
    ]
}

/// Creates this run's own directory, under the operator's choice or the temp
/// directory, and returns it resolved.
fn prepare_run_dir(options: &Options) -> Result<PathBuf, String> {
    let base = match &options.out_dir {
        Some(parent) => {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
            parent.clone()
        }
        None => std::env::temp_dir(),
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    for attempt in 0..8 {
        let path = base.join(format!(
            "lithicraft-mcp-acceptance-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        match create_private_dir(&path) {
            Ok(()) => return canonical_dir(&path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("could not create {}: {error}", path.display()));
            }
        }
    }
    Err(format!(
        "could not create a fresh private evidence directory under {}",
        base.display()
    ))
}

/// One fresh, private directory per host, inside this run's directory.
fn host_dir(run_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let path = run_dir.join(name);
    create_private_dir(&path)
        .map_err(|error| format!("could not create {}: {error}", path.display()))?;
    canonical_dir(&path)
}

/// A directory this runner just created must still be a real directory, and its
/// resolved path is what saved evidence is checked against.
fn canonical_dir(path: &Path) -> Result<PathBuf, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "{} is not a real directory; refusing to use it",
                path.display()
            ));
        }
        Err(error) => return Err(format!("{}: {error}", path.display())),
    }
    fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir(path)
}

/// Reads one saved evidence file, enforcing where it may live and how much is read.
///
/// The path must be a direct child of the runner-created host directory and a
/// regular file: symlinks, directories and special files are refused, and the
/// bytes read are capped by the inline image length (itself capped), so a hostile
/// or broken server cannot make the runner read or allocate an unbounded file.
fn read_saved_evidence(host_dir: &Path, saved: &str, expected_len: u64) -> Result<Vec<u8>, String> {
    if expected_len > MAX_EVIDENCE_BYTES {
        return Err(format!(
            "its inline image is {expected_len} bytes, over the {MAX_EVIDENCE_BYTES}-byte evidence cap"
        ));
    }
    let path = Path::new(saved);
    let parent = path
        .parent()
        .ok_or_else(|| "it has no parent directory".to_owned())?;
    let resolved_parent = fs::canonicalize(parent)
        .map_err(|error| format!("its directory cannot be resolved: {error}"))?;
    if resolved_parent != host_dir {
        return Err(format!(
            "it is not inside this host's evidence directory {}",
            host_dir.display()
        ));
    }
    let metadata =
        fs::symlink_metadata(path).map_err(|error| format!("it cannot be inspected: {error}"))?;
    if !metadata.file_type().is_file() {
        return Err("it is not a regular file (symlink, directory or special file)".to_owned());
    }
    if metadata.len() != expected_len {
        return Err(format!(
            "it holds {} bytes, the inline image {expected_len}",
            metadata.len()
        ));
    }
    let file = fs::File::open(path).map_err(|error| format!("it cannot be opened: {error}"))?;
    let mut bytes = Vec::with_capacity(expected_len.min(1024 * 1024) as usize);
    file.take(expected_len + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("it cannot be read: {error}"))?;
    if bytes.len() as u64 != expected_len {
        return Err(format!(
            "its contents changed while reading ({} bytes)",
            bytes.len()
        ));
    }
    Ok(bytes)
}

#[derive(Clone, Debug)]
struct Snapshot {
    launch_id: String,
    session_id: Option<String>,
    state: String,
    target: String,
    marker_slab: Option<u64>,
    revision: u64,
    frames: u64,
}

impl Snapshot {
    fn same_state(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.state == other.state
            && self.target == other.target
            && self.marker_slab == other.marker_slab
            && self.revision == other.revision
            && self.frames == other.frames
    }

    fn describe(&self) -> String {
        format!(
            "launch={} session={} state={} slab={} revision={} frames={}",
            self.launch_id,
            self.session_id.as_deref().unwrap_or("none"),
            self.state,
            self.marker_slab
                .map_or_else(|| "none".to_owned(), |slab| slab.to_string()),
            self.revision,
            self.frames
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_document() -> Value {
        json!({
            "launch_id": "0123456789abcdef",
            "session_id": "fedcba9876543210",
            "state": "open",
            "target": TARGET,
            "marker_slab": 3,
            "revision": 0,
            "frames": 0,
        })
    }

    #[test]
    fn snapshot_reads_and_compares_the_state_document() {
        let snapshot = snapshot_from("A", "session_state", &state_document()).unwrap();
        assert_eq!(snapshot.launch_id, "0123456789abcdef");
        assert_eq!(snapshot.session_id.as_deref(), Some("fedcba9876543210"));
        assert_eq!(snapshot.marker_slab, Some(3));
        assert!(is_opaque_id(&snapshot.launch_id));

        let other = snapshot_from(
            "A",
            "session_state",
            &json!({
                "launch_id": "0123456789abcdef",
                "session_id": "fedcba9876543210",
                "state": "open",
                "target": TARGET,
                "marker_slab": 3,
                "revision": 0,
                "frames": 1,
            }),
        )
        .unwrap();
        assert!(!snapshot.same_state(&other));
        assert!(snapshot.same_state(&snapshot.clone()));
    }

    #[test]
    fn snapshot_accepts_an_absent_session_id() {
        let document = json!({
            "launch_id": "0123456789abcdef",
            "session_id": null,
            "state": "none",
            "target": TARGET,
            "marker_slab": null,
            "revision": 0,
            "frames": 0,
        });
        let snapshot = snapshot_from("A", "session_state", &document).unwrap();
        assert_eq!(snapshot.session_id, None);
        assert_eq!(snapshot.marker_slab, None);
        assert_eq!(snapshot.state, "none");
    }

    #[test]
    fn snapshot_rejects_incomplete_documents() {
        let mut document = state_document();
        document["frames"] = Value::Null;
        assert!(snapshot_from("A", "session_frame", &document).is_err());
        assert!(snapshot_from("A", "session_frame", &Value::Null).is_err());
    }

    #[test]
    fn opaque_ids_are_sixteen_lowercase_hex() {
        assert!(is_opaque_id("0123456789abcdef"));
        assert!(!is_opaque_id("0123456789ABCDEF"));
        assert!(!is_opaque_id("0123456789abcde"));
        assert!(!is_opaque_id("0123456789abcdef0"));
        assert!(!is_opaque_id(""));
    }

    #[test]
    fn tool_surface_check_flags_open_schemas_and_forbidden_inputs() {
        let good = json!({
            "tools": [{
                "name": "session_input",
                "inputSchema": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {"marker_slab": {"type": "integer"}},
                },
            }],
        });
        let mut problems = Vec::new();
        assert_eq!(
            inspect_tools("A", &good, &mut problems),
            vec!["session_input".to_owned()]
        );
        assert!(problems.is_empty(), "{problems:?}");

        let bad = json!({
            "tools": [{
                "name": "run_command",
                "inputSchema": {"properties": {"command": {"type": "string"}}},
            }],
        });
        let mut problems = Vec::new();
        inspect_tools("B", &bad, &mut problems);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("not closed"))
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("\"command\""))
        );
    }

    #[test]
    fn frame_arguments_are_bounded_integers() {
        let arguments = frame_arguments(CANVAS_WIDTH, CANVAS_HEIGHT);
        assert_eq!(arguments.get("width").and_then(Value::as_u64), Some(640));
        assert_eq!(arguments.get("height").and_then(Value::as_u64), Some(360));
    }

    #[test]
    fn saved_evidence_must_be_a_regular_child_of_the_host_directory() {
        let root = scratch_dir("evidence");
        let host = root.join("host");
        let sibling = root.join("sibling");
        fs::create_dir_all(&host).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        let host = canonical_dir(&host).unwrap();
        let png = b"\x89PNG\r\n\x1a\nbytes".to_vec();

        let inside = host.join("frame-0001.png");
        fs::write(&inside, &png).unwrap();
        let saved = inside.display().to_string();
        assert_eq!(
            read_saved_evidence(&host, &saved, png.len() as u64).unwrap(),
            png
        );

        // A regular file somewhere else is refused even when it looks right.
        let outside = sibling.join("frame-0001.png");
        fs::write(&outside, &png).unwrap();
        let error = read_saved_evidence(&host, &outside.display().to_string(), png.len() as u64)
            .unwrap_err();
        assert!(
            error.contains("not inside this host's evidence directory"),
            "{error}"
        );

        // A directory, a length mismatch and an oversized claim are refused.
        let directory = host.join("frame-0002.png");
        fs::create_dir(&directory).unwrap();
        let error = read_saved_evidence(&host, &directory.display().to_string(), png.len() as u64)
            .unwrap_err();
        assert!(error.contains("not a regular file"), "{error}");
        let error = read_saved_evidence(&host, &saved, png.len() as u64 + 1).unwrap_err();
        assert!(error.contains("holds"), "{error}");
        let error = read_saved_evidence(&host, &saved, MAX_EVIDENCE_BYTES + 1).unwrap_err();
        assert!(error.contains("evidence cap"), "{error}");

        // A symlink to the real file is refused, not followed.
        #[cfg(unix)]
        {
            let link = host.join("frame-0003.png");
            std::os::unix::fs::symlink(&inside, &link).unwrap();
            let error = read_saved_evidence(&host, &link.display().to_string(), png.len() as u64)
                .unwrap_err();
            assert!(error.contains("not a regular file"), "{error}");
        }

        let _ = fs::remove_dir_all(&root);
    }

    fn scratch_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "lithicraft-acceptance-unit-{}-{label}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
}
