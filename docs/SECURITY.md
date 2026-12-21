# ArtifactDiff Security Model

Every compared artifact is treated as untrusted input.

## Enforced Controls

- **Safe Rust only:** workspace lints set `unsafe_code = "forbid"`. No `mmap` is used.
- **No execution or network:** ArtifactDiff does not execute artifact payloads, run embedded scripts, invoke external format tools, or perform network I/O.
- **No extraction to archive paths:** Archive member paths are logical identities only. Traversal names (`../../escape`) never touch the host filesystem.
- **No implicit symlink following or special-file reads:** Filesystem inspection uses `symlink_metadata`. Symlink targets are compared as data. Directories, FIFOs, sockets, and device nodes are never opened as byte streams.
- **Checked arithmetic and bounded budgets:** Offsets, sizes, and live counters use checked arithmetic. Resource limits cap managed memory (`256 MiB`), temp storage (`2 GiB`), cumulative expanded bytes (`10 GiB`), depth (`10`, root `0`), entries (`100,000`), queued tasks (`1,024`), report bytes (`16 MiB`), text size (`4 MiB`, `50,000` lines), and ELF slice size (`32 MiB`).
- **Explicit incomplete status:** Malformed archives/binaries, encrypted ZIP entries, unsupported codecs, duplicate ZIP central-directory names (`zip` v2.6.1 limitation), and budget exhaustion are explicitly surfaced as `Incomplete` or with diagnostics; they are never silently reported as complete equality.
- **Output escaping:** Terminal output escapes ASCII and C1 control characters. HTML output is self-contained with inline CSS only, zero `<script>` tags, zero external resources, and full HTML/control-char escaping.
- **Persistent cache safety:** Disabled unless `--cache` or `--cache-dir` is passed. Backed by transactional `redb` (`cache.redb`) with length-prefixed directional keys, schema/key/completeness checks, and `payload_blake3` integrity verification. Corruption and tampering are treated as harmless misses and trigger clean database recreation on write.

## Verification Status

- `cargo +nightly fuzz run fuzz_parsers -- -max_total_time=30` executed on `Ubuntu-24.04` WSL2 (`rustc 1.103.0-nightly`, `cargo-fuzz 0.13.2`): `88,591` runs in `31s`, `cov: 4682`, `ft: 9898`, `corp: 705/96Kb`, **0 crashes, 0 panics, 0 invariant violations**.

## Known Limitations

- Managed-memory budgets are cooperative, not hard OS RSS limits. Allocator overhead, parser state, and OS page cache are separate.
- Timeouts are cooperative unless enforced by an external supervisor.
- OS temporary files are cleaned via RAII `NamedTempFile` on normal exit, error, and cancellation; abrupt crashes (`SIGKILL`, power loss) may leave temp files behind.
- Persistent cache records may contain extracted diff snippets from compared artifacts. Use only private local storage when caching sensitive artifacts.
- `zip` v2.6.1 collapses duplicate central-directory names internally; `ZipComparator` detects duplicates directly from the raw central directory and reports `Incomplete` (`duplicate_zip_entries`) rather than dropping entries. ZIP64 central-directory duplicate scanning is not implemented.
- Special filesystem entry classification (`fifo`, `socket`, `char_device`, `block_device`) is Unix-gated and has not yet been tested on Linux in this repository.

## Running Against Hostile Inputs

For hostile or untrusted binaries and archives, run ArtifactDiff inside an OS sandbox or container with hard cgroup/ulimit memory, disk, and wall-clock limits and no network access.
