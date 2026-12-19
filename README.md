# ArtifactDiff

ArtifactDiff is a safe Rust artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: Milestone 5 (Persistent Cache and Safe HTML Reporting)

Current capabilities:
- Lossless artifact paths with deterministic escaped display and canonical ordering.
- Resource budget tracking with checked arithmetic, RAII memory/temp/task-slot reservations, cumulative counters, cooperative cancellation, and deadlines.
- Bounded parallel execution (`Scheduler` on a fixed-size Rayon pool) with inline backpressure and deterministic output across worker counts.
- Bounded per-run directional content deduplication (`RunDedupCache`) and optional persistent versioned local disk cache (`PersistentCache` with atomic writes, BLAKE3 payload integrity checks, eviction, and `--no-cache`).
- Bounded streaming spooler (`spool_reader_bounded`) that hashes with BLAKE3 and spills from managed memory to OS temp files under RAII `TempGuard`.
- Streaming raw binary comparison (`blake3` digests, first-difference offset, bounded differing byte ranges).
- Bounded UTF-8 text comparison preserving CRLF vs LF differences, with raw fallback for oversized, high-line-count, or invalid-UTF-8 inputs.
- Recursive directory, ZIP, TAR, gzip, and Unix `ar` / Debian `.deb` comparison with content-based format detection, metadata/order/residual-raw diffing, duplicate TAR/ar handling, duplicate ZIP detection (`Incomplete`), and unsupported `.deb` codec diagnostics (`xz`, `zstd`, `bzip2`).
- Structural ELF comparison (`object`, borrowed slices, bounded by `max_elf_bytes`): headers, GNU build ID note, sections (duplicate names preserved), static/dynamic symbols, dynamic imports, and residual raw differences.
- Deterministic terminal output (control characters escaped), versioned JSON output (`schema_version: 1`), and self-contained script-free HTML output (`--html`).

Deferred to Milestone 6:
- Formal benchmarks, fuzzing, property tests, architecture/security docs, and CI setup.

## CLI Usage

```bash
artifactdiff <LEFT> <RIGHT>
artifactdiff <LEFT> <RIGHT> --threads 8 --stats
artifactdiff <LEFT> <RIGHT> --cache --cache-max-size 256MiB --stats
artifactdiff <LEFT> <RIGHT> --json report.json --html report.html
artifactdiff <LEFT> <RIGHT> --json - --stats
artifactdiff <LEFT> <RIGHT> --shallow
artifactdiff <LEFT> <RIGHT> --memory-limit 256MiB --max-temp-size 2GiB --max-expanded-size 10GiB --max-depth 10 --timeout 60
```

Byte sizes use explicit binary units: `B`, `KiB`, `MiB`, `GiB`, `TiB`. Timeout is in seconds.

Note: persistent cache records may contain extracted diff snippets from compared artifacts and are stored only when `--cache` or `--cache-dir` is enabled.

## Exit Codes

| Code | Meaning |
|---|---|
| `0` | Complete and identical |
| `1` | Complete and different |
| `2` | Fatal usage or I/O error |
| `3` | Incomplete (including when differences were found) |

## Build and Verify

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
