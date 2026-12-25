# ArtifactDiff

ArtifactDiff is a safe Rust recursive software artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: v0.3.2 Complete

What is new in `v0.3.2`:
- **Nested `--exclude` & glob correctness:** archive comparators (`tar`, `zip`, `ar`) now propagate logical path prefixes across recursion while scoping dedup and persistent cache keys by prefix, and `glob_matches` supports `**/` zero-segment root matching (`**/foo.txt` matches `foo.txt`) using 1D rolling DP.
- **Cleaner terminal diffs:** raw hex/ASCII `preview @0x...` lines are suppressed in terminal output when `TextHunk` or `StructuralChange` diffs are already present (opt back in with `--raw-previews`; sizes, BLAKE3 digests, byte ranges, and `--json` previews are always retained).
- **Wider pure-Rust ZIP support & packaging:** `ZipComparator` now decompresses `Bzip2` (`12`) and `Zstd` (`93`) entries natively via `bzip2-rs` and `ruzstd`, and `artifactdiff-cli` includes `cargo-binstall` metadata.

What is new in `v0.3.0`:
- **Actionable binary diffs:** bounded hex/ASCII `ByteDiffPreview` snippets on differing binary runs (rendered in terminal, JSON, and script-free HTML), pure-Rust DWARF compilation-unit metadata diffing (`gimli`: `DW_AT_name`, `DW_AT_comp_dir`, `DW_AT_producer`), and structural PE (`PE32`/`PE64`) and Mach-O (`MachO32`/`MachO64`) comparison via `object`.
- **Archive completeness & exact renames:** pure-Rust `bzip2` (`bzip2-rs`) support so `.deb` `data.tar.bz2` recurses cleanly, exact-BLAKE3 rename detection (`DiffKind::Renamed`) across directories/TAR/ZIP, and a direct pure-Rust ZIP/ZIP64 Central Directory reader that compares duplicate member names (`name#occurrence`) independently (`zip_1000_t8` dropped to **`42.17 ms`**, **358.45x** faster than Diffoscope 314).
- **Noise control & structured JSON:** repeatable `--exclude <GLOB>` and `--ignore-metadata` flags wired into persistent cache keys, plus automatic JSON-pointer structural diffing (`json.value`) that ignores key order/whitespace while retaining residual `ByteSummary`.
- **Expanded verification:** `98` Windows / `99` Linux tests passing (including Unix FIFO non-blocking classification) and `120,263` `cargo-fuzz` executions (`61s`) with **0 crashes**.

## Installation

### Cargo (crates.io)

```bash
cargo install artifactdiff-cli
```

Or install prebuilt binaries with `cargo-binstall`:

```bash
cargo binstall artifactdiff-cli
```

### Prebuilt Binaries

Download archives and `SHA256SUMS.txt` from the [v0.3.2 GitHub Release](https://github.com/legend048/artifactdiff/releases/tag/v0.3.2):

- **Linux (`x86_64`):** `artifactdiff-v0.3.2-x86_64-unknown-linux-gnu.tar.gz`
- **macOS (`aarch64`):** `artifactdiff-v0.3.2-aarch64-apple-darwin.tar.gz`
- **Windows (`x86_64`):** `artifactdiff-v0.3.2-x86_64-pc-windows-msvc.zip`

Verify checksums:

```bash
sha256sum -c SHA256SUMS.txt
```

### Build from Source

```bash
cargo install --git https://github.com/legend048/artifactdiff --tag v0.3.2 artifactdiff-cli
```

Or clone and build a release binary:

```bash
git clone https://github.com/legend048/artifactdiff.git
cd artifactdiff
cargo build --release -p artifactdiff-cli
```

## Example Output

Comparing two directories containing a modified binary (`blob.bin`), a reordered/updated JSON manifest (`manifest.json`), and a renamed file (`old.txt` → `new.txt`):

```text
$ artifactdiff build-a build-b
Status: different (complete=true)
Left:   build-a (directory)
Right:  build-b (directory)
[structure_changed] <root>
  [content_changed] blob.bin
    sizes: left=19 right=19
    left_blake3:  b7cf0a9ae50c7e1276fd9288c2ced15fed87721f9344971f9b88072d2e9d5deb
    right_blake3: 3859ee7abd9250555863af74e22770a084e46c40e102ff385307300b534cfac5
    first_diff_offset: 13
    diff_ranges: 13..15, 16..17
    preview @0xd: - "01-01." (30312d303100) | + "12-21." (31322d323100)
    preview @0x10: - "01." (303100) | + "21." (323100)
  [structure_changed] manifest.json
    sizes: left=37 right=37
    left_blake3:  1c7610e96dfe8b538720eef9b6290120e10bdb8851a07ce8612e06cab4f1e937
    right_blake3: edc5571b7f2a05d47203a8a129af6ceb588b05d87e05c47d1b80d30b7767cf64
    first_diff_offset: 2
    diff_ranges: 2..4, 5..17, 20..22, 23..35
    structural [json.value] /version: "1.0.0" -> "1.0.1"
  [renamed] new.txt
    metadata rename.from: old.txt -> new.txt
```

Exit code: `1` (complete and different).

Note: Raw `preview @0x...` lines are omitted in terminal output when text or structural diffs exist unless `--raw-previews` is passed, while sizes, BLAKE3 digests, byte ranges, and `--json` previews are always retained.

## Benchmark Highlights

### Head-to-Head on Linux: ArtifactDiff v0.3.0 vs Diffoscope 314

Measured inside `Ubuntu-24.04` WSL2 on native ext4 (`Linux-6.18.58.1-microsoft-standard-WSL2`, `rustc 1.100.1` release build, `diffoscope 314`, 3 trials, 30s per-trial timeout, JSON output, OS peak RSS via `os.wait4`; full details in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):

| Workload | ArtifactDiff ms | Diffoscope 314 ms | Speedup (DS/AD) | AD OS RSS MiB | DS OS RSS MiB |
|---|---:|---:|---:|---:|---:|
| `identical_64m` (two 64 MiB files) | 91.25 | 296.18 | **3.25x** | 25.46 | 28.78 |
| `changed_64m_early` (diff at byte 16) | 77.13 | >30,000 (timeout) | n/a | 25.46 | 1,586.84 |
| `changed_64m_late` (diff at 64 MiB - 16) | 74.10 | >30,000 (timeout) | n/a | 25.46 | 1,587.00 |
| `tar_1000_t8` (1,000 entries, 200 changed) | 69.08 | 8,778.01 | **127.07x** | 27.53 | 58.84 |
| `zip_1000_t8` (1,000 entries, 100 changed) | 42.17 | 15,115.90 | **358.45x** | 27.53 | 79.54 |
| `nested_targz_pruning` (100 entries, 1 leaf changed) | 14.36 | 1,671.05 | **116.37x** | 27.53 | 54.58 |
| `nested_tarbz2_pruning` (100 entries, 1 leaf changed) | 20.50 | 1,716.15 | **83.71x** | 27.53 | 52.61 |
| `json_large_reordered` (2,000 keys reversed, 50 changed) | 18.31 | 1,072.81 | **58.59x** | 27.53 | 36.23 |
| `tar_500_renames` (500 entries, 100 renamed) | 22.51 | 2,522.99 | **112.08x** | 27.53 | 46.07 |
| `zip_dup_entries` (180 unique + 20 duplicated) | 16.61 | 4,605.79 | **277.29x** | 27.53 | 49.34 |

Note: Diffoscope formats hex dumps for differing raw binaries (causing the 30s timeout and ~1.59 GiB RSS on 64 MiB files) and covers far more formats than ArtifactDiff v0.3.

### Persistent Cache (`redb`) Highlights

- Linux ext4 (`tar_1000`): uncached `83.04 ms`, cold `--cache` `120.75 ms`, warm `--cache` **`33.71 ms`** (`cache_hits=1`, `peak_mem=0`).
- Windows (`tar_1000`): cold JSON cache (v0.1.0) `1,180.99 ms` → cold `redb` schema v2 cache (v0.3.0) **`217.28 ms`** (**5.44x faster**); warm `73.15 ms` (`cache_hits=1`, `peak_mem=0`).

Reproduce on Linux:

```bash
python3 benches/run_benchmarks.py --diffoscope "$(which diffoscope)" --trials 3 --timeout 30
```

## Supported Formats

- Raw binary (streaming chunked equality, BLAKE3 digests, first-difference offset, bounded ranges, hex/ASCII previews)
- UTF-8 text (bounded size/lines, CRLF vs LF preserved, automatic raw fallback)
- JSON objects/arrays (key-order/whitespace-independent JSON-pointer structural diff, residual raw diffs preserved)
- Directories (recursive, exact-hash rename detection, never follows symlinks)
- ZIP / ZIP64 (pure-Rust Central Directory reader, `Stored`/`Deflate`/`Bzip2`/`Zstd` decompression, duplicate member names preserved as `name#occurrence`, parallel decompression, exact-hash renames, metadata/order changes, traversal-safe logical paths)
- TAR (recursive, single-pass spooling, arbitrary reordering, duplicates preserved, exact-hash renames, symlinks compared as data)
- Gzip, Bzip2, XZ, and Zstandard streams (pure-Rust bounded streaming decompression via `flate2`, `bzip2-rs`, `lzma-rs`, `ruzstd`)
- ELF, PE, and Mach-O (`object` + `gimli`: headers, build ID, sections with duplicates preserved, symbols, dynamic imports, DWARF compilation-unit metadata, residual raw diffs)
- Unix `ar` / Debian `.deb` (metadata/order, parallel recursion into `gzip`/`bzip2`/`xz`/`zstd`/uncompressed members, explicit diagnostics for `lz4`)

## CLI Usage

```bash
artifactdiff <LEFT> <RIGHT>
artifactdiff <LEFT> <RIGHT> --threads 8 --stats
artifactdiff <LEFT> <RIGHT> --exclude "*.log" --exclude "build/**" --ignore-metadata
artifactdiff <LEFT> <RIGHT> --raw-previews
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
