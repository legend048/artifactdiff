# ArtifactDiff Progress Log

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
