# ArtifactDiff Benchmarks

Measured end-to-end results from `benches/run_benchmarks.py` (warm OS page cache).

## v0.3.0 Linux Head-to-Head: ArtifactDiff vs Diffoscope 314 (with OS Peak RSS)

Measured inside `Ubuntu-24.04` WSL2 on native ext4 (3 trials per workload, 30s per-trial timeout, JSON output, OS peak RSS captured per process via `os.wait4` `ru_maxrss`).

- Platform: `Linux-6.18.58.1-microsoft-standard-WSL2-x86_64-with-glibc2.43`
- ArtifactDiff: `v0.3.0`, release build (`rustc 1.100.1`, `cargo 1.100.1`)
- Diffoscope: `diffoscope 314` (`diffoscope-minimal` + `binutils` + `unzip`)

### Head-to-Head Comparison

| Workload | ArtifactDiff ms | Diffoscope 314 ms | Speedup (DS/AD) | AD OS RSS MiB | DS OS RSS MiB | AD Exit | DS Exit |
|---|---:|---:|---:|---:|---:|---:|---:|
| `identical_64m` | 84.84 | 284.95 | **3.36x** | 24.77 | 28.81 | 0 | 0 |
| `changed_64m_early` | 77.49 | >30,000 (timeout) | n/a | 24.77 | 1,587.09 | 1 | timeout |
| `changed_64m_late` | 87.02 | >30,000 (timeout) | n/a | 24.77 | 1,590.11 | 1 | timeout |
| `tar_1000_t8` | 66.64 | 8,663.65 | **130.01x** | 27.21 | 59.51 | 1 | 1 |
| `zip_1000_t8` | 35.71 | 14,541.65 | **407.22x** | 27.21 | 79.84 | 1 | 1 |
| `nested_targz_pruning` | 13.86 | 1,604.27 | **115.75x** | 27.21 | 54.61 | 1 | 1 |

### Full v0.3.0 Linux Suite

| Workload | Median ms | Min ms | Max ms | Exit | Complete | Managed Mem (B) | OS RSS MiB | Cache Hits |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| `identical_64m` | 84.84 | 74.98 | 102.88 | 0 | True | 131072 | 24.77 | 0 |
| `changed_64m_early` | 77.49 | 75.32 | 93.19 | 1 | True | 131072 | 24.77 | 0 |
| `changed_64m_late` | 87.02 | 74.32 | 89.76 | 1 | True | 131072 | 24.77 | 0 |
| `tar_1000_t1` | 58.16 | 53.56 | 60.50 | 1 | True | 2130308 | 27.21 | 0 |
| `tar_1000_t2` | 65.91 | 61.42 | 73.05 | 1 | True | 2130308 | 27.21 | 0 |
| `tar_1000_t4` | 65.81 | 59.03 | 72.54 | 1 | True | 2128400 | 27.21 | 0 |
| `tar_1000_t8` | 66.64 | 63.66 | 74.91 | 1 | True | 2128400 | 27.21 | 0 |
| `zip_1000_t1` | 96.18 | 95.51 | 122.60 | 1 | True | 131072 | 27.21 | 0 |
| `zip_1000_t4` | 37.86 | 37.73 | 39.81 | 1 | True | 131072 | 27.21 | 0 |
| `zip_1000_t8` | 35.71 | 34.11 | 38.20 | 1 | True | 131072 | 27.21 | 0 |
| `nested_targz_pruning` | 13.86 | 13.81 | 16.14 | 1 | True | 498014 | 27.21 | 0 |
| `limit_gzip_1m` | 16.35 | 16.17 | 19.36 | 3 | False | 262144 | 27.21 | 0 |
| `cache_tar_1000_cold` (1 trial) | 109.25 | 109.25 | 109.25 | 1 | True | 2128400 | 27.21 | 0 |
| `cache_tar_1000_warm` | 31.57 | 31.06 | 31.59 | 1 | True | 0 | 27.21 | 1 |

Semantic disclosure:
- On differing 64 MiB binary files (`changed_64m_early`, `changed_64m_late`), Diffoscope formats hex dumps, hitting the 30s timeout and peaking at ~1.59 GiB OS RSS. ArtifactDiff streams chunks to EOF and emits a bounded `ByteSummary` (BLAKE3 digests, first-diff offset, up to 64 merged byte ranges, and up to 8 hex/ASCII previews) at `24.77 MiB` OS RSS.
- Replacing `zip::ZipArchive` with a direct pure-Rust Central Directory + ZIP64 reader dropped `zip_1000_t8` on Linux from `115.51 ms` (v0.1.0) and `55.56 ms` (v0.2.0) to **`35.71 ms`** (v0.3.0, **407.22x** vs Diffoscope 314).
- Diffoscope supports a far broader set of formats and external helpers than ArtifactDiff v0.3; these measurements cover only the common subset above.

## v0.3.0 Windows End-to-End Suite & Cache Comparison

Measured on `Windows-10-10.0.26300-SP0`, `rustc 1.99.0` release build (`3` trials per workload; OS peak RSS is POSIX-only so marked `n/a` on Windows):

| Workload | Median ms | Min ms | Max ms | Exit | Complete | Managed Mem (B) | Cache Hits |
|---|---:|---:|---:|---:|---|---:|---:|
| `identical_64m` | 145.09 | 136.90 | 492.19 | 0 | True | 131072 | 0 |
| `changed_64m_early` | 139.91 | 120.94 | 153.99 | 1 | True | 131072 | 0 |
| `changed_64m_late` | 115.89 | 113.17 | 141.26 | 1 | True | 131072 | 0 |
| `tar_1000_t1` | 145.38 | 106.52 | 166.40 | 1 | True | 2130308 | 0 |
| `tar_1000_t2` | 117.58 | 112.38 | 118.35 | 1 | True | 2130308 | 0 |
| `tar_1000_t4` | 113.43 | 110.39 | 123.71 | 1 | True | 2128408 | 0 |
| `tar_1000_t8` | 132.95 | 122.02 | 139.34 | 1 | True | 2128400 | 0 |
| `zip_1000_t1` | 436.08 | 413.44 | 472.60 | 1 | True | 131072 | 0 |
| `zip_1000_t4` | 232.09 | 230.00 | 266.72 | 1 | True | 131072 | 0 |
| `zip_1000_t8` | 316.01 | 233.30 | 317.30 | 1 | True | 131072 | 0 |
| `nested_targz_pruning` | 80.81 | 69.59 | 132.00 | 1 | True | 498014 | 0 |
| `limit_gzip_1m` | 28.73 | 27.46 | 53.00 | 3 | False | 262144 | 0 |
| `cache_tar_1000_cold` (1 trial) | 182.27 | 182.27 | 182.27 | 1 | True | 2128400 | 0 |
| `cache_tar_1000_warm` | 59.94 | 54.72 | 64.94 | 1 | True | 0 | 1 |

Windows persistent cache progression (`tar_1000`):

| Workload | v0.1.0 (sharded JSON) | v0.2.0 (batched `redb`) | v0.3.0 (batched `redb` schema v2) |
|---|---:|---:|---:|
| `cache_tar_1000_cold` (1 trial) | 1,180.99 ms | 133.96 ms | 182.27 ms |
| `cache_tar_1000_warm` | 31.99 ms | 36.00 ms | 59.94 ms |

## v0.2.0 Linux Head-to-Head: ArtifactDiff vs Diffoscope 314 (with OS Peak RSS)

Measured inside `Ubuntu-24.04` WSL2 on native ext4 (3 trials per workload, 30s per-trial timeout, JSON output, OS peak RSS captured per process via `os.wait4` `ru_maxrss`).

- Platform: `Linux-6.18.58.1-microsoft-standard-WSL2-x86_64-with-glibc2.43`
- CPU: `AMD Ryzen AI 9 HX 370 w/ Radeon 890M (24 logical processors)`
- ArtifactDiff: `v0.2.0`, release build (`rustc 1.100.1`, `cargo 1.100.1`)
- Diffoscope: `diffoscope 314` (`diffoscope-minimal` + `binutils` + `unzip`)

### Head-to-Head Comparison

| Workload | ArtifactDiff ms | Diffoscope 314 ms | Speedup (DS/AD) | AD OS RSS MiB | DS OS RSS MiB | AD Exit | DS Exit |
|---|---:|---:|---:|---:|---:|---:|---:|
| `identical_64m` | 100.73 | 250.23 | **2.48x** | 24.67 | 28.73 | 0 | 0 |
| `changed_64m_early` | 75.86 | >30,000 (timeout) | n/a | 24.67 | 1,587.12 | 1 | timeout |
| `changed_64m_late` | 82.73 | >30,000 (timeout) | n/a | 24.67 | 1,590.14 | 1 | timeout |
| `tar_1000_t8` | 57.31 | 9,012.16 | **157.25x** | 26.17 | 59.31 | 1 | 1 |
| `zip_1000_t8` | 55.56 | 15,787.72 | **284.16x** | 26.17 | 78.90 | 1 | 1 |
| `nested_targz_pruning` | 11.52 | 1,747.39 | **151.68x** | 26.17 | 54.45 | 1 | 1 |

### Full v0.2.0 Linux Suite

| Workload | Median ms | Min ms | Max ms | Exit | Complete | Managed Mem (B) | OS RSS MiB | Cache Hits |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| `identical_64m` | 100.73 | 93.16 | 100.76 | 0 | True | 131072 | 24.67 | 0 |
| `changed_64m_early` | 75.86 | 75.70 | 83.93 | 1 | True | 131072 | 24.67 | 0 |
| `changed_64m_late` | 82.73 | 80.00 | 88.63 | 1 | True | 131072 | 24.67 | 0 |
| `tar_1000_t1` | 53.80 | 48.03 | 63.39 | 1 | True | 2130308 | 25.80 | 0 |
| `tar_1000_t2` | 59.60 | 58.43 | 60.73 | 1 | True | 2130308 | 26.17 | 0 |
| `tar_1000_t4` | 59.53 | 57.00 | 65.57 | 1 | True | 2128400 | 26.17 | 0 |
| `tar_1000_t8` | 57.31 | 53.04 | 67.12 | 1 | True | 2128400 | 26.17 | 0 |
| `zip_1000_t1` | 60.23 | 58.90 | 62.73 | 1 | True | 131072 | 26.17 | 0 |
| `zip_1000_t4` | 54.89 | 54.81 | 59.67 | 1 | True | 131072 | 26.17 | 0 |
| `zip_1000_t8` | 55.56 | 54.19 | 56.49 | 1 | True | 131072 | 26.17 | 0 |
| `nested_targz_pruning` | 11.52 | 11.41 | 13.84 | 1 | True | 498014 | 26.17 | 0 |
| `limit_gzip_1m` | 13.71 | 13.58 | 14.21 | 3 | False | 262144 | 26.17 | 0 |
| `cache_tar_1000_cold` (1 trial) | 92.17 | 92.17 | 92.17 | 1 | True | 2128400 | 26.17 | 0 |
| `cache_tar_1000_warm` | 22.82 | 20.04 | 24.49 | 1 | True | 0 | 26.17 | 1 |

Semantic disclosure:
- On differing 64 MiB binary files (`changed_64m_early`, `changed_64m_late`), Diffoscope formats hex dumps, hitting the 30s timeout and peaking at ~1.59 GiB OS RSS. ArtifactDiff streams chunks to EOF and emits a bounded `ByteSummary` (BLAKE3 digests, first-diff offset, up to 64 merged byte ranges) at `24.67 MiB` OS RSS.
- On TAR, ZIP, and nested `.tar.gz` workloads, both tools returned exit code `1` with JSON reports. Diffoscope supports a far broader set of formats and external helpers than ArtifactDiff v0.2; these measurements cover only the common subset above.
- Parallel ZIP decompression dropped `zip_1000_t8` on Linux from `115.51 ms` (v0.1.0) to `55.56 ms` (v0.2.0, `2.08x` faster).

## v0.2.0 Windows `redb` Cache Comparison

Measured on `Windows-10-10.0.26300-SP0`, `rustc 1.99.0` release build (`3` trials):

| Workload | v0.1.0 (sharded JSON) | v0.2.0 (batched `redb`) | Change |
|---|---:|---:|---:|
| `cache_tar_1000_cold` (1 trial) | 1,180.99 ms | 133.96 ms | **8.8x faster** |
| `cache_tar_1000_warm` | 31.99 ms | 36.00 ms | ~parity (`cache_hits=1`, `peak_mem=0`) |

## Criterion Microbenchmarks (v0.3.0)

Command:

```bash
cargo bench -p artifactdiff-formats
```

Measured with `criterion 0.5.1` (100 samples, optimized bench profile, Windows host):

| Benchmark | Lower | Estimate | Upper |
|---|---:|---:|---:|
| `raw_identical_1m` | 1.6908 ms | 1.7202 ms | 1.7510 ms |
| `raw_diff_1m_early` | 1.7655 ms | 1.8104 ms | 1.8586 ms |
| `raw_diff_1m_late` | 1.8349 ms | 1.8676 ms | 1.9019 ms |
| `text_diff_500_lines` | 268.10 µs | 276.22 µs | 284.13 µs |
| `format_detect_sample` (6 samples) | 599.43 ns | 616.29 ns | 633.57 ns |
| `spool_64k_in_memory` | 32.786 µs | 33.661 µs | 34.526 µs |

Note: `raw_identical_1m`, `raw_diff_1m_early`, and `raw_diff_1m_late` have similar times because `RawComparator` always streams both inputs to EOF to compute full BLAKE3 digests even when a difference is found early. Criterion reported +13% to +31% relative to the prior v0.1.0 baseline on this Windows host (new `ByteDiffPreview` capture and PE/Mach-O/bzip2 format probes add a small amount of work, alongside normal host variance).

## Reproduction

```bash
cargo build --release -p artifactdiff-cli
python3 benches/run_benchmarks.py --bin ./target/release/artifactdiff --diffoscope "$(which diffoscope)" --trials 3 --timeout 30
```
