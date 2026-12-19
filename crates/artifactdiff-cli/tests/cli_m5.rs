use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;
use tar::{Builder as TarBuilder, Header as TarHeader};
use tempfile::tempdir;

fn run_args(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_artifactdiff"))
        .args(args)
        .output()
        .expect("failed to execute artifactdiff")
}

fn build_targz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar_buf = Vec::new();
    {
        let mut tb = TarBuilder::new(&mut tar_buf);
        for &(name, data) in entries {
            let mut hdr = TarHeader::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_mtime(0);
            hdr.set_cksum();
            tb.append_data(&mut hdr, name, data).unwrap();
        }
        tb.finish().unwrap();
    }
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&tar_buf).unwrap();
    enc.finish().unwrap()
}

fn find_cached_json_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            find_cached_json_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("json") {
            out.push(path);
        }
    }
}

#[test]
fn persistent_cache_cold_warm_equivalent_and_hits() {
    let dir = tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let a = dir.path().join("a.tar.gz");
    let b = dir.path().join("b.tar.gz");
    fs::write(&a, build_targz(&[("msg.txt", b"hello\nold\n")])).unwrap();
    fs::write(&b, build_targz(&[("msg.txt", b"hello\nnew\n")])).unwrap();

    // Cold run without stats.
    let cold = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache",
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(cold.status.code(), Some(1));

    // Warm run without stats must be byte-for-byte identical.
    let warm = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache",
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(warm.status.code(), Some(1));
    assert_eq!(cold.stdout, warm.stdout);

    // Warm run with stats reports cache hit.
    let warm_stats = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache",
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(warm_stats.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&warm_stats.stdout).unwrap();
    assert!(json["stats"]["cache_hits"].as_u64().unwrap() >= 1);

    // --no-cache overrides --cache and --cache-dir.
    let no_cache = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache",
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--no-cache",
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(no_cache.status.code(), Some(1));
    let jnc: Value = serde_json::from_slice(&no_cache.stdout).unwrap();
    assert_eq!(jnc["stats"]["cache_hits"].as_u64().unwrap(), 0);
}

#[test]
fn persistent_cache_invalidates_on_options_and_reversed_inputs() {
    let dir = tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    fs::write(&a, b"left-line\n").unwrap();
    fs::write(&b, b"right-line\n").unwrap();

    // Populate with full text diff.
    let full = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(full.status.code(), Some(1));

    // --shallow must miss and return raw-only ByteSummary (no TextHunk).
    let shallow = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--shallow",
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(shallow.status.code(), Some(1));
    let jsh: Value = serde_json::from_slice(&shallow.stdout).unwrap();
    assert_eq!(jsh["stats"]["cache_hits"].as_u64().unwrap(), 0);
    assert!(!jsh["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "text_hunk"));

    // Reversed (B, A) must miss and show right-line deleted.
    let rev = run_args(&[
        b.to_str().unwrap(),
        a.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(rev.status.code(), Some(1));
    let jrev: Value = serde_json::from_slice(&rev.stdout).unwrap();
    assert_eq!(jrev["stats"]["cache_hits"].as_u64().unwrap(), 0);
    let hunk = jrev["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["type"] == "text_hunk")
        .unwrap();
    assert_eq!(hunk["lines"][0]["tag"], "delete");
    assert_eq!(hunk["lines"][0]["content"], "right-line\n");
}

#[test]
fn incomplete_results_are_never_persisted_and_corruption_recovers() {
    let dir = tempdir().unwrap();
    let cache_dir = dir.path().join("cache");
    let a = dir.path().join("a.tar.gz");
    let b = dir.path().join("b.tar.gz");
    fs::write(&a, build_targz(&[("file.txt", b"one\n")])).unwrap();
    fs::write(&b, build_targz(&[("file.txt", b"two\n")])).unwrap();

    // Depth-limited run returns Incomplete (exit 3) and must not pollute cache.
    let inc = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--max-depth",
        "1",
    ]);
    assert_eq!(inc.status.code(), Some(3));
    let mut files = Vec::new();
    find_cached_json_files(&cache_dir, &mut files);
    assert!(files.is_empty(), "incomplete result was cached: {files:?}");

    // Complete run populates cache.
    let ok = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--max-depth",
        "10",
    ]);
    assert_eq!(ok.status.code(), Some(1));
    files.clear();
    find_cached_json_files(&cache_dir, &mut files);
    assert!(!files.is_empty());

    // Corrupt every cached JSON file on disk.
    for path in &files {
        fs::write(path, b"corrupted-garbage-not-json").unwrap();
    }

    // Next run treats corruption as harmless miss, exits 1 complete, and repairs cache.
    let recovered = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(recovered.status.code(), Some(1));
    let jrec: Value = serde_json::from_slice(&recovered.stdout).unwrap();
    assert_eq!(jrec["complete"], true);
    assert_eq!(jrec["stats"]["cache_hits"].as_u64().unwrap(), 0);
}

#[test]
fn html_report_escapes_untrusted_content_and_has_no_scripts() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.txt");
    let b = dir.path().join("b.txt");
    let html_path = dir.path().join("report.html");
    fs::write(&a, b"safe\n").unwrap();
    fs::write(&b, b"<script>alert(1)</script>\n").unwrap();

    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--html",
        html_path.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(1));

    let html = fs::read_to_string(&html_path).unwrap();
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("http://"));
    assert!(!html.contains("https://"));
    assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
}
