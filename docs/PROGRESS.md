# ArtifactDiff Progress Log

## v0.3.2 — Nested `--exclude` Fixes, Terminal Polish, and ZIP Codecs

**Status:** Complete locally (pending git commit/tag/push and crates.io publish)

### Files created or updated
- Workspace & CLI manifests: `Cargo.toml` (bumped to `0.3.2`, pinned internal dep versions), `crates/artifactdiff-cli/Cargo.toml` (added `[package.metadata.binstall]` metadata matching `.github/workflows/release.yml`)
- Core: `crates/artifactdiff-core/src/path.rs` (1D rolling DP `glob_matches` with `**/` zero-segment root matching), `crates/artifactdiff-core/src/cache.rs` (`DedupKey::exclude_prefix` + `with_exclude_prefix`), `crates/artifactdiff-core/src/engine.rs` (`compare_child_with_digests_at`, `effective_exclude_prefix`, prefix-scoped persistent cache digest)
- Formats: `crates/artifactdiff-formats/src/{tar,zip,ar}.rs` (pass member segment via `compare_child_with_digests_at`), `crates/artifactdiff-formats/src/zip.rs` (wired pure-Rust `bzip2-rs` method `12` and `ruzstd` method `93`)
- Report & CLI: `crates/artifactdiff-report/src/terminal.rs` + `src/lib.rs` (`TerminalOptions`, `render_terminal_with_options`, hide redundant `preview @0x...` lines when `TextHunk`/`StructuralChange` exist), `crates/artifactdiff-cli/src/main.rs` (`--raw-previews`)
- Tests & docs: `crates/artifactdiff-cli/tests/cli_v03.rs` (3 new integration tests), `README.md`, `AGENTS.md`, `docs/SECURITY.md`, `docs/ARCHITECTURE.md`, `docs/PROGRESS.md`

### Verification results
1. Windows (`VS 2019 BuildTools 14.29.30133`):
   - `cargo fmt --all -- --check`: passed (exit 0).
   - `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings in crate code; Cargo emitted `redundant_homepage` manifest warnings because `homepage` equals `repository`).
   - `cargo test --workspace`: passed (**102 passed, 0 failed**: 27 core, 11 formats, 5 proptests, 4 report, 1 CLI unit, 12 M1, 8 M2, 5 M3, 6 M4, 4 M5, 4 v0.2, 15 v0.3).
   - `cargo package --allow-dirty -p artifactdiff-core`: passed (exit 0).

---

## v0.3.1 — Packaging Metadata, macOS CI, and Automated Releases

**Status:** Complete (released on GitHub and published to crates.io)

### Files created or updated
- Workspace & crate manifests: `Cargo.toml`, `crates/artifactdiff-{core,formats,report,cli}/Cargo.toml` (bumped to `0.3.1`, added crates.io metadata and descriptions, pinned internal dep versions)
- CI & release automation: `.github/workflows/ci.yml` (added `macos-latest`), `.github/workflows/release.yml` (new tag-triggered Linux `x86_64`, Windows `x86_64`, macOS `aarch64` build + `SHA256SUMS.txt` + GitHub Release upload)
- Docs: `README.md` (fixed `zip_1000_t8` to `42.17 ms` / `358.45x`, added `manifest.json` raw-preview note, added `cargo install artifactdiff-cli` + macOS binary + `v0.3.1` links), `AGENTS.md`

---

## v0.3.0 — Actionable Binary Diffs, Archive Completeness, Filtering, and JSON

**Status:** Complete (released and tagged v0.3.0)

### Milestones & files created or updated
- **M3.1 (`0cac466`):** `Cargo.toml` (bumped to `0.3.0`, added `gimli = "0.31"`, enabled `pe`/`macho` on `object`), `ByteDiffPreview` in `artifactdiff-core`/`raw.rs`/`terminal.rs`/`html.rs`, `CACHE_SCHEMA_VERSION = 2`, `Format::{Pe, MachO}`, `PeComparator`, `MachOComparator`, bounded `gimli` DWARF unit metadata diffing in `elf.rs`, `cli_v03.rs`.
- **M3.2 (`30fad92`):** pure-Rust `bzip2-rs = "0.1"` (`src/bzip2.rs`, `Format::Bzip2`, `ar.rs` now flags `lz4`), exact-hash `DiffKind::Renamed` detection across `directory.rs`/`tar.rs`/`zip.rs`, pure-Rust ZIP + ZIP64 Central Directory reader supporting duplicate member names (`name#occurrence`), updated `cli_m2.rs` and `cli_m4.rs`.
- **M3.3 (`a27a302`):** `glob_matches` in `path.rs`, `--exclude <GLOB>` and `--ignore-metadata` in `CompareOptions`/`CompareContext`/`semantic_options_digest`/`main.rs`, wired into `directory.rs`/`tar.rs`/`zip.rs`/`ar.rs`, structured `JsonComparator` (`src/json.rs`) dispatched from `text.rs`.
- **M3.4:** `#[cfg(unix)] unix_fifo_classified_without_opening_stream` in `cli_v03.rs`, expanded `proptests.rs` to 12 magic prefixes, new fuzz seeds (`seed_json`, `seed_bzip2`, `seed_macho`, `seed_pe`), updated docs.

### Verification results
1. Windows (`rustc 1.99.0`, VS 2019 BuildTools `14.29.30133`):
   - `cargo fmt --all -- --check`: passed (exit 0).
   - `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings).
   - `cargo test --workspace`: passed (**98 passed, 0 failed**).
   - `cargo build --release -p artifactdiff-cli`: passed (`23.42s`).
2. Linux WSL2 (`Ubuntu-24.04`, native ext4, `rustc 1.100.1`):
   - `cargo test --workspace`: passed (**99 passed, 0 failed**, including `unix_fifo_classified_without_opening_stream`).
3. Fuzz run (`Ubuntu-24.04` WSL2, `rustc 1.103.0-nightly`, `cargo-fuzz 0.13.2`):
   - `cargo +nightly fuzz run fuzz_parsers -- -max_total_time=60`: **120,263 runs in 61s**, `cov: 5190`, `ft: 10742`, `corp: 803/89Kb`, **0 crashes, 0 panics, 0 invariant violations**.
4. Linux WSL2 Benchmarks vs `diffoscope 314` (10 shared workloads, 3 trials, 30s timeout, OS peak RSS via `os.wait4`):
   - `identical_64m`: `91.25 ms` vs `296.18 ms` (**3.25x**), RSS `25.46` vs `28.78 MiB`.
   - `changed_64m_early`: `77.13 ms` vs `>30,000 ms` timeout, RSS `25.46` vs `1,586.84 MiB`.
   - `changed_64m_late`: `74.10 ms` vs `>30,000 ms` timeout, RSS `25.46` vs `1,587.00 MiB`.
   - `tar_1000_t8`: `69.08 ms` vs `8,778.01 ms` (**127.07x**), RSS `27.53` vs `58.84 MiB`.
   - `zip_1000_t8`: `42.17 ms` vs `15,115.90 ms` (**358.45x**), RSS `27.53` vs `79.54 MiB`.
   - `nested_targz_pruning`: `14.36 ms` vs `1,671.05 ms` (**116.37x**), RSS `27.53` vs `54.58 MiB`.
   - `nested_tarbz2_pruning`: `20.50 ms` vs `1,716.15 ms` (**83.71x**), RSS `27.53` vs `52.61 MiB`.
   - `json_large_reordered`: `18.31 ms` vs `1,072.81 ms` (**58.59x**), RSS `27.53` vs `36.23 MiB`.
   - `tar_500_renames`: `22.51 ms` vs `2,522.99 ms` (**112.08x**), RSS `27.53` vs `46.07 MiB`.
   - `zip_dup_entries`: `16.61 ms` vs `4,605.79 ms` (**277.29x**), RSS `27.53` vs `49.34 MiB`.
   - `cache_tar_1000_cold`: `120.75 ms`; `cache_tar_1000_warm`: `33.71 ms` (`cache_hits = 1`, `peak_mem = 0`).
5. Windows `v0.3.0` end-to-end & Criterion microbenchmarks (`Windows-10-10.0.26300-SP0`, `rustc 1.99.0`, `3` trials / `100` Criterion samples):
   - `identical_64m`: `140.74 ms`, `changed_64m_early`: `144.74 ms`, `changed_64m_late`: `129.77 ms`.
   - `tar_1000_t1`/`t2`/`t4`/`t8`: `157.91` / `151.16` / `129.63` / `110.79 ms`.
   - `zip_1000_t1`/`t4`/`t8`: `559.77` / `340.15` / `282.45 ms`.
   - `nested_targz_pruning`: `70.47 ms`; `nested_tarbz2_pruning`: `77.84 ms`; `json_large_reordered`: `42.46 ms`; `tar_500_renames`: `98.30 ms`; `zip_dup_entries`: `122.43 ms`; `limit_gzip_1m`: `29.40 ms` (exit `3`).
   - `cache_tar_1000_cold`: `217.28 ms`; `cache_tar_1000_warm`: `73.15 ms` (`cache_hits = 1`, `peak_mem = 0`).
   - Criterion (`artifactdiff-formats`): `raw_identical_1m` `1.7202 ms`, `raw_diff_1m_early` `1.8104 ms`, `raw_diff_1m_late` `1.8676 ms`, `text_diff_500_lines` `276.22 µs`, `format_detect_sample` `616.29 ns`, `spool_64k_in_memory` `33.661 µs`.
6. Release & docs: added `Installation` and captured `Example Output` sections to `README.md`, and attached `x86_64` Windows `.zip`, Linux `.tar.gz`, and `SHA256SUMS.txt` assets to GitHub Release `v0.3.0`.

---

## v0.2.0 — Performance, Modern Codecs, and Fuzz Verification

**Status:** Complete (released and tagged v0.2.0)

### Files created or updated
- Workspace root: `Cargo.toml` (bumped to `0.2.0`, added `redb = "2"`, `lzma-rs = "0.3"`, `ruzstd = "0.7"`), `Cargo.lock`, `README.md`
- `crates/artifactdiff-core`: `Cargo.toml` (`redb`), `src/spool.rs` (`BoundedSpoolWriter`), `src/artifact.rs` (`Format::{Xz, Zstd}`), `src/cache.rs` (`redb` transactional cache + `put_batch` + indexed `(seq, hash)` eviction), `src/engine.rs` (`pending_cache_writes` batched flush), `src/lib.rs`
- `crates/artifactdiff-formats`: `Cargo.toml` (`lzma-rs`, `ruzstd`), `src/xz.rs` (new), `src/zstd.rs` (new), `src/ar.rs` (only `bzip2` flagged unsupported), `src/zip.rs` (parallel chunked decompression with per-worker handles), `src/lib.rs`
- `crates/artifactdiff-cli`: `Cargo.toml` (dev-dep `lzma-rs`), `tests/cli_m4.rs` (`data.tar.bz2`), `tests/cli_m5.rs` (`cache.redb`), `tests/cli_v02.rs` (new)
- `benches/run_benchmarks.py` (POSIX `os.wait4` OS peak RSS measurement)
- Docs: `docs/BENCHMARKS.md`, `docs/SECURITY.md`, `docs/PROGRESS.md`

### Verification results
1. Windows (`rustc 1.99.0`, VS 2019 BuildTools `14.29.30133`):
   - `cargo fmt --all -- --check`: passed (exit 0).
   - `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings).
   - `cargo test --workspace`: passed (exit 0, **85 passed, 0 failed**: 26 core, 11 formats, 5 proptests, 3 report, 1 CLI unit, 12 M1, 8 M2, 5 M3, 6 M4, 4 M5, 4 v0.2).
   - `cargo build --release -p artifactdiff-cli`: passed (11.06s).
   - Windows `redb` cache bench (`tar_1000`): cold dropped from `1,180.99 ms` (v0.1 JSON) to **`133.96 ms`** (**8.8x faster**); warm `36.00 ms`.
2. Linux WSL2 (`Ubuntu-24.04`, native ext4, `rustc 1.100.1`, `diffoscope 314`, 3 trials, 30s timeout, OS peak RSS via `os.wait4`):
   - `identical_64m`: `100.73 ms` vs `250.23 ms` (**2.48x**), RSS `24.67` vs `28.73 MiB`.
   - `changed_64m_early`: `75.86 ms` vs `>30,000 ms` timeout, RSS `24.67` vs `1,587.12 MiB`.
   - `changed_64m_late`: `82.73 ms` vs `>30,000 ms` timeout, RSS `24.67` vs `1,590.14 MiB`.
   - `tar_1000_t8`: `57.31 ms` vs `9,012.16 ms` (**157.25x**), RSS `26.17` vs `59.31 MiB`.
   - `zip_1000_t8`: `55.56 ms` (down from `115.51 ms` in v0.1.0) vs `15,787.72 ms` (**284.16x**), RSS `26.17` vs `78.90 MiB`.
   - `nested_targz_pruning`: `11.52 ms` vs `1,747.39 ms` (**151.68x**), RSS `26.17` vs `54.45 MiB`.
   - `cache_tar_1000_cold`: `92.17 ms`; `cache_tar_1000_warm`: `22.82 ms` (`cache_hits = 1`, `peak_mem = 0`).
3. Fuzz smoke run (`Ubuntu-24.04` WSL2, `rustc 1.103.0-nightly`, `cargo-fuzz 0.13.2`):
   - `cargo +nightly fuzz run fuzz_parsers -- -max_total_time=30`: **88,591 runs in 31s**, `cov: 4682`, `ft: 9898`, `corp: 705/96Kb`, **0 crashes, 0 panics, 0 invariant violations**.

---

## Milestone 6 — Validation and Release v0.1

**Status:** Complete (v0.1 gates passed; unavailable external tools documented below)

### Files created or updated
- Workspace root: `Cargo.toml` (added `proptest = "1"`, `exclude = ["fuzz"]`, `license = "MIT"`), `Cargo.lock`, `LICENSE` (new), `README.md`
- Property tests: `crates/artifactdiff-formats/Cargo.toml` (dev-deps `proptest`, `serde_json`), `crates/artifactdiff-formats/tests/proptests.rs` (new)
- Fuzz target & corpus: `fuzz/Cargo.toml` (new), `fuzz/fuzz_targets/fuzz_parsers.rs` (new), `fuzz/corpus/fuzz_parsers/{seed_text,seed_elf,seed_zip,seed_gzip,seed_ar}` (new)
- Benchmark harness: `benches/run_benchmarks.py` (new)
- CI: `.github/workflows/ci.yml` (new, `ubuntu-latest` + `windows-latest`)
- Docs: `docs/ARCHITECTURE.md` (new), `docs/SECURITY.md` (new), `docs/BENCHMARKS.md` (new), `docs/PROGRESS.md`

### Verification results
Toolchain: `rustc 1.99.0`, `cargo 1.99.0`, `clippy 0.1.99`, `rustfmt 1.10.0`.
Build env: VS 2019 BuildTools (`14.29.30133`) via `vcvars64.bat` and `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` (VS 18 Insiders is missing `msvcrt.lib`).

1. `cargo fmt --all -- --check`: passed (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings).
3. `cargo test --workspace`: passed (exit 0, 81 passed, 0 failed, 0 ignored):
   - `artifactdiff-core` unit tests: 26 passed
   - `artifactdiff-formats` unit tests: 11 passed
   - `artifactdiff-formats` property tests (`tests/proptests.rs`): 5 passed
   - `artifactdiff-report` unit tests: 3 passed
   - `artifactdiff-cli` unit tests: 1 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m1.rs`): 12 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m2.rs`): 8 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m3.rs`): 5 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m4.rs`): 6 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m5.rs`): 4 passed
   - doc-tests: 0 run across workspace crates
4. `cargo build --release -p artifactdiff-cli`: passed (exit 0, 10.83s).
5. `python benches/run_benchmarks.py --trials 5`: passed (exit 0); exact raw numbers recorded in `docs/BENCHMARKS.md`.
   - `identical_64m`: `112.05 ms` median, `131,072` B peak managed memory.
   - `changed_64m_early` / `late`: `97.49 ms` / `97.23 ms` median, `131,072` B peak managed memory.
   - `tar_1000` (`t1`/`t2`/`t4`/`t8`): `85.82` / `83.92` / `87.20` / `84.88 ms`.
   - `zip_1000` (`t1`/`t4`/`t8`): `95.53` / `93.83` / `93.69 ms`.
   - `nested_targz_pruning`: `55.67 ms`.
   - `limit_gzip_1m`: `26.35 ms`, exit `3` (`complete = False`).
   - `cache_tar_1000_cold` (1 trial): `1180.99 ms`; `cache_tar_1000_warm`: `31.99 ms` (`cache_hits = 1`, `peak_mem = 0`).
6. `cargo bench -p artifactdiff-formats` (`criterion 0.5.1`, 100 samples): passed (exit 0); exact intervals recorded in `docs/BENCHMARKS.md`:
   - `raw_identical_1m`: `1.4787 ms`
   - `raw_diff_1m_early`: `1.4860 ms`
   - `raw_diff_1m_late`: `1.5079 ms`
   - `text_diff_500_lines`: `195.67 µs`
   - `format_detect_sample` (6 samples): `557.01 ns`
   - `spool_64k_in_memory`: `25.979 µs`

### Checks and baselines
- Head-to-head Diffoscope baseline comparison: **completed in `Ubuntu-24.04` WSL2** against `diffoscope 314` (`diffoscope-minimal` + `binutils` + `unzip`) with `rustc 1.100.1` on native ext4 (3 trials, 30s timeout; exact numbers recorded in `docs/BENCHMARKS.md` and `README.md`):
  - `identical_64m`: `115.97 ms` vs `267.00 ms` (`2.30x`)
  - `changed_64m_early` / `changed_64m_late`: `116.77 ms` / `115.58 ms` vs `>30000 ms` (Diffoscope timeout)
  - `tar_1000_t8`: `65.09 ms` vs `8000.30 ms` (`122.92x`)
  - `zip_1000_t8`: `115.51 ms` vs `14640.16 ms` (`126.75x`)
  - `nested_targz_pruning`: `16.81 ms` vs `1522.95 ms` (`90.62x`)
- `cargo fuzz run fuzz_parsers`: `cargo-fuzz` is not installed yet (the target manifest, source, and seed corpus are ready for nightly Linux CI).
- Linux-only Unix special-file classification (`fifo`, `socket`, `char_device`, `block_device`) has not been executed in unit tests on Linux yet.

### v0.1 Definition-of-Done Checklist
- [x] Raw, text, directory, ZIP, TAR/gzip, basic ELF, and Unix `ar`/`.deb` comparison work end-to-end.
- [x] Recursive differences, metadata changes, and residual raw differences are correctly represented.
- [x] Bounded streaming/spooling, concurrency, resource accounting, and incomplete states are tested.
- [x] Per-run deduplication and optional persistent versioned cache work.
- [x] Terminal, versioned JSON, and script-free HTML output are deterministic and documented.
- [x] Tests (81), clippy, formatting, and property tests pass; unavailable fuzz/Diffoscope checks documented.
- [x] Reproducible measurements and honest limitations published in `docs/BENCHMARKS.md` and `docs/SECURITY.md`.

---

## Earlier Milestones
- **Milestone 5 (Persistent Cache & Safe HTML):** Complete, pushed as `a353e17` (76 tests passing).
- **Milestone 4 (ELF & Debian `ar`):** Complete, pushed as `08b77ce` (67 tests passing).
- **Milestone 3 (Performance Engine):** Complete, pushed in `dd10267` (61 tests passing).
- **Milestone 2 (Recursive Formats):** Complete, pushed in `dd10267` (50 tests passing).
- **Milestone 1 (Foundation):** Complete, pushed in `dd10267` (37 tests passing).
