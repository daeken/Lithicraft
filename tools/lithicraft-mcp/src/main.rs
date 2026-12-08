//! Opt-in local stdio MCP server for Lithicraft's synthetic render smoke slice.
//!
//! With no arguments this serves MCP on stdin/stdout. `--selftest` renders both
//! existing synthetic scenes once and prints a human-readable report, which is
//! the quickest way to check that the render path still works on this machine.
//!
//! Stdout is reserved for protocol messages while serving; every diagnostic goes
//! to stderr.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use lithicraft_mcp::mcp;
use lithicraft_mcp::output::OutputDir;
use lithicraft_mcp::render_slice::{self, SceneKind};

const DEFAULT_TIMEOUT_SECONDS: u64 = 30;
const MIN_TIMEOUT_SECONDS: u64 = 1;
const MAX_TIMEOUT_SECONDS: u64 = 120;
const MIN_REQUEST_BYTES: usize = 1024;
const MAX_REQUEST_BYTES: usize = 1024 * 1024;

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("lithicraft-mcp: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let args = parse_args(std::env::args().skip(1))?;
    match args.mode {
        Mode::Help => {
            print_usage();
            Ok(ExitCode::SUCCESS)
        }
        Mode::Version => {
            println!("lithicraft-mcp {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Mode::Selftest => selftest(),
        Mode::Serve => {
            let options = mcp::Options {
                out_dir: args.out_dir,
                call_timeout: Duration::from_secs(args.timeout_seconds),
                max_request_bytes: args.max_request_bytes,
            };
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            let mut input = stdin.lock();
            let mut output = stdout.lock();
            let report = mcp::serve(&mut input, &mut output, &options)?;
            eprintln!(
                "lithicraft-mcp: launch {} served {} request(s), {} notification(s), {} oversized line(s)",
                report.launch_id, report.requests, report.notifications, report.oversized_lines
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn selftest() -> Result<ExitCode> {
    for kind in SceneKind::ALL {
        let outcome = render_slice::render(
            kind,
            render_slice::DEFAULT_WIDTH,
            render_slice::DEFAULT_HEIGHT,
        )
        .with_context(|| format!("rendering scene {}", kind.name()))?;
        let bbox = match outcome.stats.bbox {
            Some(bbox) => format!(
                "{}x{} at ({}, {})",
                bbox.width(),
                bbox.height(),
                bbox.min_x,
                bbox.min_y
            ),
            None => "none".to_owned(),
        };
        println!(
            "selftest scene={} size={}x{} adapter={:?} backend={} marker_pixels={} bbox={} png_bytes={} elapsed_ms={}",
            kind.name(),
            outcome.width,
            outcome.height,
            outcome.adapter,
            outcome.backend,
            outcome.stats.count,
            bbox,
            outcome.png.len(),
            outcome.elapsed.as_millis()
        );
    }
    println!("SELFTEST PASS");
    Ok(ExitCode::SUCCESS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Serve,
    Selftest,
    Help,
    Version,
}

#[derive(Clone, Debug)]
struct Args {
    mode: Mode,
    out_dir: OutputDir,
    timeout_seconds: u64,
    max_request_bytes: usize,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args> {
    let mut parsed = Args {
        mode: Mode::Serve,
        out_dir: OutputDir::Private,
        timeout_seconds: DEFAULT_TIMEOUT_SECONDS,
        max_request_bytes: mcp::DEFAULT_MAX_REQUEST_BYTES,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out-dir" => {
                parsed.out_dir = OutputDir::Exact(PathBuf::from(
                    args.next().context("--out-dir needs a path")?,
                ));
            }
            "--timeout-seconds" => {
                let value = args.next().context("--timeout-seconds needs a number")?;
                let seconds: u64 = value
                    .parse()
                    .with_context(|| format!("invalid --timeout-seconds {value:?}"))?;
                if !(MIN_TIMEOUT_SECONDS..=MAX_TIMEOUT_SECONDS).contains(&seconds) {
                    bail!(
                        "--timeout-seconds must be between {MIN_TIMEOUT_SECONDS} and {MAX_TIMEOUT_SECONDS}"
                    );
                }
                parsed.timeout_seconds = seconds;
            }
            "--max-request-bytes" => {
                let value = args.next().context("--max-request-bytes needs a number")?;
                let bytes: usize = value
                    .parse()
                    .with_context(|| format!("invalid --max-request-bytes {value:?}"))?;
                if !(MIN_REQUEST_BYTES..=MAX_REQUEST_BYTES).contains(&bytes) {
                    bail!(
                        "--max-request-bytes must be between {MIN_REQUEST_BYTES} and {MAX_REQUEST_BYTES}"
                    );
                }
                parsed.max_request_bytes = bytes;
            }
            "--selftest" => parsed.mode = Mode::Selftest,
            "--version" | "-V" => parsed.mode = Mode::Version,
            "--help" | "-h" => parsed.mode = Mode::Help,
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }
    Ok(parsed)
}

fn print_usage() {
    println!(
        "Lithicraft local MCP server for the synthetic render smoke slice\n\n\
         Usage: lithicraft-mcp [options]\n\n\
         With no options, serves MCP (newline-delimited JSON-RPC 2.0) on stdio.\n\
         One process is one controller host with one bounded synthetic-fixture session.\n\n\
         Options:\n\
           --out-dir <path>          Where rendered PNGs are saved (default a fresh $TMPDIR/lithicraft-mcp-<pid>-<nonce>)\n\
           --timeout-seconds <n>     Per-render deadline, {MIN_TIMEOUT_SECONDS}..={MAX_TIMEOUT_SECONDS} (default {DEFAULT_TIMEOUT_SECONDS})\n\
           --max-request-bytes <n>   Max request line, {MIN_REQUEST_BYTES}..={MAX_REQUEST_BYTES} (default {})\n\
           --selftest                Render both scenes once and print a report\n\
           -V, --version             Print the version\n\
           -h, --help                Show this help\n",
        mcp::DEFAULT_MAX_REQUEST_BYTES
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Args> {
        parse_args(arguments.iter().map(|argument| (*argument).to_owned()))
    }

    #[test]
    fn defaults_serve_on_stdio() {
        let args = parse(&[]).unwrap();
        assert_eq!(args.mode, Mode::Serve);
        assert_eq!(args.timeout_seconds, DEFAULT_TIMEOUT_SECONDS);
        assert_eq!(args.max_request_bytes, mcp::DEFAULT_MAX_REQUEST_BYTES);
        assert_eq!(args.out_dir, OutputDir::Private);
    }

    #[test]
    fn mode_flags_are_exclusive_enough() {
        assert_eq!(parse(&["--selftest"]).unwrap().mode, Mode::Selftest);
        assert_eq!(parse(&["--help"]).unwrap().mode, Mode::Help);
        assert_eq!(parse(&["-h"]).unwrap().mode, Mode::Help);
        assert_eq!(parse(&["--version"]).unwrap().mode, Mode::Version);
        assert_eq!(parse(&["-V"]).unwrap().mode, Mode::Version);
    }

    #[test]
    fn operator_limits_are_bounded() {
        assert!(parse(&["--timeout-seconds", "0"]).is_err());
        assert!(parse(&["--timeout-seconds", "121"]).is_err());
        assert!(parse(&["--timeout-seconds", "60"]).is_ok());
        assert!(parse(&["--max-request-bytes", "12"]).is_err());
        assert!(parse(&["--max-request-bytes", "2048"]).is_ok());
        assert!(parse(&["--out-dir"]).is_err());
        assert_eq!(
            parse(&["--out-dir", "/tmp/evidence"]).unwrap().out_dir,
            OutputDir::Exact(PathBuf::from("/tmp/evidence"))
        );
        assert!(parse(&["--nope"]).is_err());
    }
}
