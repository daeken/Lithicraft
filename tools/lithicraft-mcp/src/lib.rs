//! Opt-in local MCP server for Lithicraft's synthetic render smoke slice.
//!
//! This crate is standalone tooling: its own `Cargo.toml`, its own `Cargo.lock`
//! and its own `[workspace]` root. It is not a dependency of the `lithicraft`
//! package and it changes nothing in the client build. It speaks
//! newline-delimited JSON-RPC 2.0 over stdio (MCP `2025-06-18`). It exposes the
//! stateless `render_scene` smoke tool and five typed session tools
//! (`session_open`, `session_state`, `session_input`, `session_frame`,
//! `session_close`) over one bounded synthetic-fixture session per host.
//!
//! The renderer is not copied: [`scene`], [`mesh`], [`pixels`] and [`render`]
//! are included by path from the root package, the same way
//! `tools/nethernet-loopback` includes the protocol modules. A render therefore
//! goes through exactly the code path the `lithicraft` binary uses, including its
//! own marker self-check.
//!
//! What this is **not**: there is no network transport, no game server, no
//! remote listener, no player identity, no stock asset and no Bedrock
//! compatibility claim. See `README.md` for the full boundary.

#![forbid(unsafe_code)]

#[path = "../../../src/mesh.rs"]
pub mod mesh;
#[path = "../../../src/pixels.rs"]
pub mod pixels;
#[path = "../../../src/render.rs"]
pub mod render;
#[path = "../../../src/scene.rs"]
pub mod scene;

pub mod base64;
pub mod mcp;
pub mod output;
pub mod render_slice;
pub mod session;
