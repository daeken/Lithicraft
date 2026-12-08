//! Command-line entry point: parse operator options, run the acceptance, print
//! one JSON report on stdout and a short human summary on stderr.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use lithicraft_mcp_acceptance::run::{self, Options};

const DEFAULT_TIMEOUT_SECONDS: u64 = 120;
const DEFAULT_GRACE_SECONDS: u64 = 15;
const DEFAULT_BUDGET_SECONDS: u64 = 300;
const MAX_TIMEOUT_SECONDS: u64 = 600;
const MAX_BUDGET_SECONDS: u64 = 3600;

const USAGE: &str = "\
usage: lithicraft-mcp-acceptance [options]

Launches the local Lithicraft MCP server twice, drives both processes over
stdio with public MCP JSON-RPC only, and prints one machine-readable JSON
report on stdout. The run is synthetic: it covers the fixed render fixture, the
per-host session lifecycle and controller independence. It is not a Bedrock,
network or multi-player test.

options:
  --server <path>          local server executable; launched directly, never
                           fetched, and a URL is refused
                           (default: <this crate>/../lithicraft-mcp/target/debug/lithicraft-mcp)
  --out-dir <path>         parent for this run's fresh evidence tree
                           (default: a fresh private directory under the temp directory)
  --timeout-seconds <n>    per-request response deadline, 1..=600 (default 120)
  --grace-seconds <n>      how long a host may take to exit after stdin closes,
                           1..=120 (default 15)
  --run-seconds <n>        total wall-clock budget for the whole run, 1..=3600
                           (default 300); every wait is clamped to what is left
  --help                   print this text

Each host gets its own fresh directory inside the run directory, and saved PNGs
are read back only when they are regular, non-symlink children of that
directory and no larger than the inline image.

exit status: 0 all checks passed, 1 a check or the run failed, 2 usage error.
The JSON report is the evidence; PNGs stay in the reported out_dir.
";

fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1).collect()) {
        Ok(None) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Some(options)) => execute(&options),
        Err(message) => {
            eprintln!("lithicraft-mcp-acceptance: {message}");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn execute(options: &Options) -> ExitCode {
    let report = run::run(options);
    match serde_json::to_string(&report.to_json()) {
        Ok(document) => println!("{document}"),
        Err(error) => {
            eprintln!("lithicraft-mcp-acceptance: could not encode the report: {error}");
            return ExitCode::from(1);
        }
    }

    eprintln!(
        "lithicraft-mcp-acceptance: {} synthetic two-controller run",
        if report
            .server_name
            .as_deref()
            .is_some_and(|name| name.contains("fake"))
        {
            "test-double"
        } else {
            "server"
        }
    );
    for check in &report.checks {
        eprintln!(
            "  {} {}",
            if check.ok { "pass" } else { "FAIL" },
            check.name
        );
        if !check.ok {
            eprintln!("       {}", check.detail);
        }
    }
    if let Some(error) = &report.error {
        eprintln!("  ERROR {error}");
    }
    eprintln!(
        "{} in {} ms: {} checks, {} frames; JSON on stdout; PNGs in {}",
        if report.ok() { "PASS" } else { "FAIL" },
        report.duration_ms,
        report.checks.len(),
        report.frames.len(),
        if report.out_dir.is_empty() {
            "(none)"
        } else {
            &report.out_dir
        }
    );

    if report.ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn parse_args(args: Vec<String>) -> Result<Option<Options>, String> {
    let mut server: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut timeout = Duration::from_secs(DEFAULT_TIMEOUT_SECONDS);
    let mut grace = Duration::from_secs(DEFAULT_GRACE_SECONDS);
    let mut budget = Duration::from_secs(DEFAULT_BUDGET_SECONDS);

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => return Ok(None),
            "--server" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--server needs a path".to_owned())?;
                server = Some(local_executable(value)?);
            }
            "--out-dir" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--out-dir needs a path".to_owned())?;
                out_dir = Some(PathBuf::from(value));
            }
            "--timeout-seconds" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--timeout-seconds needs a number".to_owned())?;
                timeout = seconds("--timeout-seconds", value, 1, MAX_TIMEOUT_SECONDS)?;
            }
            "--grace-seconds" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--grace-seconds needs a number".to_owned())?;
                grace = seconds("--grace-seconds", value, 1, 120)?;
            }
            "--run-seconds" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--run-seconds needs a number".to_owned())?;
                budget = seconds("--run-seconds", value, 1, MAX_BUDGET_SECONDS)?;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
        index += 1;
    }

    Ok(Some(Options {
        server: server.unwrap_or_else(default_server),
        out_dir,
        timeout,
        grace,
        budget,
    }))
}

/// The host is the executable this operator names, launched directly.
///
/// The runner never downloads anything and has no other way to choose a host, so
/// a URL (or anything that is not a path) is a usage error rather than something
/// to resolve later.
fn local_executable(text: &str) -> Result<PathBuf, String> {
    if text.is_empty() {
        return Err("--server needs a local executable path".to_owned());
    }
    if text.contains("://") {
        return Err(format!(
            "--server must be a local executable path, not the URL {text:?}"
        ));
    }
    Ok(PathBuf::from(text))
}

fn seconds(name: &str, text: &str, min: u64, max: u64) -> Result<Duration, String> {
    let value: u64 = text
        .parse()
        .map_err(|_| format!("{name} needs an integer, got {text:?}"))?;
    if !(min..=max).contains(&value) {
        return Err(format!("{name} must be {min}..={max}"));
    }
    Ok(Duration::from_secs(value))
}

fn default_server() -> PathBuf {
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    match crate_dir.parent() {
        Some(tools) => tools.join("lithicraft-mcp/target/debug/lithicraft-mcp"),
        None => crate_dir.join("../lithicraft-mcp/target/debug/lithicraft-mcp"),
    }
}
