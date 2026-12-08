//! Test double, not a server: see `src/fake.rs`.
//!
//! This binary exists so the acceptance runner's own integration tests can drive
//! two real processes through stdio without a GPU. It renders nothing, saves a
//! 1x1 PNG, and reports synthetic measurements. Never use it as acceptance
//! evidence for Lithicraft.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use lithicraft_mcp_acceptance::fake::{self, Fault};

/// Test-only fault injection, read from the environment the test sets.
const FAULT_VARIABLE: &str = "LITHICRAFT_MCP_ACCEPTANCE_FAULT";

fn main() -> ExitCode {
    let mut out_dir: Option<PathBuf> = None;
    let mut fault = std::env::var(FAULT_VARIABLE)
        .ok()
        .and_then(|name| Fault::parse(&name))
        .unwrap_or(Fault::None);

    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--out-dir" => match args.next() {
                Some(path) => out_dir = Some(PathBuf::from(path)),
                None => {
                    eprintln!("fake-mcp-server: --out-dir needs a path");
                    return ExitCode::from(2);
                }
            },
            // The acceptance runner passes this to every host; the double has no
            // render deadline of its own.
            "--timeout-seconds" => {
                let _ = args.next();
            }
            "--fault" => match args.next().as_deref().and_then(Fault::parse) {
                Some(parsed) => fault = parsed,
                None => {
                    eprintln!(
                        "fake-mcp-server: --fault needs none, duplicate-ids, bad-digest or stall"
                    );
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("fake-mcp-server: unknown argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }

    match fake::serve(out_dir, fault) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fake-mcp-server: {error}");
            ExitCode::from(1)
        }
    }
}
