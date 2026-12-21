use std::io::Read;

use artifactdiff_core::{
    bytes_to_hex, Artifact, ArtifactPath, BudgetExceeded, ByteDiffPreview, ByteRange, Comparator,
    CompareContext, CompareError, DiffDetail, DiffKind, DiffNode, Format,
};

const PREFERRED_CHUNK_SIZE: usize = 64 * 1024;
const MIN_CHUNK_SIZE: usize = 4 * 1024;
pub const MAX_DIFF_RANGES: usize = 64;
pub const MAX_PREVIEW_RANGES: usize = 8;
pub const MAX_PREVIEW_BYTES: usize = 64;

/// Streaming byte-level comparator producing BLAKE3 digests, first-difference
/// offset, and bounded differing byte ranges.
#[derive(Debug, Default)]
pub struct RawComparator;

impl RawComparator {
    pub fn new() -> Self {
        Self
    }
}

impl Comparator for RawComparator {
    fn name(&self) -> &'static str {
        "raw"
    }

    fn supports(&self, format: Format) -> bool {
        matches!(format, Format::Raw | Format::Text)
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        let max_mem = ctx.budget.config().max_memory_bytes;
        let chunk_size = choose_chunk_size(max_mem);
        let reserve_bytes = (chunk_size as u64).saturating_mul(2);

        let _mem_guard = match ctx.budget.reserve_memory(reserve_bytes) {
            Ok(guard) => guard,
            Err(exceeded) => return Ok(incomplete_node(ArtifactPath::root(), exceeded)),
        };

        let mut left_reader = left.open_reader()?;
        let mut right_reader = right.open_reader()?;

        let mut left_buf = vec![0u8; chunk_size];
        let mut right_buf = vec![0u8; chunk_size];

        let mut left_hasher = blake3::Hasher::new();
        let mut right_hasher = blake3::Hasher::new();

        let mut left_total: u64 = 0;
        let mut right_total: u64 = 0;
        let mut first_diff_offset: Option<u64> = None;
        let mut ranges: Vec<ByteRange> = Vec::new();
        let mut ranges_truncated = false;
        let mut previews: Vec<ByteDiffPreview> = Vec::new();
        let mut any_diff = false;

        loop {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                return Ok(incomplete_node(ArtifactPath::root(), exceeded));
            }

            let left_n = read_full_chunk(&mut *left_reader, &mut left_buf)
                .map_err(|e| CompareError::io(left.path.display_escaped(), e))?;
            let right_n = read_full_chunk(&mut *right_reader, &mut right_buf)
                .map_err(|e| CompareError::io(right.path.display_escaped(), e))?;

            if left_n == 0 && right_n == 0 {
                break;
            }

            ctx.budget
                .record_bytes_read((left_n as u64).saturating_add(right_n as u64));

            if left_n > 0 {
                left_hasher.update(&left_buf[..left_n]);
            }
            if right_n > 0 {
                right_hasher.update(&right_buf[..right_n]);
            }

            let chunk_base = left_total.min(right_total);
            let common = left_n.min(right_n);

            if left_buf[..common] != right_buf[..common] {
                any_diff = true;
                record_chunk_diffs(
                    &left_buf[..common],
                    &right_buf[..common],
                    chunk_base,
                    &mut first_diff_offset,
                    &mut ranges,
                    &mut ranges_truncated,
                    &mut previews,
                );
            }

            if left_n != right_n {
                any_diff = true;
                let diff_start = chunk_base.saturating_add(common as u64);
                let diff_end = chunk_base.saturating_add(left_n.max(right_n) as u64);
                if first_diff_offset.is_none() {
                    first_diff_offset = Some(diff_start);
                }
                push_preview(
                    &mut previews,
                    diff_start,
                    if left_n > common {
                        &left_buf[common..left_n]
                    } else {
                        &[]
                    },
                    if right_n > common {
                        &right_buf[common..right_n]
                    } else {
                        &[]
                    },
                );
                push_range(
                    &mut ranges,
                    &mut ranges_truncated,
                    ByteRange {
                        start: diff_start,
                        end: diff_end,
                    },
                );
            }

            left_total = left_total.checked_add(left_n as u64).ok_or_else(|| {
                CompareError::InvalidInput("left artifact size overflowed u64".to_string())
            })?;
            right_total = right_total.checked_add(right_n as u64).ok_or_else(|| {
                CompareError::InvalidInput("right artifact size overflowed u64".to_string())
            })?;
        }

        if !any_diff && left_total == right_total {
            return Ok(DiffNode::new(ArtifactPath::root(), DiffKind::Identical));
        }

        let summary = DiffDetail::ByteSummary {
            left_size: left_total,
            right_size: right_total,
            left_blake3: left_hasher.finalize().to_hex().to_string(),
            right_blake3: right_hasher.finalize().to_hex().to_string(),
            first_diff_offset,
            ranges,
            ranges_truncated,
            previews,
        };

        let estimated = estimate_detail_bytes(&summary);
        if let Err(exceeded) = ctx.budget.record_report_bytes(estimated) {
            return Ok(incomplete_node(ArtifactPath::root(), exceeded));
        }

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        node.details.push(summary);
        Ok(node)
    }
}

fn choose_chunk_size(max_memory_bytes: u64) -> usize {
    let half = max_memory_bytes / 2;
    if half >= PREFERRED_CHUNK_SIZE as u64 {
        PREFERRED_CHUNK_SIZE
    } else if half >= MIN_CHUNK_SIZE as u64 {
        half as usize
    } else {
        // Reserve attempt will return Memory LimitExceeded cleanly.
        MIN_CHUNK_SIZE
    }
}

fn read_full_chunk(reader: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn record_chunk_diffs(
    left: &[u8],
    right: &[u8],
    base_offset: u64,
    first_diff: &mut Option<u64>,
    ranges: &mut Vec<ByteRange>,
    truncated: &mut bool,
    previews: &mut Vec<ByteDiffPreview>,
) {
    let mut run_start: Option<usize> = None;
    for (idx, (&lb, &rb)) in left.iter().zip(right.iter()).enumerate() {
        if lb != rb {
            if first_diff.is_none() {
                *first_diff = Some(base_offset.saturating_add(idx as u64));
            }
            if run_start.is_none() {
                run_start = Some(idx);
                push_preview(
                    previews,
                    base_offset.saturating_add(idx as u64),
                    &left[idx..],
                    &right[idx..],
                );
            }
        } else if let Some(start) = run_start.take() {
            push_range(
                ranges,
                truncated,
                ByteRange {
                    start: base_offset.saturating_add(start as u64),
                    end: base_offset.saturating_add(idx as u64),
                },
            );
        }
    }
    if let Some(start) = run_start {
        push_range(
            ranges,
            truncated,
            ByteRange {
                start: base_offset.saturating_add(start as u64),
                end: base_offset.saturating_add(left.len() as u64),
            },
        );
    }
}

fn push_preview(previews: &mut Vec<ByteDiffPreview>, offset: u64, left: &[u8], right: &[u8]) {
    if previews.len() >= MAX_PREVIEW_RANGES {
        return;
    }
    let left_slice = &left[..left.len().min(MAX_PREVIEW_BYTES)];
    let right_slice = &right[..right.len().min(MAX_PREVIEW_BYTES)];
    previews.push(ByteDiffPreview {
        offset,
        left_hex: bytes_to_hex(left_slice),
        right_hex: bytes_to_hex(right_slice),
        left_ascii: to_ascii_preview(left_slice),
        right_ascii: to_ascii_preview(right_slice),
    });
}

fn to_ascii_preview(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| {
            if (0x20..=0x7e).contains(&b) {
                b as char
            } else {
                '.'
            }
        })
        .collect()
}

pub(crate) fn push_range(ranges: &mut Vec<ByteRange>, truncated: &mut bool, range: ByteRange) {
    if let Some(last) = ranges.last_mut() {
        if range.start <= last.end {
            last.end = last.end.max(range.end);
            return;
        }
    }
    if ranges.len() >= MAX_DIFF_RANGES {
        *truncated = true;
        return;
    }
    ranges.push(range);
}

pub(crate) fn estimate_detail_bytes(detail: &DiffDetail) -> u64 {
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

pub(crate) fn incomplete_node(path: ArtifactPath, exceeded: BudgetExceeded) -> DiffNode {
    let mut node = DiffNode::new(path, DiffKind::Incomplete);
    node.details.push(DiffDetail::LimitExceeded(exceeded));
    node
}

/// Compute a bounded [`DiffDetail::ByteSummary`] directly from two in-memory slices.
pub(crate) fn summarize_bytes(left: &[u8], right: &[u8]) -> DiffDetail {
    let mut first_diff_offset = None;
    let mut ranges = Vec::new();
    let mut ranges_truncated = false;
    let mut previews = Vec::new();
    let common = left.len().min(right.len());

    if left[..common] != right[..common] {
        record_chunk_diffs(
            &left[..common],
            &right[..common],
            0,
            &mut first_diff_offset,
            &mut ranges,
            &mut ranges_truncated,
            &mut previews,
        );
    }
    if left.len() != right.len() {
        let start = common as u64;
        let end = left.len().max(right.len()) as u64;
        if first_diff_offset.is_none() {
            first_diff_offset = Some(start);
        }
        push_preview(
            &mut previews,
            start,
            if left.len() > common {
                &left[common..]
            } else {
                &[]
            },
            if right.len() > common {
                &right[common..]
            } else {
                &[]
            },
        );
        push_range(&mut ranges, &mut ranges_truncated, ByteRange { start, end });
    }

    DiffDetail::ByteSummary {
        left_size: left.len() as u64,
        right_size: right.len() as u64,
        left_blake3: blake3::hash(left).to_hex().to_string(),
        right_blake3: blake3::hash(right).to_hex().to_string(),
        first_diff_offset,
        ranges,
        ranges_truncated,
        previews,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use artifactdiff_core::{
        BudgetConfig, BudgetResource, ComparatorRegistry, CompareOptions, ComparisonEngine,
        ComparisonStatus,
    };

    use super::*;

    fn run_raw(left: Vec<u8>, right: Vec<u8>, budget: BudgetConfig) -> DiffNode {
        let registry = Arc::new(ComparatorRegistry::new(Arc::new(RawComparator::new())));
        let engine = ComparisonEngine::new(registry);
        let l = Artifact::from_bytes(ArtifactPath::from_bytes(b"left"), left);
        let r = Artifact::from_bytes(ArtifactPath::from_bytes(b"right"), right);
        let opts = CompareOptions {
            shallow: true,
            budget,
            include_stats: false,
            ..CompareOptions::default()
        };
        engine.compare_artifacts(&l, &r, opts).unwrap().root
    }

    #[test]
    fn identical_and_empty_inputs() {
        let node = run_raw(vec![], vec![], BudgetConfig::default());
        assert_eq!(node.kind, DiffKind::Identical);

        let payload = vec![0x42u8; 100_000];
        let node = run_raw(payload.clone(), payload, BudgetConfig::default());
        assert_eq!(node.kind, DiffKind::Identical);
    }

    #[test]
    fn detects_offset_across_chunk_boundaries() {
        let mut left = vec![0u8; PREFERRED_CHUNK_SIZE + 50];
        let mut right = left.clone();
        left[PREFERRED_CHUNK_SIZE + 12] = 1;
        right[PREFERRED_CHUNK_SIZE + 12] = 2;

        let node = run_raw(left, right, BudgetConfig::default());
        assert_eq!(node.kind, DiffKind::ContentChanged);
        match &node.details[0] {
            DiffDetail::ByteSummary {
                first_diff_offset,
                ranges,
                ..
            } => {
                assert_eq!(*first_diff_offset, Some((PREFERRED_CHUNK_SIZE + 12) as u64));
                assert_eq!(
                    ranges,
                    &vec![ByteRange {
                        start: (PREFERRED_CHUNK_SIZE + 12) as u64,
                        end: (PREFERRED_CHUNK_SIZE + 13) as u64,
                    }]
                );
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }

    #[test]
    fn different_lengths_report_tail_range() {
        let node = run_raw(b"abc".to_vec(), b"abcdef".to_vec(), BudgetConfig::default());
        assert_eq!(node.kind, DiffKind::ContentChanged);
        match &node.details[0] {
            DiffDetail::ByteSummary {
                left_size,
                right_size,
                first_diff_offset,
                ranges,
                ..
            } => {
                assert_eq!((*left_size, *right_size), (3, 6));
                assert_eq!(*first_diff_offset, Some(3));
                assert_eq!(ranges, &vec![ByteRange { start: 3, end: 6 }]);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }

    #[test]
    fn tiny_memory_budget_returns_incomplete() {
        let registry = Arc::new(ComparatorRegistry::new(Arc::new(RawComparator::new())));
        let engine = ComparisonEngine::new(registry);
        let l = Artifact::from_bytes(ArtifactPath::from_bytes(b"left"), b"abc".to_vec());
        let r = Artifact::from_bytes(ArtifactPath::from_bytes(b"right"), b"xyz".to_vec());
        let opts = CompareOptions {
            shallow: true,
            budget: BudgetConfig {
                max_memory_bytes: 1024,
                ..BudgetConfig::default()
            },
            include_stats: false,
            ..CompareOptions::default()
        };
        let report = engine.compare_artifacts(&l, &r, opts).unwrap();
        assert_eq!(report.status, ComparisonStatus::Incomplete);
        assert!(matches!(
            &report.root.details[0],
            DiffDetail::LimitExceeded(l) if l.resource == BudgetResource::Memory
        ));
    }

    #[test]
    fn truncates_excessive_ranges() {
        let left: Vec<u8> = (0..400).map(|i| if i % 2 == 0 { 0 } else { 1 }).collect();
        let right: Vec<u8> = (0..400).map(|i| if i % 2 == 0 { 2 } else { 1 }).collect();
        let node = run_raw(left, right, BudgetConfig::default());
        match &node.details[0] {
            DiffDetail::ByteSummary {
                ranges,
                ranges_truncated,
                ..
            } => {
                assert_eq!(ranges.len(), MAX_DIFF_RANGES);
                assert!(*ranges_truncated);
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }
}
