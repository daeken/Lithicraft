//! Opt-in two-controller acceptance run for Lithicraft's synthetic MCP smoke.
//!
//! Standalone tooling: its own `Cargo.toml`, `Cargo.lock` and `[workspace]` root,
//! using the same cached crates the main project pins (`serde_json` for JSON and
//! `base64` for inline images). It launches the local `lithicraft-mcp` server
//! twice, drives each process over its own stdio with public MCP JSON-RPC, and
//! prints one compact machine-readable report. It is not a client feature, not a
//! game server and not a Bedrock compatibility claim: the target is the fixed
//! synthetic render fixture, and every check is about that fixture.
//!
//! `src/bin/fake-mcp-server.rs` is a clearly-labelled test double used only by
//! this crate's own tests; it renders nothing and is not acceptance evidence.

#![forbid(unsafe_code)]

pub mod client;
pub mod fake;
pub mod fnv;
pub mod run;
