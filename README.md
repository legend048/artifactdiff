# ArtifactDiff

ArtifactDiff is a safe Rust recursive software artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: v0.1 Release Complete (Milestones 1–6)

## Benchmark Highlights

### Head-to-Head on Linux: ArtifactDiff v0.1.0 vs Diffoscope 314

Measured inside `Ubuntu-24.04` WSL2 on native ext4 (`Linux-6.18.58.1-microsoft-standard-WSL2`, `AMD Ryzen AI 9 HX 370`, `rustc 1.100.1` release build, `diffoscope-minimal 314`, 3 trials, 30s per-trial timeout, JSON output; full details in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):

| Workload | ArtifactDiff ms | Diffoscope 314 ms | Speedup (DS/AD) |
|---|---:|---:|---:|
| `identical_64m` (two 64 MiB files) | 115.97 | 267.00 | **2.30x** |
| `changed_64m_early` (diff at byte 16) | 116.77 | >30,000 (timeout) | n/a |
| `changed_64m_late` (diff at 64 MiB - 16) | 115.58 | >30,000 (timeout) | n/a |
| `tar_1000_t8` (1,000 entries, 200 changed) | 65.09 | 8,000.30 | **122.92x** |
| `zip_1000_t8` (1,000 entries, 100 changed) | 115.51 | 14,640.16 | **126.75x** |
| `nested_targz_pruning` (100 entries, 1 leaf changed) | 16.81 | 1,522.95 | **90.62x** |

Note: Diffoscope formats hex dumps for differing raw binaries (causing the 30s timeout on 64 MiB files) and covers far more formats than ArtifactDiff v0.1.

### Windows End-to-End & Microbenchmarks

Measured on `Windows-10-10.0.26300-SP0`, `rustc 1.99.0` release profile (full data in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):

| Workload | Median Wall Time | Peak Managed Mem | Outcome |
|---|---:|---:|---|
| `identical_64m` (two 64 MiB files) | 112.05 ms | 128 KiB (`131,072` B) | exit `0`, complete |
| `changed_64m_early` (diff at byte 16) | 97.49 ms | 128 KiB (`131,072` B) | exit `1`, complete |
| `tar_1000_t1` (1,000 entries, 200 changed) | 85.82 ms | 2.03 MiB (`2,130,308` B) | exit `1`, complete |
| `zip_1000_t8` (1,000 entries, 100 changed) | 93.69 ms | 145 KiB (`148,660` B) | exit `1`, complete |
| `nested_targz_pruning` (100 entries, 1 leaf changed) | 55.67 ms | 486 KiB (`498,014` B) | exit `1`, complete |
| `limit_gzip_1m` (`--max-expanded-size 1MiB`) | 26.35 ms | 256 KiB (`262,144` B) | exit `3`, incomplete |
| `cache_tar_1000_cold` (1 trial) | 1180.99 ms | 2.03 MiB (`2,128,400` B) | exit `1`, complete |
| `cache_tar_1000_warm` (`--cache`) | 31.99 ms | 0 B | exit `1`, `cache_hits=1` |

Criterion microbenchmarks (`cargo bench -p artifactdiff-formats`, 100 samples):
- `raw_identical_1m`: `1.4787 ms`
- `text_diff_500_lines`: `195.67 µs`
- `format_detect_sample` (6 format probes): `557.01 ns`
- `spool_64k_in_memory`: `25.979 µs`

Reproduce on Linux:

```bash
python3 benches/run_benchmarks.py --diffoscope "$(which diffoscope)" --trials 3
```

## Supported Formats

- Raw binary (streaming chunked equality, BLAKE3 digests, first-difference offset, bounded differing ranges)
- UTF-8 text (bounded size/lines, CRLF vs LF preserved, automatic raw fallback)
- Directories (recursive, never follows symlinks)
- ZIP (recursive, metadata/order changes, traversal-safe logical paths; duplicate CD names detected and reported as `Incomplete` due to `zip` v2.6.1 limitation)
- TAR (recursive, single-pass spooling, arbitrary reordering, duplicates preserved as `name#occurrence`, symlinks compared as data)
- Gzip (header diffs, bounded decompression, residual raw diffs preserved)
- ELF (`object`, borrowed slices up to `32 MiB`: headers, GNU build ID, sections with duplicate names preserved, static/dynamic symbols, dynamic imports, residual raw diffs)
- Unix `ar` / Debian `.deb` (metadata/order, parallel recursion into `gzip`/uncompressed members, explicit diagnostics for `xz`/`zstd`/`bzip2`)

## CLI Usage

```bash
artifactdiff <LEFT> <RIGHT>
artifactdiff <LEFT> <RIGHT> --threads 8 --stats
artifactdiff <LEFT> <RIGHT> --cache --cache-max-size 256MiB --stats
artifactdiff <LEFT> <RIGHT> --no-cache
artifactdiff <LEFT> <RIGHT> --json report.json --html report.html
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

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — workspace layout, engine pipeline, and Rust library usage
- [docs/SECURITY.md](docs/SECURITY.md) — threat model, enforced invariants, and known limitations
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md) — measured end-to-end results and honest bottleneck notes
- [docs/PROGRESS.md](docs/PROGRESS.md) — milestone-by-milestone verification log

## Build and Verify

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench -p artifactdiff-formats
python benches/run_benchmarks.py --trials 5
```

License: [MIT](LICENSE)
