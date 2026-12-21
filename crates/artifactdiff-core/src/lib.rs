//! Core data model, resource budgets, comparator contracts, and engine for ArtifactDiff.

pub mod artifact;
pub mod budget;
pub mod cache;
pub mod comparator;
pub mod difference;
pub mod engine;
pub mod error;
pub mod path;
pub mod scheduler;
pub mod spool;

pub use artifact::{
    detect_format_from_sample, Artifact, ArtifactMeta, ArtifactSource, FileKind, Format,
};
pub use budget::{
    BudgetConfig, BudgetExceeded, BudgetResource, BudgetTracker, ComparisonStats, MemoryGuard,
    TaskSlotGuard, TempGuard, GIB, KIB, MIB,
};
pub use cache::{
    default_cache_dir, estimate_node_report_bytes, semantic_options_digest, CachedEntry, DedupKey,
    PersistentCache, PersistentCacheConfig, PersistentCacheKey, RunDedupCache,
    CACHE_SCHEMA_VERSION, DEFAULT_DEDUP_CACHE_CAPACITY, DEFAULT_PERSISTENT_CACHE_MAX_BYTES,
    MAX_CACHE_ENTRY_BYTES,
};
pub use comparator::{Comparator, ComparatorRegistry};
pub use difference::{
    ArtifactRef, ByteDiffPreview, ByteRange, ComparisonReport, ComparisonStatus, Diagnostic,
    DiagnosticSeverity, DiffDetail, DiffKind, DiffNode, LineTag, TextDiffLine,
    REPORT_SCHEMA_VERSION,
};
pub use engine::{CompareContext, CompareOptions, ComparisonEngine};
pub use error::CompareError;
pub use path::{bytes_to_hex, escape_bytes, glob_matches, os_str_bytes, ArtifactPath, PathSegment};
pub use scheduler::Scheduler;
pub use spool::{
    spool_reader_bounded, BoundedSpoolWriter, ManagedBytes, ReadSeek, SpoolResult, SpooledData,
    SpooledFile, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};
