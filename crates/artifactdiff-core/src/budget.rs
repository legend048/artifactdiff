use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const KIB: u64 = 1024;
pub const MIB: u64 = 1024 * KIB;
pub const GIB: u64 = 1024 * MIB;

/// Resource limits controlling comparison execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetConfig {
    /// Maximum managed in-flight buffer memory in bytes.
    ///
    /// This is a cooperative budget, not a hard process RSS cap.
    pub max_memory_bytes: u64,
    /// Maximum live temporary storage in bytes.
    pub max_temp_bytes: u64,
    /// Cumulative maximum decompressed/expanded bytes across both inputs.
    pub max_expanded_bytes: u64,
    /// Maximum recursion depth (root depth is 0).
    pub max_depth: u32,
    /// Maximum number of entries processed.
    pub max_entries: u64,
    /// Maximum accumulated report size in bytes.
    pub max_report_bytes: u64,
    /// Maximum concurrently queued parallel tasks (backpressure threshold).
    pub max_queued_tasks: u64,
    /// Maximum per-artifact size eligible for in-memory text diffing.
    pub max_text_bytes: u64,
    /// Maximum line count per artifact eligible for text diffing.
    pub max_text_lines: usize,
    /// Maximum per-artifact size eligible for in-memory ELF parsing.
    pub max_elf_bytes: u64,
    /// Optional cooperative execution timeout.
    pub timeout: Option<Duration>,
}

impl Default for BudgetConfig {
    fn default() -> Self {
        Self {
            max_memory_bytes: 256 * MIB,
            max_temp_bytes: 2 * GIB,
            max_expanded_bytes: 10 * GIB,
            max_depth: 10,
            max_entries: 100_000,
            max_report_bytes: 16 * MIB,
            max_queued_tasks: 1024,
            max_text_bytes: 4 * MIB,
            max_text_lines: 50_000,
            max_elf_bytes: 32 * MIB,
            timeout: None,
        }
    }
}

/// Resource category that triggered a budget limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetResource {
    Memory,
    TempStorage,
    ExpandedBytes,
    Depth,
    Entries,
    ReportBytes,
    Timeout,
    Cancelled,
    TextSize,
    TextLines,
}

/// Structured description of a resource limit exhaustion.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Error, Serialize, Deserialize)]
#[error("{message}")]
pub struct BudgetExceeded {
    pub resource: BudgetResource,
    pub limit: u64,
    pub observed: u64,
    pub message: String,
}

impl BudgetExceeded {
    pub fn new(
        resource: BudgetResource,
        limit: u64,
        observed: u64,
        message: impl Into<String>,
    ) -> Self {
        Self {
            resource,
            limit,
            observed,
            message: message.into(),
        }
    }
}

/// Execution statistics collected during comparison.
///
/// Kept optional in reports so default canonical JSON stays deterministic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonStats {
    pub elapsed_ms: u64,
    pub bytes_read: u64,
    pub expanded_bytes: u64,
    pub peak_memory_bytes: u64,
    pub peak_temp_bytes: u64,
    pub entries_processed: u64,
    pub report_bytes: u64,
    pub cache_hits: u64,
    pub peak_queued_tasks: u64,
}

/// Shared, thread-safe resource budget tracker using checked arithmetic.
#[derive(Debug)]
pub struct BudgetTracker {
    config: BudgetConfig,
    started_at: Instant,
    cancelled: AtomicBool,
    live_memory: AtomicU64,
    peak_memory: AtomicU64,
    live_temp: AtomicU64,
    peak_temp: AtomicU64,
    queued_tasks: AtomicU64,
    peak_queued_tasks: AtomicU64,
    bytes_read: AtomicU64,
    expanded_bytes: AtomicU64,
    entries_processed: AtomicU64,
    report_bytes: AtomicU64,
    cache_hits: AtomicU64,
}

impl BudgetTracker {
    pub fn new(config: BudgetConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            started_at: Instant::now(),
            cancelled: AtomicBool::new(false),
            live_memory: AtomicU64::new(0),
            peak_memory: AtomicU64::new(0),
            live_temp: AtomicU64::new(0),
            peak_temp: AtomicU64::new(0),
            queued_tasks: AtomicU64::new(0),
            peak_queued_tasks: AtomicU64::new(0),
            bytes_read: AtomicU64::new(0),
            expanded_bytes: AtomicU64::new(0),
            entries_processed: AtomicU64::new(0),
            report_bytes: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
        })
    }

    pub fn config(&self) -> &BudgetConfig {
        &self.config
    }

    /// Cooperatively cancel in-flight and future operations sharing this tracker.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Check cooperative cancellation flag and deadline expiration.
    pub fn check_deadline(&self) -> Result<(), BudgetExceeded> {
        if self.is_cancelled() {
            return Err(BudgetExceeded::new(
                BudgetResource::Cancelled,
                0,
                1,
                "comparison cancelled",
            ));
        }
        if let Some(limit) = self.config.timeout {
            let elapsed = self.started_at.elapsed();
            if elapsed >= limit {
                return Err(BudgetExceeded::new(
                    BudgetResource::Timeout,
                    limit.as_millis() as u64,
                    elapsed.as_millis() as u64,
                    format!(
                        "comparison timeout exceeded ({} ms >= {} ms)",
                        elapsed.as_millis(),
                        limit.as_millis()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Attempt to reserve one parallel task queue slot without blocking.
    ///
    /// Returns `None` when `max_queued_tasks` is reached so the scheduler can
    /// apply backpressure by executing the task inline.
    pub fn try_reserve_queued_task(self: &Arc<Self>) -> Option<TaskSlotGuard> {
        let limit = self.config.max_queued_tasks;
        let mut current = self.queued_tasks.load(Ordering::Relaxed);
        loop {
            let next = current.checked_add(1)?;
            if next > limit {
                return None;
            }
            match self.queued_tasks.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    self.peak_queued_tasks.fetch_max(next, Ordering::Relaxed);
                    return Some(TaskSlotGuard {
                        tracker: Arc::clone(self),
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }

    /// Increment the per-run deduplication cache hit counter.
    pub fn record_cache_hit(&self) {
        saturating_add(&self.cache_hits, 1);
    }

    pub fn queued_tasks(&self) -> u64 {
        self.queued_tasks.load(Ordering::Relaxed)
    }

    /// Verify recursion depth is within configured bounds (root depth = 0).
    pub fn check_depth(&self, depth: u32) -> Result<(), BudgetExceeded> {
        if depth > self.config.max_depth {
            return Err(BudgetExceeded::new(
                BudgetResource::Depth,
                u64::from(self.config.max_depth),
                u64::from(depth),
                format!(
                    "maximum recursion depth exceeded ({depth} > {})",
                    self.config.max_depth
                ),
            ));
        }
        Ok(())
    }

    /// Reserve managed in-flight memory with RAII release on drop.
    pub fn reserve_memory(self: &Arc<Self>, bytes: u64) -> Result<MemoryGuard, BudgetExceeded> {
        reserve_live(
            &self.live_memory,
            &self.peak_memory,
            bytes,
            self.config.max_memory_bytes,
            BudgetResource::Memory,
            "managed memory limit exceeded",
        )?;
        Ok(MemoryGuard {
            tracker: Arc::clone(self),
            bytes,
        })
    }

    /// Reserve live temporary storage with RAII release on drop.
    pub fn reserve_temp(self: &Arc<Self>, bytes: u64) -> Result<TempGuard, BudgetExceeded> {
        reserve_live(
            &self.live_temp,
            &self.peak_temp,
            bytes,
            self.config.max_temp_bytes,
            BudgetResource::TempStorage,
            "temporary storage limit exceeded",
        )?;
        Ok(TempGuard {
            tracker: Arc::clone(self),
            bytes,
        })
    }

    /// Record cumulative bytes read from inputs.
    pub fn record_bytes_read(&self, bytes: u64) {
        saturating_add(&self.bytes_read, bytes);
    }

    /// Record cumulative expanded/decompressed bytes and enforce limit.
    pub fn record_expanded_bytes(&self, bytes: u64) -> Result<(), BudgetExceeded> {
        record_cumulative(
            &self.expanded_bytes,
            bytes,
            self.config.max_expanded_bytes,
            BudgetResource::ExpandedBytes,
            "cumulative expanded byte limit exceeded",
        )
    }

    /// Record cumulative entries processed and enforce limit.
    pub fn record_entries(&self, count: u64) -> Result<(), BudgetExceeded> {
        record_cumulative(
            &self.entries_processed,
            count,
            self.config.max_entries,
            BudgetResource::Entries,
            "maximum entry count exceeded",
        )
    }

    /// Record cumulative report bytes emitted and enforce limit.
    pub fn record_report_bytes(&self, bytes: u64) -> Result<(), BudgetExceeded> {
        record_cumulative(
            &self.report_bytes,
            bytes,
            self.config.max_report_bytes,
            BudgetResource::ReportBytes,
            "maximum report size exceeded",
        )
    }

    pub fn live_memory_bytes(&self) -> u64 {
        self.live_memory.load(Ordering::Relaxed)
    }

    pub fn live_temp_bytes(&self) -> u64 {
        self.live_temp.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> ComparisonStats {
        let elapsed_ms = u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        ComparisonStats {
            elapsed_ms,
            bytes_read: self.bytes_read.load(Ordering::Relaxed),
            expanded_bytes: self.expanded_bytes.load(Ordering::Relaxed),
            peak_memory_bytes: self.peak_memory.load(Ordering::Relaxed),
            peak_temp_bytes: self.peak_temp.load(Ordering::Relaxed),
            entries_processed: self.entries_processed.load(Ordering::Relaxed),
            report_bytes: self.report_bytes.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            peak_queued_tasks: self.peak_queued_tasks.load(Ordering::Relaxed),
        }
    }
}

/// RAII guard releasing a queued-task slot when dropped.
#[derive(Debug)]
pub struct TaskSlotGuard {
    tracker: Arc<BudgetTracker>,
}

impl Drop for TaskSlotGuard {
    fn drop(&mut self) {
        self.tracker.queued_tasks.fetch_sub(1, Ordering::Relaxed);
    }
}

/// RAII guard releasing a managed-memory reservation when dropped.
#[derive(Debug)]
pub struct MemoryGuard {
    tracker: Arc<BudgetTracker>,
    bytes: u64,
}

impl MemoryGuard {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Incrementally increase this live memory reservation.
    pub fn grow(&mut self, extra: u64) -> Result<(), BudgetExceeded> {
        if extra == 0 {
            return Ok(());
        }
        reserve_live(
            &self.tracker.live_memory,
            &self.tracker.peak_memory,
            extra,
            self.tracker.config.max_memory_bytes,
            BudgetResource::Memory,
            "managed memory limit exceeded",
        )?;
        self.bytes = self.bytes.saturating_add(extra);
        Ok(())
    }
}

impl Drop for MemoryGuard {
    fn drop(&mut self) {
        self.tracker
            .live_memory
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// RAII guard releasing a temporary-storage reservation when dropped.
#[derive(Debug)]
pub struct TempGuard {
    tracker: Arc<BudgetTracker>,
    bytes: u64,
}

impl TempGuard {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Incrementally increase this live temporary-storage reservation.
    pub fn grow(&mut self, extra: u64) -> Result<(), BudgetExceeded> {
        if extra == 0 {
            return Ok(());
        }
        reserve_live(
            &self.tracker.live_temp,
            &self.tracker.peak_temp,
            extra,
            self.tracker.config.max_temp_bytes,
            BudgetResource::TempStorage,
            "temporary storage limit exceeded",
        )?;
        self.bytes = self.bytes.saturating_add(extra);
        Ok(())
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        self.tracker
            .live_temp
            .fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

fn reserve_live(
    live: &AtomicU64,
    peak: &AtomicU64,
    amount: u64,
    limit: u64,
    resource: BudgetResource,
    label: &str,
) -> Result<(), BudgetExceeded> {
    let mut current = live.load(Ordering::Relaxed);
    loop {
        let next = match current.checked_add(amount) {
            Some(v) if v <= limit => v,
            Some(v) => {
                return Err(BudgetExceeded::new(
                    resource,
                    limit,
                    v,
                    format!("{label} ({v} > {limit} bytes)"),
                ));
            }
            None => {
                return Err(BudgetExceeded::new(
                    resource,
                    limit,
                    u64::MAX,
                    format!("{label} (arithmetic overflow)"),
                ));
            }
        };
        match live.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => {
                peak.fetch_max(next, Ordering::Relaxed);
                return Ok(());
            }
            Err(actual) => current = actual,
        }
    }
}

fn record_cumulative(
    counter: &AtomicU64,
    amount: u64,
    limit: u64,
    resource: BudgetResource,
    label: &str,
) -> Result<(), BudgetExceeded> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = match current.checked_add(amount) {
            Some(v) if v <= limit => v,
            Some(v) => {
                return Err(BudgetExceeded::new(
                    resource,
                    limit,
                    v,
                    format!("{label} ({v} > {limit})"),
                ));
            }
            None => {
                return Err(BudgetExceeded::new(
                    resource,
                    limit,
                    u64::MAX,
                    format!("{label} (arithmetic overflow)"),
                ));
            }
        };
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(()),
            Err(actual) => current = actual,
        }
    }
}

fn saturating_add(counter: &AtomicU64, amount: u64) {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.saturating_add(amount);
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_guard_releases_and_records_peak() {
        let tracker = BudgetTracker::new(BudgetConfig {
            max_memory_bytes: 100,
            ..BudgetConfig::default()
        });
        {
            let _g1 = tracker.reserve_memory(60).unwrap();
            assert_eq!(tracker.live_memory_bytes(), 60);
            let _g2 = tracker.reserve_memory(30).unwrap();
            assert_eq!(tracker.live_memory_bytes(), 90);
            assert!(tracker.reserve_memory(20).is_err());
        }
        assert_eq!(tracker.live_memory_bytes(), 0);
        assert_eq!(tracker.snapshot().peak_memory_bytes, 90);
    }

    #[test]
    fn checked_arithmetic_rejects_overflow() {
        let tracker = BudgetTracker::new(BudgetConfig {
            max_memory_bytes: u64::MAX,
            ..BudgetConfig::default()
        });
        let _g = tracker.reserve_memory(10).unwrap();
        let err = tracker.reserve_memory(u64::MAX).unwrap_err();
        assert_eq!(err.resource, BudgetResource::Memory);
        assert_eq!(err.observed, u64::MAX);
    }

    #[test]
    fn report_bytes_are_cumulative() {
        let tracker = BudgetTracker::new(BudgetConfig {
            max_report_bytes: 100,
            ..BudgetConfig::default()
        });
        tracker.record_report_bytes(60).unwrap();
        tracker.record_report_bytes(40).unwrap();
        let err = tracker.record_report_bytes(1).unwrap_err();
        assert_eq!(err.resource, BudgetResource::ReportBytes);
        assert_eq!(tracker.snapshot().report_bytes, 100);
    }

    #[test]
    fn depth_zero_is_root() {
        let tracker = BudgetTracker::new(BudgetConfig {
            max_depth: 0,
            ..BudgetConfig::default()
        });
        assert!(tracker.check_depth(0).is_ok());
        assert!(tracker.check_depth(1).is_err());
    }
}
