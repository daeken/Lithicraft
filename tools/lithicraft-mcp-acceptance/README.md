# Lithicraft MCP acceptance runner (synthetic, two controllers)

An opt-in command that launches `tools/lithicraft-mcp` **twice**, drives both
processes over their own stdio with public MCP JSON-RPC only, and prints one
compact machine-readable report. It exists so another agent (or a person) can
re-check the MCP smoke slice after a change with one command and get evidence
it can compare, instead of hand-driving a session.

It is testing infrastructure, not a client feature. It is **synthetic**: the only
target is the fixed render fixture the MCP server already exposes, and it makes
no claim about stock Bedrock, a network, or multiplayer.

Standalone crate: its own `Cargo.toml`, `Cargo.lock` and `[workspace]` root. Its
only dependencies are `serde_json` and `base64`, the same crates the main project
already pins; both resolve from the local cargo cache with `--offline`, and the
committed `Cargo.lock` fixes the exact versions. It is not a dependency of the
`lithicraft` package, adds nothing to the root build or root `Cargo.lock`, and
changes no existing file.

## Run it

```sh
# once, so the server binary exists
cargo build --offline --locked --manifest-path tools/lithicraft-mcp/Cargo.toml

# the acceptance run: JSON report on stdout, summary on stderr
cargo run --offline --locked --manifest-path tools/lithicraft-mcp-acceptance/Cargo.toml
```

Exit status: `0` every check passed, `1` a check or the run failed (the report
says which), `2` usage error (no report). The JSON report is always the last and
only thing on stdout; PNGs stay in the report's `out_dir`.

## What it does

Two independent host processes (A and B), each on its own stdin/stdout and its
own fresh evidence directory:

1. `initialize` at MCP `2025-06-18`, `notifications/initialized`, `ping`, and
   `tools/list` on both hosts. The tool surface must be closed
   (`additionalProperties: false`) and must not expose an input named
   `command`, `path`, `url`, `target`, `token`, `secret`, `credential`,
   `password`, `env`, `environment`, `host`, `port`, `argv`, `cmd` or `shell`.
2. `session_open` on both; opaque 16-hex launch and session ids must differ
   between the two hosts.
3. A default `session_frame` on both; the two PNGs must be byte-identical even
   though the hosts and sessions are different processes.
4. B applies `session_input` (a slab next to the default) and renders; A then
   applies a different slab and renders. Each frame must differ from its own
   default, and from the other controller's frame.
5. B's state and a re-render must be unchanged by anything A did.
6. Explicit `session_close` on both: the closed state keeps its session id and
   counters, and a frame after close is refused as a tool error.
7. A's host is killed; B must open a fresh session and render the canonical
   default frame on its own.
8. A is relaunched while B is still alive: new opaque launch id, new session id,
   new evidence directory, canonical default frame again.
9. Both hosts exit successfully when their stdin closes.

## Evidence bounds

The runner chooses where files may appear and refuses to read anything else:

- Each run gets one fresh directory it created itself (`0700` on Unix, exclusive
  create), under `--out-dir` when the operator gave one, otherwise under the
  temp directory. Two runs never share one.
- Inside it, each host is given its own fresh directory: `controller-a`,
  `controller-b`, and `controller-a-relaunch` for the second A. The server only
  ever receives that path as `--out-dir`.
- A `saved_path` from the server is read back only if it resolves to a direct
  child of **that host's** directory, is a regular file (a symlink, directory or
  special file is refused, not followed), is exactly as long as the inline
  image, and reads back to exactly that content. The read itself is capped at the
  inline length (itself capped at 8 MiB), so a broken or hostile server cannot
  make the runner read or allocate an unbounded file. Half-read or growing files
  are rejected.
- Every frame's inline PNG must carry the PNG signature, and the runner's own
  FNV-1a 64 and byte length must match `png_fnv1a64` / `png_bytes`. Saved paths
  must be distinct across the run.

The whole run is bounded by one budget (`--run-seconds`, default 300 s): every
request deadline, exit grace and wait is clamped to what is left of it, so a
stalled or silent host cannot hold the run open. The report carries
`budget_ms` and a `within_run_budget` check; process teardown is SIGKILL-based
and also budget-clamped.

## Report

One line of JSON. Shape (abridged from a real run):

```json
{
  "schema": "lithicraft.mcp-acceptance/2",
  "label": "synthetic",
  "ok": true,
  "server": {"path": ".../tools/lithicraft-mcp/target/debug/lithicraft-mcp", "name": "lithicraft-mcp", "version": "0.1.0"},
  "protocol_version": "2025-06-18",
  "out_dir": "/tmp/lithicraft-mcp-acceptance-4242-...-0",
  "canvas": {"width": 640, "height": 360},
  "budget_ms": 300000,
  "controllers": [
    {"name": "A", "out_dir": ".../controller-a", "relaunch_out_dir": ".../controller-a-relaunch",
     "launch_id": "e5322d0887dd3342", "session_id": "02f832bdb208f49b",
     "closed_session_id": "02f832bdb208f49b", "reopened_session_id": "df792412be7cd182",
     "relaunch_id": "244a714b7033bdbf", "final_state": "closed", "marker_slab": 0,
     "revision": 1, "frames": 2},
    {"name": "B", "out_dir": ".../controller-b", "relaunch_out_dir": null,
     "launch_id": "59dfb127488be887", "session_id": "ad0f37639190f580",
     "closed_session_id": "ad0f37639190f580", "reopened_session_id": "b09cd41957d57339",
     "relaunch_id": null, "final_state": "closed", "marker_slab": 1,
     "revision": 1, "frames": 3}
  ],
  "frames": [
    {"controller": "A", "phase": "first", "step": "default", "width": 640, "height": 360,
     "png_fnv1a64": "3d9f84f1a84e4366", "png_bytes": 5204, "marker_pixels": 3969,
     "saved_path": ".../controller-a/render-891c-...-slab3-640x360-frame-0001.png", "verified": true}
  ],
  "checks": [{"name": "two_hosts_launched", "ok": true, "detail": "..."}],
  "failures": [],
  "error": null,
  "duration_ms": 1793
}
```

- `checks` is the contract: 14 named checks (`two_hosts_launched`,
  `handshake_and_ping`, `tools_listed`, `sessions_opened`, `state_is_read_only`,
  `default_frames_agree`, `inputs_change_frames`, `hosts_independent`,
  `close_is_explicit`, `survives_peer_kill`, `relaunch_is_fresh`,
  `clean_exit_on_eof`, `frames_verified`, `within_run_budget`). `ok` is true only
  when there is no `error` and every check passed.
- `error` is set only when the run could not complete (bad path, handshake
  failure, protocol error, budget exhausted). A failed check is a normal report
  with `ok: false`.
- `controllers` is written as soon as both sessions open, so a run that stops
  early still reports the ids it saw. `launch_id`, `session_id`, `final_state`,
  `marker_slab`, `revision` and `frames` describe the initial session (the last
  four are its observed closed state); `closed_session_id` is that same id as the
  closed state kept it; `reopened_session_id` is the session B opened after A was
  killed (B) or the session inside A's relaunched host (A); `relaunch_id` is
  A's second host, which only exists for A. `out_dir` and `relaunch_out_dir` name
  the directories those hosts wrote into.
- `frames` is the per-frame evidence trail: controller, step, size, recomputed
  digest, byte length, marker pixels, saved file, and whether the inline bytes,
  the reported numbers and the saved file agreed.
- Digests are FNV-1a 64 change detectors, the same non-cryptographic digest the
  server reports. They are for comparing runs, not for security.
- Schema key order is `serde_json`'s (deterministic, sorted); the field set above
  is the contract. `/2` added `budget_ms`, the per-host directory fields and the
  `within_run_budget` check, and tightened the evidence rules.

## Options

| Option | Default | Meaning |
| --- | --- | --- |
| `--server <path>` | `tools/lithicraft-mcp/target/debug/lithicraft-mcp` next to this crate | Local server executable to launch. A path, never a URL: a value containing `://` is a usage error. |
| `--out-dir <path>` | the temp directory | Parent for this run's fresh evidence tree; the run creates one new private directory inside it (the parent itself is created if missing). |
| `--timeout-seconds <n>` | 120 | Per-request response deadline, 1..=600 (also handed to the hosts, clamped to their 1..=120), further clamped to the remaining run budget. |
| `--grace-seconds <n>` | 15 | How long a host may take to exit after stdin closes, 1..=120, clamped to the remaining run budget. |
| `--run-seconds <n>` | 300 | Total wall-clock budget for the whole run, 1..=3600. |
| `--help` | | Usage. |

Hosts are spawned directly (no shell, no `PATH` lookup, no URL, nothing
downloaded) with exactly `--out-dir <that host's fresh directory>
--timeout-seconds <n>`. The runner sets no environment variables of its own;
children simply inherit the operator's environment. Nothing from the caller
becomes a server argument, a request payload, a URL, a credential or a file path
other than the two operator options above.

## The test double (not evidence)

`src/bin/fake-mcp-server.rs` is a clearly-labelled test double used only by this
crate's tests. It speaks the same stdio protocol, renders nothing, saves a 1x1
PNG and reports `adapter: "acceptance-test-double"`. It exists so the runner's
framing, verification and failure reporting are tested on a machine with no GPU.

It accepts a test-only `--fault none|duplicate-ids|bad-digest|stall` argument, or
the `LITHICRAFT_MCP_ACCEPTANCE_FAULT` environment variable (the runner does not
pass it through). The integration tests use it to prove the runner fails, with
exit 1 and a named check, when two hosts share ids or a reported digest
disagrees with the inline PNG, and that a host which never answers ends the run
inside its budget. **A run against this binary is never evidence about
Lithicraft.** The real server's `serverInfo.name` is `lithicraft-mcp`; the double
reports `lithicraft-mcp-acceptance-fake` and the report shows it.

## Evidence (2026-12-08, macOS 27.0.1 arm64, Apple M4)

```sh
cargo test --offline --locked --manifest-path tools/lithicraft-mcp-acceptance/Cargo.toml
cargo clippy --offline --locked --manifest-path tools/lithicraft-mcp-acceptance/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path tools/lithicraft-mcp-acceptance/Cargo.toml --all -- --check
```

8 library tests and 6 end-to-end tests pass; clippy and fmt are clean; `cargo
tree` lists only this crate plus `base64`, `serde_json` and their own
dependencies, all already pinned by the root project.

Consecutive real runs against the Metal-backed server, all `PASS` in under a
second (14 checks, 7 frames, every frame verified):

```text
run 1  default A/B 3d9f84f1a84e4366  slab-0 A d7ef3b53df5390ed  slab-1 B 2a30fa617852e6ad
run 2  default A/B 3d9f84f1a84e4366  slab-0 A d7ef3b53df5390ed  slab-1 B 2a30fa617852e6ad
run 3  default A/B 3d9f84f1a84e4366  slab-0 A d7ef3b53df5390ed  slab-1 B 2a30fa617852e6ad
```

- The default frame is byte-identical across both hosts, across a kill and
  relaunch, and across runs: 5204 bytes, 3969 marker px at 640x360. Slab 0 is
  5142 bytes / 1260 px; slab 1 is 5306 bytes / 1872 px.
- Launch ids are fresh per host and per run; B's session id changes on reopen
  but its launch id does not.
- Real evidence files are named
  `render-<launch tag>-session-<launch id>-<session id>-slab<n>-WxH-frame-NNNN.png`
  under `controller-a/`, `controller-b/` and `controller-a-relaunch/`, and each
  was byte-identical to the inline PNG. The run's own `within_run_budget` detail
  read e.g. `738 ms elapsed of a 300000 ms run budget`.

Failure paths, checked by hand or by the tests:

- `--server /tmp/definitely-not-here` → exit 1, empty `checks`, `error` explains
  the missing binary.
- `--server /usr/bin/true` (a local non-MCP program) → exit 1, `error`
  "host closed stdout" after the handshake, both children reaped.
- `--server https://example.invalid/x` → exit 2, nothing on stdout.
- A host that reads requests and never answers, with `--run-seconds 1` → exit 1
  in about a second, `error` "no response within", no hang.
- `--nope` → exit 2, nothing on stdout.

## What this does not establish

- Nothing about stock Minecraft: Bedrock, its protocol, its assets or a real
  server. The target is the synthetic fixture only.
- No multiplayer, hub, shared world or player identity: the two hosts share no
  state, and the run proves that they do not.
- No GPU- or platform-independence: the real numbers above come from Metal on
  Apple silicon, and are as portable as the server's own renderer.
- No security boundary: the runner is a local process driving local processes
  the operator named. It has no network code, no credential handling and no
  remote mode; its evidence rules protect the runner from a misbehaving child,
  not a multi-user machine.
