use std::collections::BTreeMap;

use ar::Archive as ArArchive;
use artifactdiff_core::{
    escape_bytes, spool_reader_bounded, Artifact, ArtifactPath, Comparator, CompareContext,
    CompareError, Diagnostic, DiffDetail, DiffKind, DiffNode, Format, PathSegment, SpooledData,
    DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};

use crate::archive_util::{
    compare_metadata_field, detect_order_change, ensure_residual_raw_diff, finalize_container_kind,
    merge_meta_and_content, prefix_subtree, MemberKey, OccurrenceTracker, MAX_ARCHIVE_PATH_BYTES,
};
use crate::raw::RawComparator;

/// Recursive Unix `ar` / Debian `.deb` archive comparator.
///
/// Scans streams sequentially, preserves raw member names, duplicates, and
/// member order, detects unsupported compression codecs explicitly (`lz4`),
/// and recurses into supported nested members in parallel.
#[derive(Debug, Default)]
pub struct ArComparator {
    raw: RawComparator,
}

impl ArComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

#[derive(Debug)]
struct ArMember {
    mode: String,
    uid: String,
    gid: String,
    mtime: String,
    data: SpooledData,
    blake3: String,
}

enum ScanError {
    Budget(artifactdiff_core::BudgetExceeded),
    Malformed(String),
}

impl Comparator for ArComparator {
    fn name(&self) -> &'static str {
        "ar"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Ar
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        let raw_node = self.raw.compare(left, right, ctx)?;
        if raw_node.kind == DiffKind::Identical || raw_node.kind == DiffKind::Incomplete {
            return Ok(raw_node);
        }

        let (mut left_map, left_order) = match scan_ar(left, ctx) {
            Ok(v) => v,
            Err(ScanError::Budget(exceeded)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(ScanError::Malformed(msg)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_ar",
                        msg,
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let (mut right_map, right_order) = match scan_ar(right, ctx) {
            Ok(v) => v,
            Err(ScanError::Budget(exceeded)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(ScanError::Malformed(msg)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_ar",
                        msg,
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Identical);
        let order_changed =
            !ctx.options.ignore_metadata && detect_order_change(&left_order, &right_order);
        if order_changed {
            node.details.push(DiffDetail::MetadataChange {
                field: "ar.member_order".to_string(),
                left: format_order(&left_order),
                right: format_order(&right_order),
            });
        }

        let mut all_keys: Vec<MemberKey> =
            left_map.keys().chain(right_map.keys()).cloned().collect();
        all_keys.sort();
        all_keys.dedup();

        let mut matched: Vec<(PathSegment, ArMember, ArMember)> = Vec::new();
        for key in all_keys {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }

            let seg = PathSegment::new(key.0.clone(), key.1);
            let entry_path = ArtifactPath {
                segments: vec![seg.clone()],
            };

            match (left_map.remove(&key), right_map.remove(&key)) {
                (Some(_), None) => {
                    node.children
                        .push(DiffNode::new(entry_path, DiffKind::Removed));
                }
                (None, Some(_)) => {
                    node.children
                        .push(DiffNode::new(entry_path, DiffKind::Added));
                }
                (Some(lm), Some(rm)) => {
                    matched.push((seg, lm, rm));
                }
                (None, None) => {}
            }
        }

        let results = ctx
            .scheduler
            .map_parallel(&ctx.budget, matched, |(seg, lm, rm)| {
                compare_ar_member(&seg, lm, rm, ctx)
            })?;
        for child in results.into_iter().flatten() {
            node.children.push(child);
        }

        node.kind = finalize_container_kind(&node, order_changed);
        ensure_residual_raw_diff(&mut node, Some(raw_node));
        Ok(node)
    }
}

fn scan_ar(
    artifact: &Artifact,
    ctx: &CompareContext,
) -> Result<(BTreeMap<MemberKey, ArMember>, Vec<MemberKey>), ScanError> {
    let reader = artifact
        .open_reader()
        .map_err(|e| ScanError::Malformed(format!("failed to open ar stream: {e}")))?;
    let mut archive = ArArchive::new(reader);

    let mut map = BTreeMap::new();
    let mut order = Vec::new();
    let mut occ = OccurrenceTracker::default();

    while let Some(entry_res) = archive.next_entry() {
        if let Err(exceeded) = ctx.budget.check_deadline() {
            return Err(ScanError::Budget(exceeded));
        }
        if let Err(exceeded) = ctx.budget.record_entries(1) {
            return Err(ScanError::Budget(exceeded));
        }

        let mut entry =
            entry_res.map_err(|e| ScanError::Malformed(format!("corrupt ar entry header: {e}")))?;

        let raw_name = entry.header().identifier().to_vec();
        if raw_name.len() > MAX_ARCHIVE_PATH_BYTES {
            return Err(ScanError::Malformed(format!(
                "ar entry path exceeds {MAX_ARCHIVE_PATH_BYTES} bytes"
            )));
        }

        let mode = format!("{:o}", entry.header().mode());
        let uid = entry.header().uid().to_string();
        let gid = entry.header().gid().to_string();
        let mtime = entry.header().mtime().to_string();

        let display = escape_bytes(&raw_name);
        let spool = match spool_reader_bounded(
            &mut entry,
            &display,
            &ctx.budget,
            DEFAULT_IN_MEMORY_SPOOL_LIMIT,
            true,
        ) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => return Err(ScanError::Budget(exceeded)),
            Err(err) => {
                return Err(ScanError::Malformed(format!(
                    "failed to read ar entry '{display}': {err}"
                )));
            }
        };

        let key = occ.next_key(raw_name);
        if ctx.is_entry_excluded(&escape_bytes(&key.0)) {
            continue;
        }
        order.push(key.clone());
        map.insert(
            key,
            ArMember {
                mode,
                uid,
                gid,
                mtime,
                data: spool.data,
                blake3: spool.blake3,
            },
        );
    }

    Ok((map, order))
}

fn compare_ar_member(
    seg: &PathSegment,
    lm: ArMember,
    rm: ArMember,
    ctx: &CompareContext,
) -> Result<Option<DiffNode>, CompareError> {
    let entry_path = ArtifactPath {
        segments: vec![seg.clone()],
    };
    let mut meta_details = Vec::new();
    if !ctx.options.ignore_metadata {
        compare_metadata_field(&mut meta_details, "ar.mode", &lm.mode, &rm.mode);
        compare_metadata_field(&mut meta_details, "ar.uid", &lm.uid, &rm.uid);
        compare_metadata_field(&mut meta_details, "ar.gid", &lm.gid, &rm.gid);
        compare_metadata_field(&mut meta_details, "ar.mtime", &lm.mtime, &rm.mtime);
    }

    // Identical content hash: skip deeper parsing, preserve metadata diffs.
    if lm.blake3 == rm.blake3 {
        return Ok(merge_meta_and_content(entry_path, meta_details, None));
    }

    let display = entry_path.display_escaped();
    let left_probe = lm.data.probe_prefix(8, &display)?;
    let right_probe = rm.data.probe_prefix(8, &display)?;
    let unsupported_codec =
        detect_unsupported_codec(&left_probe).or_else(|| detect_unsupported_codec(&right_probe));

    let left_art = Artifact::from_spooled(entry_path.clone(), lm.data)?;
    let right_art = Artifact::from_spooled(entry_path, rm.data)?;
    let mut child = ctx.compare_child_with_digests_at(
        &left_art,
        &right_art,
        ArtifactPath::root(),
        &lm.blake3,
        &rm.blake3,
        &seg.display_escaped(),
    )?;
    prefix_subtree(&mut child, seg);

    if let Some(codec) = unsupported_codec {
        child
            .details
            .push(DiffDetail::Diagnostic(Diagnostic::warning(
                "unsupported_compression_codec",
                format!(
                "member uses unsupported compression codec '{codec}'; compared raw bytes instead"
            ),
            )));
    }

    if child.kind == DiffKind::Identical && meta_details.is_empty() && unsupported_codec.is_none() {
        return Ok(None);
    }
    if child.kind == DiffKind::Identical && !meta_details.is_empty() {
        child.kind = DiffKind::MetadataChanged;
    }
    child.details.extend(meta_details);
    Ok(Some(child))
}

fn detect_unsupported_codec(prefix: &[u8]) -> Option<&'static str> {
    if prefix.len() >= 4 && &prefix[..4] == b"\x04\x22\x4d\x18" {
        return Some("lz4");
    }
    None
}

fn format_order(order: &[MemberKey]) -> String {
    order
        .iter()
        .take(32)
        .map(|(raw, occ)| {
            if *occ == 0 {
                escape_bytes(raw)
            } else {
                format!("{}#{occ}", escape_bytes(raw))
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}
