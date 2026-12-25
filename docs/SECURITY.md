# ArtifactDiff Security Model

Every compared artifact is treated as untrusted input.

## Enforced Controls

- **Safe Rust only:** workspace lints set `unsafe_code = "forbid"`. No `mmap` is used.
- **No execution or network:** ArtifactDiff does not execute artifact payloads, run embedded scripts, invoke external format tools, or perform network I/O.
- **No extraction to archive paths:** Archive member paths are logical identities only. Traversal names (`../../escape`) never touch the host filesystem.
- **No implicit symlink following or special-file reads:** Filesystem inspection uses `symlink_metadata`. Symlink targets are compared as data. Directories, FIFOs, sockets, and device nodes are never opened as byte streams.
- **Checked arithmetic and bounded budgets:** Offsets, sizes, and live counters use checked arithmetic. Resource limits cap managed memory (`256 MiB`), temp storage (`2 GiB`), cumulative expanded bytes (`10 GiB`), depth (`10`, root `0`), entries (`100,000`), queued tasks (`1,024`), report bytes (`16 MiB`), text size (`4 MiB`, `50,000` lines), and ELF/PE/Mach-O slice size (`32 MiB`).
- **Explicit incomplete status:** Malformed archives/binaries, encrypted ZIP entries, unsupported codecs (e.g. `lz4`), and budget exhaustion are explicitly surfaced as `Incomplete` or with diagnostics; they are never silently reported as complete equality.
- **Output escaping:** Terminal output escapes ASCII and C1 control characters. HTML output is self-contained with inline CSS only, zero `<script>` tags, zero external resources, and full HTML/control-char escaping.
- **Persistent cache safety:** Disabled unless `--cache` or `--cache-dir` is passed. Backed by transactional `redb` (`cache.redb`, schema v2) with length-prefixed directional keys, semantic option digests (including `--exclude` and `--ignore-metadata`), schema/key/completeness checks, and `payload_blake3` integrity verification. Corruption and tampering are treated as harmless misses and trigger clean database recreation on write.

## Verification Status

- `cargo +nightly fuzz run fuzz_parsers -- -max_total_time=60` executed on `Ubuntu-24.04` WSL2 (`rustc 1.103.0-nightly`, `cargo-fuzz 0.13.2`) with v0.3 seeds (`seed_json`, `seed_bzip2`, `seed_macho`, `seed_pe` plus v0.1 seeds): **120,263 runs in 61s**, `cov: 5190`, `ft: 10742`, `corp: 803/89Kb`, **0 crashes, 0 panics, 0 invariant violations**.
- Unix FIFO non-blocking classification (`unix_fifo_classified_without_opening_stream`) verified on Linux WSL2 (`cargo test --workspace`: `99 passed, 0 failed`).

## Known Limitations

- Managed-memory budgets are cooperative, not hard OS limits. Allocator overhead, parser state, and OS page cache are separate.
- Timeouts are cooperative unless enforced by an external supervisor.
- OS temporary files are cleaned via RAII `NamedTempFile` on normal exit, error, and cancellation; abrupt crashes (`SIGKILL`, power loss) may leave temp files behind.
- Persistent cache records may contain extracted diff snippets from compared artifacts. Use only private local storage when caching sensitive artifacts.
- ZIP compression methods other than `Stored` (`0`), `Deflate` (`8`), `Bzip2` (`12`), and `Zstd` (`93`) are reported as `Incomplete` (`malformed_zip_entry` / `unsupported ZIP compression method`).
- DWARF comparison extracts compilation-unit metadata (`DW_AT_name`, `DW_AT_comp_dir`, `DW_AT_producer`, capped at `64` units / `128` diffs); disassembly and line-table diffs are not implemented.
- `.deb` `lz4` members are flagged with `unsupported_compression_codec` and compared raw (`gzip`, `bzip2`, `xz`, and `zstd` are natively supported).

## Running Against Hostile Inputs

For hostile or untrusted binaries and archives, run ArtifactDiff inside an OS sandbox or container with hard cgroup/ulimit memory, disk, and wall-clock limits and no network access.
