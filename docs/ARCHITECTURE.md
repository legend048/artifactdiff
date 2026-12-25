# ArtifactDiff Architecture

## Workspace Layout

```text
artifactdiff/
  Cargo.toml
  Cargo.lock
  LICENSE
  README.md
  crates/
    artifactdiff-core/      # Data model, budgets, spooler, scheduler, caches, engine
    artifactdiff-formats/   # Raw, text, JSON, dir, ZIP/ZIP64, TAR, gzip/bzip2/xz/zstd, ELF/PE/Mach-O+DWARF, ar
    artifactdiff-report/    # Terminal, JSON (schema v1), and script-free HTML renderers
    artifactdiff-cli/       # CLI binary and integration tests (cli_m1..cli_m5, cli_v02, cli_v03)
  benches/
    run_benchmarks.py       # Reproducible end-to-end benchmark harness
  fuzz/                     # Excluded cargo-fuzz package and seed corpus
  docs/
    ARCHITECTURE.md
    BENCHMARKS.md
    PROGRESS.md
    SECURITY.md
```

Dependency direction:
- `artifactdiff-cli` -> `artifactdiff-core`, `artifactdiff-formats`, `artifactdiff-report`
- `artifactdiff-formats` -> `artifactdiff-core`
- `artifactdiff-report` -> `artifactdiff-core`
- `artifactdiff-core` has no dependency on formats, report, or CLI.

## Execution Flow

1. `Artifact::from_path` inspects inputs with `std::fs::symlink_metadata` without following symlinks or opening special files. Format detection inspects leading magic bytes and TAR header checksums; extensions are ignored.
2. `ComparisonEngine` initializes a shared `BudgetTracker`, fixed-size `Scheduler` (Rayon pool when `threads > 1`), per-run `RunDedupCache`, and optional `PersistentCache`.
3. Comparators emit structured `DiffDetail` values (`ByteSummary`, `TextHunk`, `MetadataChange`, `StructuralChange`, `TypeChange`, `Diagnostic`, `LimitExceeded`) while the engine owns recursion depth, completeness propagation, and canonical sorting.
4. Archive entries stream through `spool_reader_bounded`, hashing with BLAKE3 and spilling from managed memory (`256 KiB` default threshold) to OS temporary files under RAII `TempGuard`. Identical content hashes skip deeper parsing while preserving metadata diffs.
5. `Scheduler::map_parallel` reserves bounded queue slots with `try_reserve_queued_task()`; overflow executes inline to prevent nested deadlocks. Fatal errors call `budget.cancel()` cooperatively.
6. Two-tier caching uses directional keys (`(left, right)` order preserved), strips root paths, never caches incomplete nodes, and charges estimated report bytes on every cache hit.

## Library Usage

```rust
use std::path::Path;
use std::sync::Arc;
use artifactdiff_core::{CompareOptions, ComparisonEngine};
use artifactdiff_formats::default_registry;
use artifactdiff_report::render_json;

let engine = ComparisonEngine::new(Arc::new(default_registry()));
let report = engine.compare_paths(
    Path::new("old.tar.gz"),
    Path::new("new.tar.gz"),
    CompareOptions::default(),
)?;
let json = render_json(&report, true)?;
```
