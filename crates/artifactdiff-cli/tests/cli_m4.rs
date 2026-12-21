use std::fs;
use std::io::Write;
use std::process::{Command, Output};

use ar::{Builder as ArBuilder, Header as ArHeader};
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

struct ElfSpec<'a> {
    text: &'a [u8],
    build_id: &'a [u8],
    symbols: &'a [(&'a str, u64, u64)],
    custom_sections: &'a [(&'a str, &'a [u8])],
    pad_byte: u8,
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

#[allow(clippy::too_many_arguments)]
fn push_shdr(
    buf: &mut Vec<u8>,
    sh_name: u32,
    sh_type: u32,
    sh_flags: u64,
    sh_addr: u64,
    sh_offset: u64,
    sh_size: u64,
    sh_link: u32,
    sh_info: u32,
    sh_addralign: u64,
    sh_entsize: u64,
) {
    push_u32(buf, sh_name);
    push_u32(buf, sh_type);
    push_u64(buf, sh_flags);
    push_u64(buf, sh_addr);
    push_u64(buf, sh_offset);
    push_u64(buf, sh_size);
    push_u32(buf, sh_link);
    push_u32(buf, sh_info);
    push_u64(buf, sh_addralign);
    push_u64(buf, sh_entsize);
}

fn build_elf64(spec: &ElfSpec<'_>) -> Vec<u8> {
    // String table helper.
    fn intern(table: &mut Vec<u8>, s: &str) -> u32 {
        let off = table.len() as u32;
        table.extend_from_slice(s.as_bytes());
        table.push(0);
        off
    }

    let mut shstrtab = vec![0u8];
    let mut strtab = vec![0u8];

    // Section 0: NULL
    // Section 1: .text
    let text_name = intern(&mut shstrtab, ".text");
    // Section 2: .note.gnu.build-id
    let note_name = intern(&mut shstrtab, ".note.gnu.build-id");
    let mut note_data = Vec::new();
    push_u32(&mut note_data, 4); // namesz ("GNU\0")
    push_u32(&mut note_data, spec.build_id.len() as u32); // descsz
    push_u32(&mut note_data, 3); // NT_GNU_BUILD_ID
    note_data.extend_from_slice(b"GNU\0");
    note_data.extend_from_slice(spec.build_id);
    while note_data.len() % 4 != 0 {
        note_data.push(0);
    }

    // Optional custom sections (supports duplicate names).
    let mut custom_meta = Vec::new();
    for &(cname, cdata) in spec.custom_sections {
        custom_meta.push((intern(&mut shstrtab, cname), cdata));
    }

    // Optional .symtab and .strtab.
    let has_symtab = !spec.symbols.is_empty();
    let mut symtab_data = Vec::new();
    let (symtab_name, strtab_name) = if has_symtab {
        let st_name = intern(&mut shstrtab, ".symtab");
        let str_name = intern(&mut shstrtab, ".strtab");
        // Null symbol entry (24 bytes).
        symtab_data.resize(24, 0);
        for &(name, addr, size) in spec.symbols {
            let name_off = intern(&mut strtab, name);
            push_u32(&mut symtab_data, name_off);
            symtab_data.push((1 << 4) | 2); // STB_GLOBAL | STT_FUNC
            symtab_data.push(0); // st_other
            push_u16(&mut symtab_data, 1); // st_shndx (.text)
            push_u64(&mut symtab_data, addr);
            push_u64(&mut symtab_data, size);
        }
        (st_name, str_name)
    } else {
        (0, 0)
    };

    let shstrtab_name = intern(&mut shstrtab, ".shstrtab");

    let mut out = vec![0u8; 64]; // reserve ELF64 header

    let text_off = out.len() as u64;
    out.extend_from_slice(spec.text);

    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    let note_off = out.len() as u64;
    out.extend_from_slice(&note_data);

    let mut custom_offsets = Vec::new();
    for &(_, cdata) in &custom_meta {
        let off = out.len() as u64;
        out.extend_from_slice(cdata);
        custom_offsets.push(off);
    }

    let (symtab_off, strtab_off) = if has_symtab {
        while !out.len().is_multiple_of(8) {
            out.push(0);
        }
        let s_off = out.len() as u64;
        out.extend_from_slice(&symtab_data);
        let st_off = out.len() as u64;
        out.extend_from_slice(&strtab);
        (s_off, st_off)
    } else {
        (0, 0)
    };

    let shstrtab_off = out.len() as u64;
    out.extend_from_slice(&shstrtab);

    // 8-byte unreferenced inter-section padding region (for residual raw diff test).
    out.extend_from_slice(&[spec.pad_byte; 8]);
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }

    let shoff = out.len() as u64;
    // NULL section header
    push_shdr(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    // .text (index 1)
    push_shdr(
        &mut out,
        text_name,
        1, // SHT_PROGBITS
        6, // SHF_ALLOC | SHF_EXECINSTR
        0x401000,
        text_off,
        spec.text.len() as u64,
        0,
        0,
        16,
        0,
    );
    // .note.gnu.build-id (index 2)
    push_shdr(
        &mut out,
        note_name,
        7, // SHT_NOTE
        2, // SHF_ALLOC
        0x400200,
        note_off,
        note_data.len() as u64,
        0,
        0,
        4,
        0,
    );
    let mut next_idx: u32 = 3;
    for (i, &(cname_off, cdata)) in custom_meta.iter().enumerate() {
        push_shdr(
            &mut out,
            cname_off,
            1, // SHT_PROGBITS
            0,
            0,
            custom_offsets[i],
            cdata.len() as u64,
            0,
            0,
            1,
            0,
        );
        next_idx += 1;
    }
    if has_symtab {
        let strtab_idx = next_idx + 1;
        push_shdr(
            &mut out,
            symtab_name,
            2, // SHT_SYMTAB
            0,
            0,
            symtab_off,
            symtab_data.len() as u64,
            strtab_idx,
            1,
            8,
            24,
        );
        push_shdr(
            &mut out,
            strtab_name,
            3, // SHT_STRTAB
            0,
            0,
            strtab_off,
            strtab.len() as u64,
            0,
            0,
            1,
            0,
        );
        next_idx += 2;
    }
    let shstrndx = next_idx as u16;
    push_shdr(
        &mut out,
        shstrtab_name,
        3, // SHT_STRTAB
        0,
        0,
        shstrtab_off,
        shstrtab.len() as u64,
        0,
        0,
        1,
        0,
    );
    let shnum = shstrndx + 1;

    // Fill ELF64 header.
    let mut hdr = Vec::with_capacity(64);
    hdr.extend_from_slice(b"\x7fELF");
    hdr.push(2); // ELFCLASS64
    hdr.push(1); // ELFDATA2LSB
    hdr.push(1); // EV_CURRENT
    hdr.extend_from_slice(&[0u8; 9]); // OSABI + padding
    push_u16(&mut hdr, 2); // ET_EXEC
    push_u16(&mut hdr, 62); // EM_X86_64
    push_u32(&mut hdr, 1); // EV_CURRENT
    push_u64(&mut hdr, 0x401000); // e_entry
    push_u64(&mut hdr, 0); // e_phoff
    push_u64(&mut hdr, shoff); // e_shoff
    push_u32(&mut hdr, 0); // e_flags
    push_u16(&mut hdr, 64); // e_ehsize
    push_u16(&mut hdr, 0); // e_phentsize
    push_u16(&mut hdr, 0); // e_phnum
    push_u16(&mut hdr, 64); // e_shentsize
    push_u16(&mut hdr, shnum);
    push_u16(&mut hdr, shstrndx);
    out[..64].copy_from_slice(&hdr);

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

fn build_targz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar_buf = Vec::new();
    {
        let mut tb = TarBuilder::new(&mut tar_buf);
        for &(name, data) in entries {
            let mut hdr = TarHeader::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o755);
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

fn has_structural(details: &[Value], category: &str, item: &str) -> bool {
    details
        .iter()
        .any(|d| d["type"] == "structural_change" && d["category"] == category && d["item"] == item)
}

#[test]
fn unstripped_elf_reports_build_id_section_symbol_and_byte_summary() {
    let dir = tempdir().unwrap();
    let elf_l = build_elf64(&ElfSpec {
        text: b"\x90\x90\xc3",
        build_id: &[0x11, 0x22, 0x33, 0x44],
        symbols: &[("main", 0x401000, 3)],
        custom_sections: &[],
        pad_byte: 0,
    });
    let elf_r = build_elf64(&ElfSpec {
        text: b"\x90\xcc\xc3",
        build_id: &[0xaa, 0xbb, 0xcc, 0xdd],
        symbols: &[("main", 0x401000, 3), ("helper", 0x401004, 1)],
        custom_sections: &[],
        pad_byte: 0,
    });
    let a = dir.path().join("left.elf");
    let b = dir.path().join("right.elf");
    fs::write(&a, elf_l).unwrap();
    fs::write(&b, elf_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["root"]["kind"], "structure_changed");

    let details = json["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(has_structural(details, "elf.note", "gnu_build_id"));
    assert!(has_structural(details, "elf.section", ".text"));
    assert!(has_structural(details, "elf.symbol", "helper"));
}

#[test]
fn stripped_elf_and_duplicate_section_names_handled() {
    let dir = tempdir().unwrap();
    let elf_l = build_elf64(&ElfSpec {
        text: b"\xc3",
        build_id: &[0x01, 0x02],
        symbols: &[], // stripped
        custom_sections: &[(".custom", b"same"), (".custom", b"old")],
        pad_byte: 0,
    });
    let elf_r = build_elf64(&ElfSpec {
        text: b"\xc3",
        build_id: &[0x01, 0x02],
        symbols: &[], // stripped
        custom_sections: &[(".custom", b"same"), (".custom", b"new")],
        pad_byte: 0,
    });
    let a = dir.path().join("strip_a.elf");
    let b = dir.path().join("strip_b.elf");
    fs::write(&a, elf_l).unwrap();
    fs::write(&b, elf_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let details = json["root"]["details"].as_array().unwrap();
    assert!(has_structural(details, "elf.section", ".custom#1"));
    assert!(!has_structural(details, "elf.section", ".custom"));
}

#[test]
fn elf_residual_raw_difference_is_not_masked() {
    let dir = tempdir().unwrap();
    let elf_l = build_elf64(&ElfSpec {
        text: b"\x90\xc3",
        build_id: &[0xde, 0xad, 0xbe, 0xef],
        symbols: &[("main", 0x401000, 2)],
        custom_sections: &[],
        pad_byte: 0x00,
    });
    let elf_r = build_elf64(&ElfSpec {
        text: b"\x90\xc3",
        build_id: &[0xde, 0xad, 0xbe, 0xef],
        symbols: &[("main", 0x401000, 2)],
        custom_sections: &[],
        pad_byte: 0xff,
    });
    let a = dir.path().join("pad_a.elf");
    let b = dir.path().join("pad_b.elf");
    fs::write(&a, elf_l).unwrap();
    fs::write(&b, elf_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["root"]["kind"], "content_changed");
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "residual_raw_difference"));
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));
}

#[test]
fn malformed_elf_exits_3_incomplete_with_raw_summary() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("bad_a.elf");
    let b = dir.path().join("bad_b.elf");
    fs::write(&a, b"\x7fELF\x02\x01\x01truncated-1").unwrap();
    fs::write(&b, b"\x7fELF\x02\x01\x01truncated-2").unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(3));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_elf"));
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));
}

#[test]
fn deb_package_recurses_into_data_targz_and_diffs_elf() {
    let dir = tempdir().unwrap();
    let elf_l = build_elf64(&ElfSpec {
        text: b"\x90\xc3",
        build_id: &[0x11, 0x22, 0x33, 0x44],
        symbols: &[("main", 0x401000, 2)],
        custom_sections: &[],
        pad_byte: 0,
    });
    let elf_r = build_elf64(&ElfSpec {
        text: b"\xcc\xc3",
        build_id: &[0x55, 0x66, 0x77, 0x88],
        symbols: &[("main", 0x401000, 2)],
        custom_sections: &[],
        pad_byte: 0,
    });
    let control = build_targz(&[("control", b"Package: demo\nVersion: 1.0\n")]);
    let data_l = build_targz(&[("usr/bin/app", &elf_l)]);
    let data_r = build_targz(&[("usr/bin/app", &elf_r)]);

    let deb_l = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("control.tar.gz", &control),
        ("data.tar.gz", &data_l),
    ]);
    let deb_r = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("control.tar.gz", &control),
        ("data.tar.gz", &data_r),
    ]);

    let a = dir.path().join("demo_1.deb");
    let b = dir.path().join("demo_2.deb");
    fs::write(&a, deb_l).unwrap();
    fs::write(&b, deb_r).unwrap();

    let out = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["complete"], true);

    // Navigate data.tar.gz -> <gzip-payload> -> usr/bin/app.
    let data_node = &json["root"]["children"][0];
    let gz_node = &data_node["children"][0];
    let app_node = &gz_node["children"][0];
    let segs: Vec<String> = app_node["path"]["segments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            let bytes: Vec<u8> = s["raw"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap() as u8)
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .collect();
    assert_eq!(segs.join("/"), "data.tar.gz/<gzip-payload>/usr/bin/app");
    assert_eq!(app_node["kind"], "structure_changed");
    assert!(has_structural(
        app_node["details"].as_array().unwrap(),
        "elf.note",
        "gnu_build_id"
    ));
}

#[test]
fn deb_reports_unsupported_codec_and_malformed_ar() {
    let dir = tempdir().unwrap();

    // Unsupported lz4 member inside .deb (gzip, bzip2, xz, and zstd are natively supported).
    let deb_l = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("data.tar.lz4", b"\x04\x22\x4d\x18payload-1"),
    ]);
    let deb_r = build_deb(&[
        ("debian-binary", b"2.0\n"),
        ("data.tar.lz4", b"\x04\x22\x4d\x18payload-2"),
    ]);
    let a = dir.path().join("z_1.deb");
    let b = dir.path().join("z_2.deb");
    fs::write(&a, deb_l).unwrap();
    fs::write(&b, deb_r).unwrap();
    let out_z = run_args(&[a.to_str().unwrap(), b.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_z.status.code(), Some(1));
    let jz: Value = serde_json::from_slice(&out_z.stdout).unwrap();
    assert!(jz["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "unsupported_compression_codec"));

    // Malformed ar archive.
    let ma = dir.path().join("bad_a.ar");
    let mb = dir.path().join("bad_b.ar");
    fs::write(&ma, b"!<arch>\ntruncated-header-1").unwrap();
    fs::write(&mb, b"!<arch>\ntruncated-header-2").unwrap();
    let out_m = run_args(&[ma.to_str().unwrap(), mb.to_str().unwrap(), "--json", "-"]);
    assert_eq!(out_m.status.code(), Some(3));
    let jm: Value = serde_json::from_slice(&out_m.stdout).unwrap();
    assert!(jm["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_ar"));
    assert!(jm["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));
}
