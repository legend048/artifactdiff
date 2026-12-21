use serde::{Deserialize, Serialize};

use crate::artifact::FileKind;
use crate::budget::{BudgetExceeded, ComparisonStats};
use crate::path::ArtifactPath;

/// Current version of the JSON report schema.
pub const REPORT_SCHEMA_VERSION: u32 = 1;

/// High-level outcome of a comparison run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComparisonStatus {
    Identical,
    Different,
    Incomplete,
}

/// Classification of a single difference tree node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Identical,
    Added,
    Removed,
    Renamed,
    MetadataChanged,
    ContentChanged,
    StructureChanged,
    TypeChanged,
    Incomplete,
}

/// Half-open byte offset range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

/// Bounded hex and ASCII snippet preview for a differing byte run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ByteDiffPreview {
    pub offset: u64,
    pub left_hex: String,
    pub right_hex: String,
    pub left_ascii: String,
    pub right_ascii: String,
}

/// Line edit operation inside a text diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineTag {
    Equal,
    Delete,
    Insert,
}

/// Single line inside a text diff hunk, preserving exact line endings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TextDiffLine {
    pub tag: LineTag,
    pub content: String,
}

/// Diagnostic severity level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Info,
    Warning,
    Error,
}

/// Machine- and human-readable diagnostic emitted during comparison.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
}

impl Diagnostic {
    pub fn info(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Info,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Warning,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: DiagnosticSeverity::Error,
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Typed observation attached to a [`DiffNode`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiffDetail {
    ByteSummary {
        left_size: u64,
        right_size: u64,
        left_blake3: String,
        right_blake3: String,
        first_diff_offset: Option<u64>,
        ranges: Vec<ByteRange>,
        ranges_truncated: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        previews: Vec<ByteDiffPreview>,
    },
    TextHunk {
        left_start_line: usize,
        left_len: usize,
        right_start_line: usize,
        right_len: usize,
        lines: Vec<TextDiffLine>,
    },
    MetadataChange {
        field: String,
        left: String,
        right: String,
    },
    StructuralChange {
        category: String,
        item: String,
        left: Option<String>,
        right: Option<String>,
    },
    TypeChange {
        left: FileKind,
        right: FileKind,
    },
    Diagnostic(Diagnostic),
    LimitExceeded(BudgetExceeded),
}

/// A node in the structured difference tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffNode {
    pub path: ArtifactPath,
    pub kind: DiffKind,
    pub details: Vec<DiffDetail>,
    pub children: Vec<DiffNode>,
}

impl DiffNode {
    pub fn new(path: ArtifactPath, kind: DiffKind) -> Self {
        Self {
            path,
            kind,
            details: Vec::new(),
            children: Vec::new(),
        }
    }

    /// Recursively sort details and children into canonical deterministic order.
    pub fn canonical_sort(&mut self) {
        self.details.sort();
        for child in &mut self.children {
            child.canonical_sort();
        }
        self.children.sort_by(|a, b| a.path.cmp(&b.path));
    }

    /// Return `true` if this node or any descendant is incomplete.
    pub fn has_incomplete(&self) -> bool {
        if self.kind == DiffKind::Incomplete
            || self
                .details
                .iter()
                .any(|d| matches!(d, DiffDetail::LimitExceeded(_)))
        {
            return true;
        }
        self.children.iter().any(Self::has_incomplete)
    }

    /// Return `true` if any known difference exists in this subtree.
    ///
    /// Independent from completeness: a comparison can report both
    /// `has_differences == true` and `complete == false`.
    pub fn has_differences(&self) -> bool {
        let self_diff = matches!(
            self.kind,
            DiffKind::Added
                | DiffKind::Removed
                | DiffKind::Renamed
                | DiffKind::MetadataChanged
                | DiffKind::ContentChanged
                | DiffKind::StructureChanged
                | DiffKind::TypeChanged
        ) || self.details.iter().any(|d| {
            matches!(
                d,
                DiffDetail::ByteSummary {
                    first_diff_offset: Some(_),
                    ..
                } | DiffDetail::TextHunk { .. }
                    | DiffDetail::MetadataChange { .. }
                    | DiffDetail::StructuralChange { .. }
                    | DiffDetail::TypeChange { .. }
            )
        });
        if self_diff {
            return true;
        }
        self.children.iter().any(Self::has_differences)
    }
}

/// Summary descriptor for a top-level compared artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub display: String,
    pub raw_bytes_hex: String,
    pub kind: FileKind,
    pub size: Option<u64>,
}

/// Complete, versioned report emitted by the comparison engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonReport {
    pub schema_version: u32,
    pub status: ComparisonStatus,
    pub complete: bool,
    pub has_differences: bool,
    pub left: ArtifactRef,
    pub right: ArtifactRef,
    pub diagnostics: Vec<Diagnostic>,
    pub root: DiffNode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<ComparisonStats>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::budget::BudgetResource;

    #[test]
    fn incomplete_with_known_difference_tracks_both_flags() {
        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
        node.details.push(DiffDetail::ByteSummary {
            left_size: 10,
            right_size: 10,
            left_blake3: "aa".into(),
            right_blake3: "bb".into(),
            first_diff_offset: Some(0),
            ranges: vec![ByteRange { start: 0, end: 1 }],
            ranges_truncated: false,
            previews: Vec::new(),
        });
        node.details
            .push(DiffDetail::LimitExceeded(BudgetExceeded::new(
                BudgetResource::ReportBytes,
                10,
                12,
                "limit",
            )));
        assert!(node.has_incomplete());
        assert!(node.has_differences());
    }
}
