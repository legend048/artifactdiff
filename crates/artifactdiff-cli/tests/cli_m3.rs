use std::fs;
use std::io::{Cursor, Write};
use std::process::{Command, Output};

use serde_json::Value;
use tar::{Builder as TarBuilder, Header as TarHeader};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn run_args(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_artifactdiff"))
        .args(args)
        .output()
        .expect("failed to execute artifactdiff")
}

fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut builder = TarBuilder::new(&mut buf);
        for &(name, data) in entries {
            let mut header = TarHeader::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_uid(1000);
            header.set_gid(1000);
            header.set_cksum();
            builder.append_data(&mut header, name, data).unwrap();
        }
        builder.finish().unwrap();
    }
    buf
}

fn build_nested_zip(depth: usize, leaf_data: &[u8]) -> Vec<u8> {
    let mut payload = leaf_data.to_vec();
    for lvl in (0..depth).rev() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut cursor);
            let name = if lvl == depth - 1 {
                "leaf.txt".to_string()
            } else {
                format!("layer_{lvl}.zip")
            };
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            writer.start_file(name, opts).unwrap();
            writer.write_all(&payload).unwrap();
            writer.finish().unwrap();
        }
        payload = cursor.into_inner();
    }
    payload
}

#[test]
fn canonical_json_matches_across_1_and_8_workers() {
    let dir = tempdir().unwrap();
    let left_dir = dir.path().join("left");
    let right_dir = dir.path().join("right");
    fs::create_dir_all(&left_dir).unwrap();
    fs::create_dir_all(&right_dir).unwrap();

    let mut tar_left_entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut tar_right_entries: Vec<(String, Vec<u8>)> = Vec::new();

    for i in 0..100 {
        let name = format!("file_{i:03}.txt");
        let l = format!("common line\nvalue={i}\n").into_bytes();
        let r = if i % 3 == 0 {
            format!("common line\nvalue={}\n", i + 1000).into_bytes()
        } else {
            l.clone()
        };
        fs::write(left_dir.join(&name), &l).unwrap();
        fs::write(right_dir.join(&name), &r).unwrap();
        tar_left_entries.push((name.clone(), l));
        tar_right_entries.push((name, r));
    }

    // Directory comparison: --threads 1 vs --threads 8.
    let d1 = run_args(&[
        left_dir.to_str().unwrap(),
        right_dir.to_str().unwrap(),
        "--threads",
        "1",
        "--json",
        "-",
    ]);
    let d8 = run_args(&[
        left_dir.to_str().unwrap(),
        right_dir.to_str().unwrap(),
        "--threads",
        "8",
        "--json",
        "-",
    ]);
    assert_eq!(d1.status.code(), Some(1));
    assert_eq!(d8.status.code(), Some(1));
    assert_eq!(d1.stdout, d8.stdout);

    // TAR comparison: --threads 1 vs --threads 8.
    let tl_refs: Vec<(&str, &[u8])> = tar_left_entries
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let tr_refs: Vec<(&str, &[u8])> = tar_right_entries
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let ta = dir.path().join("left.tar");
    let tb = dir.path().join("right.tar");
    fs::write(&ta, build_tar(&tl_refs)).unwrap();
    fs::write(&tb, build_tar(&tr_refs)).unwrap();

    let t1 = run_args(&[
        ta.to_str().unwrap(),
        tb.to_str().unwrap(),
        "--threads",
        "1",
        "--json",
        "-",
    ]);
    let t8 = run_args(&[
        ta.to_str().unwrap(),
        tb.to_str().unwrap(),
        "--threads",
        "8",
        "--json",
        "-",
    ]);
    assert_eq!(t1.status.code(), Some(1));
    assert_eq!(t8.status.code(), Some(1));
    assert_eq!(t1.stdout, t8.stdout);
}

#[test]
fn per_run_dedup_hits_repeated_changed_members_and_preserves_paths() {
    let dir = tempdir().unwrap();
    let left_payload = b"alpha\nold-value\nomega\n";
    let right_payload = b"alpha\nnew-value\nomega\n";

    let mut left_entries = Vec::new();
    let mut right_entries = Vec::new();
    let names: Vec<String> = (0..20).map(|i| format!("copy_{i:02}.txt")).collect();
    for name in &names {
        left_entries.push((name.as_str(), left_payload.as_slice()));
        right_entries.push((name.as_str(), right_payload.as_slice()));
    }

    let a = dir.path().join("dedup_a.tar");
    let b = dir.path().join("dedup_b.tar");
    fs::write(&a, build_tar(&left_entries)).unwrap();
    fs::write(&b, build_tar(&right_entries)).unwrap();

    // Use --threads 1 so sequential execution guarantees all 19 repeats hit the cache.
    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--threads",
        "1",
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["root"]["children"].as_array().unwrap().len(), 20);
    assert!(json["stats"]["cache_hits"].as_u64().unwrap() >= 19);
}

#[test]
fn directional_dedup_does_not_collide_reversed_pairs() {
    let dir = tempdir().unwrap();
    let left = build_tar(&[("forward.txt", b"old\n"), ("reverse.txt", b"new\n")]);
    let right = build_tar(&[("forward.txt", b"new\n"), ("reverse.txt", b"old\n")]);
    let a = dir.path().join("dir_a.tar");
    let b = dir.path().join("dir_b.tar");
    fs::write(&a, left).unwrap();
    fs::write(&b, right).unwrap();

    let out = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--threads",
        "1",
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["stats"]["cache_hits"].as_u64().unwrap(), 0);

    let children = json["root"]["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);

    let forward_hunk = children[0]["details"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["type"] == "text_hunk")
        .unwrap();
    let reverse_hunk = children[1]["details"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["type"] == "text_hunk")
        .unwrap();

    assert_eq!(forward_hunk["lines"][0]["tag"], "delete");
    assert_eq!(forward_hunk["lines"][0]["content"], "old\n");
    assert_eq!(reverse_hunk["lines"][0]["tag"], "delete");
    assert_eq!(reverse_hunk["lines"][0]["content"], "new\n");
}

#[test]
fn deep_nested_zip_and_tiny_budgets_under_8_threads_do_not_deadlock() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("deep_a.zip");
    let b = dir.path().join("deep_b.zip");
    fs::write(&a, build_nested_zip(6, &vec![b'A'; 4096])).unwrap();
    fs::write(&b, build_nested_zip(6, &vec![b'B'; 4096])).unwrap();

    // Depth-limited deep nested ZIP completes cleanly as Incomplete.
    let out_depth = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--threads",
        "8",
        "--max-depth",
        "3",
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(out_depth.status.code(), Some(3));
    let jdepth: Value = serde_json::from_slice(&out_depth.stdout).unwrap();
    assert_eq!(jdepth["complete"], false);

    // Tiny memory and temp limits stay strictly bounded.
    let mem_limit = 16 * 1024u64;
    let temp_limit = 1024u64;
    let out_mem = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--threads",
        "8",
        "--memory-limit",
        "16KiB",
        "--max-temp-size",
        "1KiB",
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(out_mem.status.code(), Some(3));
    let jmem: Value = serde_json::from_slice(&out_mem.stdout).unwrap();
    assert!(jmem["stats"]["peak_memory_bytes"].as_u64().unwrap() <= mem_limit);
    assert!(jmem["stats"]["peak_temp_bytes"].as_u64().unwrap() <= temp_limit);

    // Report size limit under 8 threads exits 3.
    let out_rep = run_args(&[
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--threads",
        "8",
        "--max-report-size",
        "64B",
        "--json",
        "-",
    ]);
    assert_eq!(out_rep.status.code(), Some(3));
}

#[test]
fn zero_threads_exits_2() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    fs::write(&a, b"x").unwrap();
    fs::write(&b, b"x").unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--threads", "0"]);
    assert_eq!(out.status.code(), Some(2));
}
