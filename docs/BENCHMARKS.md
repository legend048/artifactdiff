# ArtifactDiff Benchmarks

Measured end-to-end results from `benches/run_benchmarks.py` (5 trials per workload unless noted, warm OS page cache).

## Environment

- OS: `Windows-10-10.0.26300-SP0`
- CPU: `AMD Ryzen AI 9 HX 370 w/ Radeon 890M (24 logical processors)`
- Toolchain: `rustc 1.99.0`, `cargo 1.99.0`, release profile (`target/release/artifactdiff.exe`), VS 2019 BuildTools (`14.29.30133`)
- Python: `3.10.11`
- Baseline comparison: **Diffoscope was not installed on this Windows host**; no Diffoscope numbers are reported or fabricated. Run `benches/run_benchmarks.py` alongside a pinned Diffoscope version on Linux for head-to-head comparison.

## Command

```bash
cargo build --release -p artifactdiff-cli
python benches/run_benchmarks.py --trials 5
```

## Raw Measurements

| Workload | Median ms | Min ms | Max ms | Exit | Complete | Peak Managed Mem (B) | Cache Hits |
|---|---:|---:|---:|---:|---|---:|---:|
| `identical_64m` | 112.05 | 110.37 | 397.65 | 0 | True | 131072 | 0 |
| `changed_64m_early` | 97.49 | 95.63 | 123.73 | 1 | True | 131072 | 0 |
| `changed_64m_late` | 97.23 | 92.93 | 112.08 | 1 | True | 131072 | 0 |
| `tar_1000_t1` | 85.82 | 80.51 | 124.81 | 1 | True | 2130308 | 0 |
| `tar_1000_t2` | 83.92 | 74.17 | 95.02 | 1 | True | 2130308 | 0 |
| `tar_1000_t4` | 87.20 | 83.83 | 96.98 | 1 | True | 2128400 | 0 |
| `tar_1000_t8` | 84.88 | 81.96 | 90.82 | 1 | True | 2128400 | 0 |
| `zip_1000_t1` | 95.53 | 90.30 | 133.50 | 1 | True | 143340 | 0 |
| `zip_1000_t4` | 93.83 | 91.36 | 112.70 | 1 | True | 145964 | 0 |
| `zip_1000_t8` | 93.69 | 88.04 | 100.84 | 1 | True | 148660 | 0 |
| `nested_targz_pruning` | 55.67 | 53.74 | 76.15 | 1 | True | 498014 | 0 |
| `limit_gzip_1m` | 26.35 | 23.74 | 45.85 | 3 | False | 262144 | 0 |
| `cache_tar_1000_cold` (1 trial) | 1180.99 | 1180.99 | 1180.99 | 1 | True | 2128400 | 0 |
| `cache_tar_1000_warm` | 31.99 | 26.19 | 34.98 | 1 | True | 0 | 1 |

## Observations

- **Constant streaming memory:** Comparing two 64 MiB files (identical, early diff, or late diff) held managed memory at exactly `131,072` bytes (two `64 KiB` chunk buffers).
- **Archive scaling bottleneck:** On 1,000 small entries, TAR (`84–87 ms`) and ZIP (`94–96 ms`) timings are flat across 1–8 threads because sequential archive scanning and spooling dominate runtime.
- **Persistent cache trade-off:** Warm-cache lookup on the 1,000-entry TAR ran in `31.99 ms` (`cache_hits = 1`, `2.7×` faster than uncached `85.82 ms`, `36.9×` faster than cold cached `1180.99 ms`). However, the cold write path (`1180.99 ms`) is slow on Windows because each changed member writes an individual JSON file and triggers a shard-directory eviction scan. Replacing sharded JSON files with an indexed store (such as `redb`) is the clearest optimization target for post-v0.1.
- **Bounded limit handling:** `limit_gzip_1m` terminated cleanly in `26.35 ms` with exit code `3` (`complete = False`) and `peak_mem = 262,144` bytes.
- **Process RSS not measured:** The table reports ArtifactDiff's internal cooperative `peak_memory_bytes` counter, not full OS process RSS.

## Criterion Microbenchmarks

Command:

```bash
cargo bench -p artifactdiff-formats
```

Measured with `criterion 0.5.1` (100 samples, optimized bench profile, same host and toolchain):

| Benchmark | Lower | Estimate | Upper |
|---|---:|---:|---:|
| `raw_identical_1m` | 1.4579 ms | 1.4787 ms | 1.5000 ms |
| `raw_diff_1m_early` | 1.4723 ms | 1.4860 ms | 1.4981 ms |
| `raw_diff_1m_late` | 1.4815 ms | 1.5079 ms | 1.5355 ms |
| `text_diff_500_lines` | 193.26 µs | 195.67 µs | 198.31 µs |
| `format_detect_sample` (6 samples) | 543.24 ns | 557.01 ns | 570.69 ns |
| `spool_64k_in_memory` | 25.740 µs | 25.979 µs | 26.233 µs |

Note: `raw_identical_1m`, `raw_diff_1m_early`, and `raw_diff_1m_late` have nearly identical times (~1.48–1.51 ms) because `RawComparator` always streams both inputs to EOF to compute full BLAKE3 digests even when a difference is found early.
