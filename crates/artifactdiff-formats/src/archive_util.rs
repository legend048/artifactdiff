use std::collections::{BTreeMap, BTreeSet};

use artifactdiff_core::{
    Artifact, ArtifactPath, BudgetExceeded, Comparator, CompareContext, CompareError, Diagnostic,
    DiffDetail, DiffKind, DiffNode, PathSegment,
};

use crate::raw::{estimate_detail_bytes, RawComparator};

/// Upper bound on logical archive entry path length in bytes.
pub const MAX_ARCHIVE_PATH_BYTES: usize = 4096;

/// Canonical archive member identity preserving raw bytes and duplicate occurrence.
pub type MemberKey = (Vec<u8>, u32);

/// Assign duplicate occurrence indices for raw archive member names in order.
#[derive(Debug, Default)]
pub struct OccurrenceTracker {
    counts: BTreeMap<Vec<u8>, u32>,
}

impl OccurrenceTracker {
    pub fn next_key(&mut self, raw_name: Vec<u8>) -> MemberKey {
        let entry = self.counts.entry(raw_name.clone()).or_insert(0);
        let occ = *entry;
        *entry = entry.saturating_add(1);
        (raw_name, occ)
    }
}

/// Return `true` if entries present on both sides appear in a different relative order.
pub fn detect_order_change(left_order: &[MemberKey], right_order: &[MemberKey]) -> bool {
    let left_set: BTreeSet<&MemberKey> = left_order.iter().collect();
    let right_set: BTreeSet<&MemberKey> = right_order.iter().collect();
    let left_common: Vec<&MemberKey> = left_order
        .iter()
        .filter(|k| right_set.contains(k))
        .collect();
    let right_common: Vec<&MemberKey> = right_order
        .iter()
        .filter(|k| left_set.contains(k))
        .collect();
    left_common != right_common
}

/// Build a child [`ArtifactPath`] appending a logical segment onto the parent path.
pub fn child_path(parent: &ArtifactPath, key: &MemberKey) -> ArtifactPath {
    parent.join_segment(PathSegment::new(key.0.clone(), key.1))
}

/// Prepend `prefix` onto every node path inside `node`'s subtree.
pub fn prefix_subtree(node: &mut DiffNode, prefix: &PathSegment) {
    let mut new_segments = Vec::with_capacity(node.path.segments.len() + 1);
    new_segments.push(prefix.clone());
    new_segments.extend(node.path.segments.iter().cloned());
    node.path = ArtifactPath {
        segments: new_segments,
    };
    for child in &mut node.children {
        prefix_subtree(child, prefix);
    }
}

/// Push a `MetadataChange` detail when two stringified values differ.
pub fn compare_metadata_field(
    details: &mut Vec<DiffDetail>,
    field: &str,
    left: impl Into<String>,
    right: impl Into<String>,
) {
    let l = left.into();
    let r = right.into();
    if l != r {
        details.push(DiffDetail::MetadataChange {
            field: field.to_string(),
            left: l,
            right: r,
        });
    }
}

/// Account for a detail against the report byte budget before attaching it.
pub fn push_detail_budgeted(
    node: &mut DiffNode,
    detail: DiffDetail,
    ctx: &CompareContext,
) -> Result<(), BudgetExceeded> {
    let cost = estimate_detail_bytes(&detail);
    ctx.budget.record_report_bytes(cost)?;
    node.details.push(detail);
    Ok(())
}

/// Attach raw byte-level summary details from `RawComparator` to `target`.
///
/// Propagates `LimitExceeded` if raw comparison itself could not complete.
pub fn attach_raw_summary(
    target: &mut DiffNode,
    raw: &RawComparator,
    left: &Artifact,
    right: &Artifact,
    ctx: &CompareContext,
) -> Result<bool, CompareError> {
    let raw_node = raw.compare(left, right, ctx)?;
    let mut saw_incomplete = raw_node.kind == DiffKind::Incomplete;
    for detail in raw_node.details {
        if matches!(detail, DiffDetail::LimitExceeded(_)) {
            saw_incomplete = true;
        }
        target.details.push(detail);
    }
    Ok(saw_incomplete)
}

/// Produce a `DiffNode` representing a malformed archive while preserving raw byte diffs.
pub fn malformed_archive_node(
    code: &str,
    message: impl Into<String>,
    raw: &RawComparator,
    left: &Artifact,
    right: &Artifact,
    ctx: &CompareContext,
) -> Result<DiffNode, CompareError> {
    let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
    node.details
        .push(DiffDetail::Diagnostic(Diagnostic::warning(code, message)));
    let _ = attach_raw_summary(&mut node, raw, left, right, ctx)?;
    Ok(node)
}

/// Combine metadata diffs and an optional recursive child diff into one child node.
pub fn merge_meta_and_content(
    path: ArtifactPath,
    meta_details: Vec<DiffDetail>,
    content_node: Option<DiffNode>,
) -> Option<DiffNode> {
    match content_node {
        None => {
            if meta_details.is_empty() {
                None
            } else {
                let mut node = DiffNode::new(path, DiffKind::MetadataChanged);
                node.details = meta_details;
                Some(node)
            }
        }
        Some(mut content) => {
            content.path = path;
            if content.kind == DiffKind::Identical && meta_details.is_empty() {
                return None;
            }
            if content.kind == DiffKind::Identical && !meta_details.is_empty() {
                content.kind = DiffKind::MetadataChanged;
            }
            content.details.extend(meta_details);
            Some(content)
        }
    }
}

/// Determine a container node's overall [`DiffKind`] after inspecting children and details.
pub fn finalize_container_kind(node: &DiffNode, has_order_change: bool) -> DiffKind {
    if node.has_incomplete() {
        return DiffKind::Incomplete;
    }
    let has_struct_change = has_order_change
        || node.children.iter().any(|c| {
            matches!(
                c.kind,
                DiffKind::Added | DiffKind::Removed | DiffKind::Renamed | DiffKind::TypeChanged
            )
        });
    if has_struct_change {
        return DiffKind::StructureChanged;
    }
    if node.children.iter().any(|c| c.kind != DiffKind::Identical) {
        return DiffKind::ContentChanged;
    }
    if node
        .details
        .iter()
        .any(|d| matches!(d, DiffDetail::MetadataChange { .. }))
    {
        return DiffKind::MetadataChanged;
    }
    DiffKind::Identical
}

/// Match removed and added entries that share an exact BLAKE3 content digest.
///
/// Pairing is deterministic (sorted key order, 1-to-1) and returns:
/// `(renames, remaining_removed, remaining_added)`.
pub fn match_exact_renames<K: Clone + Ord>(
    mut removed: Vec<(K, String)>,
    mut added: Vec<(K, String)>,
) -> (Vec<(K, K)>, Vec<K>, Vec<K>) {
    removed.sort_by(|a, b| a.0.cmp(&b.0));
    added.sort_by(|a, b| a.0.cmp(&b.0));

    let mut added_by_hash: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, (_, hash)) in added.iter().enumerate() {
        added_by_hash.entry(hash.clone()).or_default().push(idx);
    }
    // Reverse indices so pop() yields the earliest key first.
    for idxs in added_by_hash.values_mut() {
        idxs.reverse();
    }

    let mut added_used = vec![false; added.len()];
    let mut renames = Vec::new();
    let mut remaining_removed = Vec::new();

    for (old_key, hash) in removed {
        if let Some(list) = added_by_hash.get_mut(&hash) {
            if let Some(added_idx) = list.pop() {
                added_used[added_idx] = true;
                renames.push((old_key, added[added_idx].0.clone()));
                continue;
            }
        }
        remaining_removed.push(old_key);
    }

    let remaining_added = added
        .into_iter()
        .enumerate()
        .filter_map(|(idx, (k, _))| if added_used[idx] { None } else { Some(k) })
        .collect();

    (renames, remaining_removed, remaining_added)
}

/// Build a [`DiffNode`] representing an exact-content rename from `old_path` to `new_path`.
pub fn make_renamed_node(old_path: &ArtifactPath, new_path: ArtifactPath) -> DiffNode {
    let mut node = DiffNode::new(new_path.clone(), DiffKind::Renamed);
    node.details.push(DiffDetail::MetadataChange {
        field: "rename.from".to_string(),
        left: old_path.display_escaped(),
        right: new_path.display_escaped(),
    });
    node
}

/// Ensure raw byte differences are never masked as `Identical`.
pub fn ensure_residual_raw_diff(node: &mut DiffNode, raw_summary: Option<DiffNode>) {
    if node.kind != DiffKind::Identical {
        return;
    }
    let Some(raw_node) = raw_summary else {
        return;
    };
    if raw_node.kind == DiffKind::Identical {
        return;
    }
    node.kind = if raw_node.kind == DiffKind::Incomplete {
        DiffKind::Incomplete
    } else {
        DiffKind::ContentChanged
    };
    node.details.extend(raw_node.details);
    node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
        "residual_raw_difference",
        "archive structures and metadata matched, but raw bytes differ",
    )));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_change_ignores_unmatched_entries() {
        let a = (b"a".to_vec(), 0);
        let b = (b"b".to_vec(), 0);
        let only_l = (b"only_l".to_vec(), 0);
        let only_r = (b"only_r".to_vec(), 0);

        assert!(!detect_order_change(
            &[a.clone(), only_l.clone(), b.clone()],
            &[a.clone(), only_r.clone(), b.clone()]
        ));
        assert!(detect_order_change(
            &[a.clone(), b.clone()],
            &[b.clone(), a.clone()]
        ));
    }

    #[test]
    fn occurrence_tracker_preserves_duplicates() {
        let mut tracker = OccurrenceTracker::default();
        assert_eq!(tracker.next_key(b"dup".to_vec()), (b"dup".to_vec(), 0));
        assert_eq!(tracker.next_key(b"dup".to_vec()), (b"dup".to_vec(), 1));
        assert_eq!(tracker.next_key(b"other".to_vec()), (b"other".to_vec(), 0));
    }
}
