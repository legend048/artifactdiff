use std::io::Read;

use artifactdiff_core::{
    Artifact, ArtifactPath, Comparator, CompareContext, CompareError, Diagnostic, DiffDetail,
    DiffKind, DiffNode, Format, LineTag, TextDiffLine,
};
use similar::{ChangeTag, TextDiff};

use crate::raw::{estimate_detail_bytes, summarize_bytes, RawComparator};

const CONTEXT_LINES: usize = 3;

/// Bounded UTF-8 text comparator preserving line-ending differences and
/// attaching raw byte-level evidence alongside unified text hunks.
#[derive(Debug, Default)]
pub struct TextComparator {
    raw: RawComparator,
}

impl TextComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }

    fn fallback_raw(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
        diagnostic: Diagnostic,
    ) -> Result<DiffNode, CompareError> {
        let mut node = self.raw.compare(left, right, ctx)?;
        node.details.push(DiffDetail::Diagnostic(diagnostic));
        Ok(node)
    }
}

impl Comparator for TextComparator {
    fn name(&self) -> &'static str {
        "text"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Text
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        let max_text_bytes = ctx.budget.config().max_text_bytes;
        let max_text_lines = ctx.budget.config().max_text_lines;

        let (left_size, right_size) = match (left.meta.size, right.meta.size) {
            (Some(l), Some(r)) => (l, r),
            _ => {
                return self.fallback_raw(
                    left,
                    right,
                    ctx,
                    Diagnostic::info(
                        "text_size_unknown",
                        "artifact size unavailable; fell back to streaming raw comparison",
                    ),
                );
            }
        };

        if left_size > max_text_bytes || right_size > max_text_bytes {
            return self.fallback_raw(
                left,
                right,
                ctx,
                Diagnostic::info(
                    "text_size_limit",
                    format!(
                        "text input exceeded {max_text_bytes} byte limit (left={left_size}, right={right_size}); fell back to raw comparison"
                    ),
                ),
            );
        }

        let Some(total_reserve) = left_size.checked_add(right_size) else {
            return self.fallback_raw(
                left,
                right,
                ctx,
                Diagnostic::warning(
                    "text_size_overflow",
                    "combined text size overflowed; fell back to raw comparison",
                ),
            );
        };

        let mem_guard = match ctx.budget.reserve_memory(total_reserve) {
            Ok(guard) => guard,
            Err(_) => {
                return self.fallback_raw(
                    left,
                    right,
                    ctx,
                    Diagnostic::warning(
                        "text_memory_fallback",
                        "insufficient managed memory for text diff; fell back to streaming raw comparison",
                    ),
                );
            }
        };

        let left_bytes = match read_bounded(left, max_text_bytes)? {
            Some(b) => b,
            None => {
                drop(mem_guard);
                return self.fallback_raw(
                    left,
                    right,
                    ctx,
                    Diagnostic::warning(
                        "text_input_grew",
                        "left input exceeded text size limit during read; fell back to raw comparison",
                    ),
                );
            }
        };
        let right_bytes = match read_bounded(right, max_text_bytes)? {
            Some(b) => b,
            None => {
                drop(mem_guard);
                return self.fallback_raw(
                    left,
                    right,
                    ctx,
                    Diagnostic::warning(
                        "text_input_grew",
                        "right input exceeded text size limit during read; fell back to raw comparison",
                    ),
                );
            }
        };

        ctx.budget
            .record_bytes_read((left_bytes.len() as u64).saturating_add(right_bytes.len() as u64));

        let (Ok(left_str), Ok(right_str)) = (
            std::str::from_utf8(&left_bytes),
            std::str::from_utf8(&right_bytes),
        ) else {
            drop(mem_guard);
            return self.fallback_raw(
                left,
                right,
                ctx,
                Diagnostic::warning(
                    "invalid_utf8",
                    "invalid UTF-8 encountered beyond format probe; fell back to raw comparison",
                ),
            );
        };

        let left_lines = count_lines(left_str);
        let right_lines = count_lines(right_str);
        if left_lines > max_text_lines || right_lines > max_text_lines {
            drop(mem_guard);
            return self.fallback_raw(
                left,
                right,
                ctx,
                Diagnostic::info(
                    "text_line_limit",
                    format!(
                        "text input exceeded {max_text_lines} line limit (left={left_lines}, right={right_lines}); fell back to raw comparison"
                    ),
                ),
            );
        }

        if left_bytes == right_bytes {
            return Ok(DiffNode::new(ArtifactPath::root(), DiffKind::Identical));
        }

        let summary = summarize_bytes(&left_bytes, &right_bytes);
        if let Some(json_node) =
            crate::json::try_compare_json_str(left_str, right_str, summary.clone(), ctx)?
        {
            return Ok(json_node);
        }
        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);

        let summary_cost = estimate_detail_bytes(&summary);
        node.details.push(summary);
        if let Err(exceeded) = ctx.budget.record_report_bytes(summary_cost) {
            node.kind = DiffKind::Incomplete;
            node.details.push(DiffDetail::LimitExceeded(exceeded));
            return Ok(node);
        }

        let diff = TextDiff::from_lines(left_str, right_str);
        for group in diff.grouped_ops(CONTEXT_LINES) {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }

            let Some(first) = group.first() else {
                continue;
            };
            let Some(last) = group.last() else {
                continue;
            };

            let left_start_line = first.old_range().start.saturating_add(1);
            let left_len = last.old_range().end.saturating_sub(first.old_range().start);
            let right_start_line = first.new_range().start.saturating_add(1);
            let right_len = last.new_range().end.saturating_sub(first.new_range().start);

            let mut lines = Vec::new();
            for op in &group {
                for change in diff.iter_changes(op) {
                    let tag = match change.tag() {
                        ChangeTag::Equal => LineTag::Equal,
                        ChangeTag::Delete => LineTag::Delete,
                        ChangeTag::Insert => LineTag::Insert,
                    };
                    lines.push(TextDiffLine {
                        tag,
                        content: change.value().to_string(),
                    });
                }
            }

            let hunk = DiffDetail::TextHunk {
                left_start_line,
                left_len,
                right_start_line,
                right_len,
                lines,
            };
            let hunk_cost = estimate_detail_bytes(&hunk);
            if let Err(exceeded) = ctx.budget.record_report_bytes(hunk_cost) {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }
            node.details.push(hunk);
        }

        Ok(node)
    }
}

fn read_bounded(artifact: &Artifact, max_bytes: u64) -> Result<Option<Vec<u8>>, CompareError> {
    let reader = artifact.open_reader()?;
    let limit = max_bytes.saturating_add(1);
    let mut buf = Vec::new();
    let mut bounded = reader.take(limit);
    bounded
        .read_to_end(&mut buf)
        .map_err(|e| CompareError::io(artifact.path.display_escaped(), e))?;
    if (buf.len() as u64) > max_bytes {
        return Ok(None);
    }
    Ok(Some(buf))
}

fn count_lines(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    let newlines = s.as_bytes().iter().filter(|&&b| b == b'\n').count();
    if s.ends_with('\n') {
        newlines
    } else {
        newlines.saturating_add(1)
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

    fn make_engine() -> ComparisonEngine {
        let mut reg = ComparatorRegistry::new(Arc::new(RawComparator::new()));
        reg.register(Arc::new(TextComparator::new()));
        ComparisonEngine::new(Arc::new(reg))
    }

    #[test]
    fn preserves_crlf_vs_lf_differences() {
        let l = Artifact::from_bytes(
            ArtifactPath::from_bytes(b"a.txt"),
            b"hello\nworld\n".to_vec(),
        );
        let r = Artifact::from_bytes(
            ArtifactPath::from_bytes(b"b.txt"),
            b"hello\r\nworld\r\n".to_vec(),
        );
        let report = make_engine()
            .compare_artifacts(&l, &r, CompareOptions::default())
            .unwrap();
        assert_eq!(report.status, ComparisonStatus::Different);
        assert!(report.complete);
        let has_byte_summary = report
            .root
            .details
            .iter()
            .any(|d| matches!(d, DiffDetail::ByteSummary { .. }));
        let has_hunk = report
            .root
            .details
            .iter()
            .any(|d| matches!(d, DiffDetail::TextHunk { .. }));
        assert!(has_byte_summary);
        assert!(has_hunk);
    }

    #[test]
    fn invalid_utf8_after_probe_falls_back_to_raw() {
        let mut left = vec![b'a'; 9000];
        let mut right = left.clone();
        left.push(0xff);
        right.push(0xfe);

        let l = Artifact::from_bytes(ArtifactPath::from_bytes(b"a.txt"), left);
        let r = Artifact::from_bytes(ArtifactPath::from_bytes(b"b.txt"), right);
        assert_eq!(l.format, Format::Text);
        let report = make_engine()
            .compare_artifacts(&l, &r, CompareOptions::default())
            .unwrap();
        assert_eq!(report.status, ComparisonStatus::Different);
        assert!(report.complete);
        assert!(report.diagnostics.iter().any(|d| d.code == "invalid_utf8"));
    }

    #[test]
    fn oversized_text_falls_back_to_raw() {
        let l = Artifact::from_bytes(
            ArtifactPath::from_bytes(b"a.txt"),
            b"hello world\n".to_vec(),
        );
        let r = Artifact::from_bytes(
            ArtifactPath::from_bytes(b"b.txt"),
            b"hello rust!\n".to_vec(),
        );
        let opts = CompareOptions {
            budget: BudgetConfig {
                max_text_bytes: 4,
                ..BudgetConfig::default()
            },
            ..CompareOptions::default()
        };
        let report = make_engine().compare_artifacts(&l, &r, opts).unwrap();
        assert_eq!(report.status, ComparisonStatus::Different);
        assert!(report.complete);
        assert!(report
            .diagnostics
            .iter()
            .any(|d| d.code == "text_size_limit"));
        assert!(!report
            .root
            .details
            .iter()
            .any(|d| matches!(d, DiffDetail::TextHunk { .. })));
    }

    #[test]
    fn report_budget_exhaustion_marks_incomplete() {
        let left = (0..100).map(|i| format!("line {i}\n")).collect::<String>();
        let right = (0..100)
            .map(|i| format!("changed {i}\n"))
            .collect::<String>();
        let l = Artifact::from_bytes(ArtifactPath::from_bytes(b"a.txt"), left.into_bytes());
        let r = Artifact::from_bytes(ArtifactPath::from_bytes(b"b.txt"), right.into_bytes());
        let opts = CompareOptions {
            budget: BudgetConfig {
                max_report_bytes: 256,
                ..BudgetConfig::default()
            },
            ..CompareOptions::default()
        };
        let report = make_engine().compare_artifacts(&l, &r, opts).unwrap();
        assert_eq!(report.status, ComparisonStatus::Incomplete);
        assert!(!report.complete);
        assert!(report.has_differences);
        assert!(report.root.details.iter().any(|d| matches!(
            d,
            DiffDetail::LimitExceeded(lim) if lim.resource == BudgetResource::ReportBytes
        )));
    }
}
