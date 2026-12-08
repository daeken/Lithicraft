//! End-to-end tests of the acceptance runner itself.
//!
//! These spawn the runner binary against the labelled test double (two real
//! processes, real stdio, real JSON-RPC), so they cover framing, verification and
//! failure reporting without a GPU. They say nothing about the real server; the
//! real-run evidence is recorded in README.md.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

const RUNNER: &str = env!("CARGO_BIN_EXE_lithicraft-mcp-acceptance");
const DOUBLE: &str = env!("CARGO_BIN_EXE_fake-mcp-server");

struct Outcome {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    elapsed: Duration,
}

fn run(
    label: &str,
    server: &str,
    extra_args: &[&str],
    fault: Option<&str>,
) -> (Outcome, Option<Value>) {
    let out_dir = std::env::temp_dir().join(format!(
        "lithicraft-acceptance-test-{}-{label}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&out_dir);

    let mut command = Command::new(RUNNER);
    command
        .arg("--server")
        .arg(server)
        .arg("--out-dir")
        .arg(&out_dir)
        .args(extra_args);
    if let Some(fault) = fault {
        command.env("LITHICRAFT_MCP_ACCEPTANCE_FAULT", fault);
    }
    let started = Instant::now();
    let output = command.output().expect("run the acceptance binary");
    let elapsed = started.elapsed();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let outcome = Outcome {
        code: output.status.code(),
        stdout,
        stderr,
        elapsed,
    };

    let report = if outcome.stdout.trim().is_empty() {
        None
    } else {
        Some(
            serde_json::from_str(outcome.stdout.trim()).unwrap_or_else(|error| {
                panic!(
                    "stdout is not one JSON document ({error}): {}",
                    outcome.stdout
                )
            }),
        )
    };
    let _ = fs::remove_dir_all(&out_dir);
    (outcome, report)
}

fn check<'a>(report: &'a Value, name: &str) -> &'a Value {
    report
        .get("checks")
        .and_then(Value::as_array)
        .expect("checks array")
        .iter()
        .find(|check| check.get("name").and_then(Value::as_str) == Some(name))
        .unwrap_or_else(|| panic!("no check named {name}"))
}

fn is_ok(check: &Value) -> bool {
    check.get("ok").and_then(Value::as_bool).unwrap_or(false)
}

#[test]
fn passes_against_two_real_test_double_processes() {
    let (outcome, report) = run("pass", DOUBLE, &[], None);
    assert_eq!(outcome.code, Some(0), "stderr:\n{}", outcome.stderr);
    let report = report.expect("a JSON report");
    assert_eq!(
        report.get("schema").and_then(Value::as_str),
        Some("lithicraft.mcp-acceptance/2")
    );
    assert_eq!(
        report.get("label").and_then(Value::as_str),
        Some("synthetic")
    );
    assert_eq!(report.get("ok").and_then(Value::as_bool), Some(true));
    assert_eq!(report.get("error"), Some(&Value::Null));
    assert_eq!(report.get("failures"), Some(&Value::Array(Vec::new())));

    let controllers = report
        .get("controllers")
        .and_then(Value::as_array)
        .expect("controllers");
    assert_eq!(controllers.len(), 2);
    assert_ne!(
        controllers[0].get("launch_id"),
        controllers[1].get("launch_id")
    );
    assert_ne!(
        controllers[0].get("session_id"),
        controllers[1].get("session_id")
    );

    // Each host was given its own fresh directory inside the run directory.
    let run_dir = report
        .get("out_dir")
        .and_then(Value::as_str)
        .expect("out_dir");
    let a_dir = controllers[0]
        .get("out_dir")
        .and_then(Value::as_str)
        .expect("A out_dir");
    let b_dir = controllers[1]
        .get("out_dir")
        .and_then(Value::as_str)
        .expect("B out_dir");
    let a2_dir = controllers[0]
        .get("relaunch_out_dir")
        .and_then(Value::as_str)
        .expect("A relaunch dir");
    for dir in [a_dir, b_dir, a2_dir] {
        assert!(dir.starts_with(run_dir), "{dir} is outside {run_dir}");
    }
    assert_ne!(a_dir, b_dir);
    assert_ne!(a_dir, a2_dir);
    assert_ne!(b_dir, a2_dir);

    let frames = report
        .get("frames")
        .and_then(Value::as_array)
        .expect("frames");
    assert_eq!(frames.len(), 7, "one frame per scripted render");
    assert!(
        frames
            .iter()
            .all(|frame| frame.get("verified").and_then(Value::as_bool) == Some(true)),
        "every frame was verified independently"
    );
    for frame in frames {
        let path = frame
            .get("saved_path")
            .and_then(Value::as_str)
            .expect("saved path");
        assert!(path.contains("render-fake-session-"), "{path}");
        assert!(path.starts_with(run_dir), "{path} is outside {run_dir}");
    }

    for name in [
        "two_hosts_launched",
        "handshake_and_ping",
        "tools_listed",
        "sessions_opened",
        "state_is_read_only",
        "default_frames_agree",
        "inputs_change_frames",
        "hosts_independent",
        "close_is_explicit",
        "survives_peer_kill",
        "relaunch_is_fresh",
        "clean_exit_on_eof",
        "frames_verified",
        "within_run_budget",
    ] {
        assert!(is_ok(check(&report, name)), "check {name} failed: {report}");
    }
    assert_eq!(
        report.get("checks").and_then(Value::as_array).map(Vec::len),
        Some(14),
        "the report carries the documented checks"
    );
}

#[test]
fn fails_when_the_reported_digest_disagrees_with_the_inline_image() {
    let (outcome, report) = run("bad-digest", DOUBLE, &[], Some("bad-digest"));
    assert_eq!(outcome.code, Some(1), "stderr:\n{}", outcome.stderr);
    let report = report.expect("a JSON report");
    assert_eq!(report.get("ok").and_then(Value::as_bool), Some(false));
    assert_eq!(
        report.get("error"),
        Some(&Value::Null),
        "a check failure, not a crash"
    );
    assert!(!is_ok(check(&report, "frames_verified")));
    let failures = report
        .get("failures")
        .and_then(Value::as_array)
        .expect("failures");
    assert_eq!(
        failures.len(),
        1,
        "only the digest check should fail: {report}"
    );
    assert!(outcome.stderr.contains("FAIL frames_verified"));
}

#[test]
fn fails_when_both_hosts_share_ids() {
    let (outcome, report) = run("duplicate-ids", DOUBLE, &[], Some("duplicate-ids"));
    assert_eq!(outcome.code, Some(1), "stderr:\n{}", outcome.stderr);
    let report = report.expect("a JSON report");
    let names: Vec<&str> = report
        .get("failures")
        .and_then(Value::as_array)
        .expect("failures")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(names.contains(&"sessions_opened"), "{names:?}");
    assert!(
        check(&report, "sessions_opened")
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .contains("same launch id")
    );
}

#[test]
fn a_stalled_host_ends_the_run_within_its_budget() {
    let (outcome, report) = run("stall", DOUBLE, &["--run-seconds", "1"], Some("stall"));
    assert_eq!(outcome.code, Some(1), "stderr:\n{}", outcome.stderr);
    assert!(
        outcome.elapsed < Duration::from_secs(15),
        "a stalled host must not outlive the run budget: {:?}",
        outcome.elapsed
    );
    let report = report.expect("a JSON report");
    assert_eq!(report.get("budget_ms").and_then(Value::as_u64), Some(1000));
    let error = report
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(error.contains("no response within"), "{error}");
    assert_eq!(report.get("ok").and_then(Value::as_bool), Some(false));
}

#[test]
fn rejects_a_server_url() {
    let (outcome, report) = run("url", "https://example.invalid/lithicraft-mcp", &[], None);
    assert_eq!(outcome.code, Some(2));
    assert!(report.is_none(), "no report for a usage error");
    assert!(outcome.stderr.contains("not the URL"), "{}", outcome.stderr);
}

#[test]
fn rejects_unknown_arguments_without_printing_a_report() {
    let (outcome, report) = run("usage", DOUBLE, &["--bogus"], None);
    assert_eq!(outcome.code, Some(2));
    assert!(report.is_none());
    assert!(outcome.stderr.contains("unknown argument"));
}
