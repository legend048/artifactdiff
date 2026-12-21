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

## Criterion Microbenchmarks (v0.1.0 baseline)

Command:

```bash
cargo bench -p artifactdiff-formats
```

Measured with `criterion 0.5.1` (100 samples, optimized bench profile, Windows host):

| Benchmark | Lower | Estimate | Upper |
|---|---:|---:|---:|
| `raw_identical_1m` | 1.4579 ms | 1.4787 ms | 1.5000 ms |
| `raw_diff_1m_early` | 1.4723 ms | 1.4860 ms | 1.4981 ms |
| `raw_diff_1m_late` | 1.4815 ms | 1.5079 ms | 1.5355 ms |
| `text_diff_500_lines` | 193.26 µs | 195.67 µs | 198.31 µs |
| `format_detect_sample` (6 samples) | 543.24 ns | 557.01 ns | 570.69 ns |
| `spool_64k_in_memory` | 25.740 µs | 25.979 µs | 26.233 µs |

Note: `raw_identical_1m`, `raw_diff_1m_early`, and `raw_diff_1m_late` have nearly identical times because `RawComparator` always streams both inputs to EOF to compute full BLAKE3 digests even when a difference is found early.

## Reproduction

```bash
cargo build --release -p artifactdiff-cli
python3 benches/run_benchmarks.py --bin ./target/release/artifactdiff --diffoscope "$(which diffoscope)" --trials 3 --timeout 30
```
