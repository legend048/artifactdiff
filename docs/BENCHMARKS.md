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
| `identical_64m` | 91.25 | 296.18 | **3.25x** | 25.46 | 28.78 | 0 | 0 |
| `changed_64m_early` | 77.13 | >30,000 (timeout) | n/a | 25.46 | 1,586.84 | 1 | timeout |
| `changed_64m_late` | 74.10 | >30,000 (timeout) | n/a | 25.46 | 1,587.00 | 1 | timeout |
| `tar_1000_t8` | 69.08 | 8,778.01 | **127.07x** | 27.53 | 58.84 | 1 | 1 |
| `zip_1000_t8` | 42.17 | 15,115.90 | **358.45x** | 27.53 | 79.54 | 1 | 1 |
| `nested_targz_pruning` | 14.36 | 1,671.05 | **116.37x** | 27.53 | 54.58 | 1 | 1 |
| `nested_tarbz2_pruning` | 20.50 | 1,716.15 | **83.71x** | 27.53 | 52.61 | 1 | 1 |
| `json_large_reordered` | 18.31 | 1,072.81 | **58.59x** | 27.53 | 36.23 | 1 | 1 |
| `tar_500_renames` | 22.51 | 2,522.99 | **112.08x** | 27.53 | 46.07 | 1 | 1 |
| `zip_dup_entries` | 16.61 | 4,605.79 | **277.29x** | 27.53 | 49.34 | 1 | 1 |

### Full v0.3.0 Linux Suite

| Workload | Median ms | Min ms | Max ms | Exit | Complete | Managed Mem (B) | OS RSS MiB | Cache Hits |
|---|---:|---:|---:|---:|---|---:|---:|---:|
| `identical_64m` | 91.25 | 75.34 | 98.20 | 0 | True | 131072 | 25.46 | 0 |
| `changed_64m_early` | 77.13 | 75.86 | 93.94 | 1 | True | 131072 | 25.46 | 0 |
| `changed_64m_late` | 74.10 | 72.28 | 74.99 | 1 | True | 131072 | 25.46 | 0 |
| `tar_1000_t1` | 83.04 | 57.28 | 86.04 | 1 | True | 2130308 | 27.53 | 0 |
| `tar_1000_t2` | 65.26 | 62.40 | 75.09 | 1 | True | 2130308 | 27.53 | 0 |
| `tar_1000_t4` | 64.31 | 61.46 | 79.44 | 1 | True | 2128400 | 27.53 | 0 |
| `tar_1000_t8` | 69.08 | 68.00 | 72.37 | 1 | True | 2128400 | 27.53 | 0 |
| `zip_1000_t1` | 104.93 | 96.80 | 109.52 | 1 | True | 131072 | 27.53 | 0 |
| `zip_1000_t4` | 45.89 | 39.83 | 46.56 | 1 | True | 131072 | 27.53 | 0 |
| `zip_1000_t8` | 42.17 | 38.83 | 42.75 | 1 | True | 131072 | 27.53 | 0 |
| `nested_targz_pruning` | 14.36 | 14.23 | 16.40 | 1 | True | 503028 | 27.53 | 0 |
| `nested_tarbz2_pruning` | 20.50 | 20.33 | 20.61 | 1 | True | 498014 | 27.53 | 0 |
| `json_large_reordered` | 18.31 | 13.73 | 18.45 | 1 | True | 307876 | 27.53 | 0 |
| `tar_500_renames` | 22.51 | 22.14 | 25.33 | 1 | True | 535600 | 27.53 | 0 |
| `zip_dup_entries` | 16.61 | 13.64 | 17.29 | 1 | True | 131072 | 27.53 | 0 |
| `limit_gzip_1m` | 16.36 | 16.14 | 20.71 | 3 | False | 262144 | 27.53 | 0 |
| `cache_tar_1000_cold` (1 trial) | 120.75 | 120.75 | 120.75 | 1 | True | 2130308 | 27.53 | 0 |
| `cache_tar_1000_warm` | 33.71 | 30.87 | 41.02 | 1 | True | 0 | 27.53 | 1 |

Semantic disclosure:
- On differing 64 MiB binary files (`changed_64m_early`, `changed_64m_late`), Diffoscope formats hex dumps, hitting the 30s timeout and peaking at ~1.59 GiB OS RSS. ArtifactDiff streams chunks to EOF and emits a bounded `ByteSummary` (BLAKE3 digests, first-diff offset, up to 64 merged byte ranges, and up to 8 hex/ASCII previews) at `25.46 MiB` OS RSS.
- `nested_tarbz2_pruning` tests 100-member `.tar.bz2` archives with 1 modified leaf via pure-Rust `bzip2-rs`.
- `json_large_reordered` tests 2,000-key reversed JSON objects with 50 modified entries via key-order-independent JSON-pointer structural diffing (`json.value`, residual `ByteSummary` retained).
- `tar_500_renames` tests 500-entry TAR archives with 100 exact-content renamed members (`DiffKind::Renamed`).
- `zip_dup_entries` tests 180 unique + 20 duplicated ZIP member names (second occurrence changed), compared independently by `name#occurrence` via ArtifactDiff's pure-Rust Central Directory reader.
- Diffoscope supports a far broader set of formats and external helpers than ArtifactDiff v0.3; these measurements cover only the common subset above.

## v0.3.0 Windows End-to-End Suite & Cache Comparison

Measured on `Windows-10-10.0.26300-SP0`, `rustc 1.99.0` release build (`3` trials per workload; OS peak RSS is POSIX-only so marked `n/a` on Windows):

| Workload | Median ms | Min ms | Max ms | Exit | Complete | Managed Mem (B) | Cache Hits |
|---|---:|---:|---:|---:|---|---:|---:|
| `identical_64m` | 140.74 | 121.42 | 173.92 | 0 | True | 131072 | 0 |
| `changed_64m_early` | 144.74 | 143.50 | 175.21 | 1 | True | 131072 | 0 |
| `changed_64m_late` | 129.77 | 119.43 | 170.60 | 1 | True | 131072 | 0 |
| `tar_1000_t1` | 157.91 | 135.35 | 198.47 | 1 | True | 2130308 | 0 |
| `tar_1000_t2` | 151.16 | 131.87 | 183.03 | 1 | True | 2130308 | 0 |
| `tar_1000_t4` | 129.63 | 119.23 | 153.10 | 1 | True | 2129358 | 0 |
| `tar_1000_t8` | 110.79 | 106.75 | 145.00 | 1 | True | 2130308 | 0 |
| `zip_1000_t1` | 559.77 | 544.58 | 732.18 | 1 | True | 131072 | 0 |
| `zip_1000_t4` | 340.15 | 339.59 | 351.68 | 1 | True | 131072 | 0 |
| `zip_1000_t8` | 282.45 | 276.30 | 284.70 | 1 | True | 131072 | 0 |
| `nested_targz_pruning` | 70.47 | 63.68 | 83.97 | 1 | True | 498014 | 0 |
| `nested_tarbz2_pruning` | 77.84 | 70.90 | 119.65 | 1 | True | 498014 | 0 |
| `json_large_reordered` | 42.46 | 39.90 | 79.42 | 1 | True | 327880 | 0 |
| `tar_500_renames` | 98.30 | 69.01 | 111.76 | 1 | True | 535600 | 0 |
| `zip_dup_entries` | 122.43 | 100.16 | 125.49 | 1 | True | 131072 | 0 |
| `limit_gzip_1m` | 29.40 | 28.55 | 54.19 | 3 | False | 262144 | 0 |
| `cache_tar_1000_cold` (1 trial) | 217.28 | 217.28 | 217.28 | 1 | True | 2128400 | 0 |
| `cache_tar_1000_warm` | 73.15 | 70.60 | 93.38 | 1 | True | 0 | 1 |

Windows persistent cache progression (`tar_1000`):

| Workload | v0.1.0 (sharded JSON) | v0.2.0 (batched `redb`) | v0.3.0 (batched `redb` schema v2) |
|---|---:|---:|---:|
| `cache_tar_1000_cold` (1 trial) | 1,180.99 ms | 133.96 ms | 217.28 ms |
| `cache_tar_1000_warm` | 31.99 ms | 36.00 ms | 73.15 ms |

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
