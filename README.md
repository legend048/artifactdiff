# ArtifactDiff

ArtifactDiff is a safe Rust recursive software artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: v0.2.0 Complete

What is new in `v0.2.0`:
- **Batched `redb` persistent cache:** replaced sharded JSON files and directory scans with transactional `redb` tables and an indexed `(seq, hash)` eviction log (`cache_tar_1000_cold` dropped from `1,180.99 ms` to `133.96 ms` on Windows, **8.8x faster**; `92.17 ms` cold / `22.82 ms` warm on Linux ext4).
- **Pure-Rust `xz` and `zstd` decompression:** modern Debian `.deb` packages (`data.tar.xz`, `data.tar.zst`) now recurse cleanly through `tar` and `elf` without C/C++ build dependencies (`lzma-rs`, `ruzstd`, `BoundedSpoolWriter`).
- **Parallel ZIP decompression:** `ZipComparator` opens independent per-worker handles to decompress and recurse into matched entries in parallel (`zip_1000_t8` dropped from `115.51 ms` to `55.56 ms` on Linux, **2.08x faster** than v0.1.0).
- **Real OS peak RSS benchmarking & fuzz verification:** `benches/run_benchmarks.py` now measures Linux `ru_maxrss` via `os.wait4`, and `cargo-fuzz` ran `88,591` executions (`31s`) with **0 crashes**.

## Benchmark Highlights

### Head-to-Head on Linux: ArtifactDiff v0.2.0 vs Diffoscope 314

Measured inside `Ubuntu-24.04` WSL2 on native ext4 (`Linux-6.18.58.1-microsoft-standard-WSL2`, `AMD Ryzen AI 9 HX 370`, `rustc 1.100.1` release build, `diffoscope-minimal 314`, 3 trials, 30s per-trial timeout, JSON output, OS peak RSS via `os.wait4`; full details in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):

| Workload | ArtifactDiff ms | Diffoscope 314 ms | Speedup (DS/AD) | AD OS RSS MiB | DS OS RSS MiB |
|---|---:|---:|---:|---:|---:|
| `identical_64m` (two 64 MiB files) | 100.73 | 250.23 | **2.48x** | 24.67 | 28.73 |
| `changed_64m_early` (diff at byte 16) | 75.86 | >30,000 (timeout) | n/a | 24.67 | 1,587.12 |
| `changed_64m_late` (diff at 64 MiB - 16) | 82.73 | >30,000 (timeout) | n/a | 24.67 | 1,590.14 |
| `tar_1000_t8` (1,000 entries, 200 changed) | 57.31 | 9,012.16 | **157.25x** | 26.17 | 59.31 |
| `zip_1000_t8` (1,000 entries, 100 changed) | 55.56 | 15,787.72 | **284.16x** | 26.17 | 78.90 |
| `nested_targz_pruning` (100 entries, 1 leaf changed) | 11.52 | 1,747.39 | **151.68x** | 26.17 | 54.45 |

Note: Diffoscope formats hex dumps for differing raw binaries (causing the 30s timeout and ~1.59 GiB RSS on 64 MiB files) and covers far more formats than ArtifactDiff v0.2.

### Persistent Cache (`redb`) Highlights

- Linux ext4 (`tar_1000`): uncached `53.80 ms`, cold `--cache` `92.17 ms`, warm `--cache` **`22.82 ms`** (`cache_hits=1`, `peak_mem=0`).
- Windows (`tar_1000`): v0.1.0 cold JSON cache `1,180.99 ms` → v0.2.0 cold `redb` cache **`133.96 ms`** (**8.8x faster**); warm `36.00 ms`.

Reproduce on Linux:

```bash
python3 benches/run_benchmarks.py --diffoscope "$(which diffoscope)" --trials 3 --timeout 30
```

## Supported Formats

- Raw binary (streaming chunked equality, BLAKE3 digests, first-difference offset, bounded differing ranges)
- UTF-8 text (bounded size/lines, CRLF vs LF preserved, automatic raw fallback)
- Directories (recursive, never follows symlinks)
- ZIP (recursive, parallel entry decompression, metadata/order changes, traversal-safe logical paths; duplicate CD names detected and reported as `Incomplete` due to `zip` v2.6.1 limitation)
- TAR (recursive, single-pass spooling, arbitrary reordering, duplicates preserved as `name#occurrence`, symlinks compared as data)
- Gzip, XZ, and Zstandard streams (bounded streaming decompression via `flate2`, `lzma-rs`, `ruzstd`; residual raw diffs preserved)
- ELF (`object`, borrowed slices up to `32 MiB`: headers, GNU build ID, sections with duplicate names preserved, static/dynamic symbols, dynamic imports, residual raw diffs)
- Unix `ar` / Debian `.deb` (metadata/order, parallel recursion into `gzip`/`xz`/`zstd`/uncompressed members, explicit diagnostics for `bzip2`)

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
- [docs/SECURITY.md](docs/SECURITY.md) — threat model, enforced invariants, fuzz verification, and known limitations
- [docs/BENCHMARKS.md](docs/BENCHMARKS.md) — measured end-to-end results, OS RSS comparisons, and Criterion microbenchmarks
- [docs/PROGRESS.md](docs/PROGRESS.md) — milestone-by-milestone verification log

## Build and Verify

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo bench -p artifactdiff-formats
python3 benches/run_benchmarks.py --trials 5
```

License: [MIT](LICENSE)
