use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_artifactdiff"))
}

fn run_cli(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(bin_path()).args(args).output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn raw_binary_diff_emits_hex_and_ascii_previews() {
    let tmp = TempDir::new().unwrap();
    let left_path = tmp.path().join("left.bin");
    let right_path = tmp.path().join("right.bin");
    let json_path = tmp.path().join("report.json");
    let html_path = tmp.path().join("report.html");

    // Include NUL bytes so format detection chooses Format::Raw.
    let mut left = b"\x00\x01\x02\x03build=2026-01-01\x00tail".to_vec();
    let mut right = b"\x00\x01\x02\x03build=2026-12-21\x00tail".to_vec();
    left.extend_from_slice(&[0u8; 8]);
    right.extend_from_slice(&[0u8; 8]);

    fs::write(&left_path, &left).unwrap();
    fs::write(&right_path, &right).unwrap();

    let (code, stdout, stderr) = run_cli(&[
        left_path.to_str().unwrap(),
        right_path.to_str().unwrap(),
        "--json",
        json_path.to_str().unwrap(),
        "--html",
        html_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");

    // Terminal output includes escaped preview.
    assert!(stdout.contains("preview @0x"), "stdout: {stdout}");

    // HTML output is script-free and includes preview.
    let html = fs::read_to_string(&html_path).unwrap();
    assert!(!html.to_ascii_lowercase().contains("<script"));
    assert!(html.contains("line-del"));
    assert!(html.contains("line-ins"));

    // JSON output contains ByteDiffPreview entries.
    let json_text = fs::read_to_string(&json_path).unwrap();
    let report: Value = serde_json::from_str(&json_text).unwrap();
    let details = report["root"]["details"].as_array().unwrap();
    let byte_summary = details
        .iter()
        .find(|d| d["type"] == "byte_summary")
        .expect("missing byte_summary");
    let previews = byte_summary["previews"]
        .as_array()
        .expect("missing previews");
    assert!(!previews.is_empty());
    let first = &previews[0];
    assert_eq!(first["left_ascii"].as_str().unwrap(), "01-01.tail........");
    assert_eq!(first["right_ascii"].as_str().unwrap(), "12-21.tail........");
}

fn build_elf64_with_dwarf(comp_dir: &str, producer: &str, corrupt_dwarf: bool) -> Vec<u8> {
    // Minimal 64-bit little-endian ELF with:
    //   [0] NULL
    //   [1] .shstrtab
    //   [2] .debug_abbrev
    //   [3] .debug_str
    //   [4] .debug_info
    let mut shstrtab = Vec::new();
    let name_null = 0u32;
    shstrtab.push(0);
    let name_shstrtab = shstrtab.len() as u32;
    shstrtab.extend_from_slice(b".shstrtab\0");
    let name_abbrev = shstrtab.len() as u32;
    shstrtab.extend_from_slice(b".debug_abbrev\0");
    let name_str = shstrtab.len() as u32;
    shstrtab.extend_from_slice(b".debug_str\0");
    let name_info = shstrtab.len() as u32;
    shstrtab.extend_from_slice(b".debug_info\0");
    let _ = name_null;

    // DWARF .debug_str table
    let mut debug_str = Vec::new();
    let cu_name_off = debug_str.len() as u32;
    debug_str.extend_from_slice(b"main.c\0");
    let comp_dir_off = debug_str.len() as u32;
    debug_str.extend_from_slice(comp_dir.as_bytes());
    debug_str.push(0);
    let producer_off = debug_str.len() as u32;
    debug_str.extend_from_slice(producer.as_bytes());
    debug_str.push(0);

    // DWARF v4 .debug_abbrev:
    //   abbrev code 1: DW_TAG_compile_unit (0x11), DW_CHILDREN_no (0)
    //     DW_AT_name (0x03), DW_FORM_strp (0x0e)
    //     DW_AT_comp_dir (0x1b), DW_FORM_strp (0x0e)
    //     DW_AT_producer (0x25), DW_FORM_strp (0x0e)
    //     0, 0
    //   0 (end of abbrev table)
    let debug_abbrev: Vec<u8> = vec![
        1, 0x11, 0, // code 1, DW_TAG_compile_unit, no children
        0x03, 0x0e, // DW_AT_name, DW_FORM_strp
        0x1b, 0x0e, // DW_AT_comp_dir, DW_FORM_strp
        0x25, 0x0e, // DW_AT_producer, DW_FORM_strp
        0, 0, // end attributes
        0, // end abbrev table
    ];

    // DWARF v4 .debug_info:
    //   unit_length: u32 (length of rest of CU)
    //   version: u16 = 4
    //   debug_abbrev_offset: u32 = 0
    //   address_size: u8 = 8
    //   ULEB128 abbrev_code = 1
    //   DW_AT_name: u32 strp
    //   DW_AT_comp_dir: u32 strp
    //   DW_AT_producer: u32 strp
    let mut debug_info = Vec::new();
    if corrupt_dwarf {
        // Invalid unit_length / truncated payload to trigger malformed_dwarf.
        debug_info.extend_from_slice(&0xffff_0000u32.to_le_bytes());
        debug_info.extend_from_slice(&[0xff, 0xff]);
    } else {
        let mut body = Vec::new();
        body.extend_from_slice(&4u16.to_le_bytes()); // DWARF v4
        body.extend_from_slice(&0u32.to_le_bytes()); // abbrev_offset = 0
        body.push(8); // address_size = 8
        body.push(1); // abbrev code 1
        body.extend_from_slice(&cu_name_off.to_le_bytes());
        body.extend_from_slice(&comp_dir_off.to_le_bytes());
        body.extend_from_slice(&producer_off.to_le_bytes());
        debug_info.extend_from_slice(&(body.len() as u32).to_le_bytes());
        debug_info.extend_from_slice(&body);
    }

    let mut out = vec![0u8; 64]; // ELF64 header placeholder

    let off_shstrtab = out.len() as u64;
    out.extend_from_slice(&shstrtab);
    let off_abbrev = out.len() as u64;
    out.extend_from_slice(&debug_abbrev);
    let off_str = out.len() as u64;
    out.extend_from_slice(&debug_str);
    let off_info = out.len() as u64;
    out.extend_from_slice(&debug_info);

    // Align section header table to 8 bytes.
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }
    let shoff = out.len() as u64;

    // ELF64 header
    out[0..4].copy_from_slice(b"\x7fELF");
    out[4] = 2; // ELFCLASS64
    out[5] = 1; // ELFDATA2LSB
    out[6] = 1; // EV_CURRENT
    out[16..18].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    out[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    out[20..24].copy_from_slice(&1u32.to_le_bytes()); // EV_CURRENT
    out[24..32].copy_from_slice(&0x1000u64.to_le_bytes()); // e_entry
    out[40..48].copy_from_slice(&shoff.to_le_bytes()); // e_shoff
    out[52..54].copy_from_slice(&64u16.to_le_bytes()); // e_ehsize
    out[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
    out[60..62].copy_from_slice(&5u16.to_le_bytes()); // e_shnum
    out[62..64].copy_from_slice(&1u16.to_le_bytes()); // e_shstrndx

    let push_shdr = |buf: &mut Vec<u8>, sh_name: u32, sh_type: u32, offset: u64, size: u64| {
        buf.extend_from_slice(&sh_name.to_le_bytes());
        buf.extend_from_slice(&sh_type.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes()); // flags
        buf.extend_from_slice(&0u64.to_le_bytes()); // addr
        buf.extend_from_slice(&offset.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // link
        buf.extend_from_slice(&0u32.to_le_bytes()); // info
        buf.extend_from_slice(&1u64.to_le_bytes()); // addralign
        buf.extend_from_slice(&0u64.to_le_bytes()); // entsize
    };

    push_shdr(&mut out, 0, 0, 0, 0); // NULL
    push_shdr(
        &mut out,
        name_shstrtab,
        3,
        off_shstrtab,
        shstrtab.len() as u64,
    ); // SHT_STRTAB
    push_shdr(
        &mut out,
        name_abbrev,
        1,
        off_abbrev,
        debug_abbrev.len() as u64,
    ); // SHT_PROGBITS
    push_shdr(&mut out, name_str, 1, off_str, debug_str.len() as u64);
    push_shdr(&mut out, name_info, 1, off_info, debug_info.len() as u64);

    out
}

#[test]
fn elf_dwarf_metadata_diff_reports_comp_dir_and_producer() {
    let tmp = TempDir::new().unwrap();
    let left_path = tmp.path().join("left.elf");
    let right_path = tmp.path().join("right.elf");
    let json_path = tmp.path().join("report.json");

    fs::write(
        &left_path,
        build_elf64_with_dwarf("/build/run-a", "clang 18.1", false),
    )
    .unwrap();
    fs::write(
        &right_path,
        build_elf64_with_dwarf("/build/run-b", "clang 19.0", false),
    )
    .unwrap();

    let (code, _stdout, stderr) = run_cli(&[
        left_path.to_str().unwrap(),
        right_path.to_str().unwrap(),
        "--json",
        json_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");

    let report: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    let details = report["root"]["details"].as_array().unwrap();
    assert!(
        details.iter().any(|d| d["type"] == "byte_summary"),
        "expected residual byte_summary"
    );
    assert!(
        details.iter().any(|d| d["category"] == "elf.dwarf"
            && d["item"] == "cu[0].comp_dir"
            && d["left"] == "/build/run-a"
            && d["right"] == "/build/run-b"),
        "expected elf.dwarf comp_dir diff: {details:?}"
    );
    assert!(
        details.iter().any(|d| d["category"] == "elf.dwarf"
            && d["item"] == "cu[0].producer"
            && d["left"] == "clang 18.1"
            && d["right"] == "clang 19.0"),
        "expected elf.dwarf producer diff: {details:?}"
    );
}

fn build_minimal_pe64(text_bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 0x200];

    // DOS header
    out[0..2].copy_from_slice(b"MZ");
    out[60..64].copy_from_slice(&0x40u32.to_le_bytes()); // e_lfanew = 0x40

    // PE signature at 0x40
    out[0x40..0x44].copy_from_slice(b"PE\0\0");

    // COFF File Header (20 bytes at 0x44..0x58)
    out[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes()); // Machine: AMD64
    out[0x46..0x48].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections: 1
    out[0x54..0x56].copy_from_slice(&0x70u16.to_le_bytes()); // SizeOfOptionalHeader: 112 (PE32+ min)
    out[0x56..0x58].copy_from_slice(&0x0022u16.to_le_bytes()); // Characteristics: EXECUTABLE_IMAGE | LARGE_ADDRESS_AWARE

    // Optional Header PE32+ (112 bytes at 0x58..0xC8)
    out[0x58..0x5a].copy_from_slice(&0x020bu16.to_le_bytes()); // Magic: PE32+
    out[0x68..0x6c].copy_from_slice(&0x1000u32.to_le_bytes()); // AddressOfEntryPoint
    out[0x70..0x78].copy_from_slice(&0x0040_0000u64.to_le_bytes()); // ImageBase
    out[0x78..0x7c].copy_from_slice(&0x1000u32.to_le_bytes()); // SectionAlignment
    out[0x7c..0x80].copy_from_slice(&0x200u32.to_le_bytes()); // FileAlignment
    out[0x90..0x94].copy_from_slice(&0x2000u32.to_le_bytes()); // SizeOfImage
    out[0x94..0x98].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfHeaders
    out[0xc4..0xc8].copy_from_slice(&0u32.to_le_bytes()); // NumberOfRvaAndSizes

    // Section header 0 (40 bytes at 0xC8..0xF0)
    out[0xc8..0xcd].copy_from_slice(b".text");
    out[0xd0..0xd4].copy_from_slice(&(text_bytes.len() as u32).to_le_bytes()); // VirtualSize
    out[0xd4..0xd8].copy_from_slice(&0x1000u32.to_le_bytes()); // VirtualAddress
    out[0xd8..0xdc].copy_from_slice(&0x200u32.to_le_bytes()); // SizeOfRawData
    out[0xdc..0xe0].copy_from_slice(&0x200u32.to_le_bytes()); // PointerToRawData
    out[0xec..0xf0].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // CODE | EXECUTE | READ

    // Raw section payload at 0x200
    let mut sec = vec![0u8; 0x200];
    let n = text_bytes.len().min(sec.len());
    sec[..n].copy_from_slice(&text_bytes[..n]);
    out.extend_from_slice(&sec);

    out
}

#[test]
fn pe_binary_structural_diff_reports_sections_and_headers() {
    let tmp = TempDir::new().unwrap();
    let left_path = tmp.path().join("left.exe");
    let right_path = tmp.path().join("right.exe");
    let json_path = tmp.path().join("report.json");

    fs::write(&left_path, build_minimal_pe64(b"\x90\x90\xc3")).unwrap();
    fs::write(&right_path, build_minimal_pe64(b"\x90\xcc\xc3")).unwrap();

    let (code, _stdout, stderr) = run_cli(&[
        left_path.to_str().unwrap(),
        right_path.to_str().unwrap(),
        "--json",
        json_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");

    let report: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    let details = report["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(
        details
            .iter()
            .any(|d| d["category"] == "pe.section" && d["item"] == ".text"),
        "expected pe.section .text diff: {details:?}"
    );
}

fn build_minimal_macho64(text_bytes: &[u8]) -> Vec<u8> {
    // mach_header_64 (32 bytes)
    // LC_SEGMENT_64 (72 bytes) + section_64 (80 bytes) = 152 bytes load command
    // section data at offset 0x100
    let mut out = vec![0u8; 0x100 + text_bytes.len()];
    let ncmds: u32 = 1;
    let sizeofcmds: u32 = 72 + 80;

    // mach_header_64
    out[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes()); // MH_MAGIC_64
    out[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes()); // CPU_TYPE_X86_64
    out[8..12].copy_from_slice(&3u32.to_le_bytes()); // CPU_SUBTYPE_X86_64_ALL
    out[12..16].copy_from_slice(&2u32.to_le_bytes()); // MH_EXECUTE
    out[16..20].copy_from_slice(&ncmds.to_le_bytes());
    out[20..24].copy_from_slice(&sizeofcmds.to_le_bytes());
    out[24..28].copy_from_slice(&0u32.to_le_bytes()); // flags
    out[28..32].copy_from_slice(&0u32.to_le_bytes()); // reserved

    // LC_SEGMENT_64 at offset 32 (72 bytes)
    out[32..36].copy_from_slice(&0x19u32.to_le_bytes()); // LC_SEGMENT_64
    out[36..40].copy_from_slice(&sizeofcmds.to_le_bytes());
    out[40..46].copy_from_slice(b"__TEXT");
    out[56..64].copy_from_slice(&0x1000u64.to_le_bytes()); // vmaddr
    out[64..72].copy_from_slice(&(text_bytes.len() as u64).to_le_bytes()); // vmsize
    out[72..80].copy_from_slice(&0x100u64.to_le_bytes()); // fileoff
    out[80..88].copy_from_slice(&(text_bytes.len() as u64).to_le_bytes()); // filesize
    out[88..92].copy_from_slice(&5u32.to_le_bytes()); // maxprot
    out[92..96].copy_from_slice(&5u32.to_le_bytes()); // initprot
    out[96..100].copy_from_slice(&1u32.to_le_bytes()); // nsects

    // section_64 at offset 104 (80 bytes)
    out[104..110].copy_from_slice(b"__text");
    out[120..126].copy_from_slice(b"__TEXT");
    out[136..144].copy_from_slice(&0x1000u64.to_le_bytes()); // addr
    out[144..152].copy_from_slice(&(text_bytes.len() as u64).to_le_bytes()); // size
    out[152..156].copy_from_slice(&0x100u32.to_le_bytes()); // offset

    // Section bytes at 0x100
    out[0x100..].copy_from_slice(text_bytes);
    out
}

#[test]
fn macho_binary_structural_diff_reports_sections_and_headers() {
    let tmp = TempDir::new().unwrap();
    let left_path = tmp.path().join("left.macho");
    let right_path = tmp.path().join("right.macho");
    let json_path = tmp.path().join("report.json");

    fs::write(&left_path, build_minimal_macho64(b"\x90\x90\xc3")).unwrap();
    fs::write(&right_path, build_minimal_macho64(b"\x90\xcc\xc3")).unwrap();

    let (code, _stdout, stderr) = run_cli(&[
        left_path.to_str().unwrap(),
        right_path.to_str().unwrap(),
        "--json",
        json_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");

    let report: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    let details = report["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(
        details
            .iter()
            .any(|d| d["category"] == "macho.section" && d["item"] == "__text"),
        "expected macho.section __text diff: {details:?}"
    );
}

#[test]
fn malformed_pe_macho_and_dwarf_never_panic() {
    let tmp = TempDir::new().unwrap();

    // Truncated PE header.
    let mut bad_pe = vec![0u8; 72];
    bad_pe[0..2].copy_from_slice(b"MZ");
    bad_pe[60..64].copy_from_slice(&64u32.to_le_bytes());
    bad_pe[64..68].copy_from_slice(b"PE\0\0");
    let mut bad_pe_r = bad_pe.clone();
    bad_pe_r[70] = 1;
    let p_l = tmp.path().join("bad_l.exe");
    let p_r = tmp.path().join("bad_r.exe");
    let p_j = tmp.path().join("pe.json");
    fs::write(&p_l, &bad_pe).unwrap();
    fs::write(&p_r, &bad_pe_r).unwrap();
    let (code, _, stderr) = run_cli(&[
        p_l.to_str().unwrap(),
        p_r.to_str().unwrap(),
        "--json",
        p_j.to_str().unwrap(),
    ]);
    assert_eq!(code, 3, "stderr: {stderr}");

    // Truncated Mach-O 64-bit header (28 bytes; mach_header_64 requires 32).
    let mut bad_macho = vec![0u8; 28];
    bad_macho[0..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
    bad_macho[16..20].copy_from_slice(&5u32.to_le_bytes()); // claims 5 load cmds
    bad_macho[20..24].copy_from_slice(&4096u32.to_le_bytes());
    let mut bad_macho_r = bad_macho.clone();
    bad_macho_r[27] = 1;
    let m_l = tmp.path().join("bad_l.macho");
    let m_r = tmp.path().join("bad_r.macho");
    let m_j = tmp.path().join("macho.json");
    fs::write(&m_l, &bad_macho).unwrap();
    fs::write(&m_r, &bad_macho_r).unwrap();
    let (code, _, stderr) = run_cli(&[
        m_l.to_str().unwrap(),
        m_r.to_str().unwrap(),
        "--json",
        m_j.to_str().unwrap(),
    ]);
    assert_eq!(code, 3, "stderr: {stderr}");

    // ELF with corrupt .debug_info emits malformed_dwarf warning without panicking.
    let e_l = tmp.path().join("dwarf_l.elf");
    let e_r = tmp.path().join("dwarf_r.elf");
    let e_j = tmp.path().join("dwarf.json");
    fs::write(&e_l, build_elf64_with_dwarf("/a", "gcc", true)).unwrap();
    fs::write(&e_r, build_elf64_with_dwarf("/b", "gcc", false)).unwrap();
    let (code, _, stderr) = run_cli(&[
        e_l.to_str().unwrap(),
        e_r.to_str().unwrap(),
        "--json",
        e_j.to_str().unwrap(),
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let report: Value = serde_json::from_str(&fs::read_to_string(&e_j).unwrap()).unwrap();
    let details = report["root"]["details"].as_array().unwrap();
    assert!(
        details.iter().any(|d| d["code"] == "malformed_dwarf"),
        "expected malformed_dwarf diagnostic: {details:?}"
    );
}

fn build_deb_fixture(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    for (name, data) in entries {
        let mut hdr = format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            name,
            0,
            0,
            0,
            "100644",
            data.len()
        );
        hdr.truncate(60);
        out.extend_from_slice(hdr.as_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    out
}

fn collect_paths_with_kind(node: &Value, out: &mut Vec<(String, String)>) {
    let segs: Vec<String> = node["path"]["segments"]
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
            let base = String::from_utf8_lossy(&bytes).into_owned();
            let occ = s["occurrence"].as_u64().unwrap_or(0);
            if occ == 0 {
                base
            } else {
                format!("{base}#{occ}")
            }
        })
        .collect();
    if !segs.is_empty() {
        out.push((
            segs.join("/"),
            node["kind"].as_str().unwrap_or("").to_string(),
        ));
    }
    if let Some(children) = node["children"].as_array() {
        for c in children {
            collect_paths_with_kind(c, out);
        }
    }
}

#[test]
fn deb_with_data_tar_bz2_recurses_to_leaf() {
    const TAR_BZ2_LEFT: &[u8] = &[
        66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 227, 99, 96, 112, 0, 0, 114, 251, 128, 202, 144,
        0, 64, 64, 3, 119, 128, 0, 32, 102, 198, 158, 64, 8, 8, 32, 0, 84, 52, 167, 168, 0, 209,
        166, 76, 134, 53, 54, 160, 146, 166, 154, 52, 52, 26, 6, 129, 160, 125, 219, 198, 33, 3,
        154, 132, 35, 9, 66, 162, 15, 173, 200, 17, 48, 69, 132, 184, 133, 2, 108, 194, 34, 100,
        13, 189, 69, 145, 24, 51, 19, 15, 156, 209, 90, 151, 251, 100, 147, 234, 174, 149, 93, 248,
        34, 32, 63, 23, 114, 69, 56, 80, 144, 227, 99, 96, 112,
    ];
    const TAR_BZ2_RIGHT: &[u8] = &[
        66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 98, 61, 218, 123, 0, 0, 114, 123, 128, 202, 144,
        0, 64, 64, 3, 119, 128, 0, 32, 98, 199, 158, 192, 8, 8, 32, 0, 84, 52, 167, 168, 0, 209,
        145, 136, 104, 218, 155, 80, 73, 83, 77, 26, 26, 13, 0, 6, 129, 244, 94, 49, 8, 28, 212,
        33, 23, 117, 10, 8, 62, 151, 32, 68, 129, 227, 8, 239, 9, 132, 217, 4, 104, 100, 13, 175,
        139, 34, 46, 101, 230, 56, 148, 209, 102, 146, 240, 211, 234, 46, 52, 92, 181, 216, 136,
        128, 252, 93, 201, 20, 225, 66, 65, 136, 247, 105, 236,
    ];

    let tmp = TempDir::new().unwrap();
    let left_deb =
        build_deb_fixture(&[("debian-binary", b"2.0\n"), ("data.tar.bz2", TAR_BZ2_LEFT)]);
    let right_deb =
        build_deb_fixture(&[("debian-binary", b"2.0\n"), ("data.tar.bz2", TAR_BZ2_RIGHT)]);
    let lp = tmp.path().join("left.deb");
    let rp = tmp.path().join("right.deb");
    fs::write(&lp, left_deb).unwrap();
    fs::write(&rp, right_deb).unwrap();

    let (code, stdout, stderr) =
        run_cli(&[lp.to_str().unwrap(), rp.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["complete"], true);

    let mut nodes = Vec::new();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        nodes
            .iter()
            .any(|(p, k)| p == "data.tar.bz2/<bzip2-payload>/msg.txt" && k == "content_changed"),
        "expected nested bzip2 tar leaf diff: {nodes:?}"
    );
}

#[test]
fn malformed_bzip2_exits_3_incomplete() {
    let tmp = TempDir::new().unwrap();
    let lp = tmp.path().join("l.bz2");
    let rp = tmp.path().join("r.bz2");
    fs::write(&lp, b"BZh9not-valid-bzip2-data-1").unwrap();
    fs::write(&rp, b"BZh9not-valid-bzip2-data-2").unwrap();

    let (code, stdout, stderr) =
        run_cli(&[lp.to_str().unwrap(), rp.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 3, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["complete"], false);
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_bzip2"));
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "byte_summary"));
}

fn build_stored_zip(entries: &[(&str, &[u8])], zip64: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();

    for (name, data) in entries {
        let lfh_offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let len = data.len() as u32;

        // Local file header (stored, method 0, CRC32 omitted for tests except matching rename test)
        let mut crc = 0xffff_ffffu32;
        for &b in *data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        crc = !crc;

        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]); // LFH sig
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes()); // compressed size
        out.extend_from_slice(&len.to_le_bytes()); // uncompressed size
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]); // CD sig
        cd.extend_from_slice(&0x0314u16.to_le_bytes()); // version made by (Unix)
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0u16.to_le_bytes()); // flags
        cd.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
        cd.extend_from_slice(&0u16.to_le_bytes()); // mod time
        cd.extend_from_slice(&0u16.to_le_bytes()); // mod date
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
        cd.extend_from_slice(&0u16.to_le_bytes()); // int attrs
        cd.extend_from_slice(&(0o100644u32 << 16).to_le_bytes()); // ext attrs
        cd.extend_from_slice(&lfh_offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u64;
    let cd_size = cd.len() as u64;
    let count = entries.len() as u64;
    out.extend_from_slice(&cd);

    if zip64 {
        let z64_eocd_offset = out.len() as u64;
        // ZIP64 EOCD (56 bytes)
        out.extend_from_slice(&[0x50, 0x4b, 0x06, 0x06]);
        out.extend_from_slice(&44u64.to_le_bytes()); // size of remaining record
        out.extend_from_slice(&45u16.to_le_bytes()); // version made by
        out.extend_from_slice(&45u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u32.to_le_bytes()); // disk num
        out.extend_from_slice(&0u32.to_le_bytes()); // disk with cd
        out.extend_from_slice(&count.to_le_bytes()); // entries on disk
        out.extend_from_slice(&count.to_le_bytes()); // total entries
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());

        // ZIP64 EOCD Locator (20 bytes)
        out.extend_from_slice(&[0x50, 0x4b, 0x06, 0x07]);
        out.extend_from_slice(&0u32.to_le_bytes()); // disk with z64 eocd
        out.extend_from_slice(&z64_eocd_offset.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // total disks

        // Classic EOCD with sentinel values
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&u16::MAX.to_le_bytes());
        out.extend_from_slice(&u16::MAX.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
    } else {
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(count as u16).to_le_bytes());
        out.extend_from_slice(&(count as u16).to_le_bytes());
        out.extend_from_slice(&(cd_size as u32).to_le_bytes());
        out.extend_from_slice(&(cd_offset as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
    }

    out
}

fn build_tar_fixture(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        hdr[..nb.len()].copy_from_slice(nb);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        hdr[148..156].fill(b' ');
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
        hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.resize(out.len() + pad, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn rename_detection_in_dir_tar_and_zip() {
    let tmp = TempDir::new().unwrap();
    let payload = b"exact-same-content-for-rename-detection\n";

    // Directory
    let dl = tmp.path().join("dir_l");
    let dr = tmp.path().join("dir_r");
    fs::create_dir_all(&dl).unwrap();
    fs::create_dir_all(&dr).unwrap();
    fs::write(dl.join("old.txt"), payload).unwrap();
    fs::write(dr.join("new.txt"), payload).unwrap();

    let (code, stdout, stderr) =
        run_cli(&[dl.to_str().unwrap(), dr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    let mut nodes = Vec::new();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        nodes.iter().any(|(p, k)| p == "new.txt" && k == "renamed"),
        "expected dir rename: {nodes:?}"
    );

    // TAR
    let tl = tmp.path().join("left.tar");
    let tr = tmp.path().join("right.tar");
    fs::write(&tl, build_tar_fixture(&[("old.txt", payload)])).unwrap();
    fs::write(&tr, build_tar_fixture(&[("new.txt", payload)])).unwrap();

    let (code, stdout, stderr) =
        run_cli(&[tl.to_str().unwrap(), tr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    nodes.clear();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        nodes.iter().any(|(p, k)| p == "new.txt" && k == "renamed"),
        "expected tar rename: {nodes:?}"
    );

    // ZIP
    let zl = tmp.path().join("left.zip");
    let zr = tmp.path().join("right.zip");
    fs::write(&zl, build_stored_zip(&[("old.txt", payload)], false)).unwrap();
    fs::write(&zr, build_stored_zip(&[("new.txt", payload)], false)).unwrap();

    let (code, stdout, stderr) =
        run_cli(&[zl.to_str().unwrap(), zr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    nodes.clear();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        nodes.iter().any(|(p, k)| p == "new.txt" && k == "renamed"),
        "expected zip rename: {nodes:?}"
    );
}

#[test]
fn zip64_archive_parses_and_compares_entries() {
    let tmp = TempDir::new().unwrap();
    let zl = tmp.path().join("l64.zip");
    let zr = tmp.path().join("r64.zip");
    fs::write(
        &zl,
        build_stored_zip(&[("a.txt", b"one\n"), ("a.txt", b"two-old\n")], true),
    )
    .unwrap();
    fs::write(
        &zr,
        build_stored_zip(&[("a.txt", b"one\n"), ("a.txt", b"two-new\n")], true),
    )
    .unwrap();

    let (code, stdout, stderr) =
        run_cli(&[zl.to_str().unwrap(), zr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["complete"], true);
    let mut nodes = Vec::new();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        nodes
            .iter()
            .any(|(p, k)| p == "a.txt#1" && k == "content_changed"),
        "expected zip64 duplicate entry diff: {nodes:?}"
    );
}

fn build_tar_with_meta(entries: &[(&str, &[u8], u32, u64)]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(name, data, mode, mtime) in entries {
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        hdr[..nb.len()].copy_from_slice(nb);
        hdr[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
        hdr[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        hdr[136..148].copy_from_slice(format!("{mtime:011o}\0").as_bytes());
        hdr[148..156].fill(b' ');
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
        hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.resize(out.len() + pad, 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn exclude_glob_filters_dir_tar_and_zip_entries() {
    let tmp = TempDir::new().unwrap();

    // Directory with nested ignored *.log file.
    let dl = tmp.path().join("ex_dl");
    let dr = tmp.path().join("ex_dr");
    fs::create_dir_all(dl.join("sub")).unwrap();
    fs::create_dir_all(dr.join("sub")).unwrap();
    fs::write(dl.join("keep.txt"), b"same\n").unwrap();
    fs::write(dr.join("keep.txt"), b"same\n").unwrap();
    fs::write(dl.join("sub/debug.log"), b"old log\n").unwrap();
    fs::write(dr.join("sub/debug.log"), b"new log\n").unwrap();

    let (code, stdout, stderr) = run_cli(&[
        dl.to_str().unwrap(),
        dr.to_str().unwrap(),
        "--exclude",
        "*.log",
        "--json",
        "-",
    ]);
    assert_eq!(code, 0, "stderr: {stderr}, stdout: {stdout}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["status"], "identical");

    // TAR archive with excluded *.log member and identical keep.txt.
    let tl = tmp.path().join("ex_l.tar");
    let tr = tmp.path().join("ex_r.tar");
    fs::write(
        &tl,
        build_tar_fixture(&[("keep.txt", b"same\n"), ("sub/debug.log", b"old\n")]),
    )
    .unwrap();
    fs::write(
        &tr,
        build_tar_fixture(&[("keep.txt", b"same\n"), ("sub/debug.log", b"new\n")]),
    )
    .unwrap();

    let (code, stdout, stderr) = run_cli(&[
        tl.to_str().unwrap(),
        tr.to_str().unwrap(),
        "--exclude",
        "*.log",
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}"); // residual raw difference preserved!
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["root"]["children"].as_array().unwrap().len(), 0);
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "residual_raw_difference"));

    // ZIP archive with excluded *.log member.
    let zl = tmp.path().join("ex_l.zip");
    let zr = tmp.path().join("ex_r.zip");
    fs::write(
        &zl,
        build_stored_zip(
            &[("keep.txt", b"same\n"), ("sub/debug.log", b"old\n")],
            false,
        ),
    )
    .unwrap();
    fs::write(
        &zr,
        build_stored_zip(
            &[("keep.txt", b"same\n"), ("sub/debug.log", b"new\n")],
            false,
        ),
    )
    .unwrap();

    let (code, stdout, stderr) = run_cli(&[
        zl.to_str().unwrap(),
        zr.to_str().unwrap(),
        "--exclude",
        "*.log",
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["root"]["children"].as_array().unwrap().len(), 0);
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "residual_raw_difference"));
}

#[test]
fn ignore_metadata_suppresses_archive_metadata_noise() {
    let tmp = TempDir::new().unwrap();
    let tl = tmp.path().join("meta_l.tar");
    let tr = tmp.path().join("meta_r.tar");
    let cache_dir = tmp.path().join("cache");

    // Reordered + different mode and mtime, identical content.
    fs::write(
        &tl,
        build_tar_with_meta(&[
            ("a.txt", b"alpha\n", 0o644, 1000),
            ("b.txt", b"beta\n", 0o644, 1000),
        ]),
    )
    .unwrap();
    fs::write(
        &tr,
        build_tar_with_meta(&[
            ("b.txt", b"beta\n", 0o755, 2000),
            ("a.txt", b"alpha\n", 0o755, 2000),
        ]),
    )
    .unwrap();

    // Without --ignore-metadata: reports tar.member_order and child metadata changes.
    let (code, stdout, stderr) = run_cli(&[
        tl.to_str().unwrap(),
        tr.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let j1: Value = serde_json::from_str(&stdout).unwrap();
    assert!(j1["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["field"] == "tar.member_order"));
    assert!(!j1["root"]["children"].as_array().unwrap().is_empty());

    // With --ignore-metadata: must miss cache and suppress metadata/order changes, keeping residual_raw_difference.
    let (code, stdout, stderr) = run_cli(&[
        tl.to_str().unwrap(),
        tr.to_str().unwrap(),
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--ignore-metadata",
        "--stats",
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let j2: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(j2["stats"]["cache_hits"], 0);
    assert!(j2["root"]["children"].as_array().unwrap().is_empty());
    assert!(j2["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "residual_raw_difference"));
}

#[test]
fn json_structural_diff_ignores_key_order_and_preserves_residual_raw() {
    let tmp = TempDir::new().unwrap();

    // Key-order / whitespace only difference.
    let jl = tmp.path().join("eq_l.json");
    let jr = tmp.path().join("eq_r.json");
    fs::write(&jl, r#"{"a": 1, "b": 2}"#).unwrap();
    fs::write(&jr, r#"{"b":2,"a":1}"#).unwrap();

    let (code, stdout, stderr) =
        run_cli(&[jl.to_str().unwrap(), jr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let jeq: Value = serde_json::from_str(&stdout).unwrap();
    let details = jeq["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(!details.iter().any(|d| d["category"] == "json.value"));
    assert!(details
        .iter()
        .any(|d| d["code"] == "residual_raw_difference"));

    // Structural difference.
    let sl = tmp.path().join("st_l.json");
    let sr = tmp.path().join("st_r.json");
    fs::write(&sl, r#"{"a":1,"b":{"x":true}}"#).unwrap();
    fs::write(&sr, r#"{"b":{"x":false,"y":2},"a":1}"#).unwrap();

    let (code, stdout, stderr) =
        run_cli(&[sl.to_str().unwrap(), sr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let jst: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(jst["root"]["kind"], "structure_changed");
    let details = jst["root"]["details"].as_array().unwrap();
    assert!(details.iter().any(|d| d["type"] == "byte_summary"));
    assert!(details.iter().any(|d| d["category"] == "json.value"
        && d["item"] == "/b/x"
        && d["left"] == "true"
        && d["right"] == "false"));
    assert!(details.iter().any(|d| d["category"] == "json.value"
        && d["item"] == "/b/y"
        && d["left"].is_null()
        && d["right"] == "2"));

    // Non-JSON text starting with '[' falls back cleanly to TextHunk.
    let tl = tmp.path().join("log_l.txt");
    let tr = tmp.path().join("log_r.txt");
    fs::write(&tl, "[INFO] started v1\n").unwrap();
    fs::write(&tr, "[INFO] started v2\n").unwrap();

    let (code, stdout, stderr) =
        run_cli(&[tl.to_str().unwrap(), tr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let jtxt: Value = serde_json::from_str(&stdout).unwrap();
    assert!(jtxt["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "text_hunk"));
}

#[cfg(unix)]
#[test]
fn unix_fifo_classified_without_opening_stream() {
    let tmp = TempDir::new().unwrap();
    let fifo_a = tmp.path().join("fifo_a");
    let fifo_b = tmp.path().join("fifo_b");
    let reg = tmp.path().join("reg.txt");

    assert!(Command::new("mkfifo")
        .arg(&fifo_a)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("mkfifo")
        .arg(&fifo_b)
        .status()
        .unwrap()
        .success());
    fs::write(&reg, b"hello\n").unwrap();

    // FIFO vs regular file: exit 1, type_changed (fifo -> regular), never blocks.
    let (code, stdout, stderr) = run_cli(&[
        fifo_a.to_str().unwrap(),
        reg.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["root"]["kind"], "type_changed");
    assert!(json["root"]["details"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["type"] == "type_change" && d["left"] == "fifo" && d["right"] == "regular"));

    // FIFO vs FIFO: exit 3 (incomplete) with special_file_not_opened, never blocks.
    let (code, stdout, stderr) = run_cli(&[
        fifo_a.to_str().unwrap(),
        fifo_b.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(code, 3, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["complete"], false);
    assert!(json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "special_file_not_opened"));
}

fn build_zip_with_methods(entries: &[(&str, u16, &[u8], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();

    for &(name, method, compressed, uncompressed_len) in entries {
        let lfh_offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let comp_len = compressed.len() as u32;

        out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]); // LFH sig
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&0u32.to_le_bytes()); // crc32
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncompressed_len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(compressed);

        cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]); // CD sig
        cd.extend_from_slice(&0x0314u16.to_le_bytes()); // version made by (Unix)
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0u16.to_le_bytes()); // flags
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // mod time
        cd.extend_from_slice(&0u16.to_le_bytes()); // mod date
        cd.extend_from_slice(&0u32.to_le_bytes()); // crc32
        cd.extend_from_slice(&comp_len.to_le_bytes());
        cd.extend_from_slice(&uncompressed_len.to_le_bytes());
        cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk start
        cd.extend_from_slice(&0u16.to_le_bytes()); // int attrs
        cd.extend_from_slice(&(0o100644u32 << 16).to_le_bytes()); // ext attrs
        cd.extend_from_slice(&lfh_offset.to_le_bytes());
        cd.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&cd);

    out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_zstd_raw_frame(data: &[u8]) -> Vec<u8> {
    assert!(data.len() < (128 * 1024));
    let mut out = Vec::with_capacity(9 + data.len());
    out.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd]);
    out.push(0x00);
    out.push(0x10);
    let block_hdr: u32 = 1 | ((data.len() as u32) << 3);
    out.extend_from_slice(&block_hdr.to_le_bytes()[..3]);
    out.extend_from_slice(data);
    out
}

#[test]
fn nested_archive_exclude_propagates_prefix_without_cache_poisoning() {
    let tmp = TempDir::new().unwrap();
    let cache_dir = tmp.path().join("cache");
    let left_dir = tmp.path().join("left");
    let right_dir = tmp.path().join("right");
    fs::create_dir_all(left_dir.join("ignored")).unwrap();
    fs::create_dir_all(left_dir.join("checked")).unwrap();
    fs::create_dir_all(right_dir.join("ignored")).unwrap();
    fs::create_dir_all(right_dir.join("checked")).unwrap();

    let sub_l = build_tar_fixture(&[("inner.txt", b"v1\n")]);
    let sub_r = build_tar_fixture(&[("inner.txt", b"v2\n")]);
    fs::write(left_dir.join("ignored/sub.tar"), &sub_l).unwrap();
    fs::write(right_dir.join("ignored/sub.tar"), &sub_r).unwrap();
    fs::write(left_dir.join("checked/sub.tar"), &sub_l).unwrap();
    fs::write(right_dir.join("checked/sub.tar"), &sub_r).unwrap();

    let (code, stdout, stderr) = run_cli(&[
        left_dir.to_str().unwrap(),
        right_dir.to_str().unwrap(),
        "--exclude",
        "ignored/sub.tar/**",
        "--cache-dir",
        cache_dir.to_str().unwrap(),
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    let mut nodes = Vec::new();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        !nodes.iter().any(|(p, _)| p == "ignored/sub.tar/inner.txt"),
        "expected ignored/sub.tar/inner.txt to be excluded: {nodes:?}"
    );
    assert!(
        nodes
            .iter()
            .any(|(p, k)| p == "checked/sub.tar/inner.txt" && k == "content_changed"),
        "expected checked/sub.tar/inner.txt diff (no cache poisoning): {nodes:?}"
    );

    // Transparent stream prefixing inside .deb (data.tar.bz2/msg.txt omits <bzip2-payload>).
    const TAR_BZ2_LEFT: &[u8] = &[
        66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 227, 99, 96, 112, 0, 0, 114, 251, 128, 202, 144,
        0, 64, 64, 3, 119, 128, 0, 32, 102, 198, 158, 64, 8, 8, 32, 0, 84, 52, 167, 168, 0, 209,
        166, 76, 134, 53, 54, 160, 146, 166, 154, 52, 52, 26, 6, 129, 160, 125, 219, 198, 33, 3,
        154, 132, 35, 9, 66, 162, 15, 173, 200, 17, 48, 69, 132, 184, 133, 2, 108, 194, 34, 100,
        13, 189, 69, 145, 24, 51, 19, 15, 156, 209, 90, 151, 251, 100, 147, 234, 174, 149, 93, 248,
        34, 32, 63, 23, 114, 69, 56, 80, 144, 227, 99, 96, 112,
    ];
    const TAR_BZ2_RIGHT: &[u8] = &[
        66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 98, 61, 218, 123, 0, 0, 114, 123, 128, 202, 144,
        0, 64, 64, 3, 119, 128, 0, 32, 98, 199, 158, 192, 8, 8, 32, 0, 84, 52, 167, 168, 0, 209,
        145, 136, 104, 218, 155, 80, 73, 83, 77, 26, 26, 13, 0, 6, 129, 244, 94, 49, 8, 28, 212,
        33, 23, 117, 10, 8, 62, 151, 32, 68, 129, 227, 8, 239, 9, 132, 217, 4, 104, 100, 13, 175,
        139, 34, 46, 101, 230, 56, 148, 209, 102, 146, 240, 211, 234, 46, 52, 92, 181, 216, 136,
        128, 252, 93, 201, 20, 225, 66, 65, 136, 247, 105, 236,
    ];
    let dl = tmp.path().join("l.deb");
    let dr = tmp.path().join("r.deb");
    fs::write(
        &dl,
        build_deb_fixture(&[("debian-binary", b"2.0\n"), ("data.tar.bz2", TAR_BZ2_LEFT)]),
    )
    .unwrap();
    fs::write(
        &dr,
        build_deb_fixture(&[("debian-binary", b"2.0\n"), ("data.tar.bz2", TAR_BZ2_RIGHT)]),
    )
    .unwrap();

    let (code, stdout, stderr) = run_cli(&[
        dl.to_str().unwrap(),
        dr.to_str().unwrap(),
        "--exclude",
        "data.tar.bz2/msg.txt",
        "--json",
        "-",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let deb_json: Value = serde_json::from_str(&stdout).unwrap();
    nodes.clear();
    collect_paths_with_kind(&deb_json["root"], &mut nodes);
    assert!(
        !nodes
            .iter()
            .any(|(p, _)| p == "data.tar.bz2/<bzip2-payload>/msg.txt"),
        "expected data.tar.bz2/msg.txt to be excluded transparently: {nodes:?}"
    );
}

#[test]
fn terminal_hides_redundant_raw_previews_unless_requested() {
    let tmp = TempDir::new().unwrap();
    let left_path = tmp.path().join("left.json");
    let right_path = tmp.path().join("right.json");
    fs::write(&left_path, r#"{"version":"1.0.0","target":"x86_64"}"#).unwrap();
    fs::write(&right_path, r#"{"target":"x86_64","version":"1.0.1"}"#).unwrap();

    let (code, stdout_default, stderr) =
        run_cli(&[left_path.to_str().unwrap(), right_path.to_str().unwrap()]);
    assert_eq!(code, 1, "stderr: {stderr}");
    assert!(
        stdout_default.contains("sizes:"),
        "stdout: {stdout_default}"
    );
    assert!(
        stdout_default.contains("structural [json.value] /version"),
        "stdout: {stdout_default}"
    );
    assert!(
        !stdout_default.contains("preview @0x"),
        "expected default terminal output to hide redundant raw previews: {stdout_default}"
    );

    let (code, stdout_raw, stderr) = run_cli(&[
        left_path.to_str().unwrap(),
        right_path.to_str().unwrap(),
        "--raw-previews",
    ]);
    assert_eq!(code, 1, "stderr: {stderr}");
    assert!(
        stdout_raw.contains("preview @0x"),
        "expected --raw-previews to emit preview lines: {stdout_raw}"
    );
}

#[test]
fn zip_supports_bzip2_and_zstd_entries_and_flags_unsupported() {
    const TAR_BZ2_LEFT: &[u8] = &[
        66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 227, 99, 96, 112, 0, 0, 114, 251, 128, 202, 144,
        0, 64, 64, 3, 119, 128, 0, 32, 102, 198, 158, 64, 8, 8, 32, 0, 84, 52, 167, 168, 0, 209,
        166, 76, 134, 53, 54, 160, 146, 166, 154, 52, 52, 26, 6, 129, 160, 125, 219, 198, 33, 3,
        154, 132, 35, 9, 66, 162, 15, 173, 200, 17, 48, 69, 132, 184, 133, 2, 108, 194, 34, 100,
        13, 189, 69, 145, 24, 51, 19, 15, 156, 209, 90, 151, 251, 100, 147, 234, 174, 149, 93, 248,
        34, 32, 63, 23, 114, 69, 56, 80, 144, 227, 99, 96, 112,
    ];
    const TAR_BZ2_RIGHT: &[u8] = &[
        66, 90, 104, 57, 49, 65, 89, 38, 83, 89, 98, 61, 218, 123, 0, 0, 114, 123, 128, 202, 144,
        0, 64, 64, 3, 119, 128, 0, 32, 98, 199, 158, 192, 8, 8, 32, 0, 84, 52, 167, 168, 0, 209,
        145, 136, 104, 218, 155, 80, 73, 83, 77, 26, 26, 13, 0, 6, 129, 244, 94, 49, 8, 28, 212,
        33, 23, 117, 10, 8, 62, 151, 32, 68, 129, 227, 8, 239, 9, 132, 217, 4, 104, 100, 13, 175,
        139, 34, 46, 101, 230, 56, 148, 209, 102, 146, 240, 211, 234, 46, 52, 92, 181, 216, 136,
        128, 252, 93, 201, 20, 225, 66, 65, 136, 247, 105, 236,
    ];

    let tmp = TempDir::new().unwrap();
    let zst_l = build_zstd_raw_frame(b"zstd old payload\n");
    let zst_r = build_zstd_raw_frame(b"zstd new payload\n");

    let zl = tmp.path().join("methods_l.zip");
    let zr = tmp.path().join("methods_r.zip");
    fs::write(
        &zl,
        build_zip_with_methods(&[
            ("bz_member.tar", 12, TAR_BZ2_LEFT, 2048),
            ("zst_member.txt", 93, &zst_l, 17),
        ]),
    )
    .unwrap();
    fs::write(
        &zr,
        build_zip_with_methods(&[
            ("bz_member.tar", 12, TAR_BZ2_RIGHT, 2048),
            ("zst_member.txt", 93, &zst_r, 17),
        ]),
    )
    .unwrap();

    let (code, stdout, stderr) =
        run_cli(&[zl.to_str().unwrap(), zr.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 1, "stderr: {stderr}");
    let json: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(json["complete"], true);
    let mut nodes = Vec::new();
    collect_paths_with_kind(&json["root"], &mut nodes);
    assert!(
        nodes
            .iter()
            .any(|(p, k)| p == "bz_member.tar/msg.txt" && k == "content_changed"),
        "expected bzip2 ZIP entry recursion diff: {nodes:?}"
    );
    assert!(
        nodes
            .iter()
            .any(|(p, k)| p == "zst_member.txt" && k == "content_changed"),
        "expected zstd ZIP entry diff: {nodes:?}"
    );

    // Unsupported compression method (14 = LZMA) must report exit 3 incomplete.
    let ul = tmp.path().join("lzma_l.zip");
    let ur = tmp.path().join("lzma_r.zip");
    fs::write(
        &ul,
        build_zip_with_methods(&[("item.bin", 14, b"fake-lzma-1", 11)]),
    )
    .unwrap();
    fs::write(
        &ur,
        build_zip_with_methods(&[("item.bin", 14, b"fake-lzma-2", 11)]),
    )
    .unwrap();
    let (code, stdout, stderr) =
        run_cli(&[ul.to_str().unwrap(), ur.to_str().unwrap(), "--json", "-"]);
    assert_eq!(code, 3, "stderr: {stderr}");
    let ujson: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(ujson["complete"], false);
    assert!(ujson["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "malformed_zip_entry"));
}
