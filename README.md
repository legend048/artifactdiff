# ArtifactDiff

ArtifactDiff is a safe Rust artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: Milestone 4 (Binary Intelligence)

Current capabilities:
- Lossless artifact paths with deterministic escaped display and canonical ordering.
- Resource budget tracking with checked arithmetic, RAII memory/temp/task-slot reservations, cumulative counters, cooperative cancellation, and deadlines.
- Bounded parallel execution (`Scheduler` on a fixed-size Rayon pool) with inline backpressure and deterministic output across worker counts.
- Bounded per-run directional content deduplication (`RunDedupCache`) that strips paths, skips incomplete nodes, and charges report bytes on cache hits.
- Bounded streaming spooler (`spool_reader_bounded`) that hashes with BLAKE3 and spills from managed memory to OS temp files under RAII `TempGuard`.
- Streaming raw binary comparison (`blake3` digests, first-difference offset, bounded differing byte ranges).
- Bounded UTF-8 text comparison preserving CRLF vs LF differences, with raw fallback for oversized, high-line-count, or invalid-UTF-8 inputs.
- Recursive directory, ZIP, TAR, gzip, and Unix `ar` / Debian `.deb` comparison:
  - Content-based format detection (magic bytes and TAR header checksum).
  - Never follows symlinks, extracts to archive-controlled paths, or opens special files.
  - Detects metadata/order changes, residual raw differences, duplicate TAR/ar members, duplicate ZIP names (`Incomplete` with `duplicate_zip_entries`), and unsupported `.deb` compression codecs (`xz`, `zstd`, `bzip2`).
- Structural ELF comparison (`object`, borrowed slices, bounded by `max_elf_bytes`): headers, GNU build ID note, sections (preserving duplicate names with BLAKE3 hashes), static/dynamic symbols, dynamic imports, and residual raw differences.
- Deterministic terminal output (control characters escaped) and versioned JSON output (`schema_version: 1`).

Deferred to later milestones:
- Persistent cache and HTML reporting (M5).
- Formal benchmarks, fuzzing, property tests, and CI setup (M6).

## CLI Usage

```bash
artifactdiff <LEFT> <RIGHT>
artifactdiff <LEFT> <RIGHT> --threads 8 --stats
artifactdiff <LEFT> <RIGHT> --json report.json
artifactdiff <LEFT> <RIGHT> --json - --stats
artifactdiff <LEFT> <RIGHT> --shallow
artifactdiff <LEFT> <RIGHT> --memory-limit 256MiB --max-temp-size 2GiB --max-expanded-size 10GiB --max-depth 10 --timeout 60
```

Byte sizes use explicit binary units: `B`, `KiB`, `MiB`, `GiB`, `TiB`. Timeout is in seconds.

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
