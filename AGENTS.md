# ArtifactDiff Agent Guide

Safe Rust recursive software artifact comparison engine and CLI (`E:\Programing\Own\artifactdiff`).
GitHub: `https://github.com/legend048/artifactdiff` (public, branch `main`).

## Current State

- **Version:** `0.2.0` (released and tagged `v0.2.0` on `main`).
- **Completed:** M1 (foundation), M2 (dir/ZIP/TAR/gzip + bounded spooler), M3 (Rayon scheduler + per-run dedup), M4 (ELF + Unix `ar`/`.deb`), M5 (persistent cache + script-free HTML), M6 (`proptest`, `cargo-fuzz` target, benchmarks, docs, CI), and `v0.2.0` (batched `redb` cache, pure-Rust `xz`/`zstd` via `lzma-rs`/`ruzstd`, parallel ZIP decompression, POSIX `os.wait4` OS peak RSS, 30s WSL2 fuzz smoke run).
- **Checks passing on `v0.2.0`:** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (`85` passed, `0` failed), `cargo build --release -p artifactdiff-cli`, Linux `diffoscope 314` benchmark, and `cargo +nightly fuzz run fuzz_parsers -- -max_total_time=30` (`88,591` runs, `0` crashes).

## Architecture & Dependency Direction

- `crates/artifactdiff-core`: data model, `ArtifactPath` (lossless bytes + duplicate `occurrence`), `BudgetTracker`, `BoundedSpoolWriter`/`spool_reader_bounded`, `Scheduler`, `RunDedupCache`, `PersistentCache` (`redb`), `ComparisonEngine`. **Must not depend on formats, report, or CLI.**
- `crates/artifactdiff-formats`: `raw`, `text`, `directory`, `zip`, `tar`, `gzip`, `xz`, `zstd`, `elf`, `ar`. Pure-Rust deps only (avoid C/C++ build deps).
- `crates/artifactdiff-report`: `terminal` (escaped), `json` (`schema_version: 1`), `html` (self-contained, script-free, escaped).
- `crates/artifactdiff-cli`: CLI binary `artifactdiff` and integration tests (`cli_m1.rs`..`cli_m5.rs`, `cli_v02.rs`).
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

- Duplicate ZIP member names report `Incomplete` (`duplicate_zip_entries`) because `zip` v2.6.1 collapses duplicate central-directory names internally; ZIP64 CD duplicate scanning is not implemented.
- `.deb` `bzip2` members are flagged with `unsupported_compression_codec` and compared raw.
- ELF parsing loads up to `max_elf_bytes` (`32 MiB` default) into memory; DWARF (`gimli`) and disassembly are not implemented.
- `ManagedMemory` and timeouts are cooperative, not hard OS limits.
- Record verified updates in `docs/PROGRESS.md` after each change.
