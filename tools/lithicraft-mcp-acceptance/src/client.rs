//! One real stdio MCP client: spawns a host process and speaks public JSON-RPC.
//!
//! Nothing here reaches into the server's crate or files: the only interface is
//! the process boundary, newline-delimited JSON-RPC 2.0 on stdin/stdout, exactly
//! what any MCP client uses. JSON is `serde_json`, and every wait is bounded by
//! both a per-request timeout and the run's overall deadline.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

/// Refuse a single response line larger than this instead of buffering forever.
const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
/// How much of a host's stderr is kept for failure diagnostics.
const STDERR_TAIL_BYTES: usize = 16 * 1024;

/// The clock every wait in the run obeys.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Deadline for one request/response exchange.
    pub request: Duration,
    /// Absolute end of the whole run's budget; no wait outlives it.
    pub deadline: Instant,
}

impl Limits {
    pub fn new(request: Duration, budget: Duration) -> Self {
        Self {
            request,
            deadline: Instant::now() + budget,
        }
    }

    /// `cap`, shortened to whatever is left of the run budget.
    pub fn slice(&self, cap: Duration) -> Duration {
        cap.min(self.remaining())
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

/// The parsed shape of one `tools/call` result.
#[derive(Debug)]
pub struct ToolOutcome {
    pub is_error: bool,
    pub text: String,
    pub image: Option<Vec<u8>>,
    pub structured: Value,
}

pub struct Host {
    name: &'static str,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Result<String, String>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    next_id: u64,
    limits: Limits,
}

impl Host {
    pub fn launch(
        name: &'static str,
        program: &Path,
        args: &[std::ffi::OsString],
        limits: Limits,
    ) -> Result<Self, String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("could not launch {}: {error}", program.display()))?;

        let stdin = child.stdin.take().ok_or("child stdin is not piped")?;
        let stdout = child.stdout.take().ok_or("child stdout is not piped")?;
        let stderr = child.stderr.take().ok_or("child stderr is not piped")?;

        let (sender, lines) = mpsc::channel();
        thread::Builder::new()
            .name(format!("{name}-stdout"))
            .spawn(move || read_stdout(stdout, sender))
            .map_err(|error| format!("could not start reader thread: {error}"))?;

        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&stderr_tail);
        thread::Builder::new()
            .name(format!("{name}-stderr"))
            .spawn(move || read_stderr(stderr, sink))
            .map_err(|error| format!("could not start stderr thread: {error}"))?;

        Ok(Self {
            name,
            child,
            stdin: Some(stdin),
            lines,
            stderr_tail,
            next_id: 1,
            limits,
        })
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(message)
            .map_err(|error| format!("{}: could not encode request: {error}", self.name))?;
        line.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| format!("{}: stdin is already closed", self.name))?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .map_err(|error| {
                format!(
                    "{}: could not write request: {error}; stderr tail:\n{}",
                    self.name,
                    self.stderr_tail()
                )
            })
    }

    /// Sends a request and waits for the response with this request's id.
    ///
    /// Notifications and responses to other ids are skipped: an MCP server may
    /// emit its own messages, and this client only correlates by id.
    pub fn request(&mut self, method: &str, params: Option<Value>) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;

        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(params) = params {
            message["params"] = params;
        }
        self.send(&message)?;

        let deadline = Instant::now() + self.limits.slice(self.limits.request);
        loop {
            let wait = deadline.saturating_duration_since(Instant::now());
            let line = self.next_line(wait)?;
            let response: Value = serde_json::from_str(&line).map_err(|error| {
                format!("{}: unparsable response line {line:?}: {error}", self.name)
            })?;
            if response.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = response.get("error") {
                let code = error
                    .get("code")
                    .and_then(Value::as_i64)
                    .unwrap_or_default();
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no message");
                return Err(format!(
                    "{}: {method} failed with JSON-RPC error {code}: {message}",
                    self.name
                ));
            }
            return response
                .get("result")
                .cloned()
                .ok_or_else(|| format!("{}: {method} response has no result", self.name));
        }
    }

    pub fn notify(&mut self, method: &str) -> Result<(), String> {
        self.send(&json!({"jsonrpc": "2.0", "method": method}))
    }

    pub fn call_tool(&mut self, tool: &str, arguments: Value) -> Result<ToolOutcome, String> {
        let result = self.request(
            "tools/call",
            Some(json!({"name": tool, "arguments": arguments})),
        )?;

        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut text = Vec::new();
        let mut image = None;
        if let Some(blocks) = result.get("content").and_then(Value::as_array) {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(chunk) = block.get("text").and_then(Value::as_str) {
                            text.push(chunk.to_owned());
                        }
                    }
                    Some("image") if image.is_none() => {
                        let data = block
                            .get("data")
                            .and_then(Value::as_str)
                            .ok_or_else(|| format!("{}: image block has no data", self.name))?;
                        // Strict standard base64: no whitespace, canonical padding.
                        image = Some(
                            base64::engine::general_purpose::STANDARD
                                .decode(data)
                                .map_err(|error| {
                                    format!("{}: image block is not base64: {error}", self.name)
                                })?,
                        );
                    }
                    _ => {}
                }
            }
        }

        Ok(ToolOutcome {
            is_error,
            text: text.join(" | "),
            image,
            structured: result
                .get("structuredContent")
                .cloned()
                .unwrap_or(Value::Null),
        })
    }

    fn next_line(&mut self, wait: Duration) -> Result<String, String> {
        match self.lines.recv_timeout(wait) {
            Ok(Ok(line)) => Ok(line),
            Ok(Err(problem)) => Err(format!("{}: {problem}", self.name)),
            Err(RecvTimeoutError::Timeout) => Err(format!(
                "{}: no response within {wait:?}; stderr tail:\n{}",
                self.name,
                self.stderr_tail()
            )),
            Err(RecvTimeoutError::Disconnected) => Err(format!(
                "{}: host closed stdout; stderr tail:\n{}",
                self.name,
                self.stderr_tail()
            )),
        }
    }

    pub fn stderr_tail(&self) -> String {
        let tail = self.stderr_tail.lock().expect("stderr lock");
        String::from_utf8_lossy(&tail).trim().to_owned()
    }

    /// Closes stdin and waits for a clean exit; kills the host on timeout.
    pub fn close_stdin_and_wait(&mut self, grace: Duration) -> Result<ExitStatus, String> {
        self.stdin.take();
        let grace = self.limits.slice(grace);
        let deadline = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                Ok(None) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return Err(format!(
                        "{}: still running {:?} after stdin closed; stderr tail:\n{}",
                        self.name,
                        grace,
                        self.stderr_tail()
                    ));
                }
                Err(error) => {
                    return Err(format!("{}: could not wait for exit: {error}", self.name));
                }
            }
        }
    }

    /// Kills the host immediately, as an independent controller would be lost.
    pub fn kill(&mut self) -> Result<(), String> {
        self.stdin.take();
        self.child
            .kill()
            .map_err(|error| format!("{}: could not kill host: {error}", self.name))?;
        self.child
            .wait()
            .map_err(|error| format!("{}: could not reap host: {error}", self.name))?;
        Ok(())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_stdout(stdout: std::process::ChildStdout, sender: mpsc::Sender<Result<String, String>>) {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => break,
            Ok(_) => {
                if buffer.len() > MAX_LINE_BYTES {
                    let _ = sender.send(Err(format!(
                        "response line of {} bytes exceeds {MAX_LINE_BYTES}",
                        buffer.len()
                    )));
                    break;
                }
                let line = String::from_utf8_lossy(&buffer)
                    .trim_end_matches(['\r', '\n'])
                    .to_owned();
                if sender.send(Ok(line)).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

fn read_stderr(mut stderr: std::process::ChildStderr, sink: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0_u8; 4096];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let mut tail = sink.lock().expect("stderr lock");
                tail.extend_from_slice(&chunk[..read]);
                if tail.len() > STDERR_TAIL_BYTES {
                    let excess = tail.len() - STDERR_TAIL_BYTES;
                    tail.drain(..excess);
                }
            }
        }
    }
}
