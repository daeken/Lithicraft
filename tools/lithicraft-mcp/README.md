# Lithicraft local MCP server (synthetic render smoke)

Opt-in, **local-only** MCP server over stdio for agent-driven smoke testing of
Lithicraft's existing synthetic renderer. It exposes one tool, `render_scene`,
which renders the two synthetic scenes the client already has (`default` and
`marker-moved`) through the client's own wgpu/Metal code and returns the
screenshot plus a structured result.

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
- No caller-controlled command, PATH lookup, URL, filesystem path, or arbitrary
  scene geometry. The complete argument set is `scene` (an enum of two names),
  `width` and `height` (bounded integers). Unknown arguments are rejected, not
  ignored.
- Not multi-session yet. One request at a time, no session registry, no
  cancellation of an in-flight render. See the last section for the intended
  path.

## Build and run

```sh
# build (standalone; never part of the root build)
cargo build --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml

# quick real-Metal smoke outside the protocol: renders both scenes once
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
| `adapter`, `backend` | wgpu adapter name and backend (expect `Metal` here) |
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

## Evidence (2026-12-08, macOS 27.0.1 arm64, Apple M4)

```sh
cargo test --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml
cargo clippy --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path tools/lithicraft-mcp/Cargo.toml --all -- --check
```

Observed: 51 library tests, 3 binary tests and two end-to-end stdio tests pass;
clippy and fmt are clean. The library tests include the root render modules'
own tests, because those modules are compiled here by path.

The end-to-end test (`tests/stdio_mcp.rs`) spawns the real binary, performs the
real handshake, lists tools, and calls `render_scene` for **both** scenes at
960x540. It decodes the PNG out of the base64 the server sent, recomputes the
marker count from those pixels with the same signature the renderer uses, and
requires it to equal `structuredContent.marker_pixels`; it also requires the
saved file to be byte-identical to the inline image, and rejects a `command`
argument and an unknown tool name without disturbing the session. A second
end-to-end test starts the server with no `--out-dir`, renders one scene, and
requires the reported file to sit in a plain (not symlinked) `lithicraft-mcp-<pid>-*`
directory under the temp directory with mode `0700`.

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
- **Bounded everywhere a caller can reach.** One scene enum, two bounded
  integers, a 64 KiB request line, an 8 MiB response cap, a fixed output
  directory. There is no `command`, `path`, `url`, `token` or environment field
  in any schema.
- **No new hashing/encoding dependencies.** Base64 is ~100 lines with RFC 4648
  vectors; the reported digest is FNV-1a 64 and is labelled as such.
- **Evidence files are never overwritten.** Every PNG is opened with
  `create_new` (`O_CREAT | O_EXCL`), so a file or symlink already at that name
  makes the save fail instead of being truncated or followed. With `--out-dir`
  the operator's directory is still created on demand and symlinked operator
  directories still work, because the operator asked for that path; with the
  default, the directory itself is created atomically (`mkdir`, mode `0700`)
  directly under the temp directory at startup, so there is no shared
  intermediate path to plant, and it is re-checked as a real directory before
  each save.

## Limits and open questions

- Verified only on macOS arm64 with Metal and the wgpu 30 backend the client
  already pins. The tool would need a different wgpu backend feature to run
  elsewhere; that is not claimed.
- The deadline is wall-clock around the render thread, not a GPU-level timeout.
- The output directory is not cleaned up; evidence files accumulate by design.
  A default private directory is therefore one per launch, and old ones are left
  for the operator to remove.
- MCP clients differ in how they display multiple text blocks; both the summary
  and the serialized JSON are provided so either style works.

## Intended path to multi-session APIs

The single-shot tool is the smallest slice that proves the transport and the
renderer integration. The intended growth, when the M1 client has a session
layer worth driving, is:

1. **Session registry.** A process-level table keyed by a server-generated
   session id, holding a state machine (`starting`, `ready`, `closed`, `failed`),
   a bounded inbound queue, and a fixed-capability descriptor. No MCP caller
   input is ever interpreted as a command line, address or credential.
2. **Session tools.** `session_open` (arguments: a fixed target enum such as the
   local synthetic fixture, plus bounded options), `session_status`,
   `session_send` (bounded structured message type, not raw bytes or a path),
   `session_close`, `session_list`. Each returns structured state, never a
   free-form shell or filesystem handle.
3. **Per-session workers and real cancellation.** Move each session onto its own
   supervised worker so a stuck session can be killed and reported, instead of
   the current abandoned-thread compromise. Map `notifications/cancelled` to
   worker shutdown.
4. **Bounded event reporting.** Long-running sessions would emit
   `notifications/message` or resource updates for lifecycle and log events,
   with rate limits and a fixed event schema, so an agent can observe without a
   polling loop.
5. **Explicit non-goals, kept explicit.** This server stays local and opt-in.
   It is not a remote control plane, not an authentication boundary, and not a
   way around the M1 decision to connect only to external servers. Session
   targets remain enumerated fixture-scoped values, and any future networked
   target needs its own review, credentials handling and compatibility evidence.
