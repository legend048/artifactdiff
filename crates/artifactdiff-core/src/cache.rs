use std::collections::HashMap;
use std::sync::RwLock;

use crate::difference::{DiffDetail, DiffNode};
use crate::path::ArtifactPath;

/// Default maximum number of entries kept in a single run's dedup cache.
pub const DEFAULT_DEDUP_CACHE_CAPACITY: usize = 16_384;

/// Directional content-addressed key for per-run deduplication.
///
/// `(left, right)` order is preserved because diffs are directional.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DedupKey {
    pub comparator_id: &'static str,
    pub left_blake3: String,
    pub right_blake3: String,
    pub shallow: bool,
}

impl DedupKey {
    pub fn new(
        comparator_id: &'static str,
        left_blake3: impl Into<String>,
        right_blake3: impl Into<String>,
        shallow: bool,
    ) -> Self {
        Self {
            comparator_id,
            left_blake3: left_blake3.into(),
            right_blake3: right_blake3.into(),
            shallow,
        }
    }
}

/// Path-independent cached diff node and its estimated report-byte cost.
#[derive(Debug, Clone)]
pub struct CachedEntry {
    pub node: DiffNode,
    pub estimated_report_bytes: u64,
}

/// Bounded, thread-safe per-run content deduplication cache.
///
/// Never caches incomplete results. Always strips the root path so callers
/// attach their own logical path and metadata outside the cache.
#[derive(Debug)]
pub struct RunDedupCache {
    capacity: usize,
    entries: RwLock<HashMap<DedupKey, CachedEntry>>,
}

impl Default for RunDedupCache {
    fn default() -> Self {
        Self::new(DEFAULT_DEDUP_CACHE_CAPACITY)
    }
}

impl RunDedupCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub fn get(&self, key: &DedupKey) -> Option<CachedEntry> {
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        guard.get(key).cloned()
    }

    /// Store a completed diff node under `key`.
    ///
    /// Incomplete nodes and insertions beyond `capacity` are skipped.
    pub fn insert(&self, key: DedupKey, node: &DiffNode, estimated_report_bytes: u64) {
        if self.capacity == 0 || node.has_incomplete() {
            return;
        }
        let mut stored = node.clone();
        stored.path = ArtifactPath::root();

        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= self.capacity && !guard.contains_key(&key) {
            return;
        }
        guard.insert(
            key,
            CachedEntry {
                node: stored,
                estimated_report_bytes,
            },
        );
    }

    pub fn len(&self) -> usize {
        self.entries.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Estimate the report-byte footprint of an entire [`DiffNode`] subtree.
///
/// Used to enforce `max_report_bytes` consistently on dedup cache hits.
pub fn estimate_node_report_bytes(node: &DiffNode) -> u64 {
    let mut total: u64 = 48;
    for detail in &node.details {
        total = total.saturating_add(estimate_detail_bytes(detail));
    }
    for child in &node.children {
        total = total.saturating_add(estimate_node_report_bytes(child));
    }
    total
}

fn estimate_detail_bytes(detail: &DiffDetail) -> u64 {
    match detail {
        DiffDetail::ByteSummary { ranges, .. } => {
            192u64.saturating_add((ranges.len() as u64).saturating_mul(32))
        }
        DiffDetail::TextHunk { lines, .. } => lines.iter().fold(64u64, |acc, line| {
            acc.saturating_add(line.content.len() as u64)
                .saturating_add(24)
        }),
        DiffDetail::MetadataChange { field, left, right } => 32u64
            .saturating_add(field.len() as u64)
            .saturating_add(left.len() as u64)
            .saturating_add(right.len() as u64),
        DiffDetail::StructuralChange {
            category,
            item,
            left,
            right,
        } => 40u64
            .saturating_add(category.len() as u64)
            .saturating_add(item.len() as u64)
            .saturating_add(left.as_deref().map_or(0, |s| s.len() as u64))
            .saturating_add(right.as_deref().map_or(0, |s| s.len() as u64)),
        DiffDetail::TypeChange { .. } => 48,
        DiffDetail::Diagnostic(diag) => 32u64
            .saturating_add(diag.code.len() as u64)
            .saturating_add(diag.message.len() as u64),
        DiffDetail::LimitExceeded(limit) => 48u64.saturating_add(limit.message.len() as u64),
    }
}

#[cfg(test)]
mod tests {
    use crate::budget::{BudgetExceeded, BudgetResource};
    use crate::difference::DiffKind;

    use super::*;

    #[test]
    fn dedup_keys_are_directional_and_strip_root_path() {
        let cache = RunDedupCache::new(16);
        let k_ab = DedupKey::new("text", "aaa", "bbb", false);
        let k_ba = DedupKey::new("text", "bbb", "aaa", false);

        let node = DiffNode::new(
            ArtifactPath::from_bytes(b"secret/path"),
            DiffKind::ContentChanged,
        );
        cache.insert(k_ab.clone(), &node, 128);

        let hit = cache.get(&k_ab).unwrap();
        assert_eq!(hit.node.path, ArtifactPath::root());
        assert_eq!(hit.estimated_report_bytes, 128);
        assert!(cache.get(&k_ba).is_none());
    }

    #[test]
    fn incomplete_nodes_are_never_cached() {
        let cache = RunDedupCache::new(16);
        let key = DedupKey::new("raw", "aaa", "bbb", true);
        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
        node.details
            .push(DiffDetail::LimitExceeded(BudgetExceeded::new(
                BudgetResource::ReportBytes,
                10,
                20,
                "limit",
            )));
        cache.insert(key.clone(), &node, 64);
        assert!(cache.get(&key).is_none());
    }

    #[test]
    fn cache_respects_capacity() {
        let cache = RunDedupCache::new(1);
        let k1 = DedupKey::new("raw", "1", "2", true);
        let k2 = DedupKey::new("raw", "3", "4", true);
        let node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        cache.insert(k1.clone(), &node, 32);
        cache.insert(k2.clone(), &node, 32);
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&k1).is_some());
        assert!(cache.get(&k2).is_none());
    }
}
