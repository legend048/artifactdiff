use std::fs;
use std::io::Cursor;
use std::process::{Command, Output};

use ar::{Builder as ArBuilder, Header as ArHeader};
use serde_json::Value;
use tar::{Builder as TarBuilder, Header as TarHeader};
use tempfile::tempdir;

fn run_args(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_artifactdiff"))
        .args(args)
        .output()
        .expect("failed to execute artifactdiff")
}

fn build_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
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
    tar_buf
}

fn build_xz(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    lzma_rs::xz_compress(&mut Cursor::new(data), &mut out).unwrap();
    out
}

/// Build a valid RFC 8878 single raw-block Zstandard frame (no C libzstd needed).
fn build_zstd_raw_frame(data: &[u8]) -> Vec<u8> {
    assert!(data.len() < (128 * 1024));
    let mut out = Vec::with_capacity(9 + data.len());
    out.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd]); // magic
    out.push(0x00); // Frame_Header_Descriptor: no dict, no checksum, no single-segment
    out.push(0x10); // Window_Descriptor (256 KiB)
    let block_hdr: u32 = 1 | ((data.len() as u32) << 3); // last_block=1, type=0 (raw)
    let bh_bytes = block_hdr.to_le_bytes();
    out.extend_from_slice(&bh_bytes[..3]);
    out.extend_from_slice(data);
    out
}

fn build_deb(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut builder = ArBuilder::new(&mut buf);
        for &(name, data) in entries {
            let mut hdr = ArHeader::new(name.as_bytes().to_vec(), data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_uid(0);
            hdr.set_gid(0);
            hdr.set_mtime(0);
            builder.append(&hdr, data).unwrap();
        }
    }
    buf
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
                    String::from_utf8_lossy(&bytes).into_owned()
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
fn deb_with_data_tar_xz_recurses_to_leaf() {
    let dir = tempdir().unwrap();
    let tar_l = build_tar(&[("usr/share/doc/readme.txt", b"hello v1\n")]);
    let tar_r = build_tar(&[("usr/share/doc/readme.txt", b"hello v2\n")]);
    let deb_l = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("data.tar.xz", &build_xz(&tar_l)),
    ]);
    let deb_r = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("data.tar.xz", &build_xz(&tar_r)),
    ]);

    let a = dir.path().join("pkg_a.deb");
    let b = dir.path().join("pkg_b.deb");
    fs::write(&a, deb_l).unwrap();
    fs::write(&b, deb_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);

    let mut nodes = Vec::new();
    collect_paths(&json["root"], &mut nodes);
    assert!(
        nodes.iter().any(
            |(p, k)| p == "data.tar.xz/<xz-payload>/usr/share/doc/readme.txt"
                && k == "content_changed"
        ),
        "unexpected nodes: {nodes:?}"
    );
}

#[test]
fn deb_with_data_tar_zst_recurses_to_leaf() {
    let dir = tempdir().unwrap();
    let tar_l = build_tar(&[("usr/bin/hello.txt", b"zstd old\n")]);
    let tar_r = build_tar(&[("usr/bin/hello.txt", b"zstd new\n")]);
    let deb_l = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("data.tar.zst", &build_zstd_raw_frame(&tar_l)),
    ]);
    let deb_r = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("data.tar.zst", &build_zstd_raw_frame(&tar_r)),
    ]);

    let a = dir.path().join("pkg_z_a.deb");
    let b = dir.path().join("pkg_z_b.deb");
    fs::write(&a, deb_l).unwrap();
    fs::write(&b, deb_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);

    let mut nodes = Vec::new();
    collect_paths(&json["root"], &mut nodes);
    assert!(
        nodes.iter().any(
            |(p, k)| p == "data.tar.zst/<zstd-payload>/usr/bin/hello.txt" && k == "content_changed"
        ),
        "unexpected nodes: {nodes:?}"
    );
}

#[test]
fn malformed_xz_and_zstd_exit_3_incomplete_with_raw_summary() {
    let dir = tempdir().unwrap();

    let xa = dir.path().join("bad_a.xz");
    let xb = dir.path().join("bad_b.xz");
    fs::write(&xa, b"\xfd7zXZ\x00corrupt-1").unwrap();
    fs::write(&xb, b"\xfd7zXZ\x00corrupt-2").unwrap();
    let out_x = run_args(&[xa.to_str().unwrap(), xb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_x.status.code(), Some(3));
    let jx: Value = serde_json::from_slice(&out_x.stdout).unwrap();
    assert!(jx["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_xz"));
    assert!(jx["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));

    let za = dir.path().join("bad_a.zst");
    let zb = dir.path().join("bad_b.zst");
    fs::write(&za, b"\x28\xb5\x2f\xfdcorrupt-1").unwrap();
    fs::write(&zb, b"\x28\xb5\x2f\xfdcorrupt-2").unwrap();
    let out_z = run_args(&[za.to_str().unwrap(), zb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_z.status.code(), Some(3));
    let jz: Value = serde_json::from_slice(&out_z.stdout).unwrap();
    assert!(jz["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_zstd"));
    assert!(jz["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));
}

#[test]
fn xz_and_zstd_enforce_max_expanded_size() {
    let dir = tempdir().unwrap();

    let xa = dir.path().join("big_a.xz");
    let xb = dir.path().join("big_b.xz");
    fs::write(&xa, build_xz(&vec![b'A'; 16 * 1024])).unwrap();
    fs::write(&xb, build_xz(&vec![b'B'; 16 * 1024])).unwrap();
    let out_x = run_args(&[
        xa.to_str().unwrap(),
        xb.to_str().unwrap(),
        "--max-expanded-size",
        "1KiB",
        "--json",
        "-",
    ]);
    assert_eq!(out_x.status.code(), Some(3));
    let jx: Value = serde_json::from_slice(&out_x.stdout).unwrap();
    assert!(jx["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["resource"] == "expanded_bytes"));

    let za = dir.path().join("big_a.zst");
    let zb = dir.path().join("big_b.zst");
    fs::write(&za, build_zstd_raw_frame(&vec![b'A'; 16 * 1024])).unwrap();
    fs::write(&zb, build_zstd_raw_frame(&vec![b'B'; 16 * 1024])).unwrap();
    let out_z = run_args(&[
        za.to_str().unwrap(),
        zb.to_str().unwrap(),
        "--max-expanded-size",
        "1KiB",
        "--json",
        "-",
    ]);
    assert_eq!(out_z.status.code(), Some(3));
    let jz: Value = serde_json::from_slice(&out_z.stdout).unwrap();
    assert!(jz["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["resource"] == "expanded_bytes"));
}
