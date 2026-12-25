use std::fmt::Write as _;

use artifactdiff_core::{
    ComparisonReport, ComparisonStatus, DiagnosticSeverity, DiffDetail, DiffKind, DiffNode, LineTag,
};

/// Escape control characters (ASCII `< 0x20`, `0x7f`, and C1 `0x80..=0x9f`)
/// so untrusted artifact content cannot emit terminal escape sequences.
pub fn escape_terminal_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    let _ = write!(out, "\\x{code:02x}");
                } else {
                    let _ = write!(out, "\\u{{{code:x}}}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Options controlling human-readable terminal report rendering.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TerminalOptions {
    /// Always render `ByteSummary` hex/ASCII `preview` lines even when
    /// higher-level `TextHunk` or `StructuralChange` diffs are present on the node.
    pub raw_previews: bool,
}

/// Render a human-readable terminal report with all untrusted strings escaped.
pub fn render_terminal(report: &ComparisonReport) -> String {
    render_terminal_with_options(report, TerminalOptions::default())
}

/// Render a human-readable terminal report using the provided [`TerminalOptions`].
pub fn render_terminal_with_options(report: &ComparisonReport, options: TerminalOptions) -> String {
    let mut out = String::new();
    let status = match report.status {
        ComparisonStatus::Identical => "identical",
        ComparisonStatus::Different => "different",
        ComparisonStatus::Incomplete => "incomplete",
    };

    let _ = writeln!(out, "Status: {status} (complete={})", report.complete);
    let _ = writeln!(
        out,
        "Left:   {} ({})",
        escape_terminal_str(&report.left.display),
        report.left.kind.as_str()
    );
    let _ = writeln!(
        out,
        "Right:  {} ({})",
        escape_terminal_str(&report.right.display),
        report.right.kind.as_str()
    );

    if !report.diagnostics.is_empty() {
        let _ = writeln!(out, "Diagnostics:");
        for diag in &report.diagnostics {
            let sev = match diag.severity {
                DiagnosticSeverity::Info => "info",
                DiagnosticSeverity::Warning => "warning",
                DiagnosticSeverity::Error => "error",
            };
            let _ = writeln!(
                out,
                "  [{sev}:{}] {}",
                escape_terminal_str(&diag.code),
                escape_terminal_str(&diag.message)
            );
        }
    }

    render_node(&mut out, &report.root, 0, options);

    if let Some(stats) = &report.stats {
        let _ = writeln!(out, "Stats:");
        let _ = writeln!(out, "  elapsed_ms:        {}", stats.elapsed_ms);
        let _ = writeln!(out, "  bytes_read:        {}", stats.bytes_read);
        let _ = writeln!(out, "  expanded_bytes:    {}", stats.expanded_bytes);
        let _ = writeln!(out, "  peak_memory_bytes: {}", stats.peak_memory_bytes);
        let _ = writeln!(out, "  peak_temp_bytes:   {}", stats.peak_temp_bytes);
        let _ = writeln!(out, "  entries_processed: {}", stats.entries_processed);
        let _ = writeln!(out, "  report_bytes:      {}", stats.report_bytes);
        let _ = writeln!(out, "  cache_hits:        {}", stats.cache_hits);
        let _ = writeln!(out, "  peak_queued_tasks: {}", stats.peak_queued_tasks);
    }

    out
}

fn render_node(out: &mut String, node: &DiffNode, indent: usize, options: TerminalOptions) {
    let pad = " ".repeat(indent);
    let kind = match node.kind {
        DiffKind::Identical => "identical",
        DiffKind::Added => "added",
        DiffKind::Removed => "removed",
        DiffKind::Renamed => "renamed",
        DiffKind::MetadataChanged => "metadata_changed",
        DiffKind::ContentChanged => "content_changed",
        DiffKind::StructureChanged => "structure_changed",
        DiffKind::TypeChanged => "type_changed",
        DiffKind::Incomplete => "incomplete",
    };

    if node.kind != DiffKind::Identical || !node.details.is_empty() || !node.children.is_empty() {
        let _ = writeln!(
            out,
            "{pad}[{kind}] {}",
            escape_terminal_str(&node.path.display_escaped())
        );
    }

    let has_rich_diff = node.details.iter().any(|d| {
        matches!(
            d,
            DiffDetail::TextHunk { .. } | DiffDetail::StructuralChange { .. }
        )
    });

    for detail in &node.details {
        match detail {
            DiffDetail::ByteSummary {
                left_size,
                right_size,
                left_blake3,
                right_blake3,
                first_diff_offset,
                ranges,
                ranges_truncated,
                previews,
            } => {
                let _ = writeln!(out, "{pad}  sizes: left={left_size} right={right_size}");
                let _ = writeln!(out, "{pad}  left_blake3:  {left_blake3}");
                let _ = writeln!(out, "{pad}  right_blake3: {right_blake3}");
                if let Some(off) = first_diff_offset {
                    let _ = writeln!(out, "{pad}  first_diff_offset: {off}");
                }
                if !ranges.is_empty() {
                    let shown: Vec<String> = ranges
                        .iter()
                        .take(8)
                        .map(|r| format!("{}..{}", r.start, r.end))
                        .collect();
                    let extra = if *ranges_truncated || ranges.len() > 8 {
                        " (truncated)"
                    } else {
                        ""
                    };
                    let _ = writeln!(out, "{pad}  diff_ranges: {}{extra}", shown.join(", "));
                }
                if options.raw_previews || !has_rich_diff {
                    for preview in previews.iter().take(4) {
                        let _ = writeln!(
                            out,
                            "{pad}  preview @0x{:x}: - \"{}\" ({}) | + \"{}\" ({})",
                            preview.offset,
                            escape_terminal_str(&preview.left_ascii),
                            escape_terminal_str(&preview.left_hex),
                            escape_terminal_str(&preview.right_ascii),
                            escape_terminal_str(&preview.right_hex),
                        );
                    }
                }
            }
            DiffDetail::TextHunk {
                left_start_line,
                left_len,
                right_start_line,
                right_len,
                lines,
            } => {
                let _ = writeln!(
                    out,
                    "{pad}  @@ -{left_start_line},{left_len} +{right_start_line},{right_len} @@"
                );
                for line in lines {
                    let prefix = match line.tag {
                        LineTag::Equal => ' ',
                        LineTag::Delete => '-',
                        LineTag::Insert => '+',
                    };
                    let (body, has_lf) = match line.content.strip_suffix('\n') {
                        Some(stripped) => (stripped, true),
                        None => (line.content.as_str(), false),
                    };
                    let _ = writeln!(out, "{pad}  {prefix}{}", escape_terminal_str(body));
                    if !has_lf {
                        let _ = writeln!(out, "{pad}  \\ No newline at end of file");
                    }
                }
            }
            DiffDetail::MetadataChange { field, left, right } => {
                let _ = writeln!(
                    out,
                    "{pad}  metadata {}: {} -> {}",
                    escape_terminal_str(field),
                    escape_terminal_str(left),
                    escape_terminal_str(right)
                );
            }
            DiffDetail::StructuralChange {
                category,
                item,
                left,
                right,
            } => {
                let l = left
                    .as_deref()
                    .map(escape_terminal_str)
                    .unwrap_or_else(|| "<none>".to_string());
                let r = right
                    .as_deref()
                    .map(escape_terminal_str)
                    .unwrap_or_else(|| "<none>".to_string());
                let _ = writeln!(
                    out,
                    "{pad}  structural [{}] {}: {} -> {}",
                    escape_terminal_str(category),
                    escape_terminal_str(item),
                    l,
                    r
                );
            }
            DiffDetail::TypeChange { left, right } => {
                let _ = writeln!(out, "{pad}  type: {} -> {}", left.as_str(), right.as_str());
            }
            DiffDetail::Diagnostic(diag) => {
                let _ = writeln!(
                    out,
                    "{pad}  diagnostic [{}]: {}",
                    escape_terminal_str(&diag.code),
                    escape_terminal_str(&diag.message)
                );
            }
            DiffDetail::LimitExceeded(limit) => {
                let _ = writeln!(
                    out,
                    "{pad}  limit_exceeded: {}",
                    escape_terminal_str(&limit.message)
                );
            }
        }
    }

    for child in &node.children {
        render_node(out, child, indent + 2, options);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_ansi_and_c1_control_characters() {
        let raw = "safe\x1b[31mred\x07\r\u{0085}end";
        let escaped = escape_terminal_str(raw);
        assert!(!escaped.contains('\x1b'));
        assert!(!escaped.contains('\x07'));
        assert!(!escaped.contains('\r'));
        assert!(!escaped.contains('\u{0085}'));
        assert!(escaped.contains("\\x1b[31m"));
        assert!(escaped.contains("\\r"));
        assert!(escaped.contains("\\x85"));
    }

    #[test]
    fn hides_raw_previews_when_rich_diff_present_unless_opted_in() {
        use artifactdiff_core::{
            ArtifactPath, ArtifactRef, ByteDiffPreview, ByteRange, FileKind, REPORT_SCHEMA_VERSION,
        };

        let make_report = |with_structural: bool| {
            let mut root = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
            root.details.push(DiffDetail::ByteSummary {
                left_size: 10,
                right_size: 10,
                left_blake3: "aa".into(),
                right_blake3: "bb".into(),
                first_diff_offset: Some(2),
                ranges: vec![ByteRange { start: 2, end: 4 }],
                ranges_truncated: false,
                previews: vec![ByteDiffPreview {
                    offset: 2,
                    left_hex: "6162".into(),
                    right_hex: "6364".into(),
                    left_ascii: "ab".into(),
                    right_ascii: "cd".into(),
                }],
            });
            if with_structural {
                root.kind = DiffKind::StructureChanged;
                root.details.push(DiffDetail::StructuralChange {
                    category: "json.value".into(),
                    item: "/version".into(),
                    left: Some("\"1.0.0\"".into()),
                    right: Some("\"1.0.1\"".into()),
                });
            }
            ComparisonReport {
                schema_version: REPORT_SCHEMA_VERSION,
                status: ComparisonStatus::Different,
                complete: true,
                has_differences: true,
                left: ArtifactRef {
                    display: "left".into(),
                    raw_bytes_hex: "6c".into(),
                    kind: FileKind::Regular,
                    size: Some(10),
                },
                right: ArtifactRef {
                    display: "right".into(),
                    raw_bytes_hex: "72".into(),
                    kind: FileKind::Regular,
                    size: Some(10),
                },
                diagnostics: Vec::new(),
                root,
                stats: None,
            }
        };

        let rich = make_report(true);
        let default_rich = render_terminal(&rich);
        assert!(!default_rich.contains("preview @0x"));
        assert!(default_rich.contains("structural [json.value] /version"));
        assert!(default_rich.contains("sizes: left=10 right=10"));

        let opt_in_rich =
            render_terminal_with_options(&rich, TerminalOptions { raw_previews: true });
        assert!(opt_in_rich.contains("preview @0x2"));

        let raw_only = make_report(false);
        let default_raw = render_terminal(&raw_only);
        assert!(default_raw.contains("preview @0x2"));
    }
}
