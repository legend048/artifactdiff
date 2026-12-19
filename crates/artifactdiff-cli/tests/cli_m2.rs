use std::fs;
use std::io::{Cursor, Write};
use std::process::{Command, Output};

use flate2::write::GzEncoder;
use flate2::{Compression, GzBuilder};
use serde_json::Value;
use tar::{Builder as TarBuilder, EntryType, Header as TarHeader};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::{DateTime, ZipWriter};

fn run_args(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_artifactdiff"))
        .args(args)
        .output()
        .expect("failed to execute artifactdiff")
}

type ZipSpec<'a> = (&'a str, &'a [u8], Option<u32>, Option<DateTime>);

fn build_zip(entries: &[ZipSpec<'_>]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        for &(name, data, mode, mtime) in entries {
            let mut opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            if let Some(m) = mode {
                opts = opts.unix_permissions(m);
            }
            if let Some(dt) = mtime {
                opts = opts.last_modified_time(dt);
            }
            writer.start_file(name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn build_tar(entries: &[(&str, &[u8], u32, u64)]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut builder = TarBuilder::new(&mut buf);
        for &(name, data, mode, mtime) in entries {
            let mut header = TarHeader::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(mode);
            header.set_mtime(mtime);
            header.set_uid(1000);
            header.set_gid(1000);
            header.set_cksum();
            builder.append_data(&mut header, name, data).unwrap();
        }
        builder.finish().unwrap();
    }
    buf
}

fn build_tar_with_symlink(name: &str, target: &str) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut builder = TarBuilder::new(&mut buf);
        let mut header = TarHeader::new_gnu();
        header.set_entry_type(EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        header.set_mtime(0);
        header.set_cksum();
        builder.append_link(&mut header, name, target).unwrap();
        builder.finish().unwrap();
    }
    buf
}

fn build_gz(data: &[u8], filename: Option<&str>, mtime: u32, level: Compression) -> Vec<u8> {
    let mut builder = GzBuilder::new().mtime(mtime);
    if let Some(name) = filename {
        builder = builder.filename(name);
    }
    let mut encoder = builder.write(Vec::new(), level);
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn collect_paths(node: &Value, out: &mut Vec<(String, String)>) {
    let path = node["path"]["segments"]
        .as_array()
        .map(|segs| {
            segs.iter()
                .map(|s| {
                    let bytes: Vec<u8> = s["raw"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_u64().unwrap() as u8)
                        .collect();
                    let occ = s["occurrence"].as_u64().unwrap();
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    if occ > 0 {
                        format!("{text}#{occ}")
                    } else {
                        text
                    }
                })
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    let kind = node["kind"].as_str().unwrap_or_default().to_string();
    out.push((path, kind));
    if let Some(children) = node["children"].as_array() {
        for c in children {
            collect_paths(c, out);
        }
    }
}

#[test]
fn directory_comparison_reports_nested_changes() {
    let dir = tempdir().unwrap();
    let left = dir.path().join("left");
    let right = dir.path().join("right");
    fs::create_dir_all(left.join("sub")).unwrap();
    fs::create_dir_all(right.join("sub")).unwrap();

    fs::write(left.join("same.txt"), b"identical\n").unwrap();
    fs::write(right.join("same.txt"), b"identical\n").unwrap();
    fs::write(left.join("sub/mod.txt"), b"old\n").unwrap();
    fs::write(right.join("sub/mod.txt"), b"new\n").unwrap();
    fs::write(left.join("removed.txt"), b"bye\n").unwrap();
    fs::write(right.join("added.txt"), b"hi\n").unwrap();

    let out = run_args(&[
        left.to_str().unwrap(),
        right.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);

    let mut nodes = Vec::new();
    collect_paths(&json["root"], &mut nodes);
    assert!(nodes.iter().any(|(p, k)| p == "added.txt" && k == "added"));
    assert!(nodes
        .iter()
        .any(|(p, k)| p == "removed.txt" && k == "removed"));
    assert!(nodes
        .iter()
        .any(|(p, k)| p == "sub/mod.txt" && k == "content_changed"));
    assert!(!nodes.iter().any(|(p, _)| p == "same.txt"));
}

#[test]
fn nested_zip_reports_full_logical_path() {
    let dir = tempdir().unwrap();
    let inner_l = build_zip(&[("leaf.txt", b"v1\n", None, None)]);
    let inner_r = build_zip(&[("leaf.txt", b"v2\n", None, None)]);
    let outer_l = build_zip(&[("inner.zip", &inner_l, None, None)]);
    let outer_r = build_zip(&[("inner.zip", &inner_r, None, None)]);

    let a = dir.path().join("outer_a.zip");
    let b = dir.path().join("outer_b.zip");
    fs::write(&a, outer_l).unwrap();
    fs::write(&b, outer_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);

    let mut nodes = Vec::new();
    collect_paths(&json["root"], &mut nodes);
    assert!(nodes
        .iter()
        .any(|(p, k)| p == "inner.zip/leaf.txt" && k == "content_changed"));
}

fn replace_all_bytes(buf: &mut [u8], from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let len = from.len();
    let mut i = 0;
    while i + len <= buf.len() {
        if &buf[i..i + len] == from {
            buf[i..i + len].copy_from_slice(to);
            i += len;
        } else {
            i += 1;
        }
    }
}

#[test]
fn zip_preserves_duplicates_metadata_and_order() {
    let dir = tempdir().unwrap();
    let dt1 = DateTime::from_date_and_time(2024, 1, 1, 0, 0, 0).unwrap();
    let dt2 = DateTime::from_date_and_time(2025, 1, 1, 0, 0, 0).unwrap();

    // Duplicate entries where the second occurrence changes.
    // ZipWriter forbids duplicate names directly, so patch equal-length names (CRC32 covers data only).
    let mut left_dup = build_zip(&[
        ("du1.txt", b"first\n", Some(0o644), Some(dt1)),
        ("du2.txt", b"second-old\n", Some(0o644), Some(dt1)),
    ]);
    let mut right_dup = build_zip(&[
        ("du1.txt", b"first\n", Some(0o644), Some(dt1)),
        ("du2.txt", b"second-new\n", Some(0o644), Some(dt1)),
    ]);
    replace_all_bytes(&mut left_dup, b"du1.txt", b"dup.txt");
    replace_all_bytes(&mut left_dup, b"du2.txt", b"dup.txt");
    replace_all_bytes(&mut right_dup, b"du1.txt", b"dup.txt");
    replace_all_bytes(&mut right_dup, b"du2.txt", b"dup.txt");
    let a = dir.path().join("dup_a.zip");
    let b = dir.path().join("dup_b.zip");
    fs::write(&a, left_dup).unwrap();
    fs::write(&b, right_dup).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(3));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], false);
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "duplicate_zip_entries"));
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));

    // Metadata-only change on an identical nested archive skips deeper parsing.
    let malformed_nested = b"PK\x03\x04not-a-valid-zip";
    let meta_l = build_zip(&[("nested.bin", malformed_nested, Some(0o644), Some(dt1))]);
    let meta_r = build_zip(&[("nested.bin", malformed_nested, Some(0o755), Some(dt2))]);
    let ma = dir.path().join("meta_a.zip");
    let mb = dir.path().join("meta_b.zip");
    fs::write(&ma, meta_l).unwrap();
    fs::write(&mb, meta_r).unwrap();

    let out_meta = run_args(&[ma.to_str().unwrap(), mb.to_str().unwrap(), "--json", "-"]);
    // Must stay complete (code 1), NOT incomplete (code 3), because identical content skips parsing!
    assert_eq!(out_meta.status.code(), Some(1));
    let jmeta: Value = serde_json::from_slice(&out_meta.stdout).unwrap();
    assert_eq!(jmeta["complete"], true);
    let mut mnodes = Vec::new();
    collect_paths(&jmeta["root"], &mut mnodes);
    assert!(mnodes
        .iter()
        .any(|(p, k)| p == "nested.bin" && k == "metadata_changed"));

    // Member order change detected.
    let ord_l = build_zip(&[("a.txt", b"1", None, None), ("b.txt", b"2", None, None)]);
    let ord_r = build_zip(&[("b.txt", b"2", None, None), ("a.txt", b"1", None, None)]);
    let oa = dir.path().join("ord_a.zip");
    let ob = dir.path().join("ord_b.zip");
    fs::write(&oa, ord_l).unwrap();
    fs::write(&ob, ord_r).unwrap();
    let out_ord = run_args(&[oa.to_str().unwrap(), ob.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_ord.status.code(), Some(1));
    let jord: Value = serde_json::from_slice(&out_ord.stdout).unwrap();
    assert_eq!(jord["root"]["kind"], "structure_changed");
    assert!(jord["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["field"] == "zip.member_order"));
}

#[test]
fn zip_traversal_names_never_extract_to_host() {
    let dir = tempdir().unwrap();
    let work = dir.path().join("work");
    fs::create_dir_all(&work).unwrap();
    let escaped_target = dir.path().join("escaped.txt");

    let left = build_zip(&[("../../escaped.txt", b"one\n", None, None)]);
    let right = build_zip(&[("../../escaped.txt", b"two\n", None, None)]);
    let a = work.join("a.zip");
    let b = work.join("b.zip");
    fs::write(&a, left).unwrap();
    fs::write(&b, right).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_artifactdiff"))
        .current_dir(&work)
        .args([a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!escaped_target.exists());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut nodes = Vec::new();
    collect_paths(&json["root"], &mut nodes);
    assert!(nodes
        .iter()
        .any(|(p, k)| p == "../../escaped.txt" && k == "content_changed"));
}

#[test]
fn tar_reordering_symlinks_and_nested_targz() {
    let dir = tempdir().unwrap();

    // Reordered TAR entries with identical content report order change, not add/remove.
    let tar_l = build_tar(&[
        ("a.txt", b"alpha\n", 0o644, 1),
        ("b.txt", b"beta\n", 0o644, 1),
    ]);
    let tar_r = build_tar(&[
        ("b.txt", b"beta\n", 0o644, 1),
        ("a.txt", b"alpha\n", 0o644, 1),
    ]);
    let ta = dir.path().join("a.tar");
    let tb = dir.path().join("b.tar");
    fs::write(&ta, &tar_l).unwrap();
    fs::write(&tb, &tar_r).unwrap();

    let out = run_args(&[ta.to_str().unwrap(), tb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["root"]["kind"], "structure_changed");
    assert!(json["root"]["children"].as_array().unwrap().is_empty());
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["field"] == "tar.member_order"));

    // TAR symlink targets compared as data.
    let sl_l = build_tar_with_symlink("link", "/target/one");
    let sl_r = build_tar_with_symlink("link", "/target/two");
    let sa = dir.path().join("sym_a.tar");
    let sb = dir.path().join("sym_b.tar");
    fs::write(&sa, sl_l).unwrap();
    fs::write(&sb, sl_r).unwrap();
    let out_sym = run_args(&[sa.to_str().unwrap(), sb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_sym.status.code(), Some(1));
    let jsym: Value = serde_json::from_slice(&out_sym.stdout).unwrap();
    let sym_child = &jsym["root"]["children"][0];
    assert_eq!(sym_child["kind"], "content_changed");
    assert!(sym_child["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["field"] == "symlink_target"));

    // Nested .tar.gz leaf diff reports full logical path.
    let tgz_l = build_gz(
        &build_tar(&[("dir/leaf.txt", b"old\n", 0o644, 1)]),
        Some("archive.tar"),
        1,
        Compression::default(),
    );
    let tgz_r = build_gz(
        &build_tar(&[("dir/leaf.txt", b"new\n", 0o644, 1)]),
        Some("archive.tar"),
        1,
        Compression::default(),
    );
    let ga = dir.path().join("a.tar.gz");
    let gb = dir.path().join("b.tar.gz");
    fs::write(&ga, tgz_l).unwrap();
    fs::write(&gb, tgz_r).unwrap();
    let out_tgz = run_args(&[ga.to_str().unwrap(), gb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_tgz.status.code(), Some(1));
    let jtgz: Value = serde_json::from_slice(&out_tgz.stdout).unwrap();
    let mut nodes = Vec::new();
    collect_paths(&jtgz["root"], &mut nodes);
    assert!(nodes
        .iter()
        .any(|(p, k)| p == "<gzip-payload>/dir/leaf.txt" && k == "content_changed"));

    // Duplicate TAR entries are preserved sequentially; only the changed occurrence is reported.
    let dup_tar_l = build_tar(&[
        ("dup.txt", b"first\n", 0o644, 1),
        ("dup.txt", b"second-old\n", 0o644, 1),
    ]);
    let dup_tar_r = build_tar(&[
        ("dup.txt", b"first\n", 0o644, 1),
        ("dup.txt", b"second-new\n", 0o644, 1),
    ]);
    let dta = dir.path().join("dup_a.tar");
    let dtb = dir.path().join("dup_b.tar");
    fs::write(&dta, dup_tar_l).unwrap();
    fs::write(&dtb, dup_tar_r).unwrap();
    let out_dup_tar = run_args(&[dta.to_str().unwrap(), dtb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_dup_tar.status.code(), Some(1));
    let jdt: Value = serde_json::from_slice(&out_dup_tar.stdout).unwrap();
    assert_eq!(jdt["complete"], true);
    let mut dup_nodes = Vec::new();
    collect_paths(&jdt["root"], &mut dup_nodes);
    assert!(dup_nodes
        .iter()
        .any(|(p, k)| p == "dup.txt#1" && k == "content_changed"));
    assert!(!dup_nodes.iter().any(|(p, _)| p == "dup.txt"));
}

#[test]
fn gzip_residual_raw_difference_preserved_when_decompressed_match() {
    let dir = tempdir().unwrap();
    let payload = b"repeated text repeated text repeated text repeated text\n".repeat(64);
    let fast = build_gz(&payload, Some("same.txt"), 100, Compression::fast());
    let best = build_gz(&payload, Some("same.txt"), 100, Compression::best());
    assert_ne!(fast, best);

    let a = dir.path().join("fast.gz");
    let b = dir.path().join("best.gz");
    fs::write(&a, fast).unwrap();
    fs::write(&b, best).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["has_differences"], true);
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "identical_decompressed_content"));
}

#[test]
fn malformed_archives_exit_3_incomplete_with_raw_summary() {
    let dir = tempdir().unwrap();

    // Malformed ZIP
    let za = dir.path().join("bad_a.zip");
    let zb = dir.path().join("bad_b.zip");
    fs::write(&za, b"PK\x03\x04truncated-1").unwrap();
    fs::write(&zb, b"PK\x03\x04truncated-2").unwrap();
    let out_z = run_args(&[za.to_str().unwrap(), zb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_z.status.code(), Some(3));
    let jz: Value = serde_json::from_slice(&out_z.stdout).unwrap();
    assert!(jz["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_zip"));
    assert!(jz["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));

    // Malformed GZIP
    let ga = dir.path().join("bad_a.gz");
    let gb = dir.path().join("bad_b.gz");
    fs::write(&ga, b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03corrupt1").unwrap();
    fs::write(&gb, b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03corrupt2").unwrap();
    let out_g = run_args(&[ga.to_str().unwrap(), gb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_g.status.code(), Some(3));
    let jg: Value = serde_json::from_slice(&out_g.stdout).unwrap();
    assert!(jg["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_gzip"));

    // Malformed TAR (valid magic & checksum, truncated entry body)
    let mut tar_a = build_tar(&[("big.bin", &vec![b'a'; 2048], 0o644, 0)]);
    let mut tar_b = build_tar(&[("big.bin", &vec![b'b'; 2048], 0o644, 0)]);
    tar_a.truncate(700);
    tar_b.truncate(700);
    let ta = dir.path().join("bad_a.tar");
    let tb = dir.path().join("bad_b.tar");
    fs::write(&ta, tar_a).unwrap();
    fs::write(&tb, tar_b).unwrap();
    let out_t = run_args(&[ta.to_str().unwrap(), tb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_t.status.code(), Some(3));
    let jt: Value = serde_json::from_slice(&out_t.stdout).unwrap();
    assert!(jt["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_tar"));
}

#[test]
fn archive_resource_limits_exit_3_incomplete() {
    let dir = tempdir().unwrap();

    // Expanded bytes limit on compressible gzip.
    let big = vec![b'A'; 64 * 1024];
    let mut enc_a = GzEncoder::new(Vec::new(), Compression::best());
    enc_a.write_all(&big).unwrap();
    let gz_a = enc_a.finish().unwrap();
    let mut big_b = big.clone();
    big_b[0] = b'B';
    let mut enc_b = GzEncoder::new(Vec::new(), Compression::best());
    enc_b.write_all(&big_b).unwrap();
    let gz_b = enc_b.finish().unwrap();
    let ga = dir.path().join("bomb_a.gz");
    let gb = dir.path().join("bomb_b.gz");
    fs::write(&ga, gz_a).unwrap();
    fs::write(&gb, gz_b).unwrap();

    let out_exp = run_args(&[
        ga.to_str().unwrap(),
        gb.to_str().unwrap(),
        "--max-expanded-size",
        "1KiB",
        "--json",
        "-",
    ]);
    assert_eq!(out_exp.status.code(), Some(3));
    let jexp: Value = serde_json::from_slice(&out_exp.stdout).unwrap();
    assert!(jexp["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["resource"] == "expanded_bytes"));

    // Depth limit on nested ZIP.
    let inner_l = build_zip(&[("leaf.txt", b"1\n", None, None)]);
    let inner_r = build_zip(&[("leaf.txt", b"2\n", None, None)]);
    let outer_l = build_zip(&[("inner.zip", &inner_l, None, None)]);
    let outer_r = build_zip(&[("inner.zip", &inner_r, None, None)]);
    let oa = dir.path().join("d_a.zip");
    let ob = dir.path().join("d_b.zip");
    fs::write(&oa, outer_l).unwrap();
    fs::write(&ob, outer_r).unwrap();
    let out_depth = run_args(&[
        oa.to_str().unwrap(),
        ob.to_str().unwrap(),
        "--max-depth",
        "1",
        "--json",
        "-",
    ]);
    assert_eq!(out_depth.status.code(), Some(3));
    let jdepth: Value = serde_json::from_slice(&out_depth.stdout).unwrap();
    assert_eq!(jdepth["complete"], false);

    // Entries limit.
    let many_l = build_zip(&[
        ("1", b"a", None, None),
        ("2", b"b", None, None),
        ("3", b"c", None, None),
    ]);
    let many_r = build_zip(&[
        ("1", b"a", None, None),
        ("2", b"b", None, None),
        ("3", b"d", None, None),
    ]);
    let ea = dir.path().join("e_a.zip");
    let eb = dir.path().join("e_b.zip");
    fs::write(&ea, many_l).unwrap();
    fs::write(&eb, many_r).unwrap();
    let out_ent = run_args(&[
        ea.to_str().unwrap(),
        eb.to_str().unwrap(),
        "--max-entries",
        "2",
        "--json",
        "-",
    ]);
    assert_eq!(out_ent.status.code(), Some(3));
    let jent: Value = serde_json::from_slice(&out_ent.stdout).unwrap();
    assert!(jent["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["resource"] == "entries"));

    // Temp storage limit during spooling (memory capped below payload size so spool spills).
    let out_tmp = run_args(&[
        ga.to_str().unwrap(),
        gb.to_str().unwrap(),
        "--memory-limit",
        "16KiB",
        "--max-temp-size",
        "1KiB",
        "--json",
        "-",
    ]);
    assert_eq!(out_tmp.status.code(), Some(3));
    let jtmp: Value = serde_json::from_slice(&out_tmp.stdout).unwrap();
    assert!(jtmp["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["resource"] == "temp_storage"));
}
