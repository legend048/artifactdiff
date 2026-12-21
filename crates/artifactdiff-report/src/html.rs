use std::fmt::Write as _;

use artifactdiff_core::{
    ComparisonReport, ComparisonStatus, DiagnosticSeverity, DiffDetail, DiffKind, DiffNode, LineTag,
};

/// Escape HTML special characters and ASCII/C1 control characters.
///
/// Guarantees untrusted artifact content cannot inject markup or script.
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' | '\t' => out.push(ch),
            '\r' => out.push_str("\\r"),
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

/// Render a self-contained, script-free HTML5 comparison report.
///
/// Contains no `<script>` tags and loads no external resources. Every
/// artifact-controlled string is escaped with [`escape_html`].
pub fn render_html(report: &ComparisonReport) -> String {
    let mut out = String::new();
    let (status_label, status_class) = match report.status {
        ComparisonStatus::Identical => ("identical", "status-identical"),
        ComparisonStatus::Different => ("different", "status-different"),
        ComparisonStatus::Incomplete => ("incomplete", "status-incomplete"),
    };

    out.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n");
    out.push_str("<meta charset=\"utf-8\">\n");
    out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    out.push_str("<title>ArtifactDiff Report</title>\n");
    out.push_str("<style>\n");
    out.push_str(
        "body{font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;margin:1.5rem;color:#111;background:#fff;line-height:1.45}\n",
    );
    out.push_str(
        ".banner{padding:0.75rem 1rem;border-radius:6px;margin-bottom:1rem;border:1px solid #d0d7de}\n",
    );
    out.push_str(".status-identical{background:#dafbe1;border-color:#2da44e}\n");
    out.push_str(".status-different{background:#fff8c5;border-color:#d4a72c}\n");
    out.push_str(".status-incomplete{background:#ffebe9;border-color:#cf222e}\n");
    out.push_str("table{border-collapse:collapse;margin:0.5rem 0 1rem 0;font-size:0.9rem}\n");
    out.push_str("th,td{border:1px solid #d0d7de;padding:0.25rem 0.6rem;text-align:left}\n");
    out.push_str("th{background:#f6f8fa}\n");
    out.push_str(
        "details.node{border-left:2px solid #d0d7de;margin:0.5rem 0;padding-left:0.75rem}\n",
    );
    out.push_str("summary{cursor:pointer;font-weight:600}\n");
    out.push_str(
        "pre.hunk{background:#f6f8fa;padding:0.5rem;overflow-x:auto;border:1px solid #d0d7de;border-radius:4px}\n",
    );
    out.push_str(".line-del{background:#ffebe9;display:block}\n");
    out.push_str(".line-ins{background:#dafbe1;display:block}\n");
    out.push_str(".line-eq{display:block}\n");
    out.push_str(".diag-warning,.diag-error{color:#a40e26}\n");
    out.push_str(".muted{color:#57606a}\n");
    out.push_str("</style>\n</head>\n<body>\n");

    let _ = writeln!(
        out,
        "<div class=\"banner {status_class}\"><strong>Status:</strong> {status_label} &middot; <strong>Complete:</strong> {} &middot; <strong>Has differences:</strong> {} &middot; <strong>Schema:</strong> v{}</div>",
        report.complete, report.has_differences, report.schema_version
    );

    out.push_str("<table><tbody>\n");
    let _ = writeln!(
        out,
        "<tr><th>Left</th><td>{} <span class=\"muted\">({})</span></td></tr>",
        escape_html(&report.left.display),
        report.left.kind.as_str()
    );
    let _ = writeln!(
        out,
        "<tr><th>Right</th><td>{} <span class=\"muted\">({})</span></td></tr>",
        escape_html(&report.right.display),
        report.right.kind.as_str()
    );
    out.push_str("</tbody></table>\n");

    if !report.diagnostics.is_empty() {
        out.push_str("<h2>Diagnostics</h2>\n<ul>\n");
        for diag in &report.diagnostics {
            let (sev, cls) = match diag.severity {
                DiagnosticSeverity::Info => ("info", "diag-info"),
                DiagnosticSeverity::Warning => ("warning", "diag-warning"),
                DiagnosticSeverity::Error => ("error", "diag-error"),
            };
            let _ = writeln!(
                out,
                "<li class=\"{cls}\"><strong>[{sev}:{}]</strong> {}</li>",
                escape_html(&diag.code),
                escape_html(&diag.message)
            );
        }
        out.push_str("</ul>\n");
    }

    out.push_str("<h2>Differences</h2>\n");
    render_node_html(&mut out, &report.root);

    if let Some(stats) = &report.stats {
        out.push_str("<h2>Statistics</h2>\n<table><tbody>\n");
        let _ = writeln!(
            out,
            "<tr><th>elapsed_ms</th><td>{}</td></tr>",
            stats.elapsed_ms
        );
        let _ = writeln!(
            out,
            "<tr><th>bytes_read</th><td>{}</td></tr>",
            stats.bytes_read
        );
        let _ = writeln!(
            out,
            "<tr><th>expanded_bytes</th><td>{}</td></tr>",
            stats.expanded_bytes
        );
        let _ = writeln!(
            out,
            "<tr><th>peak_memory_bytes</th><td>{}</td></tr>",
            stats.peak_memory_bytes
        );
        let _ = writeln!(
            out,
            "<tr><th>peak_temp_bytes</th><td>{}</td></tr>",
            stats.peak_temp_bytes
        );
        let _ = writeln!(
            out,
            "<tr><th>entries_processed</th><td>{}</td></tr>",
            stats.entries_processed
        );
        let _ = writeln!(
            out,
            "<tr><th>report_bytes</th><td>{}</td></tr>",
            stats.report_bytes
        );
        let _ = writeln!(
            out,
            "<tr><th>cache_hits</th><td>{}</td></tr>",
            stats.cache_hits
        );
        let _ = writeln!(
            out,
            "<tr><th>peak_queued_tasks</th><td>{}</td></tr>",
            stats.peak_queued_tasks
        );
        out.push_str("</tbody></table>\n");
    }

    out.push_str("</body>\n</html>\n");
    out
}

fn render_node_html(out: &mut String, node: &DiffNode) {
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
    let _ = writeln!(
        out,
        "<details class=\"node\" open><summary>[{kind}] {}</summary>",
        escape_html(&node.path.display_escaped())
    );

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
                let offset = first_diff_offset
                    .map(|o| o.to_string())
                    .unwrap_or_else(|| "none".to_string());
                let trunc = if *ranges_truncated {
                    " (truncated)"
                } else {
                    ""
                };
                let _ = writeln!(
                    out,
                    "<div><strong>bytes:</strong> left={left_size} right={right_size}, first_diff={offset}, ranges={}{trunc}<br><span class=\"muted\">left_blake3={}</span><br><span class=\"muted\">right_blake3={}</span></div>",
                    ranges.len(),
                    escape_html(left_blake3),
                    escape_html(right_blake3)
                );
                if !previews.is_empty() {
                    out.push_str("<pre class=\"hunk\">");
                    for preview in previews.iter().take(4) {
                        let _ = write!(
                            out,
                            "<span class=\"line-del\">- @0x{:x} {}  |{}|</span><span class=\"line-ins\">+ @0x{:x} {}  |{}|</span>",
                            preview.offset,
                            escape_html(&preview.left_hex),
                            escape_html(&preview.left_ascii),
                            preview.offset,
                            escape_html(&preview.right_hex),
                            escape_html(&preview.right_ascii),
                        );
                    }
                    out.push_str("</pre>\n");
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
                    "<pre class=\"hunk\">@@ -{left_start_line},{left_len} +{right_start_line},{right_len} @@"
                );
                for line in lines {
                    let (prefix, cls) = match line.tag {
                        LineTag::Equal => (' ', "line-eq"),
                        LineTag::Delete => ('-', "line-del"),
                        LineTag::Insert => ('+', "line-ins"),
                    };
                    let body = line.content.strip_suffix('\n').unwrap_or(&line.content);
                    let _ = write!(
                        out,
                        "<span class=\"{cls}\">{prefix}{}</span>",
                        escape_html(body)
                    );
                }
                out.push_str("</pre>\n");
            }
            DiffDetail::MetadataChange { field, left, right } => {
                let _ = writeln!(
                    out,
                    "<div><strong>metadata {}:</strong> {} &rarr; {}</div>",
                    escape_html(field),
                    escape_html(left),
                    escape_html(right)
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
                    .map(escape_html)
                    .unwrap_or_else(|| "&lt;none&gt;".to_string());
                let r = right
                    .as_deref()
                    .map(escape_html)
                    .unwrap_or_else(|| "&lt;none&gt;".to_string());
                let _ = writeln!(
                    out,
                    "<div><strong>structural [{}] {}:</strong> {l} &rarr; {r}</div>",
                    escape_html(category),
                    escape_html(item)
                );
            }
            DiffDetail::TypeChange { left, right } => {
                let _ = writeln!(
                    out,
                    "<div><strong>type:</strong> {} &rarr; {}</div>",
                    left.as_str(),
                    right.as_str()
                );
            }
            DiffDetail::Diagnostic(diag) => {
                let _ = writeln!(
                    out,
                    "<div class=\"diag-warning\"><strong>diagnostic [{}]:</strong> {}</div>",
                    escape_html(&diag.code),
                    escape_html(&diag.message)
                );
            }
            DiffDetail::LimitExceeded(limit) => {
                let _ = writeln!(
                    out,
                    "<div class=\"diag-error\"><strong>limit_exceeded:</strong> {}</div>",
                    escape_html(&limit.message)
                );
            }
        }
    }

    for child in &node.children {
        render_node_html(out, child);
    }
    out.push_str("</details>\n");
}

#[cfg(test)]
mod tests {
    use artifactdiff_core::{
        ArtifactPath, ArtifactRef, ComparisonReport, ComparisonStatus, DiffKind, DiffNode,
        FileKind, TextDiffLine, REPORT_SCHEMA_VERSION,
    };

    use super::*;

    #[test]
    fn escapes_xss_payloads_and_omits_scripts_or_remote_urls() {
        let mut root = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        root.details.push(DiffDetail::TextHunk {
            left_start_line: 1,
            left_len: 1,
            right_start_line: 1,
            right_len: 1,
            lines: vec![
                TextDiffLine {
                    tag: LineTag::Delete,
                    content: "<script>alert(\"x\")</script>\n".to_string(),
                },
                TextDiffLine {
                    tag: LineTag::Insert,
                    content: "'&\"<> safe\n".to_string(),
                },
            ],
        });
        let report = ComparisonReport {
            schema_version: REPORT_SCHEMA_VERSION,
            status: ComparisonStatus::Different,
            complete: true,
            has_differences: true,
            left: ArtifactRef {
                display: "<b>left</b>".into(),
                raw_bytes_hex: "".into(),
                kind: FileKind::Regular,
                size: Some(10),
            },
            right: ArtifactRef {
                display: "right".into(),
                raw_bytes_hex: "".into(),
                kind: FileKind::Regular,
                size: Some(10),
            },
            diagnostics: vec![],
            root,
            stats: None,
        };
        let html = render_html(&report);
        assert!(!html.contains("<script"));
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(html.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"));
        assert!(html.contains("&lt;b&gt;left&lt;/b&gt;"));
        assert!(html.contains("&#39;&amp;&quot;&lt;&gt; safe"));
    }
}
