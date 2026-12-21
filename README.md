# ArtifactDiff

ArtifactDiff is a safe Rust recursive software artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: v0.3.0 Complete

What is new in `v0.3.0`:
- **Actionable binary diffs:** bounded hex/ASCII `ByteDiffPreview` snippets on differing binary runs (rendered in terminal, JSON, and script-free HTML), pure-Rust DWARF compilation-unit metadata diffing (`gimli`: `DW_AT_name`, `DW_AT_comp_dir`, `DW_AT_producer`), and structural PE (`PE32`/`PE64`) and Mach-O (`MachO32`/`MachO64`) comparison via `object`.
- **Archive completeness & exact renames:** pure-Rust `bzip2` (`bzip2-rs`) support so `.deb` `data.tar.bz2` recurses cleanly, exact-BLAKE3 rename detection (`DiffKind::Renamed`) across directories/TAR/ZIP, and a direct pure-Rust ZIP/ZIP64 Central Directory reader that compares duplicate member names (`name#occurrence`) independently (`zip_1000_t8` dropped to **`35.71 ms`**, **407.22x** faster than Diffoscope 314).
- **Noise control & structured JSON:** repeatable `--exclude <GLOB>` and `--ignore-metadata` flags wired into persistent cache keys, plus automatic JSON-pointer structural diffing (`json.value`) that ignores key order/whitespace while retaining residual `ByteSummary`.
- **Expanded verification:** `98` Windows / `99` Linux tests passing (including Unix FIFO non-blocking classification) and `120,263` `cargo-fuzz` executions (`61s`) with **0 crashes**.

## Installation

### Prebuilt Binaries

Download archives and `SHA256SUMS.txt` from the [v0.3.0 GitHub Release](https://github.com/legend048/artifactdiff/releases/tag/v0.3.0):

- **Linux (`x86_64`):** `artifactdiff-v0.3.0-x86_64-unknown-linux-gnu.tar.gz`
- **Windows (`x86_64`):** `artifactdiff-v0.3.0-x86_64-pc-windows-msvc.zip`

Verify checksums:

```bash
sha256sum -c SHA256SUMS.txt
```

### Build from Source

```bash
cargo install --git https://github.com/legend048/artifactdiff --tag v0.3.0 artifactdiff-cli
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
    preview @0x2: - "version":"1.0.0","target":"x86_64"}" (76657273696f6e223a22312e302e30222c22746172676574223a227838365f3634227d) | + "target":"x86_64","version":"1.0.1"}" (746172676574223a227838365f3634222c2276657273696f6e223a22312e302e31227d)
    preview @0x5: - "sion":"1.0.0","target":"x86_64"}" (73696f6e223a22312e302e30222c22746172676574223a227838365f3634227d) | + "get":"x86_64","version":"1.0.1"}" (676574223a227838365f3634222c2276657273696f6e223a22312e302e31227d)
    preview @0x14: - "target":"x86_64"}" (746172676574223a227838365f3634227d) | + "version":"1.0.1"}" (76657273696f6e223a22312e302e31227d)
    preview @0x17: - "get":"x86_64"}" (676574223a227838365f3634227d) | + "sion":"1.0.1"}" (73696f6e223a22312e302e31227d)
    structural [json.value] /version: "1.0.0" -> "1.0.1"
  [renamed] new.txt
    metadata rename.from: old.txt -> new.txt
```

Exit code: `1` (complete and different).

## Benchmark Highlights

### Head-to-Head on Linux: ArtifactDiff v0.3.0 vs Diffoscope 314

Measured inside `Ubuntu-24.04` WSL2 on native ext4 (`Linux-6.18.58.1-microsoft-standard-WSL2`, `rustc 1.100.1` release build, `diffoscope 314`, 3 trials, 30s per-trial timeout, JSON output, OS peak RSS via `os.wait4`; full details in [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):

| Workload | ArtifactDiff ms | Diffoscope 314 ms | Speedup (DS/AD) | AD OS RSS MiB | DS OS RSS MiB |
|---|---:|---:|---:|---:|---:|
| `identical_64m` (two 64 MiB files) | 84.84 | 284.95 | **3.36x** | 24.77 | 28.81 |
| `changed_64m_early` (diff at byte 16) | 77.49 | >30,000 (timeout) | n/a | 24.77 | 1,587.09 |
| `changed_64m_late` (diff at 64 MiB - 16) | 87.02 | >30,000 (timeout) | n/a | 24.77 | 1,590.11 |
| `tar_1000_t8` (1,000 entries, 200 changed) | 66.64 | 8,663.65 | **130.01x** | 27.21 | 59.51 |
| `zip_1000_t8` (1,000 entries, 100 changed) | 35.71 | 14,541.65 | **407.22x** | 27.21 | 79.84 |
| `nested_targz_pruning` (100 entries, 1 leaf changed) | 13.86 | 1,604.27 | **115.75x** | 27.21 | 54.61 |

Note: Diffoscope formats hex dumps for differing raw binaries (causing the 30s timeout and ~1.59 GiB RSS on 64 MiB files) and covers far more formats than ArtifactDiff v0.3.

### Persistent Cache (`redb`) Highlights

- Linux ext4 (`tar_1000`): uncached `58.16 ms`, cold `--cache` `109.25 ms`, warm `--cache` **`31.57 ms`** (`cache_hits=1`, `peak_mem=0`).
- Windows (`tar_1000`): cold JSON cache (v0.1.0) `1,180.99 ms` → cold `redb` schema v2 cache (v0.3.0) **`182.27 ms`** (**6.48x faster**); warm `59.94 ms` (`cache_hits=1`, `peak_mem=0`).

Reproduce on Linux:

```bash
python3 benches/run_benchmarks.py --diffoscope "$(which diffoscope)" --trials 3 --timeout 30
```

## Supported Formats

- Raw binary (streaming chunked equality, BLAKE3 digests, first-difference offset, bounded ranges, hex/ASCII previews)
- UTF-8 text (bounded size/lines, CRLF vs LF preserved, automatic raw fallback)
- JSON objects/arrays (key-order/whitespace-independent JSON-pointer structural diff, residual raw diffs preserved)
- Directories (recursive, exact-hash rename detection, never follows symlinks)
- ZIP / ZIP64 (pure-Rust Central Directory reader, duplicate member names preserved as `name#occurrence`, parallel decompression, exact-hash renames, metadata/order changes, traversal-safe logical paths)
- TAR (recursive, single-pass spooling, arbitrary reordering, duplicates preserved, exact-hash renames, symlinks compared as data)
- Gzip, Bzip2, XZ, and Zstandard streams (pure-Rust bounded streaming decompression via `flate2`, `bzip2-rs`, `lzma-rs`, `ruzstd`)
- ELF, PE, and Mach-O (`object` + `gimli`: headers, build ID, sections with duplicates preserved, symbols, dynamic imports, DWARF compilation-unit metadata, residual raw diffs)
- Unix `ar` / Debian `.deb` (metadata/order, parallel recursion into `gzip`/`bzip2`/`xz`/`zstd`/uncompressed members, explicit diagnostics for `lz4`)

## CLI Usage

```bash
artifactdiff <LEFT> <RIGHT>
artifactdiff <LEFT> <RIGHT> --threads 8 --stats
artifactdiff <LEFT> <RIGHT> --exclude "*.log" --exclude "build/**" --ignore-metadata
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
