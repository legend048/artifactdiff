# ArtifactDiff Agent Guide

Safe Rust recursive software artifact comparison engine and CLI (`E:\Programing\Own\artifactdiff`).
GitHub: `https://github.com/legend048/artifactdiff` (public, branch `main`).

## Current State

- **Version:** `0.3.2` (nested `--exclude` + prefix-scoped caches, `**/` zero-segment glob fix, cleaner terminal output with `--raw-previews`, ZIP `Bzip2`/`Zstd` decompression, `cargo-binstall` metadata).
- **Completed:** M1 (foundation), M2 (dir/ZIP/TAR/gzip + bounded spooler), M3 (Rayon scheduler + per-run dedup), M4 (ELF + Unix `ar`/`.deb`), M5 (persistent cache + script-free HTML), M6 (`proptest`, `cargo-fuzz`, benchmarks, docs, CI), `v0.2.0` (`redb` cache, `xz`/`zstd`, parallel ZIP, OS peak RSS), `v0.3.0` (`ByteDiffPreview`, `gimli` DWARF metadata, PE/Mach-O, pure-Rust `bzip2`, exact-hash `DiffKind::Renamed`, pure-Rust ZIP/ZIP64 CD reader with duplicate names, `--exclude`/`--ignore-metadata`, structured `JsonComparator`, Unix FIFO test), `v0.3.1` (crates.io publish, macOS CI, automated release workflow), and `v0.3.2` (local verification passing).
- **Checks passing on `v0.3.2` (Windows):** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (`102` passed, `0` failed), and `cargo package --allow-dirty -p artifactdiff-core`. Earlier `v0.3.0` Linux checks: `diffoscope 314` benchmark (`zip_1000_t8`: `42.17 ms`, `358.45x`) and `cargo +nightly fuzz run fuzz_parsers -- -max_total_time=60` (`120,263` runs, `0` crashes).

## Architecture & Dependency Direction

- `crates/artifactdiff-core`: data model, `ArtifactPath` (lossless bytes + duplicate `occurrence`), `BudgetTracker`, `BoundedSpoolWriter`/`spool_reader_bounded`, `Scheduler`, `RunDedupCache`, `PersistentCache` (`redb`), `ComparisonEngine`. **Must not depend on formats, report, or CLI.**
- `crates/artifactdiff-formats`: `raw`, `text`, `json`, `directory`, `zip` (pure-Rust CD + ZIP64), `tar`, `gzip`, `bzip2`, `xz`, `zstd`, `elf`/`pe`/`macho` (`object` + `gimli`), `ar`. Pure-Rust deps only (avoid C/C++ build deps).
- `crates/artifactdiff-report`: `terminal` (escaped), `json` (`schema_version: 1`), `html` (self-contained, script-free, escaped).
- `crates/artifactdiff-cli`: CLI binary `artifactdiff` and integration tests (`cli_m1.rs`..`cli_m5.rs`, `cli_v02.rs`, `cli_v03.rs`).
- `fuzz/`: excluded from workspace so `cargo test --workspace` works on stable Rust.
- `benches/run_benchmarks.py`: deterministic end-to-end benchmark harness with optional `--diffoscope` and POSIX `os.wait4` OS peak RSS.

## Non-Negotiable Invariants

- Keep `unsafe_code = "forbid"` and `missing_debug_implementations = "warn"` in workspace lints.
- Commit `Cargo.lock` for the CLI workspace.
- Never follow symlinks implicitly, open special files, extract to archive-controlled paths, execute artifacts, invoke external format tools, or do network I/O.
- Never mask differing raw bytes as `Identical` (retain residual `ByteSummary` and `residual_raw_difference`).
- Never cache incomplete nodes in `RunDedupCache` or `PersistentCache`; keep cache keys directional `(left, right)`.
- Exit codes: `0` identical, `1` different, `2` fatal usage/I/O error, `3` incomplete (even when differences were found).
- Never fabricate benchmark, fuzz, or test numbers; record actual results in `docs/PROGRESS.md` and `docs/BENCHMARKS.md`.

## Windows Build & Verify Commands

VS 18 Insiders on this machine is missing `msvcrt.lib`. Always use VS 2019 BuildTools (`14.29.30133`):

```powershell
cmd /c 'call "C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul && set "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Tools\MSVC\14.29.30133\bin\Hostx64\x64\link.exe" && cd /d "E:\Programing\Own\artifactdiff" && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace'
```

## WSL2 Linux Benchmarks & Fuzzing

`Ubuntu-24.04` WSL2 has `diffoscope 314` (`diffoscope-minimal` + `binutils` + `unzip`), `rustc 1.100.1` stable, `rustc 1.103.0-nightly`, and `cargo-fuzz 0.13.2`. Copy the repo (excluding `target/` and `.git/`) to `$HOME/artifactdiff_linux` so runs use native ext4 rather than `/mnt/e`:

```bash
cargo build --release -p artifactdiff-cli
python3 benches/run_benchmarks.py --bin ./target/release/artifactdiff --diffoscope "$(which diffoscope)" --trials 3 --timeout 30
cargo +nightly fuzz run fuzz_parsers -- -max_total_time=30
```

## Known Limitations

- ZIP compression methods other than `Stored` (`0`), `Deflate` (`8`), `Bzip2` (`12`), and `Zstd` (`93`) are reported as `Incomplete`.
- `.deb` `lz4` members are flagged with `unsupported_compression_codec` and compared raw (`gzip`, `bzip2`, `xz`, `zstd` are natively supported).
- ELF/PE/Mach-O parsing loads up to `max_elf_bytes` (`32 MiB` default) into memory; DWARF extraction covers CU metadata (`DW_AT_name`, `DW_AT_comp_dir`, `DW_AT_producer`, capped at `64` units / `128` diffs) without disassembly.
- `ManagedMemory` and timeouts are cooperative, not hard OS limits.
- Record verified updates in `docs/PROGRESS.md` after each change.
