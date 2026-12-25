use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::artifact::{Artifact, FileKind};
use crate::budget::{BudgetConfig, BudgetTracker};
use crate::cache::{
    estimate_node_report_bytes, semantic_options_digest, DedupKey, PersistentCache,
    PersistentCacheConfig, PersistentCacheKey, RunDedupCache,
};
use crate::comparator::ComparatorRegistry;
use crate::difference::{
    ArtifactRef, ComparisonReport, ComparisonStatus, Diagnostic, DiffDetail, DiffKind, DiffNode,
    REPORT_SCHEMA_VERSION,
};
use crate::error::CompareError;
use crate::path::{bytes_to_hex, escape_bytes, glob_matches, ArtifactPath};
use crate::scheduler::Scheduler;

/// Options controlling a single comparison invocation.
#[derive(Debug, Clone)]
pub struct CompareOptions {
    pub shallow: bool,
    pub budget: BudgetConfig,
    pub include_stats: bool,
    pub threads: usize,
    pub persistent_cache: Option<PersistentCacheConfig>,
    pub exclude_globs: Vec<String>,
    pub ignore_metadata: bool,
}

impl CompareOptions {
    /// Return `true` if `logical_path` matches any configured `--exclude` glob.
    pub fn is_excluded(&self, logical_path: &str) -> bool {
        self.exclude_globs
            .iter()
            .any(|pat| glob_matches(pat, logical_path))
    }
}

impl Default for CompareOptions {
    fn default() -> Self {
        let threads = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1);
        Self {
            shallow: false,
            budget: BudgetConfig::default(),
            include_stats: false,
            threads,
            persistent_cache: None,
            exclude_globs: Vec::new(),
            ignore_metadata: false,
        }
    }
}

type PendingCacheWrites = Arc<Mutex<Vec<(PersistentCacheKey, DiffNode, u64)>>>;

/// Execution context passed to comparators.
#[derive(Debug, Clone)]
pub struct CompareContext {
    pub budget: Arc<BudgetTracker>,
    pub options: CompareOptions,
    pub depth: u32,
    pub registry: Arc<ComparatorRegistry>,
    pub scheduler: Arc<Scheduler>,
    pub dedup_cache: Arc<RunDedupCache>,
    pub persistent_cache: Option<Arc<PersistentCache>>,
    pub pending_cache_writes: Option<PendingCacheWrites>,
    pub semantic_options_digest: String,
    pub current_prefix: Vec<String>,
}

impl CompareContext {
    /// Produce a child context at `depth + 1` sharing budget, scheduler, and caches.
    pub fn child(&self) -> Self {
        Self {
            budget: Arc::clone(&self.budget),
            options: self.options.clone(),
            depth: self.depth.saturating_add(1),
            registry: Arc::clone(&self.registry),
            scheduler: Arc::clone(&self.scheduler),
            dedup_cache: Arc::clone(&self.dedup_cache),
            persistent_cache: self.persistent_cache.clone(),
            pending_cache_writes: self.pending_cache_writes.clone(),
            semantic_options_digest: self.semantic_options_digest.clone(),
            current_prefix: self.current_prefix.clone(),
        }
    }

    /// Produce a child context at `depth + 1` with `segment` appended to `current_prefix`.
    pub fn child_at(&self, segment: &str) -> Self {
        let mut ctx = self.child();
        ctx.current_prefix.push(segment.to_string());
        ctx
    }

    /// Return `true` if `entry_name` under the current logical prefix matches any `--exclude` glob.
    pub fn is_entry_excluded(&self, entry_name: &str) -> bool {
        if self.options.exclude_globs.is_empty() {
            return false;
        }
        if self.current_prefix.is_empty() {
            self.options.is_excluded(entry_name)
        } else {
            let mut rel = self.current_prefix.join("/");
            rel.push('/');
            rel.push_str(entry_name);
            self.options.is_excluded(&rel)
        }
    }

    /// Recursively compare a pair of child artifacts at `depth + 1`.
    pub fn compare_child(
        &self,
        left: &Artifact,
        right: &Artifact,
        node_path: ArtifactPath,
    ) -> Result<DiffNode, CompareError> {
        let child_ctx = self.child();
        compare_node_with_ctx(left, right, &child_ctx, node_path)
    }

    /// Recursively compare a pair of child artifacts at `depth + 1` under `segment`.
    pub fn compare_child_at(
        &self,
        left: &Artifact,
        right: &Artifact,
        node_path: ArtifactPath,
        segment: &str,
    ) -> Result<DiffNode, CompareError> {
        let child_ctx = self.child_at(segment);
        compare_node_with_ctx(left, right, &child_ctx, node_path)
    }

    fn effective_exclude_prefix(&self) -> String {
        if self.options.exclude_globs.is_empty() || self.current_prefix.is_empty() {
            String::new()
        } else {
            self.current_prefix.join("/")
        }
    }

    /// Recursively compare two regular child artifacts with known BLAKE3 content digests,
    /// consulting and populating the per-run deduplication cache.
    pub fn compare_child_with_digests(
        &self,
        left: &Artifact,
        right: &Artifact,
        node_path: ArtifactPath,
        left_blake3: &str,
        right_blake3: &str,
    ) -> Result<DiffNode, CompareError> {
        self.compare_child_with_digests_inner(
            left,
            right,
            node_path,
            left_blake3,
            right_blake3,
            None,
        )
    }

    /// Recursively compare two regular child artifacts with known BLAKE3 content digests
    /// at `depth + 1` with `segment` appended to `current_prefix`.
    pub fn compare_child_with_digests_at(
        &self,
        left: &Artifact,
        right: &Artifact,
        node_path: ArtifactPath,
        left_blake3: &str,
        right_blake3: &str,
        segment: &str,
    ) -> Result<DiffNode, CompareError> {
        self.compare_child_with_digests_inner(
            left,
            right,
            node_path,
            left_blake3,
            right_blake3,
            Some(segment),
        )
    }

    fn compare_child_with_digests_inner(
        &self,
        left: &Artifact,
        right: &Artifact,
        node_path: ArtifactPath,
        left_blake3: &str,
        right_blake3: &str,
        segment: Option<&str>,
    ) -> Result<DiffNode, CompareError> {
        let child_ctx = match segment {
            Some(s) if !s.is_empty() => self.child_at(s),
            _ => self.child(),
        };
        if let Err(exceeded) = child_ctx.budget.check_depth(child_ctx.depth) {
            return Ok(incomplete_with_limit(node_path, exceeded));
        }
        if let Err(exceeded) = child_ctx.budget.check_deadline() {
            return Ok(incomplete_with_limit(node_path, exceeded));
        }
        if let Err(exceeded) = child_ctx.budget.record_entries(1) {
            return Ok(incomplete_with_limit(node_path, exceeded));
        }

        if left.meta.file_kind != FileKind::Regular || right.meta.file_kind != FileKind::Regular {
            return compare_node_with_ctx(left, right, &child_ctx, node_path);
        }

        let comparator = if child_ctx.options.shallow {
            child_ctx.registry.raw_fallback()
        } else {
            child_ctx.registry.select(left.format, right.format)
        };
        let prefix_scope = child_ctx.effective_exclude_prefix();
        let key = DedupKey::new(
            comparator.name(),
            left_blake3,
            right_blake3,
            child_ctx.options.shallow,
        )
        .with_exclude_prefix(prefix_scope.clone());

        if let Some(hit) = child_ctx.dedup_cache.get(&key) {
            if let Err(exceeded) = child_ctx
                .budget
                .record_report_bytes(hit.estimated_report_bytes)
            {
                return Ok(incomplete_with_limit(node_path, exceeded));
            }
            child_ctx.budget.record_cache_hit();
            let mut node = hit.node;
            node.path = node_path;
            return Ok(node);
        }

        let pkey = child_ctx.persistent_cache.as_ref().map(|_| {
            let scoped_digest = if prefix_scope.is_empty() {
                child_ctx.semantic_options_digest.clone()
            } else {
                scoped_options_digest(&child_ctx.semantic_options_digest, &prefix_scope)
            };
            PersistentCacheKey::new(
                comparator.name(),
                comparator.version(),
                left_blake3,
                right_blake3,
                scoped_digest,
            )
        });
        if let (Some(pcache), Some(ref pk)) = (&child_ctx.persistent_cache, &pkey) {
            if let Some(hit) = pcache.get(pk) {
                if let Err(exceeded) = child_ctx
                    .budget
                    .record_report_bytes(hit.estimated_report_bytes)
                {
                    return Ok(incomplete_with_limit(node_path, exceeded));
                }
                child_ctx.budget.record_cache_hit();
                child_ctx
                    .dedup_cache
                    .insert(key, &hit.node, hit.estimated_report_bytes);
                let mut node = hit.node;
                node.path = node_path;
                return Ok(node);
            }
        }

        match comparator.compare(left, right, &child_ctx) {
            Ok(mut node) => {
                if !node.has_incomplete() {
                    let est = estimate_node_report_bytes(&node);
                    child_ctx.dedup_cache.insert(key, &node, est);
                    if let (Some(pending), Some(pk)) = (&child_ctx.pending_cache_writes, pkey) {
                        pending.lock().unwrap_or_else(|e| e.into_inner()).push((
                            pk,
                            node.clone(),
                            est,
                        ));
                    }
                }
                node.path = node_path;
                Ok(node)
            }
            Err(CompareError::BudgetExceeded(exceeded)) => {
                Ok(incomplete_with_limit(node_path, exceeded))
            }
            Err(err) => Err(err),
        }
    }
}

/// Orchestrates artifact comparison, completeness tracking, and reporting.
#[derive(Debug, Clone)]
pub struct ComparisonEngine {
    registry: Arc<ComparatorRegistry>,
}

impl ComparisonEngine {
    pub fn new(registry: Arc<ComparatorRegistry>) -> Self {
        Self { registry }
    }

    /// Inspect two filesystem paths and produce a structured [`ComparisonReport`].
    pub fn compare_paths(
        &self,
        left_path: &Path,
        right_path: &Path,
        options: CompareOptions,
    ) -> Result<ComparisonReport, CompareError> {
        let left = Artifact::from_path(left_path)?;
        let right = Artifact::from_path(right_path)?;
        self.compare_artifacts(&left, &right, options)
    }

    /// Compare two already-inspected [`Artifact`] values.
    pub fn compare_artifacts(
        &self,
        left: &Artifact,
        right: &Artifact,
        options: CompareOptions,
    ) -> Result<ComparisonReport, CompareError> {
        let budget = BudgetTracker::new(options.budget.clone());
        let scheduler = Arc::new(Scheduler::new(options.threads)?);
        let dedup_cache = Arc::new(RunDedupCache::default());
        let persistent_cache = options
            .persistent_cache
            .as_ref()
            .map(|cfg| Arc::new(PersistentCache::open(cfg)));
        let pending_cache_writes = persistent_cache
            .as_ref()
            .map(|_| Arc::new(Mutex::new(Vec::new())));
        let options_digest = semantic_options_digest(
            options.shallow,
            options.budget.max_text_bytes,
            options.budget.max_text_lines,
            options.budget.max_elf_bytes,
            options.ignore_metadata,
            &options.exclude_globs,
        );
        let ctx = CompareContext {
            budget: Arc::clone(&budget),
            options: options.clone(),
            depth: 0,
            registry: Arc::clone(&self.registry),
            scheduler,
            dedup_cache,
            persistent_cache: persistent_cache.clone(),
            pending_cache_writes: pending_cache_writes.clone(),
            semantic_options_digest: options_digest,
            current_prefix: Vec::new(),
        };

        let mut diagnostics = Vec::new();
        let mut root = if let Some(ref pcache) = ctx.persistent_cache {
            if left.meta.file_kind == FileKind::Regular && right.meta.file_kind == FileKind::Regular
            {
                compare_root_with_persistent_cache(left, right, &ctx, pcache)?
            } else {
                compare_node_with_ctx(left, right, &ctx, ArtifactPath::root())?
            }
        } else {
            compare_node_with_ctx(left, right, &ctx, ArtifactPath::root())?
        };
        root.canonical_sort();

        // Flush all completed persistent cache entries in one batched redb transaction.
        if let (Some(pcache), Some(pending)) = (persistent_cache, pending_cache_writes) {
            let batch = std::mem::take(&mut *pending.lock().unwrap_or_else(|e| e.into_inner()));
            if !batch.is_empty() {
                pcache.put_batch(batch);
            }
        }

        collect_diagnostics(&root, &mut diagnostics);
        diagnostics.sort();

        let complete = !root.has_incomplete();
        let has_differences = root.has_differences();
        let status = if !complete {
            ComparisonStatus::Incomplete
        } else if has_differences {
            ComparisonStatus::Different
        } else {
            ComparisonStatus::Identical
        };

        let stats = if options.include_stats {
            Some(budget.snapshot())
        } else {
            None
        };

        Ok(ComparisonReport {
            schema_version: REPORT_SCHEMA_VERSION,
            status,
            complete,
            has_differences,
            left: artifact_ref(left),
            right: artifact_ref(right),
            diagnostics,
            root,
            stats,
        })
    }
}

fn compare_root_with_persistent_cache(
    left: &Artifact,
    right: &Artifact,
    ctx: &CompareContext,
    pcache: &PersistentCache,
) -> Result<DiffNode, CompareError> {
    if let Err(exceeded) = ctx.budget.check_depth(ctx.depth) {
        return Ok(incomplete_with_limit(ArtifactPath::root(), exceeded));
    }
    if let Err(exceeded) = ctx.budget.check_deadline() {
        return Ok(incomplete_with_limit(ArtifactPath::root(), exceeded));
    }
    let left_hash = match hash_artifact_streaming(left, ctx)? {
        Ok(h) => h,
        Err(exceeded) => return Ok(incomplete_with_limit(ArtifactPath::root(), exceeded)),
    };
    let right_hash = match hash_artifact_streaming(right, ctx)? {
        Ok(h) => h,
        Err(exceeded) => return Ok(incomplete_with_limit(ArtifactPath::root(), exceeded)),
    };
    let comparator = if ctx.options.shallow {
        ctx.registry.raw_fallback()
    } else {
        ctx.registry.select(left.format, right.format)
    };
    let pkey = PersistentCacheKey::new(
        comparator.name(),
        comparator.version(),
        left_hash,
        right_hash,
        &ctx.semantic_options_digest,
    );

    if let Some(hit) = pcache.get(&pkey) {
        if let Err(exceeded) = ctx.budget.record_report_bytes(hit.estimated_report_bytes) {
            return Ok(incomplete_with_limit(ArtifactPath::root(), exceeded));
        }
        ctx.budget.record_cache_hit();
        let mut node = hit.node;
        node.path = ArtifactPath::root();
        return Ok(node);
    }

    let node = compare_node_with_ctx(left, right, ctx, ArtifactPath::root())?;
    if !node.has_incomplete() {
        let est = estimate_node_report_bytes(&node);
        if let Some(pending) = &ctx.pending_cache_writes {
            pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((pkey, node.clone(), est));
        } else {
            pcache.put(pkey, &node, est);
        }
    }
    Ok(node)
}

fn hash_artifact_streaming(
    artifact: &Artifact,
    ctx: &CompareContext,
) -> Result<Result<String, crate::budget::BudgetExceeded>, CompareError> {
    let mut reader = artifact.open_reader()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if let Err(exceeded) = ctx.budget.check_deadline() {
            return Ok(Err(exceeded));
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CompareError::io(artifact.path.display_escaped(), e)),
        };
        ctx.budget.record_bytes_read(n as u64);
        hasher.update(&buf[..n]);
    }
    Ok(Ok(hasher.finalize().to_hex().to_string()))
}

fn compare_node_with_ctx(
    left: &Artifact,
    right: &Artifact,
    ctx: &CompareContext,
    node_path: ArtifactPath,
) -> Result<DiffNode, CompareError> {
    if let Err(exceeded) = ctx.budget.check_depth(ctx.depth) {
        return Ok(incomplete_with_limit(node_path, exceeded));
    }
    if let Err(exceeded) = ctx.budget.check_deadline() {
        return Ok(incomplete_with_limit(node_path, exceeded));
    }
    if let Err(exceeded) = ctx.budget.record_entries(1) {
        return Ok(incomplete_with_limit(node_path, exceeded));
    }

    if left.meta.file_kind != right.meta.file_kind {
        let mut node = DiffNode::new(node_path, DiffKind::TypeChanged);
        node.details.push(DiffDetail::TypeChange {
            left: left.meta.file_kind,
            right: right.meta.file_kind,
        });
        return Ok(node);
    }

    match left.meta.file_kind {
        FileKind::Symlink => Ok(compare_symlinks(left, right, node_path)),
        FileKind::Directory => {
            if ctx.options.shallow {
                let mut node = DiffNode::new(node_path, DiffKind::Incomplete);
                node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                    "shallow_directory_skipped",
                    "directory traversal disabled by --shallow",
                )));
                return Ok(node);
            }
            let comparator = ctx.registry.select(left.format, right.format);
            if !comparator.supports(left.format) {
                let mut node = DiffNode::new(node_path, DiffKind::Incomplete);
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "directory_not_supported",
                        "no directory comparator registered",
                    )));
                return Ok(node);
            }
            match comparator.compare(left, right, ctx) {
                Ok(mut node) => {
                    node.path = node_path;
                    Ok(node)
                }
                Err(CompareError::BudgetExceeded(exceeded)) => {
                    Ok(incomplete_with_limit(node_path, exceeded))
                }
                Err(err) => Err(err),
            }
        }
        FileKind::Fifo
        | FileKind::Socket
        | FileKind::CharDevice
        | FileKind::BlockDevice
        | FileKind::Other => {
            let mut node = DiffNode::new(node_path, DiffKind::Incomplete);
            node.details
                .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "special_file_not_opened",
                    format!(
                        "special filesystem entry ({}) was not opened",
                        left.meta.file_kind.as_str()
                    ),
                )));
            Ok(node)
        }
        FileKind::Regular => {
            let comparator = if ctx.options.shallow {
                ctx.registry.raw_fallback()
            } else {
                ctx.registry.select(left.format, right.format)
            };
            match comparator.compare(left, right, ctx) {
                Ok(mut node) => {
                    node.path = node_path;
                    Ok(node)
                }
                Err(CompareError::BudgetExceeded(exceeded)) => {
                    Ok(incomplete_with_limit(node_path, exceeded))
                }
                Err(err) => Err(err),
            }
        }
    }
}

fn compare_symlinks(left: &Artifact, right: &Artifact, path: ArtifactPath) -> DiffNode {
    let left_target = left.meta.symlink_target.as_deref().unwrap_or(&[]);
    let right_target = right.meta.symlink_target.as_deref().unwrap_or(&[]);
    if left_target == right_target {
        DiffNode::new(path, DiffKind::Identical)
    } else {
        let mut node = DiffNode::new(path, DiffKind::ContentChanged);
        node.details.push(DiffDetail::MetadataChange {
            field: "symlink_target".to_string(),
            left: escape_bytes(left_target),
            right: escape_bytes(right_target),
        });
        node
    }
}

fn incomplete_with_limit(path: ArtifactPath, exceeded: crate::budget::BudgetExceeded) -> DiffNode {
    let mut node = DiffNode::new(path, DiffKind::Incomplete);
    node.details.push(DiffDetail::LimitExceeded(exceeded));
    node
}

fn artifact_ref(artifact: &Artifact) -> ArtifactRef {
    ArtifactRef {
        display: artifact.path.display_escaped(),
        raw_bytes_hex: artifact.path.raw_bytes_hex(),
        kind: artifact.meta.file_kind,
        size: artifact.meta.size,
    }
}

fn collect_diagnostics(node: &DiffNode, out: &mut Vec<Diagnostic>) {
    for detail in &node.details {
        match detail {
            DiffDetail::Diagnostic(diag) => out.push(diag.clone()),
            DiffDetail::LimitExceeded(limit) => {
                out.push(Diagnostic::warning("limit_exceeded", limit.message.clone()));
            }
            _ => {}
        }
    }
    for child in &node.children {
        collect_diagnostics(child, out);
    }
}

/// Format an arbitrary byte slice as lowercase hex (re-exported helper).
pub fn hex_digest(bytes: &[u8]) -> String {
    bytes_to_hex(bytes)
}

fn scoped_options_digest(base: &str, prefix: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(base.len() as u64).to_le_bytes());
    hasher.update(base.as_bytes());
    hasher.update(&(prefix.len() as u64).to_le_bytes());
    hasher.update(prefix.as_bytes());
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact::{ArtifactMeta, ArtifactSource, Format};
    use crate::budget::BudgetResource;
    use crate::comparator::Comparator;

    struct AlwaysIdenticalRaw;

    impl Comparator for AlwaysIdenticalRaw {
        fn name(&self) -> &'static str {
            "raw_stub"
        }

        fn supports(&self, format: Format) -> bool {
            format == Format::Raw
        }

        fn compare(
            &self,
            _left: &Artifact,
            _right: &Artifact,
            _ctx: &CompareContext,
        ) -> Result<DiffNode, CompareError> {
            Ok(DiffNode::new(ArtifactPath::root(), DiffKind::Identical))
        }
    }

    fn make_engine() -> ComparisonEngine {
        ComparisonEngine::new(Arc::new(ComparatorRegistry::new(Arc::new(
            AlwaysIdenticalRaw,
        ))))
    }

    #[test]
    fn symlink_targets_compared_as_data() {
        let left = Artifact {
            path: ArtifactPath::from_bytes(b"a"),
            source: ArtifactSource::Bytes(Vec::new()),
            meta: ArtifactMeta {
                file_kind: FileKind::Symlink,
                size: None,
                symlink_target: Some(b"/target/one".to_vec()),
            },
            format: Format::Raw,
        };
        let right = Artifact {
            path: ArtifactPath::from_bytes(b"b"),
            source: ArtifactSource::Bytes(Vec::new()),
            meta: ArtifactMeta {
                file_kind: FileKind::Symlink,
                size: None,
                symlink_target: Some(b"/target/two".to_vec()),
            },
            format: Format::Raw,
        };
        let report = make_engine()
            .compare_artifacts(&left, &right, CompareOptions::default())
            .unwrap();
        assert_eq!(report.status, ComparisonStatus::Different);
        assert!(report.complete);
        assert!(report.has_differences);
    }

    #[test]
    fn type_mismatch_reports_type_changed() {
        let left = Artifact::from_bytes(ArtifactPath::from_bytes(b"a"), b"hi".to_vec());
        let right = Artifact {
            path: ArtifactPath::from_bytes(b"b"),
            source: ArtifactSource::Bytes(Vec::new()),
            meta: ArtifactMeta {
                file_kind: FileKind::Directory,
                size: None,
                symlink_target: None,
            },
            format: Format::Raw,
        };
        let report = make_engine()
            .compare_artifacts(&left, &right, CompareOptions::default())
            .unwrap();
        assert_eq!(report.status, ComparisonStatus::Different);
        assert_eq!(report.root.kind, DiffKind::TypeChanged);
    }

    #[test]
    fn entry_budget_zero_reports_incomplete() {
        let left = Artifact::from_bytes(ArtifactPath::from_bytes(b"a"), b"hi".to_vec());
        let right = Artifact::from_bytes(ArtifactPath::from_bytes(b"b"), b"hi".to_vec());
        let options = CompareOptions {
            budget: BudgetConfig {
                max_entries: 0,
                ..BudgetConfig::default()
            },
            ..CompareOptions::default()
        };
        let report = make_engine()
            .compare_artifacts(&left, &right, options)
            .unwrap();
        assert_eq!(report.status, ComparisonStatus::Incomplete);
        assert!(!report.complete);
        assert!(matches!(
            &report.root.details[0],
            DiffDetail::LimitExceeded(l) if l.resource == BudgetResource::Entries
        ));
    }

    #[test]
    fn directory_without_comparator_is_incomplete() {
        let left = Artifact {
            path: ArtifactPath::from_bytes(b"dir_a"),
            source: ArtifactSource::Bytes(Vec::new()),
            meta: ArtifactMeta {
                file_kind: FileKind::Directory,
                size: None,
                symlink_target: None,
            },
            format: Format::Directory,
        };
        let right = left.clone();
        let report = make_engine()
            .compare_artifacts(&left, &right, CompareOptions::default())
            .unwrap();
        assert_eq!(report.status, ComparisonStatus::Incomplete);
        assert!(!report.complete);
        assert!(!report.has_differences);
    }
}
