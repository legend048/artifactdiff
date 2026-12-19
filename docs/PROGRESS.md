# ArtifactDiff Progress Log

## Milestone 3 — Performance Engine

**Status:** Complete (M3 gate passed)

### Files created or updated
- Workspace root: `Cargo.toml` (added `rayon = "1"`), `Cargo.lock`, `README.md`
- `crates/artifactdiff-core`: `Cargo.toml` (added `rayon`), `src/scheduler.rs` (new), `src/cache.rs` (new), `src/budget.rs` (`max_queued_tasks`, `BudgetResource::Cancelled`, `cancel`, `is_cancelled`, `try_reserve_queued_task`, `TaskSlotGuard`, `record_cache_hit`, `ComparisonStats::{cache_hits, peak_queued_tasks}`), `src/engine.rs` (`CompareOptions::threads`, `CompareContext::{scheduler, dedup_cache, compare_child_with_digests}`), `src/lib.rs`
- `crates/artifactdiff-formats`: `src/directory.rs`, `src/tar.rs`, `src/zip.rs`, `src/gzip.rs`, `src/raw.rs` (test initializers)
- `crates/artifactdiff-report`: `src/terminal.rs` (print `cache_hits` and `peak_queued_tasks` in `--stats`)
- `crates/artifactdiff-cli`: `src/main.rs` (`--threads` flag, validated `>= 1`), `tests/cli_m3.rs` (new)

### Key design notes
- `Scheduler` wraps an optional fixed-size `rayon::ThreadPool` (`None` when `workers == 1` to avoid pool overhead). Backpressure uses non-blocking `BudgetTracker::try_reserve_queued_task()`: when `max_queued_tasks` is reached, overflow items run inline on the calling thread rather than waiting on capacity held by child tasks, preventing nested deadlocks.
- On the first fatal `CompareError`, `Scheduler::map_parallel` calls `budget.cancel()` so sibling tasks exit cooperatively at the next `check_deadline()` check, releasing all RAII guards.
- `RunDedupCache` uses directional keys `(comparator_id, left_blake3, right_blake3, shallow)`, strips root paths before storing, respects bounded capacity (`16,384` entries default), never caches incomplete nodes, and charges estimated report bytes on every cache hit.
- `DirectoryComparator`, `TarComparator`, and `ZipComparator` dispatch independent matched entry comparisons via `Scheduler::map_parallel`. `TarComparator`, `ZipComparator`, and `GzipComparator` call `compare_child_with_digests` for per-run deduplication.
- Canonical sorting in `ComparisonEngine` preserves identical JSON output across worker counts.

### Verification results
Toolchain: `rustc 1.99.0`, `cargo 1.99.0`, `clippy 0.1.99`, `rustfmt 1.10.0`.
Build env: VS 2019 BuildTools (`14.29.30133`) via `vcvars64.bat` and `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` (VS 18 Insiders is missing `msvcrt.lib`).

1. `cargo fmt --all -- --check`: passed (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings).
3. `cargo test --workspace`: passed (exit 0, 61 passed, 0 failed, 0 ignored):
   - `artifactdiff-core` unit tests: 22 passed
   - `artifactdiff-formats` unit tests: 11 passed
   - `artifactdiff-report` unit tests: 2 passed
   - `artifactdiff-cli` unit tests: 1 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m1.rs`): 12 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m2.rs`): 8 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m3.rs`): 5 passed
   - doc-tests: 0 run across workspace crates
4. `cargo build --release -p artifactdiff-cli`: passed (exit 0, 26.22s).

### Release timing smoke check (single run, not a formal benchmark)
- Host CPU: `AMD Ryzen AI 9 HX 370 w/ Radeon 890M (24 logical processors)`
- Workload: generated 200-entry TAR (200 lines per entry, 100 changed entries)
- `--threads 1`: `exit=1 elapsed_ms=37 bytes_read=3910880 expanded_bytes=1432800 peak_mem=1439388 peak_temp=0 cache_hits=0 peak_queued=0`
- `--threads 8`: `exit=1 elapsed_ms=28 bytes_read=3910880 expanded_bytes=1432800 peak_mem=1439412 peak_temp=0 cache_hits=0 peak_queued=198`
- Observation: for small (~3.5 KB) entries, sequential TAR scanning and initial raw comparison dominate the runtime floor; formal multi-trial benchmarks with larger workloads are scheduled for M6.

### Known limitations and unresolved items
- `ZipComparator` and `TarComparator` still scan/spool archive entries sequentially before dispatching recursive comparisons in parallel.
- `RunDedupCache` is per-run in-memory only; persistent disk caching is deferred to Milestone 5.
- `DirectoryComparator` does not pre-hash files, so duplicate directory entries do not hit `RunDedupCache`.
- Duplicate ZIP member names report `Incomplete` (`duplicate_zip_entries`) due to `zip` v2.6.1 central-directory deduplication; ZIP64 central-directory duplicate detection is skipped.
- ELF and Debian `ar` comparators are deferred to Milestone 4.
- HTML reporting and persistent cache are deferred to Milestone 5.
- Single timing run above is a smoke check only; formal repeated-trial benchmarking against a pinned Diffoscope baseline belongs to Milestone 6.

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
