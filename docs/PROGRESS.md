# ArtifactDiff Progress Log

## Milestone 5 — Persistent Cache and Safe HTML Reporting

**Status:** Complete (M5 gate passed)

### Files created or updated
- `crates/artifactdiff-core`: `Cargo.toml` (added `serde_json`), `src/comparator.rs` (`Comparator::version()`), `src/cache.rs` (`PersistentCache`, `PersistentCacheConfig`, `PersistentCacheKey`, `semantic_options_digest`, `default_cache_dir`, `CACHE_SCHEMA_VERSION`, `DEFAULT_PERSISTENT_CACHE_MAX_BYTES`, `MAX_CACHE_ENTRY_BYTES`), `src/engine.rs` (`CompareOptions::persistent_cache`, `CompareContext::{persistent_cache, semantic_options_digest}`, top-level streaming hash cache lookup), `src/lib.rs`
- `crates/artifactdiff-report`: `src/html.rs` (new), `src/lib.rs`
- `crates/artifactdiff-cli`: `src/main.rs` (`--html`, `--cache`, `--no-cache`, `--cache-dir`, `--cache-max-size`), `tests/cli_m5.rs` (new)
- `README.md`, `docs/PROGRESS.md`

### Key design notes
- No new external dependencies were added in Milestone 5 (uses existing `serde_json`, `blake3`, and `tempfile`).
- Persistent cache keys hash length-prefixed unambiguous fields: `cache_schema_version | engine_version | comparator_id | comparator_version | left_content_digest | right_content_digest | semantic_options_digest`, preserving `(left, right)` directionality.
- Records are stored atomically via `tempfile::NamedTempFile::new_in(&shard)` + `persist(&target)` with `payload_blake3` integrity verification. Any I/O, size, schema, key, or checksum mismatch is treated as a harmless cache miss (`None`). Incomplete nodes are never cached.
- Eviction removes oldest `.json` shard files by modification time until total cache bytes are within `max_bytes` (`256 MiB` default).
- Security note: cached records may contain extracted diff snippets from compared artifacts. The cache is disabled unless explicitly enabled (`--cache` or `--cache-dir`) and uses private local storage (`LOCALAPPDATA` on Windows, `XDG_CACHE_HOME` / `~/.cache` on Unix).
- HTML reporter generates a self-contained HTML5 document with inline CSS only, zero `<script>` tags, zero external URLs/resources, and escapes `&`, `<`, `>`, `"`, `'`, and control characters on every artifact-controlled string.

### Verification results
Toolchain: `rustc 1.99.0`, `cargo 1.99.0`, `clippy 0.1.99`, `rustfmt 1.10.0`.
Build env: VS 2019 BuildTools (`14.29.30133`) via `vcvars64.bat` and `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` (VS 18 Insiders is missing `msvcrt.lib`).

1. `cargo fmt --all -- --check`: passed (exit 0).
2. `cargo clippy --workspace --all-targets -- -D warnings`: passed (exit 0, zero warnings).
3. `cargo test --workspace`: passed (exit 0, 76 passed, 0 failed, 0 ignored):
   - `artifactdiff-core` unit tests: 26 passed
   - `artifactdiff-formats` unit tests: 11 passed
   - `artifactdiff-report` unit tests: 3 passed
   - `artifactdiff-cli` unit tests: 1 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m1.rs`): 12 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m2.rs`): 8 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m3.rs`): 5 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m4.rs`): 6 passed
   - `artifactdiff-cli` integration tests (`tests/cli_m5.rs`): 4 passed
   - doc-tests: 0 run across workspace crates

### Known limitations and unresolved items
- Persistent cache uses sharded JSON files rather than `redb`; eviction scans shard directories after writes, which is simple and robust but slower than an indexed store at very high entry counts.
- Persistent cache writes do not hold a cross-process eviction lock, so simultaneous evictions can cause harmless cache misses.
- Top-level `--cache` hashes both regular inputs before dispatching; for cold runs on very large files this adds one sequential read pass.
- Formal multi-trial benchmarks against Diffoscope, fuzz targets, property tests, architecture/security docs, and CI workflow remain for Milestone 6.
- Duplicate ZIP member names still report `Incomplete` (`duplicate_zip_entries`) due to `zip` v2.6.1 central-directory deduplication.

---

## Milestone 4 — Binary Intelligence

**Status:** Complete (M4 gate passed, pushed as `08b77ce`)

### Verification results (at M4 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 67 passed, 0 failed (22 core, 11 formats, 2 report, 1 CLI unit, 12 M1, 8 M2, 5 M3, 6 M4).

---

## Milestone 3 — Performance Engine

**Status:** Complete (M3 gate passed, pushed in `dd10267`)

### Verification results (at M3 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 61 passed, 0 failed (22 core, 11 formats, 2 report, 1 CLI unit, 12 M1, 8 M2, 5 M3).
- `cargo build --release -p artifactdiff-cli`: passed (26.22s).
- Smoke run (200-entry TAR, single run): `--threads 1` = 37 ms; `--threads 8` = 28 ms (`peak_queued=198`).

---

## Milestone 2 — Recursive Formats

**Status:** Complete (M2 gate passed, pushed in `dd10267`)

### Verification results (at M2 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 50 passed, 0 failed (16 core, 11 formats, 2 report, 1 CLI unit, 12 M1, 8 M2).

---

## Milestone 1 — Foundation

**Status:** Complete (M1 gate passed, pushed in `dd10267`)

### Verification results (at M1 gate)
- `cargo fmt --all -- --check`: passed.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed (zero warnings).
- `cargo test --workspace`: 37 passed, 0 failed (13 core, 9 formats, 2 report, 1 CLI unit, 12 CLI integration).
