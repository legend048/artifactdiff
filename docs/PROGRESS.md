# ArtifactDiff Progress Log

## Milestone 4 — Binary Intelligence

**Status:** Complete (M4 gate passed)

### Files created or updated
- Workspace root: `Cargo.toml` (added `ar = "0.9"`, `object = { version = "0.36", default-features = false, features = ["read_core", "elf"] }`), `Cargo.lock`, `README.md`
- `crates/artifactdiff-core`: `src/artifact.rs` (`Format::{Elf, Ar}` and magic detection), `src/budget.rs` (`max_elf_bytes: 32 MiB`), `src/difference.rs` (`DiffDetail::StructuralChange`, included in `has_differences()`), `src/cache.rs` (report byte estimate for `StructuralChange`)
- `crates/artifactdiff-formats`: `Cargo.toml`, `src/elf.rs` (new), `src/ar.rs` (new), `src/raw.rs` (report byte estimate for `StructuralChange`), `src/lib.rs` (registered `ArComparator` and `ElfComparator`)
- `crates/artifactdiff-report`: `src/terminal.rs` (render `DiffDetail::StructuralChange` with terminal escaping)
- `crates/artifactdiff-cli`: `Cargo.toml` (dev-dep `ar`), `tests/cli_m4.rs` (new)

### Key design notes
- Pure-Rust binary and archive parsing (`object 0.36.7` with `read_core`+`elf`, `ar 0.9.0`). No C/C++ build dependencies added.
- `ElfComparator` bounds memory against `max_elf_bytes` (32 MiB default), parses borrowed slices via `object::File::parse`, compares header fields, GNU build ID note, sections (duplicate names preserved via `OccurrenceTracker` with size/addr/flags/BLAKE3), static/dynamic symbols (capped at 256 diffs), and dynamic imports (capped at 256 diffs). Always retains residual raw `ByteSummary` and emits `residual_raw_difference` when raw bytes differ but parsed structures match.
- `ArComparator` scans Unix `ar` / Debian `.deb` archives sequentially, preserves raw member names, duplicate occurrences, metadata (`mode`, `uid`, `gid`, `mtime`), and member order. Dispatches changed members in parallel via `Scheduler::map_parallel` and `compare_child_with_digests`, and flags unsupported compression codecs (`xz`, `zstd`, `bzip2`) explicitly via `unsupported_compression_codec`.

### Verification results
Toolchain: `rustc 1.99.0`, `cargo 1.99.0`, `clippy 0.1.99`, `rustfmt 1.10.0`.
Build env: VS 2019 BuildTools (`14.29.30133`) via `vcvars64.bat` and `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` (VS 18 Insiders is missing `msvcrt.lib`).

1. `cargo fmt --all -- --check`: passed (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings).
3. `cargo test --workspace`: passed (exit 0, 67 passed, 0 failed, 0 ignored):
   - `artifactdiff-core` unit tests: 22 passed
   - `artifactdiff-formats` unit tests: 11 passed
   - `artifactdiff-report` unit tests: 2 passed
   - `artifactdiff-cli` unit tests: 1 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m1.rs`): 12 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m2.rs`): 8 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m3.rs`): 5 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m4.rs`): 6 passed
   - doc-tests: 0 run across workspace crates

### Known limitations and unresolved items
- ELF parsing loads bounded inputs up to `max_elf_bytes` (32 MiB default) into memory for slice-based `object::File::parse`; larger binaries fall back to raw comparison with `elf_size_limit`.
- DWARF debugging info (`gimli`) and disassembly are not implemented.
- Debian `.deb` members compressed with `xz`, `zstd`, or `bzip2` are detected and compared as raw bytes with `unsupported_compression_codec` diagnostic (only `gzip` and uncompressed `.tar` are decompressed).
- Symbol and dynamic-import diff reporting is capped at `256` entries per category.
- Persistent disk caching and HTML reporting are deferred to Milestone 5.
- Formal benchmarks, fuzz targets, property tests, and CI workflows are deferred to Milestone 6.
- Duplicate ZIP member names still report `Incomplete` (`duplicate_zip_entries`) due to `zip` v2.6.1 central-directory deduplication.

---

## Milestone 3 — Performance Engine

**Status:** Complete (M3 gate passed)

### Verification results (at M3 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 61 passed, 0 failed (22 core, 11 formats, 2 report, 1 CLI unit, 12 M1, 8 M2, 5 M3).
- `cargo build --release -p artifactdiff-cli`: passed (26.22s).
- Smoke run (200-entry TAR, single run): `--threads 1` = 37 ms; `--threads 8` = 28 ms (`peak_queued=198`).

---

## Milestone 2 — Recursive Formats

**Status:** Complete (M2 gate passed)

### Verification results (at M2 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 50 passed, 0 failed (16 core, 11 formats, 2 report, 1 CLI unit, 12 M1, 8 M2).

---

## Milestone 1 — Foundation

**Status:** Complete (M1 gate passed)

### Verification results (at M1 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 37 passed, 0 failed (13 core, 9 formats, 2 report, 1 CLI unit, 12 CLI integration).
