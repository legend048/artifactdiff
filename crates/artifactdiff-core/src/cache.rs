use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::budget::MIB;
use crate::difference::{DiffDetail, DiffNode};
use crate::path::ArtifactPath;

/// Default maximum number of entries kept in a single run's dedup cache.
pub const DEFAULT_DEDUP_CACHE_CAPACITY: usize = 16_384;

/// Persistent cache on-disk schema version.
pub const CACHE_SCHEMA_VERSION: u32 = 1;

/// Default maximum total size for persistent local disk cache (256 MiB).
pub const DEFAULT_PERSISTENT_CACHE_MAX_BYTES: u64 = 256 * MIB;

/// Maximum serialized size of a single persistent cache record (4 MiB).
pub const MAX_CACHE_ENTRY_BYTES: u64 = 4 * MIB;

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

/// Full unambiguous key for the persistent versioned disk cache.
///
/// Preserves `(left, right)` order because diffs are directional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistentCacheKey {
    pub cache_schema_version: u32,
    pub engine_version: String,
    pub comparator_id: String,
    pub comparator_version: u32,
    pub left_content_digest: String,
    pub right_content_digest: String,
    pub semantic_options_digest: String,
}

impl PersistentCacheKey {
    pub fn new(
        comparator_id: impl Into<String>,
        comparator_version: u32,
        left_content_digest: impl Into<String>,
        right_content_digest: impl Into<String>,
        semantic_options_digest: impl Into<String>,
    ) -> Self {
        Self {
            cache_schema_version: CACHE_SCHEMA_VERSION,
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            comparator_id: comparator_id.into(),
            comparator_version,
            left_content_digest: left_content_digest.into(),
            right_content_digest: right_content_digest.into(),
            semantic_options_digest: semantic_options_digest.into(),
        }
    }

    /// Compute a BLAKE3 storage identifier using length-prefixed field boundaries.
    pub fn storage_hash(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hash_u32(&mut hasher, self.cache_schema_version);
        hash_str(&mut hasher, &self.engine_version);
        hash_str(&mut hasher, &self.comparator_id);
        hash_u32(&mut hasher, self.comparator_version);
        hash_str(&mut hasher, &self.left_content_digest);
        hash_str(&mut hasher, &self.right_content_digest);
        hash_str(&mut hasher, &self.semantic_options_digest);
        hasher.finalize().to_hex().to_string()
    }
}

fn hash_u32(hasher: &mut blake3::Hasher, value: u32) {
    hasher.update(&4u64.to_le_bytes());
    hasher.update(&value.to_le_bytes());
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value.as_bytes());
}

/// Compute a canonical digest of comparison options that affect diff semantics.
pub fn semantic_options_digest(
    shallow: bool,
    max_text_bytes: u64,
    max_text_lines: usize,
    max_elf_bytes: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[u8::from(shallow)]);
    hasher.update(&max_text_bytes.to_le_bytes());
    hasher.update(&(max_text_lines as u64).to_le_bytes());
    hasher.update(&max_elf_bytes.to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Configuration for the optional persistent versioned disk cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistentCacheConfig {
    pub dir: PathBuf,
    pub max_bytes: u64,
}

impl Default for PersistentCacheConfig {
    fn default() -> Self {
        Self {
            dir: default_cache_dir(),
            max_bytes: DEFAULT_PERSISTENT_CACHE_MAX_BYTES,
        }
    }
}

/// Return the default private local cache directory for the current platform.
pub fn default_cache_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(base).join("artifactdiff").join("cache");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(base) = std::env::var_os("XDG_CACHE_HOME") {
            return PathBuf::from(base).join("artifactdiff");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".cache").join("artifactdiff");
        }
    }
    std::env::temp_dir().join("artifactdiff-cache")
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheRecord {
    schema_version: u32,
    key: PersistentCacheKey,
    payload_blake3: String,
    estimated_report_bytes: u64,
    node: DiffNode,
}

/// Versioned, atomic, corruption-tolerant persistent local disk cache.
///
/// NOTE: Cached records may contain extracted diff snippets from artifacts.
/// Only enable on trusted private local storage.
#[derive(Debug)]
pub struct PersistentCache {
    root: PathBuf,
    max_bytes: u64,
}

impl PersistentCache {
    pub fn open(config: &PersistentCacheConfig) -> Self {
        let root = config.dir.join(format!("v{CACHE_SCHEMA_VERSION}"));
        Self {
            root,
            max_bytes: config.max_bytes,
        }
    }

    pub fn root(&self) -> &PathBuf {
        &self.root
    }

    fn record_path(&self, key: &PersistentCacheKey) -> (PathBuf, PathBuf) {
        let hash = key.storage_hash();
        let shard = self.root.join(&hash[..2]);
        let file = shard.join(format!("{hash}.json"));
        (shard, file)
    }

    /// Look up a validated record. Any corruption, version mismatch, or I/O
    /// error is treated safely as a cache miss (`None`).
    pub fn get(&self, key: &PersistentCacheKey) -> Option<CachedEntry> {
        let (_shard, path) = self.record_path(key);
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_CACHE_ENTRY_BYTES {
            return None;
        }
        let raw = fs::read(&path).ok()?;
        let record: CacheRecord = serde_json::from_slice(&raw).ok()?;
        if record.schema_version != CACHE_SCHEMA_VERSION {
            return None;
        }
        if record.key != *key {
            return None;
        }
        if record.node.has_incomplete() {
            return None;
        }
        let canonical_node = serde_json::to_vec(&record.node).ok()?;
        let actual_digest = blake3::hash(&canonical_node).to_hex().to_string();
        if actual_digest != record.payload_blake3 {
            return None;
        }
        Some(CachedEntry {
            node: record.node,
            estimated_report_bytes: record.estimated_report_bytes,
        })
    }

    /// Atomically store a completed diff node on disk and enforce `max_bytes`.
    ///
    /// Incomplete nodes, oversized records, and write failures are skipped silently.
    pub fn put(&self, key: PersistentCacheKey, node: &DiffNode, estimated_report_bytes: u64) {
        if self.max_bytes == 0 || node.has_incomplete() {
            return;
        }
        let mut stored = node.clone();
        stored.path = ArtifactPath::root();
        let Ok(canonical_node) = serde_json::to_vec(&stored) else {
            return;
        };
        let payload_blake3 = blake3::hash(&canonical_node).to_hex().to_string();
        let record = CacheRecord {
            schema_version: CACHE_SCHEMA_VERSION,
            key: key.clone(),
            payload_blake3,
            estimated_report_bytes,
            node: stored,
        };
        let Ok(bytes) = serde_json::to_vec(&record) else {
            return;
        };
        let size = bytes.len() as u64;
        if size > MAX_CACHE_ENTRY_BYTES || size > self.max_bytes {
            return;
        }

        let (shard, target) = self.record_path(&key);
        if fs::create_dir_all(&shard).is_err() {
            return;
        }
        let Ok(mut tmp) = NamedTempFile::new_in(&shard) else {
            return;
        };
        if tmp.write_all(&bytes).is_err() || tmp.flush().is_err() {
            return;
        }
        if tmp.persist(&target).is_err() {
            return;
        }
        self.evict_if_needed();
    }

    /// Evict oldest cached records by modification time until total size <= `max_bytes`.
    fn evict_if_needed(&self) {
        let Ok(shards) = fs::read_dir(&self.root) else {
            return;
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
        let mut total: u64 = 0;

        for shard_entry in shards.flatten() {
            let shard_path = shard_entry.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(&shard_path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        let len = meta.len();
                        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        total = total.saturating_add(len);
                        files.push((mtime, len, path));
                    }
                }
            }
        }

        if total <= self.max_bytes {
            return;
        }
        files.sort_by_key(|(mtime, _, _)| *mtime);
        for (_, len, path) in files {
            if total <= self.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
            }
        }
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
    use std::sync::Arc;
    use std::thread;

    use tempfile::tempdir;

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

    #[test]
    fn persistent_cache_invalidation_and_directionality() {
        let dir = tempdir().unwrap();
        let cache = PersistentCache::open(&PersistentCacheConfig {
            dir: dir.path().to_path_buf(),
            max_bytes: 1024 * 1024,
        });
        let node = DiffNode::new(
            ArtifactPath::from_bytes(b"inner/path"),
            DiffKind::ContentChanged,
        );
        let k1 = PersistentCacheKey::new("text", 1, "left_h", "right_h", "opt_a");
        cache.put(k1.clone(), &node, 99);

        let hit = cache.get(&k1).unwrap();
        assert_eq!(hit.node.path, ArtifactPath::root());
        assert_eq!(hit.estimated_report_bytes, 99);

        // Reversed direction misses.
        let k_rev = PersistentCacheKey::new("text", 1, "right_h", "left_h", "opt_a");
        assert!(cache.get(&k_rev).is_none());

        // Version and option changes miss.
        let k_ver = PersistentCacheKey::new("text", 2, "left_h", "right_h", "opt_a");
        assert!(cache.get(&k_ver).is_none());
        let k_opt = PersistentCacheKey::new("text", 1, "left_h", "right_h", "opt_b");
        assert!(cache.get(&k_opt).is_none());
    }

    #[test]
    fn persistent_cache_treats_corruption_and_tampering_as_miss() {
        let dir = tempdir().unwrap();
        let cache = PersistentCache::open(&PersistentCacheConfig {
            dir: dir.path().to_path_buf(),
            max_bytes: 1024 * 1024,
        });
        let node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        let key = PersistentCacheKey::new("raw", 1, "aaa", "bbb", "opt");
        cache.put(key.clone(), &node, 64);

        let (_, path) = cache.record_path(&key);
        fs::write(&path, b"{not valid json").unwrap();
        assert!(cache.get(&key).is_none());

        // Re-write and tamper payload checksum.
        cache.put(key.clone(), &node, 64);
        let mut val: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        val["payload_blake3"] = serde_json::Value::String("0000".into());
        fs::write(&path, serde_json::to_vec(&val).unwrap()).unwrap();
        assert!(cache.get(&key).is_none());

        // Re-write and tamper schema_version.
        cache.put(key.clone(), &node, 64);
        let mut val2: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        val2["schema_version"] = serde_json::Value::from(999u32);
        fs::write(&path, serde_json::to_vec(&val2).unwrap()).unwrap();
        assert!(cache.get(&key).is_none());
    }

    #[test]
    fn persistent_cache_evicts_when_exceeding_max_bytes() {
        let dir = tempdir().unwrap();
        let cache = PersistentCache::open(&PersistentCacheConfig {
            dir: dir.path().to_path_buf(),
            max_bytes: 700,
        });
        let node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        for i in 0..8 {
            let k = PersistentCacheKey::new("raw", 1, format!("l{i}"), format!("r{i}"), "opt");
            cache.put(k, &node, 64);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let mut total = 0u64;
        for shard in fs::read_dir(cache.root()).unwrap().flatten() {
            for file in fs::read_dir(shard.path()).unwrap().flatten() {
                total += file.metadata().unwrap().len();
            }
        }
        assert!(total <= 700, "cache exceeded max_bytes: {total}");
    }

    #[test]
    fn persistent_cache_concurrent_access_is_safe() {
        let dir = tempdir().unwrap();
        let cache = Arc::new(PersistentCache::open(&PersistentCacheConfig {
            dir: dir.path().to_path_buf(),
            max_bytes: 1024 * 1024,
        }));
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let c = Arc::clone(&cache);
                thread::spawn(move || {
                    let node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
                    for i in 0..20 {
                        let k = PersistentCacheKey::new(
                            "text",
                            1,
                            format!("l_{}", i % 5),
                            format!("r_{}", (i + t) % 5),
                            "opt",
                        );
                        c.put(k.clone(), &node, 64);
                        let _ = c.get(&k);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }
}
