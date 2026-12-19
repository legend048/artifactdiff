use std::fs;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::tempdir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_artifactdiff"))
}

fn run_args(args: &[&str]) -> Output {
    bin().args(args).output().expect("failed to execute binary")
}

#[test]
fn identical_files_exit_0_with_valid_json() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.bin");
    let b = dir.path().join("b.bin");
    fs::write(&a, b"same bytes\x00\x01\x02").unwrap();
    fs::write(&b, b"same bytes\x00\x01\x02").unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(0));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["status"], "identical");
    assert_eq!(json["complete"], true);
    assert_eq!(json["has_differences"], false);
    assert!(json.get("stats").is_none());
}

#[test]
fn different_binary_files_exit_1_with_offset_and_hashes() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.bin");
    let b = dir.path().join("b.bin");
    fs::write(&a, b"\x00\x01\x02\x03\x04").unwrap();
    fs::write(&b, b"\x00\x01\x99\x03\x04").unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["status"], "different");
    assert_eq!(json["complete"], true);
    assert_eq!(json["has_differences"], true);
    let summary = &json["root"]["details"][0];
    assert_eq!(summary["type"], "byte_summary");
    assert_eq!(summary["first_diff_offset"], 2);
    assert_eq!(summary["left_size"], 5);
    assert_eq!(summary["right_size"], 5);
    assert_ne!(summary["left_blake3"], summary["right_blake3"]);
}

#[test]
fn different_text_and_crlf_emit_hunks_and_byte_summary() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    fs::write(&a, b"alpha\nbeta\ngamma\n").unwrap();
    fs::write(&b, b"alpha\r\nbeta\r\ngamma\r\n").unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let details = json["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(details.iter().any(|d| d["type"] == "text_hunk"));
}

#[test]
fn empty_file_comparisons() {
    let dir = tempdir().unwrap();
    let e1 = dir.path().join("empty1");
    let e2 = dir.path().join("empty2");
    let nonempty = dir.path().join("nonempty");
    fs::write(&e1, b"").unwrap();
    fs::write(&e2, b"").unwrap();
    fs::write(&nonempty, b"x").unwrap();

    let same = run_args(&[e1.to_str().unwrap(), e2.to_str().unwrap()]);
    assert_eq!(same.status.code(), Some(0));

    let diff = run_args(&[e1.to_str().unwrap(), nonempty.to_str().unwrap()]);
    assert_eq!(diff.status.code(), Some(1));
}

#[test]
fn invalid_utf8_after_probe_falls_back_to_raw() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    let mut left = vec![b'a'; 9000];
    let mut right = left.clone();
    left.push(0xff);
    right.push(0xfe);
    fs::write(&a, left).unwrap();
    fs::write(&b, right).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "invalid_utf8"));
}

#[test]
fn missing_file_exits_2() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("exists");
    let missing = dir.path().join("does-not-exist");
    fs::write(&a, b"data").unwrap();

    let out = run_args(&[a.to_str().unwrap(), missing.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn tiny_memory_limit_exits_3_incomplete() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.bin");
    let b = dir.path().join("b.bin");
    fs::write(&a, b"\x00abc").unwrap();
    fs::write(&b, b"\x00xyz").unwrap();

    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--memory-limit",
        "1KiB",
        "--json",
        "-",
    ]);
    assert_eq!(out.status.code(), Some(3));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["status"], "incomplete");
    assert_eq!(json["complete"], false);
}

#[test]
fn tiny_report_limit_exits_3_incomplete() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.bin");
    let b = dir.path().join("b.bin");
    fs::write(&a, b"\x00\x01").unwrap();
    fs::write(&b, b"\x00\x02").unwrap();

    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--max-report-size",
        "64B",
        "--json",
        "-",
    ]);
    assert_eq!(out.status.code(), Some(3));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["status"], "incomplete");
    assert_eq!(json["complete"], false);
}

#[test]
fn shallow_disables_text_hunks() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    fs::write(&a, b"hello\n").unwrap();
    fs::write(&b, b"world\n").unwrap();

    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--shallow",
        "--json",
        "-",
    ]);
    assert_eq!(out.status.code(), Some(1));

    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let details = json["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(!details.iter().any(|d| d["type"] == "text_hunk"));
}

#[test]
fn deterministic_json_without_stats() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    fs::write(&a, b"one\ntwo\nthree\n").unwrap();
    fs::write(&b, b"one\nTWO\nthree\n").unwrap();

    let run1 = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    let run2 = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(run1.status.code(), Some(1));
    assert_eq!(run2.status.code(), Some(1));
    assert_eq!(run1.stdout, run2.stdout);
}

#[test]
fn terminal_output_escapes_ansi_sequences() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    fs::write(&a, b"plain\n").unwrap();
    fs::write(&b, b"\x1b[31mcolored\x1b[0m\n").unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains('\x1b'));
    assert!(stdout.contains("\\x1b[31m"));
}

#[test]
fn json_file_output_writes_file_and_stats_when_requested() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    let report_path = dir.path().join("report.json");
    fs::write(&a, b"abc\n").unwrap();
    fs::write(&b, b"def\n").unwrap();

    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--json",
        report_path.to_str().unwrap(),
        "--stats",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let content = fs::read_to_string(&report_path).unwrap();
    let json: Value = serde_json::from_str(&content).unwrap();
    assert!(json.get("stats").is_some());
    assert!(json["stats"]["bytes_read"].as_u64().unwrap() > 0);
}
