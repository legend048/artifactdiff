# ArtifactDiff

ArtifactDiff is a safe Rust recursive software artifact comparison engine and CLI designed for reproducible-build analysis and supply-chain inspection.

## Status: v0.1 Release Complete (Milestones 1–6)

Why this Rust architecture matters (measured on Windows, `rustc 1.99.0`, see [docs/BENCHMARKS.md](docs/BENCHMARKS.md)):
- **Constant streaming memory:** Comparing two 64 MiB files uses `131,072` bytes of managed buffer memory (two `64 KiB` chunks).
- **Warm persistent cache:** Repeating a 1,000-entry TAR comparison dropped from `85.82 ms` uncached to `31.99 ms` warm (`2.7×` speedup, `0` managed diff memory). Cold cache population is currently `1180.99 ms` due to sharded JSON writes and eviction scans.
- **Bounded failure:** A compressible gzip hitting `--max-expanded-size 1MiB` exited `3` (`complete = false`) in `26.35 ms`.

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
