use std::collections::BTreeSet;

use artifactdiff_core::{
    Artifact, ArtifactPath, Comparator, CompareContext, CompareError, Diagnostic, DiffDetail,
    DiffKind, DiffNode, Format,
};
use serde_json::Value;

use crate::archive_util::push_detail_budgeted;
use crate::raw::{estimate_detail_bytes, RawComparator};

const MAX_JSON_DEPTH: usize = 64;
const MAX_JSON_DIFFS: usize = 256;
const MAX_VALUE_PREVIEW_CHARS: usize = 256;

/// Structural JSON comparator used automatically by [`crate::TextComparator`]
/// when both text inputs parse as JSON objects or arrays.
///
/// Key order and whitespace differences are normalized for structural diffing
/// while always retaining `ByteSummary` and `residual_raw_difference` when
/// raw bytes differ.
#[derive(Debug, Default)]
pub struct JsonComparator {
    raw: RawComparator,
}

impl JsonComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for JsonComparator {
    fn name(&self) -> &'static str {
        "json"
    }

    fn supports(&self, _format: Format) -> bool {
        // Dispatched via TextComparator when both UTF-8 inputs parse as JSON objects/arrays.
        false
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        self.raw.compare(left, right, ctx)
    }
}

/// Attempt to compare two UTF-8 strings structurally as JSON objects or arrays.
///
/// Returns `Ok(None)` if either input does not begin with `{` or `[` or fails
/// to parse as valid JSON, allowing the caller to fall back to line-based text diffing.
pub(crate) fn try_compare_json_str(
    left_str: &str,
    right_str: &str,
    byte_summary: DiffDetail,
    ctx: &CompareContext,
) -> Result<Option<DiffNode>, CompareError> {
    let l_trim = left_str.trim_start();
    let r_trim = right_str.trim_start();
    if !(l_trim.starts_with('{') || l_trim.starts_with('['))
        || !(r_trim.starts_with('{') || r_trim.starts_with('['))
    {
        return Ok(None);
    }

    let Ok(left_val) = serde_json::from_str::<Value>(left_str) else {
        return Ok(None);
    };
    let Ok(right_val) = serde_json::from_str::<Value>(right_str) else {
        return Ok(None);
    };

    if !(left_val.is_object() || left_val.is_array())
        || !(right_val.is_object() || right_val.is_array())
    {
        return Ok(None);
    }

    let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
    let summary_cost = estimate_detail_bytes(&byte_summary);
    node.details.push(byte_summary);
    if let Err(exceeded) = ctx.budget.record_report_bytes(summary_cost) {
        node.kind = DiffKind::Incomplete;
        node.details.push(DiffDetail::LimitExceeded(exceeded));
        return Ok(Some(node));
    }

    let mut state = JsonDiffState {
        emitted: 0,
        depth_truncated: false,
        diffs_truncated: false,
    };

    if !diff_json_values(&left_val, &right_val, "", 0, ctx, &mut node, &mut state)? {
        return Ok(Some(node));
    }

    if state.depth_truncated {
        node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
            "json_depth_truncated",
            format!("JSON structural diff exceeded max depth of {MAX_JSON_DEPTH}"),
        )));
    }
    if state.diffs_truncated {
        node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
            "json_diffs_truncated",
            format!("JSON structural diff exceeded cap of {MAX_JSON_DIFFS} entries"),
        )));
    }

    if state.emitted > 0 {
        node.kind = DiffKind::StructureChanged;
    } else if !state.depth_truncated && !state.diffs_truncated {
        node.kind = DiffKind::ContentChanged;
        node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
            "residual_raw_difference",
            "JSON structures are identical, but raw bytes differ",
        )));
    }

    Ok(Some(node))
}

struct JsonDiffState {
    emitted: usize,
    depth_truncated: bool,
    diffs_truncated: bool,
}

#[allow(clippy::too_many_arguments)]
fn diff_json_values(
    left: &Value,
    right: &Value,
    pointer: &str,
    depth: usize,
    ctx: &CompareContext,
    node: &mut DiffNode,
    state: &mut JsonDiffState,
) -> Result<bool, CompareError> {
    if left == right {
        return Ok(true);
    }
    if let Err(exceeded) = ctx.budget.check_deadline() {
        node.kind = DiffKind::Incomplete;
        node.details.push(DiffDetail::LimitExceeded(exceeded));
        return Ok(false);
    }
    if state.emitted >= MAX_JSON_DIFFS {
        state.diffs_truncated = true;
        return Ok(true);
    }
    if depth >= MAX_JSON_DEPTH {
        state.depth_truncated = true;
        return Ok(true);
    }

    match (left, right) {
        (Value::Object(l_map), Value::Object(r_map)) => {
            let mut keys: BTreeSet<&str> = BTreeSet::new();
            for k in l_map.keys() {
                keys.insert(k.as_str());
            }
            for k in r_map.keys() {
                keys.insert(k.as_str());
            }
            for k in keys {
                let child_ptr = format!("{pointer}/{}", escape_json_pointer(k));
                match (l_map.get(k), r_map.get(k)) {
                    (Some(lv), Some(rv)) => {
                        if !diff_json_values(lv, rv, &child_ptr, depth + 1, ctx, node, state)? {
                            return Ok(false);
                        }
                    }
                    (Some(lv), None) => {
                        if !emit_json_diff(
                            &child_ptr,
                            Some(format_preview(lv)),
                            None,
                            ctx,
                            node,
                            state,
                        )? {
                            return Ok(false);
                        }
                    }
                    (None, Some(rv)) => {
                        if !emit_json_diff(
                            &child_ptr,
                            None,
                            Some(format_preview(rv)),
                            ctx,
                            node,
                            state,
                        )? {
                            return Ok(false);
                        }
                    }
                    (None, None) => {}
                }
                if state.emitted >= MAX_JSON_DIFFS {
                    state.diffs_truncated = true;
                    break;
                }
            }
            Ok(true)
        }
        (Value::Array(l_arr), Value::Array(r_arr)) => {
            let max_len = l_arr.len().max(r_arr.len());
            for idx in 0..max_len {
                let child_ptr = format!("{pointer}/{idx}");
                match (l_arr.get(idx), r_arr.get(idx)) {
                    (Some(lv), Some(rv)) => {
                        if !diff_json_values(lv, rv, &child_ptr, depth + 1, ctx, node, state)? {
                            return Ok(false);
                        }
                    }
                    (Some(lv), None) => {
                        if !emit_json_diff(
                            &child_ptr,
                            Some(format_preview(lv)),
                            None,
                            ctx,
                            node,
                            state,
                        )? {
                            return Ok(false);
                        }
                    }
                    (None, Some(rv)) => {
                        if !emit_json_diff(
                            &child_ptr,
                            None,
                            Some(format_preview(rv)),
                            ctx,
                            node,
                            state,
                        )? {
                            return Ok(false);
                        }
                    }
                    (None, None) => {}
                }
                if state.emitted >= MAX_JSON_DIFFS {
                    state.diffs_truncated = true;
                    break;
                }
            }
            Ok(true)
        }
        _ => {
            let item = if pointer.is_empty() { "/" } else { pointer };
            emit_json_diff(
                item,
                Some(format_preview(left)),
                Some(format_preview(right)),
                ctx,
                node,
                state,
            )
        }
    }
}

fn emit_json_diff(
    pointer: &str,
    left: Option<String>,
    right: Option<String>,
    ctx: &CompareContext,
    node: &mut DiffNode,
    state: &mut JsonDiffState,
) -> Result<bool, CompareError> {
    if state.emitted >= MAX_JSON_DIFFS {
        state.diffs_truncated = true;
        return Ok(true);
    }
    let detail = DiffDetail::StructuralChange {
        category: "json.value".to_string(),
        item: pointer.to_string(),
        left,
        right,
    };
    if let Err(exceeded) = push_detail_budgeted(node, detail, ctx) {
        node.kind = DiffKind::Incomplete;
        node.details.push(DiffDetail::LimitExceeded(exceeded));
        return Ok(false);
    }
    state.emitted += 1;
    Ok(true)
}

fn escape_json_pointer(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn format_preview(val: &Value) -> String {
    let raw = serde_json::to_string(val).unwrap_or_default();
    if raw.chars().count() <= MAX_VALUE_PREVIEW_CHARS {
        raw
    } else {
        let mut out: String = raw.chars().take(MAX_VALUE_PREVIEW_CHARS).collect();
        out.push_str("...");
        out
    }
}
