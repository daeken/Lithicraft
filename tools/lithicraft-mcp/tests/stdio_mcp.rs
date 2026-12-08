//! End-to-end stdio test: spawn the real server binary, speak MCP over pipes,
//! render both synthetic scenes on Metal, and verify the returned PNG against
//! the structured result independently of the server's own numbers.
//!
//! Nothing is mocked here: this is the same handshake an MCP client performs,
//! the same renderer the `lithicraft` binary runs, and the image is decoded from
//! the base64 the server actually sent.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use lithicraft_mcp::base64;
use lithicraft_mcp::pixels::{MarkerSignature, marker_stats};
use lithicraft_mcp::render::OffscreenImage;
use lithicraft_mcp::render_slice::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_MARKER_PIXELS};
use lithicraft_mcp::scene::Scene;

/// One live server process plus its stdout/stderr readers.
struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    messages: mpsc::Receiver<String>,
    stderr: Arc<Mutex<String>>,
}

impl McpClient {
    fn spawn(out_dir: Option<PathBuf>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lithicraft-mcp"));
        if let Some(out_dir) = &out_dir {
            command.arg("--out-dir").arg(out_dir);
        }
        let mut child = command
            .arg("--timeout-seconds")
            .arg("60")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawning lithicraft-mcp");

        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");

        let (sender, messages) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let stderr_buffer = Arc::new(Mutex::new(String::new()));
        {
            let buffer = Arc::clone(&stderr_buffer);
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut text = buffer.lock().expect("stderr lock");
                    text.push_str(&line);
                    text.push('\n');
                }
            });
        }

        Self {
            child,
            stdin: Some(stdin),
            messages,
            stderr: stderr_buffer,
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().expect("stdin is open");
        writeln!(stdin, "{message}").expect("write request");
        stdin.flush().expect("flush request");
    }

    fn notify(&mut self, method: &str) {
        self.send(json!({ "jsonrpc": "2.0", "method": method }));
    }

    fn next_message(&mut self) -> Value {
        let line = self
            .messages
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|error| {
                panic!(
                    "no response from server: {error}; stderr:\n{}",
                    self.stderr.lock().expect("stderr lock")
                )
            });
        serde_json::from_str(&line).unwrap_or_else(|error| panic!("bad JSON {line:?}: {error}"))
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let response = self.next_message();
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(
            response["id"], id,
            "response {response} does not match request {id}"
        );
        response
    }

    fn close(mut self) -> ExitStatus {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.child.try_wait().expect("try_wait") {
                Some(status) => return status,
                None if Instant::now() > deadline => {
                    let _ = self.child.kill();
                    panic!(
                        "server did not exit after stdin closed; stderr:\n{}",
                        self.stderr.lock().expect("stderr lock")
                    );
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn out_dir() -> PathBuf {
    let path = std::env::temp_dir().join(format!("lithicraft-mcp-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    path
}

#[test]
fn real_handshake_lists_and_renders_both_synthetic_scenes() {
    let directory = out_dir();
    let mut client = McpClient::spawn(Some(directory.clone()));

    // 1. Standard MCP handshake.
    let initialize = client.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "lithicraft-mcp-test", "version": "0" }
        }),
    );
    let init_result = &initialize["result"];
    assert_eq!(init_result["protocolVersion"], "2025-06-18");
    assert_eq!(init_result["serverInfo"]["name"], "lithicraft-mcp");
    assert_eq!(init_result["capabilities"]["tools"]["listChanged"], false);
    assert!(init_result["instructions"].as_str().is_some());
    client.notify("notifications/initialized");

    // 2. Tool discovery: exactly one tool, with a closed input schema.
    let list = client.request(2, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 1);
    let tool = &tools[0];
    assert_eq!(tool["name"], "render_scene");
    let properties = tool["inputSchema"]["properties"]
        .as_object()
        .expect("input schema properties");
    let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
    assert_eq!(keys, ["height", "scene", "width"]);
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["required"], json!(["scene"]));
    assert_eq!(
        properties["scene"]["enum"],
        json!(["default", "marker-moved"])
    );
    for forbidden in ["command", "args", "path", "url", "host", "port", "token"] {
        assert!(
            properties.get(forbidden).is_none(),
            "input schema must not expose {forbidden}"
        );
    }

    // 3. Real renders of both allowed scenes, checked against the returned PNG.
    for (index, scene_name) in ["default", "marker-moved"].into_iter().enumerate() {
        let id = 10 + index as u64;
        let response = client.request(
            id,
            "tools/call",
            json!({ "name": "render_scene", "arguments": { "scene": scene_name } }),
        );
        assert!(
            response.get("error").is_none(),
            "tools/call {scene_name} failed: {response}"
        );
        let result = &response["result"];
        assert!(result.get("isError").is_none(), "tool error: {result}");

        let content = result["content"].as_array().expect("content array");
        assert_eq!(content.len(), 3, "summary, serialized JSON, image");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "text");
        assert_eq!(content[2]["type"], "image");
        assert_eq!(content[2]["mimeType"], "image/png");
        let encoded = content[2]["data"].as_str().expect("base64 image data");
        let png = base64::decode(encoded).expect("valid base64 image");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");

        // Decode the image and count marker pixels independently of the server.
        let image = decode_png(&png);
        assert_eq!((image.width, image.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
        let scene = if scene_name == "default" {
            Scene::default_smoke()
        } else {
            Scene::moved_marker_fixture()
        };
        let stats = marker_stats(&image, &MarkerSignature::new(scene.marker.color));
        assert!(
            stats.looks_like_marker(MIN_MARKER_PIXELS),
            "{scene_name}: decoded PNG shows {} marker pixels",
            stats.count
        );

        let structured = &result["structuredContent"];
        let serialized: Value =
            serde_json::from_str(content[1]["text"].as_str().expect("serialized JSON text"))
                .expect("text block is JSON");
        assert_eq!(
            &serialized, structured,
            "text block and structuredContent disagree"
        );
        assert_eq!(structured["ok"], true);
        assert_eq!(structured["scene"], scene_name);
        assert_eq!(structured["width"].as_u64(), Some(u64::from(DEFAULT_WIDTH)));
        assert_eq!(
            structured["height"].as_u64(),
            Some(u64::from(DEFAULT_HEIGHT))
        );
        assert_eq!(structured["self_check"], "passed");
        assert_eq!(structured["backend"], "Metal");
        assert!(
            structured["adapter"]
                .as_str()
                .is_some_and(|name| !name.is_empty()),
            "adapter should name a real device"
        );
        assert_eq!(
            structured["marker_pixels"].as_u64().expect("marker_pixels"),
            stats.count as u64,
            "structured marker count does not match the decoded PNG"
        );
        let bbox = stats.bbox.expect("marker bbox");
        assert_eq!(
            structured["marker_bbox"]["min_x"].as_u64(),
            Some(u64::from(bbox.min_x))
        );
        assert_eq!(
            structured["marker_bbox"]["max_y"].as_u64(),
            Some(u64::from(bbox.max_y))
        );
        assert_eq!(structured["png_bytes"].as_u64(), Some(png.len() as u64));
        assert_eq!(
            structured["png_base64_bytes"].as_u64(),
            Some(encoded.len() as u64),
            "inline image size is not reported"
        );

        // The server-chosen evidence file must be exactly the inline image.
        let saved = structured["saved_path"].as_str().expect("saved path");
        assert!(
            PathBuf::from(saved).starts_with(&directory),
            "saved path {saved} escaped the server's output directory"
        );
        assert_eq!(std::fs::read(saved).expect("saved PNG"), png);
        assert!(
            content[0]["text"]
                .as_str()
                .is_some_and(|text| text.contains(scene_name))
        );
    }

    // 4. The session is still healthy after two GPU renders.
    let ping = client.request(20, "ping", json!({}));
    assert_eq!(ping["result"], json!({}));

    // 5. Caller input cannot smuggle a command or a path.
    let refused = client.request(
        21,
        "tools/call",
        json!({ "name": "render_scene", "arguments": { "scene": "default", "command": "echo hi" } }),
    );
    assert_eq!(refused["error"]["code"], -32602);
    let refused_tool = client.request(
        22,
        "tools/call",
        json!({ "name": "lithicraft_shell", "arguments": {} }),
    );
    assert_eq!(refused_tool["error"]["code"], -32602);

    let stderr = Arc::clone(&client.stderr);
    let status = client.close();
    assert!(status.success(), "server exited with {status}");
    let deadline = Instant::now() + Duration::from_secs(2);
    while stderr.lock().expect("stderr lock").is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let stderr = stderr.lock().expect("stderr lock").clone();
    assert!(!stderr.contains("panic"), "server panicked: {stderr}");
    assert!(
        stderr.contains("served 7 request"),
        "server summary missing from stderr: {stderr}"
    );
}

#[test]
fn default_output_is_a_fresh_owner_only_directory_per_launch() {
    // No `--out-dir`: the server must create its own directory rather than
    // trusting a shared, pre-creatable path under the temp directory.
    let mut client = McpClient::spawn(None);
    client.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "lithicraft-mcp-test", "version": "0" }
        }),
    );
    client.notify("notifications/initialized");
    let response = client.request(
        2,
        "tools/call",
        json!({ "name": "render_scene", "arguments": { "scene": "default" } }),
    );
    let structured = &response["result"]["structuredContent"];
    let saved = PathBuf::from(structured["saved_path"].as_str().expect("saved path"));
    let directory = saved
        .parent()
        .expect("saved path has a parent")
        .to_path_buf();

    let expected_prefix = format!("lithicraft-mcp-{}-", client.child.id());
    assert!(
        directory.starts_with(std::env::temp_dir()),
        "{} is not under the temp directory",
        directory.display()
    );
    let name = directory
        .file_name()
        .expect("directory name")
        .to_string_lossy()
        .into_owned();
    assert!(
        name.starts_with(&expected_prefix),
        "{name} should start with {expected_prefix}"
    );
    let metadata = std::fs::symlink_metadata(&directory).expect("directory metadata");
    assert!(
        metadata.file_type().is_dir() && !metadata.file_type().is_symlink(),
        "{} is not a plain directory",
        directory.display()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            metadata.permissions().mode() & 0o777,
            0o700,
            "default output directory is not owner-only"
        );
    }
    assert!(
        std::fs::read(&saved)
            .expect("saved PNG")
            .starts_with(b"\x89PNG")
    );

    let status = client.close();
    assert!(status.success(), "server exited with {status}");
    std::fs::remove_dir_all(&directory).expect("cleanup");
}

fn decode_png(bytes: &[u8]) -> OffscreenImage {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("PNG header");
    let mut buffer = vec![0; reader.output_buffer_size().expect("buffer size")];
    let info = reader.next_frame(&mut buffer).expect("PNG frame");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    buffer.truncate(info.buffer_size());
    assert_eq!(buffer.len(), (info.width * info.height * 4) as usize);
    OffscreenImage {
        width: info.width,
        height: info.height,
        rgba: buffer,
    }
}
