# Lithicraft local MCP server (synthetic render smoke + host session)

Opt-in, **local-only** MCP server over stdio for agent-driven smoke testing of
Lithicraft's existing synthetic renderer. It exposes the stateless
`render_scene` tool over the two synthetic scenes the client already has
(`default` and `marker-moved`), plus five typed session tools
(`session_open`, `session_state`, `session_input`, `session_frame`,
`session_close`) over one bounded, deterministic synthetic-fixture session per
host. Every picture comes from the client's own wgpu code through the same
per-OS primary backend the client uses (Metal on macOS, DX12 on Windows, Vulkan
elsewhere); only the macOS/Metal path has been run and verified so far.

## Multi-controller model

One server process is one **host**, and a controller launches its own host on
its own stdin/stdout. Two controllers therefore mean two independent processes.
Each process owns exactly one session slot in its own memory. There is no hub,
no registry, no shared world, no cross-host message path and no network
listener: what controller A does cannot be observed by controller B. This is a
test harness for typed session control, **not multiplayer** and not a claim that
the two hosts are players in one world. Killing one host leaves the other
untouched; relaunching the killed controller's host creates a new launch with a
fresh opaque id, not a reconnect to the old session.

This is testing infrastructure, not a client feature and not an M1 deliverable.
It is standalone: its own `Cargo.toml`, `Cargo.lock` and `[workspace]` root. It is
not a dependency of the `lithicraft` package, it adds nothing to the root
`Cargo.lock` or build, and it changes no root file. The renderer modules are
included by path (`src/scene.rs`, `src/mesh.rs`, `src/pixels.rs`, `src/render.rs`),
the same convention `tools/nethernet-loopback` uses for protocol modules, so
there is no copy of the renderer here and the root package stays untouched.

## What it is, and what it is not

What it does:

- Speaks MCP `2025-06-18` over stdio: newline-delimited JSON-RPC 2.0,
  `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`.
  Stdout carries protocol messages only; diagnostics go to stderr.
- Renders the two existing synthetic scenes (`Scene::default_smoke` and
  `Scene::moved_marker_fixture`) at a caller-chosen size within fixed bounds.
- Runs one typed session per host: open, read state, apply one bounded marker-slab
  input, render the deterministic fixture frame, close. Both opaque ids are
  server-generated and cannot be chosen by the caller.
- Runs the root's own marker self-check (`MIN_MARKER_PIXELS = 400`) and only
  returns `ok: true` when it passes.
- Returns the PNG as an MCP `image` content block (base64 `image/png`), the same
  PNG again as serialized JSON in a text block for older clients, and a
  `structuredContent` object matching the tool's `outputSchema`.
- Saves the exact PNG bytes into a directory fixed by the operator at startup
  (`--out-dir`, or a fresh `$TMPDIR/lithicraft-mcp-<pid>-<nonce>` directory by
  default) and reports that path. The caller cannot choose or influence the
  path. Each file is created with `O_CREAT | O_EXCL`, so an existing file or
  symlink at the target name is never overwritten or followed: the save fails
  and `save_error` says why. File names carry a per-launch tag, so two servers
  pointed at one directory cannot collide.

What it is **not**, and does not claim:

- No network transport, no HTTP/WebRTC listener, no socket of any kind. It reads
  stdin and writes stdout, that is the whole I/O surface besides the PNG file.
- Not a game server. Nothing here starts a Bedrock server, accepts a player,
  authenticates anyone, or speaks the Bedrock protocol.
- No stock assets, no Mojang code, no Bedrock parsing, no compatibility claim.
  The rendered picture is the existing synthetic slabs-and-marker scene.
- No caller-controlled command, PATH lookup, URL, filesystem path, arbitrary
  scene geometry, target or credential. `render_scene` accepts only a scene enum
  and a bounded size; the session tools accept only a bounded marker-slab index
  and a bounded size. Unknown arguments are rejected, not ignored.
- Not multi-session within one host, and not a hub. One request at a time, one
  session slot per process, no cross-host state, no session registry, no
  cancellation of an in-flight render. Two controllers are two processes, not
  two players in a shared world. See the last section for the remaining path.

## Build and run

```sh
# build (standalone; never part of the root build)
cargo build --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml

# quick real-GPU smoke outside the protocol: renders both scenes once
cargo run --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml -- --selftest

# serve MCP on stdio (what a client launches)
./tools/lithicraft-mcp/target/debug/lithicraft-mcp --out-dir /tmp/lithicraft-mcp
```

Operator options (fixed at process start; not reachable from MCP):

| Option | Default | Bounds |
| --- | --- | --- |
| `--out-dir <path>` | `$TMPDIR/lithicraft-mcp-<pid>-<nonce>` | any writable directory |
| `--timeout-seconds <n>` | 30 | 1..=120 |
| `--max-request-bytes <n>` | 65536 | 1024..=1048576 |

Example MCP client configuration (use absolute paths; the process reads stdin
and writes stdout, so no shell or environment is needed):

```json
{
  "mcpServers": {
    "lithicraft-smoke": {
      "command": "/absolute/path/to/Lithicraft/tools/lithicraft-mcp/target/debug/lithicraft-mcp",
      "args": ["--out-dir", "/tmp/lithicraft-mcp-evidence"]
    }
  }
}
```

## Tool: `render_scene`

Input schema (closed: `additionalProperties: false`):

| Argument | Type | Required | Bounds | Default |
| --- | --- | --- | --- | --- |
| `scene` | string enum | yes | `default`, `marker-moved` | - |
| `width` | integer | no | 256..=1920 | 960 |
| `height` | integer | no | 240..=1080 | 540 |

The lower size bound is where the fixed camera still leaves enough marker pixels
for the root's own check; smaller images fail the check honestly rather than
returning a screenshot that `ok: true` would misrepresent.

Structured result (`structuredContent`, also serialized into the second text
block):

| Field | Meaning |
| --- | --- |
| `ok` | `true`; tool failures use `isError: true` instead |
| `scene`, `width`, `height` | What was rendered |
| `adapter`, `backend` | wgpu adapter name and backend (the platform's primary backend: `Metal`, `Dx12` or `Vulkan`) |
| `marker_pixels`, `marker_bbox` | The root self-check's pixel count and bbox |
| `self_check` | `"passed"` |
| `mesh_vertices`, `mesh_triangles` | Geometry actually drawn |
| `png_bytes`, `png_base64_bytes` | PNG size on disk and inline |
| `png_fnv1a64` | FNV-1a 64 change detector (not a cryptographic digest) |
| `saved_path`, `save_error` | Server-chosen evidence path, or why it was not saved (exclusive create refused) |
| `duration_ms` | Render plus PNG encode time |

Error behaviour:

- Malformed arguments, unknown arguments, unknown tool, unknown method: a
  JSON-RPC error (`-32602`, `-32601`, `-32600`), never a render.
- GPU failure, marker check failure, or a render that exceeds the operator
  deadline: a tool result with `isError: true` and a text explanation.
- A request line over `--max-request-bytes`: one `-32600` error and the session
  closes, because the next message boundary is no longer trustworthy.
- The evidence file cannot be written (unwritable directory, or the target name
  already exists): the render still succeeds, `saved_path` is `null` and
  `save_error` carries the path and reason. Nothing at that path is modified.

## Session tools

Each host process has one session slot. Tools are dispatched by name; every
input schema is closed (`additionalProperties: false`) and no session tool has a
target, command, path, URL, credential or environment argument.

| Tool | Arguments | Effect |
| --- | --- | --- |
| `session_open` | none | Opens the slot if it is empty or closed; errors if a session is already open. Generates a fresh opaque session id. |
| `session_state` | none | Returns the typed state document; changes nothing. |
| `session_input` | `marker_slab` integer, `0..=3` | Moves the marker to the centre of that slab of the fixed fixture, increments `revision`, keeps the default marker colour. Deterministic and bounded. |
| `session_frame` | `width`, `height` (same bounds as `render_scene`) | Renders the current fixture viewpoint and returns the PNG plus the state document and render measurements. Increments `frames` only when the frame completes. |
| `session_close` | none | Closes the open session; errors if nothing is open. A later `session_open` gets a new session id in the same launch. |

State document (`structuredContent` for open/state/input/close, and part of a
frame result):

| Field | Meaning |
| --- | --- |
| `launch_id` | Opaque 16-hex id for this server process launch. Stable until the process exits; compare it, do not parse it. |
| `session_id` | Opaque 16-hex id for the current session, or `null` when none exists. Fresh for every open and never caller-chosen. |
| `state` | `none`, `open` or `closed` |
| `target` | Always `synthetic-render-fixture`; a fixed constant, never an input. |
| `marker_slab` | Current bounded input, or `null` when none exists. |
| `revision` | Number of accepted inputs in this session. |
| `frames` | Number of completed frames in this session; a failed or timed-out render does not advance it. |

A frame result adds the same render fields as `render_scene` (`width`, `height`,
`adapter`, `backend`, `marker_pixels`, `marker_bbox`, `self_check`,
`mesh_vertices`, `mesh_triangles`, `png_bytes`, `png_base64_bytes`,
`png_fnv1a64`, `saved_path`, `save_error`, `duration_ms`) but no `scene` field;
`marker_slab` identifies the viewpoint. Evidence files are named
`render-<launch-tag>-session-<launch_id>-<session_id>-slab<n>-WxH-frame-NNNN.png`,
so two controllers sharing one operator directory cannot collide and a file can
be attributed to one session.

With no `session_input`, the default session frame is **byte-identical** to
`render_scene` with `scene: "default"`; the integration test asserts that. Every
bounded marker-slab input is rendered at the minimum advertised size in a unit
test, so the size bounds do not advertise a frame the marker check would reject.

State errors (frame before open, input after close, a second open) are tool
results with `isError: true`. Malformed arguments, an out-of-range `marker_slab`
and unknown arguments are JSON-RPC `-32602` errors, as with `render_scene`.

## Evidence (2026-12-08, macOS 27.0.1 arm64, Apple M4)

```sh
cargo test --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml
cargo clippy --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path tools/lithicraft-mcp/Cargo.toml --all -- --check
```

Observed: 60 library tests, 3 binary tests and three end-to-end stdio tests
pass; clippy and fmt are clean. The library tests include the root render
modules' own tests, because those modules are compiled here by path. The tool
has also been compile-checked (`cargo clippy --all-targets -- -D warnings`, no
linking and no run) for `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` and
`x86_64-pc-windows-msvc`; that is compile evidence only.

The end-to-end test (`tests/stdio_mcp.rs`) spawns the real binary, performs the
real handshake, lists tools, and calls `render_scene` for **both** scenes at
960x540. It decodes the PNG out of the base64 the server sent, recomputes the
marker count from those pixels with the same signature the renderer uses, and
requires it to equal `structuredContent.marker_pixels`; it also requires the
saved file to be byte-identical to the inline image, and rejects a `command`
argument and an unknown tool name without disturbing the session. A second
end-to-end test starts the server with no `--out-dir`, renders one scene, and
requires the reported file to sit in a plain (not symlinked) `lithicraft-mcp-<pid>-*`
directory under the temp directory; the `0700` assertion in it is `cfg(unix)`,
because Windows has no `0700` (see [Limits](#limits-and-open-questions)).

The third end-to-end test (`two_independent_hosts_keep_separate_sessions_and_survive_a_kill`)
launches **two server processes at once**, one per controller, each with its own
handle and output directory. It opens a session in each, requires the default
session frame on both to be byte-identical to `render_scene`'s `default` PNG,
and requires the two launch and session ids to differ. Controller A then sends
`session_input {marker_slab: 0}` and renders a different image; host B's state
still reports `marker_slab: 3`, `revision: 0`, the same session id, and its next
frame is unchanged. The test then kills host A abruptly and requires host B to
keep serving frames with its session intact, relaunches A's host while B is
still live, and requires the new host to have new opaque ids and to render
again. It is a process-level test of independence, not a shared-world test:
nothing is exchanged between the two hosts.

`--selftest` on this machine:

```text
selftest scene=default size=960x540 adapter="Apple M4" backend=Metal marker_pixels=8906 bbox=92x205 at (471, 177) png_bytes=8348 elapsed_ms=229
selftest scene=marker-moved size=960x540 adapter="Apple M4" backend=Metal marker_pixels=2861 bbox=51x123 at (428, 103) png_bytes=8301 elapsed_ms=184
SELFTEST PASS
```

A manual MCP session (`initialize`, then one `tools/call` per scene, `--out-dir
/tmp/lithicraft-mcp-evidence2`) saved
`render-21c-18ef2d5a62fa6990-default-960x540-0001.png` and
`render-21c-18ef2d5a62fa6990-marker-moved-960x540-0002.png`; a second launch
into the same directory added `render-24a-18ef2d5b09d3b708-…` and left both
earlier files untouched. Their SHA-256 digests are identical to the PNGs the
`lithicraft` binary itself writes for `--scene default` and `--scene
marker-moved`:

```text
dfc4d716c0c72b4aebd328596a37cc6dc4fdf0b496c332ca1fc4f62c3ae75af1  default 88202f3556ec7137a8e5eb429cb1086c5b470a51a3b0a08d0ed4bfc74a923e91  marker-moved
```

That is the compatibility claim this tool can honestly make: the MCP path draws
the same bytes as the client's own smoke run. It says nothing about stock
Bedrock, and no stock Bedrock pixel or asset is involved.

Dependency isolation: `cargo tree --depth 1` lists only `anyhow`, `bytemuck`,
`glam`, `png`, `pollster`, `serde_json` and `wgpu`; there is no HTTP, WebRTC or
socket dependency, and the root package does not depend on this crate.

## Design notes

- **Same renderer, no copy.** Path-including the root modules keeps one source of
  truth for scene data, geometry, camera, pipeline and the marker check. If the
  root renderer changes, this tool follows automatically; if the include stops
  compiling, that is a real signal rather than silent drift.
- **One render at a time, on a worker thread.** The protocol loop stays
  responsive only in the sense that it can answer `ping` between calls; a render
  is deliberately serialised. `run_worker` waits at most `--timeout-seconds` and
  reports a tool error. A GPU call cannot be cancelled, so on timeout the worker
  is abandoned and the session refuses further renders until restart rather than
  piling up stuck threads.
- **Bounded everywhere a caller can reach.** One scene enum, one marker-slab
  index, two bounded image sizes, one session slot per host, a 64 KiB request
  line, an 8 MiB response cap, a fixed output directory. There is no `command`,
  `path`, `url`, `target`, `token` or environment field in any input schema.
- **No new hashing/encoding dependencies.** Base64 is ~100 lines with RFC 4648
  vectors; the reported digest is FNV-1a 64 and is labelled as such.
- **Evidence files are never overwritten.** Every PNG is opened with
  `create_new` (`O_CREAT | O_EXCL`), so a file or symlink already at that name
  makes the save fail instead of being truncated or followed. With `--out-dir`
  the operator's directory is still created on demand and symlinked operator
  directories still work, because the operator asked for that path; with the
  default, the directory itself is created atomically (`mkdir`, mode `0700` on
  Unix) directly under the temp directory at startup, so there is no shared
  intermediate path to plant, and it is re-checked as a real directory before
  each save.

## Limits and open questions

- **Platform evidence.** All three desktop wgpu backends are compiled in and
  the instance is restricted to one per OS (Metal, DX12, Vulkan), but the tool
  has only been *built and run* on macOS arm64 with Metal. The Linux/Vulkan and
  Windows/DX12 paths compile; they have not been exercised on a GPU and no
  result is claimed for them. A software adapter (WARP, lavapipe) would be
  labelled as software if one were ever used.
- **Evidence directory permissions are Unix-only.** The default private
  directory is created with mode `0700` (`DirBuilder::mode`) only on Unix, and
  the tests assert that only there. Windows has no `0700` equivalent: the
  directory inherits its parent's ACLs, and this tool implements no ACL code, so
  on Windows the directory is as private as the temp directory already is. Use
  `--out-dir` with operator-chosen permissions if that is not enough.
- One session slot per host process. There is no queue of sessions, no session
  listing, no hub and no cross-host channel; two controllers are two independent
  processes and nothing they do is visible to each other. No multiplayer,
  shared-world or player-identity claim is made or implied.
- One frame at a time per host, serialised on the render worker. There is no
  in-flight cancellation, and the deadline is wall-clock around the render
  thread, not a GPU-level timeout.
- There is no authentication. The trust boundary is the local process that
  launched the host on its own stdin/stdout; the server is not a remote control
  plane and is not safe to expose to another user or the network.
- The output directory is not cleaned up; evidence files accumulate by design.
  A default private directory is therefore one per launch, and old ones are left
  for the operator to remove.
- MCP clients differ in how they display multiple text blocks; both the summary
  and the serialized JSON are provided so either style works.

## What this slice establishes, and what stays open

Established by this slice: independent per-controller hosts; one bounded
session per host with typed open/state/input/frame/close; opaque launch and
session ids; a deterministic fixture input with a per-session screenshot; a
process-level test of two concurrent hosts, isolation, and kill/relaunch.

Still open, deliberately:

1. **Per-session workers and real cancellation.** A session render still uses the
   shared render worker. Mapping `notifications/cancelled` to worker shutdown is
   the next step once there is a session worth cancelling.
2. **Bounded event reporting.** Long-running sessions could emit
   `notifications/message` or resource updates with rate limits and a fixed
   schema, so an agent can observe without polling.
3. **Session registry or hub.** Not built, and not wanted for this slice. A hub
   would change the independence property the test proves and needs its own
   design review; it is not a prerequisite for a controller host.
4. **Non-fixture targets.** Any networked target needs its own review, credential
   handling and compatibility evidence. This server stays local and opt-in, and
   nothing here changes the M1 decision to connect only to external servers.
