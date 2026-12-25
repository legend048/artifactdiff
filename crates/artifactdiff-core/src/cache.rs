use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::budget::MIB;
use crate::difference::{DiffDetail, DiffNode};
use crate::path::ArtifactPath;

/// Default maximum number of entries kept in a single run's dedup cache.
pub const DEFAULT_DEDUP_CACHE_CAPACITY: usize = 16_384;

/// Persistent cache on-disk schema version.
pub const CACHE_SCHEMA_VERSION: u32 = 2;

/// Default maximum total size for persistent local disk cache (256 MiB).
pub const DEFAULT_PERSISTENT_CACHE_MAX_BYTES: u64 = 256 * MIB;

/// Maximum serialized size of a single persistent cache record (4 MiB).
pub const MAX_CACHE_ENTRY_BYTES: u64 = 4 * MIB;

const RECORDS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("records");
const ACCESS_LOG_TABLE: TableDefinition<(u64, &str), u64> = TableDefinition::new("access_log");
const KEY_SEQ_TABLE: TableDefinition<&str, u64> = TableDefinition::new("key_seq");
const META_TABLE: TableDefinition<&str, u64> = TableDefinition::new("meta");

const META_TOTAL_BYTES: &str = "total_bytes";
const META_NEXT_SEQ: &str = "next_seq";

/// Directional content-addressed key for per-run deduplication.
///
/// `(left, right)` order is preserved because diffs are directional.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DedupKey {
    pub comparator_id: &'static str,
    pub left_blake3: String,
    pub right_blake3: String,
    pub shallow: bool,
    pub exclude_prefix: String,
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
            exclude_prefix: String::new(),
        }
    }

    /// Scope this cache key to a logical path prefix when `--exclude` globs are active.
    pub fn with_exclude_prefix(mut self, exclude_prefix: impl Into<String>) -> Self {
        self.exclude_prefix = exclude_prefix.into();
        self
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
    ignore_metadata: bool,
    exclude_globs: &[String],
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[u8::from(shallow), u8::from(ignore_metadata)]);
    hasher.update(&max_text_bytes.to_le_bytes());
    hasher.update(&(max_text_lines as u64).to_le_bytes());
    hasher.update(&max_elf_bytes.to_le_bytes());
    let mut sorted = exclude_globs.to_vec();
    sorted.sort();
    sorted.dedup();
    hasher.update(&(sorted.len() as u64).to_le_bytes());
    for g in &sorted {
        hash_str(&mut hasher, g);
    }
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

/// Versioned, transactional, corruption-tolerant persistent local cache backed by `redb`.
///
/// Batches writes into a single ACID transaction with an indexed `(seq, hash)`
/// eviction log. Cached records may contain extracted diff snippets from
/// artifacts; enable only on trusted private local storage.
pub struct PersistentCache {
    root: PathBuf,
    db_path: PathBuf,
    max_bytes: u64,
    db: RwLock<Option<Database>>,
}

impl std::fmt::Debug for PersistentCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersistentCache")
            .field("root", &self.root)
            .field("db_path", &self.db_path)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

impl PersistentCache {
    /// Configure a cache handle without creating `cache.redb` until the first write.
    pub fn open(config: &PersistentCacheConfig) -> Self {
        let root = config.dir.join(format!("v{CACHE_SCHEMA_VERSION}"));
        let db_path = root.join("cache.redb");
        Self {
            root,
            db_path,
            max_bytes: config.max_bytes,
            db: RwLock::new(None),
        }
    }

    pub fn root(&self) -> &PathBuf {
        &self.root
    }

    pub fn db_path(&self) -> &PathBuf {
        &self.db_path
    }

    /// Return the logical total byte count of stored records recorded in `META`.
    pub fn total_bytes(&self) -> u64 {
        if !self.ensure_open_existing() {
            return 0;
        }
        let guard = self.db.read().unwrap_or_else(|e| e.into_inner());
        let Some(ref db) = *guard else {
            return 0;
        };
        let Ok(rtx) = db.begin_read() else {
            return 0;
        };
        let Ok(meta) = rtx.open_table(META_TABLE) else {
            return 0;
        };
        meta.get(META_TOTAL_BYTES)
            .ok()
            .flatten()
            .map(|v| v.value())
            .unwrap_or(0)
    }

    fn ensure_open_existing(&self) -> bool {
        {
            let guard = self.db.read().unwrap_or_else(|e| e.into_inner());
            if guard.is_some() {
                return true;
            }
        }
        if !self.db_path.is_file() {
            return false;
        }
        let mut guard = self.db.write().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return true;
        }
        match Database::open(&self.db_path) {
            Ok(db) => {
                *guard = Some(db);
                true
            }
            Err(_) => false,
        }
    }

    fn ensure_open_or_create(&self) -> bool {
        {
            let guard = self.db.read().unwrap_or_else(|e| e.into_inner());
            if guard.is_some() {
                return true;
            }
        }
        let mut guard = self.db.write().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return true;
        }
        if fs::create_dir_all(&self.root).is_err() {
            return false;
        }
        if let Ok(db) = Database::create(&self.db_path) {
            *guard = Some(db);
            return true;
        }
        // Corrupt database file: remove and recreate cleanly.
        let _ = fs::remove_file(&self.db_path);
        match Database::create(&self.db_path) {
            Ok(db) => {
                *guard = Some(db);
                true
            }
            Err(_) => false,
        }
    }

    /// Look up a validated record. Any corruption, version mismatch, or I/O
    /// error is treated safely as a cache miss (`None`).
    pub fn get(&self, key: &PersistentCacheKey) -> Option<CachedEntry> {
        if !self.ensure_open_existing() {
            return None;
        }
        let hash = key.storage_hash();
        let guard = self.db.read().unwrap_or_else(|e| e.into_inner());
        let db = guard.as_ref()?;
        let rtx = db.begin_read().ok()?;
        let table = rtx.open_table(RECORDS_TABLE).ok()?;
        let raw_guard = table.get(hash.as_str()).ok()??;
        let raw = raw_guard.value();
        if (raw.len() as u64) > MAX_CACHE_ENTRY_BYTES {
            return None;
        }
        let record: CacheRecord = serde_json::from_slice(raw).ok()?;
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

    /// Store a single completed diff node (delegates to [`Self::put_batch`]).
    pub fn put(&self, key: PersistentCacheKey, node: &DiffNode, estimated_report_bytes: u64) {
        self.put_batch(vec![(key, node.clone(), estimated_report_bytes)]);
    }

    /// Atomically store a batch of completed diff nodes in one ACID write transaction
    /// and evict oldest entries until logical stored bytes <= `max_bytes`.
    pub fn put_batch(&self, items: Vec<(PersistentCacheKey, DiffNode, u64)>) {
        if self.max_bytes == 0 || items.is_empty() {
            return;
        }

        let mut prepared: Vec<(String, Vec<u8>)> = Vec::with_capacity(items.len());
        for (key, mut node, estimated_report_bytes) in items {
            if node.has_incomplete() {
                continue;
            }
            node.path = ArtifactPath::root();
            let Ok(canonical_node) = serde_json::to_vec(&node) else {
                continue;
            };
            let payload_blake3 = blake3::hash(&canonical_node).to_hex().to_string();
            let hash = key.storage_hash();
            let record = CacheRecord {
                schema_version: CACHE_SCHEMA_VERSION,
                key,
                payload_blake3,
                estimated_report_bytes,
                node,
            };
            let Ok(bytes) = serde_json::to_vec(&record) else {
                continue;
            };
            let size = bytes.len() as u64;
            if size > MAX_CACHE_ENTRY_BYTES || size > self.max_bytes {
                continue;
            }
            prepared.push((hash, bytes));
        }

        if prepared.is_empty() {
            return;
        }
        if !self.ensure_open_or_create() {
            return;
        }

        let guard = self.db.read().unwrap_or_else(|e| e.into_inner());
        let Some(ref db) = *guard else {
            return;
        };
        let Ok(wtx) = db.begin_write() else {
            return;
        };

        {
            let Ok(mut records) = wtx.open_table(RECORDS_TABLE) else {
                return;
            };
            let Ok(mut access_log) = wtx.open_table(ACCESS_LOG_TABLE) else {
                return;
            };
            let Ok(mut key_seq) = wtx.open_table(KEY_SEQ_TABLE) else {
                return;
            };
            let Ok(mut meta) = wtx.open_table(META_TABLE) else {
                return;
            };

            let mut total_bytes = meta
                .get(META_TOTAL_BYTES)
                .ok()
                .flatten()
                .map(|v| v.value())
                .unwrap_or(0);
            let mut next_seq = meta
                .get(META_NEXT_SEQ)
                .ok()
                .flatten()
                .map(|v| v.value())
                .unwrap_or(1);

            for (hash, bytes) in &prepared {
                let new_size = bytes.len() as u64;
                if let Ok(Some(old_seq_guard)) = key_seq.get(hash.as_str()) {
                    let old_seq = old_seq_guard.value();
                    drop(old_seq_guard);
                    if let Ok(Some(old_size_guard)) = access_log.remove((old_seq, hash.as_str())) {
                        total_bytes = total_bytes.saturating_sub(old_size_guard.value());
                    }
                }
                let seq = next_seq;
                next_seq = next_seq.saturating_add(1);
                if records.insert(hash.as_str(), bytes.as_slice()).is_ok()
                    && access_log.insert((seq, hash.as_str()), new_size).is_ok()
                    && key_seq.insert(hash.as_str(), seq).is_ok()
                {
                    total_bytes = total_bytes.saturating_add(new_size);
                }
            }

            if total_bytes > self.max_bytes {
                let mut to_evict: Vec<(u64, String, u64)> = Vec::new();
                if let Ok(iter) = access_log.iter() {
                    for entry in iter.flatten() {
                        if total_bytes <= self.max_bytes {
                            break;
                        }
                        let (k, v) = entry;
                        let (seq, hash) = k.value();
                        let size = v.value();
                        to_evict.push((seq, hash.to_string(), size));
                        total_bytes = total_bytes.saturating_sub(size);
                    }
                }
                for (seq, hash, _) in to_evict {
                    let _ = access_log.remove((seq, hash.as_str()));
                    let _ = records.remove(hash.as_str());
                    let _ = key_seq.remove(hash.as_str());
                }
            }

            let _ = meta.insert(META_TOTAL_BYTES, total_bytes);
            let _ = meta.insert(META_NEXT_SEQ, next_seq);
        }

        let _ = wtx.commit();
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
        DiffDetail::ByteSummary {
            ranges, previews, ..
        } => {
            let preview_bytes = previews.iter().fold(0u64, |acc, p| {
                acc.saturating_add(32)
                    .saturating_add(p.left_hex.len() as u64)
                    .saturating_add(p.right_hex.len() as u64)
                    .saturating_add(p.left_ascii.len() as u64)
                    .saturating_add(p.right_ascii.len() as u64)
            });
            192u64
                .saturating_add((ranges.len() as u64).saturating_mul(32))
                .saturating_add(preview_bytes)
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
        let cfg = PersistentCacheConfig {
            dir: dir.path().to_path_buf(),
            max_bytes: 1024 * 1024,
        };
        let node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        let key = PersistentCacheKey::new("raw", 1, "aaa", "bbb", "opt");

        // Write valid entry, then corrupt database file directly.
        {
            let cache = PersistentCache::open(&cfg);
            cache.put(key.clone(), &node, 64);
            assert!(cache.get(&key).is_some());
        }
        let db_path = cfg
            .dir
            .join(format!("v{CACHE_SCHEMA_VERSION}"))
            .join("cache.redb");
        fs::write(&db_path, b"corrupted-not-a-redb-database").unwrap();

        // Opening corrupted DB treats get as harmless miss, and put recreates it.
        let recovered = PersistentCache::open(&cfg);
        assert!(recovered.get(&key).is_none());
        recovered.put(key.clone(), &node, 64);
        assert!(recovered.get(&key).is_some());

        // Tamper payload checksum inside RECORDS table.
        {
            let guard = recovered.db.read().unwrap();
            let db = guard.as_ref().unwrap();
            let hash = key.storage_hash();
            let wtx = db.begin_write().unwrap();
            {
                let mut records = wtx.open_table(RECORDS_TABLE).unwrap();
                let orig = records
                    .get(hash.as_str())
                    .unwrap()
                    .unwrap()
                    .value()
                    .to_vec();
                let mut val: serde_json::Value = serde_json::from_slice(&orig).unwrap();
                val["payload_blake3"] = serde_json::Value::String("0000".into());
                records
                    .insert(hash.as_str(), serde_json::to_vec(&val).unwrap().as_slice())
                    .unwrap();
            }
            wtx.commit().unwrap();
        }
        assert!(recovered.get(&key).is_none());
    }

    #[test]
    fn persistent_cache_evicts_when_exceeding_max_bytes() {
        let dir = tempdir().unwrap();
        let cache = PersistentCache::open(&PersistentCacheConfig {
            dir: dir.path().to_path_buf(),
            max_bytes: 900,
        });
        let node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        for i in 0..8 {
            let k = PersistentCacheKey::new("raw", 1, format!("l{i}"), format!("r{i}"), "opt");
            cache.put(k, &node, 64);
        }
        assert!(
            cache.total_bytes() <= 900,
            "cache logical bytes exceeded max_bytes: {}",
            cache.total_bytes()
        );
        // Oldest key should have been evicted, newest retained.
        let oldest = PersistentCacheKey::new("raw", 1, "l0", "r0", "opt");
        let newest = PersistentCacheKey::new("raw", 1, "l7", "r7", "opt");
        assert!(cache.get(&oldest).is_none());
        assert!(cache.get(&newest).is_some());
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
