use std::collections::BTreeMap;

use artifactdiff_core::{
    escape_bytes, spool_reader_bounded, Artifact, ArtifactMeta, ArtifactPath, ArtifactSource,
    Comparator, CompareContext, CompareError, Diagnostic, DiffDetail, DiffKind, DiffNode, FileKind,
    Format, PathSegment, SpooledData, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};
use tar::{Archive, EntryType};

use crate::archive_util::{
    compare_metadata_field, detect_order_change, ensure_residual_raw_diff, finalize_container_kind,
    make_renamed_node, match_exact_renames, merge_meta_and_content, prefix_subtree, MemberKey,
    OccurrenceTracker, MAX_ARCHIVE_PATH_BYTES,
};
use crate::raw::RawComparator;

/// Recursive TAR archive comparator.
///
/// Scans streams sequentially in a single pass, hashes and spools regular
/// entries using bounded memory/temp storage so arbitrary member reordering
/// works safely, preserves duplicate member identities and order, treats links
/// as data, and skips deeper parsing when content hashes match.
#[derive(Debug, Default)]
pub struct TarComparator {
    raw: RawComparator,
}

impl TarComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

#[derive(Debug)]
struct TarMember {
    kind: FileKind,
    entry_type_label: &'static str,
    mode: String,
    uid: String,
    gid: String,
    mtime: String,
    link_target: Option<Vec<u8>>,
    data: Option<(SpooledData, String)>,
}

enum ScanError {
    Budget(artifactdiff_core::BudgetExceeded),
    Malformed(String),
}

impl Comparator for TarComparator {
    fn name(&self) -> &'static str {
        "tar"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Tar
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        let raw_node = self.raw.compare(left, right, ctx)?;
        if raw_node.kind == DiffKind::Identical {
            return Ok(raw_node);
        }

        let (mut left_map, left_order) = match scan_tar(left, ctx) {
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
                        "malformed_tar",
                        msg,
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let (mut right_map, right_order) = match scan_tar(right, ctx) {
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
                        "malformed_tar",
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
                field: "tar.member_order".to_string(),
                left: format_order(&left_order),
                right: format_order(&right_order),
            });
        }

        let mut all_keys: Vec<MemberKey> =
            left_map.keys().chain(right_map.keys()).cloned().collect();
        all_keys.sort();
        all_keys.dedup();

        let mut matched: Vec<(PathSegment, TarMember, TarMember)> = Vec::new();
        let mut removed_hashed: Vec<(MemberKey, String)> = Vec::new();
        let mut removed_other: Vec<MemberKey> = Vec::new();
        let mut added_hashed: Vec<(MemberKey, String)> = Vec::new();
        let mut added_other: Vec<MemberKey> = Vec::new();
        for key in all_keys {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }

            let seg = PathSegment::new(key.0.clone(), key.1);

            match (left_map.remove(&key), right_map.remove(&key)) {
                (Some(lm), None) => {
                    if let Some((_, hash)) = lm.data {
                        removed_hashed.push((key, hash));
                    } else {
                        removed_other.push(key);
                    }
                }
                (None, Some(rm)) => {
                    if let Some((_, hash)) = rm.data {
                        added_hashed.push((key, hash));
                    } else {
                        added_other.push(key);
                    }
                }
                (Some(lm), Some(rm)) => {
                    matched.push((seg, lm, rm));
                }
                (None, None) => {}
            }
        }

        let (renames, rem_left, add_left) = match_exact_renames(removed_hashed, added_hashed);
        for (old_key, new_key) in renames {
            let old_path = ArtifactPath {
                segments: vec![PathSegment::new(old_key.0, old_key.1)],
            };
            let new_path = ArtifactPath {
                segments: vec![PathSegment::new(new_key.0, new_key.1)],
            };
            node.children.push(make_renamed_node(&old_path, new_path));
        }
        for key in removed_other.into_iter().chain(rem_left) {
            node.children.push(DiffNode::new(
                ArtifactPath {
                    segments: vec![PathSegment::new(key.0, key.1)],
                },
                DiffKind::Removed,
            ));
        }
        for key in added_other.into_iter().chain(add_left) {
            node.children.push(DiffNode::new(
                ArtifactPath {
                    segments: vec![PathSegment::new(key.0, key.1)],
                },
                DiffKind::Added,
            ));
        }

        let results = ctx
            .scheduler
            .map_parallel(&ctx.budget, matched, |(seg, lm, rm)| {
                compare_tar_member(&lm, &rm, &seg, ctx)
            })?;
        for child in results.into_iter().flatten() {
            node.children.push(child);
        }

        node.kind = finalize_container_kind(&node, order_changed);
        ensure_residual_raw_diff(&mut node, Some(raw_node));
        Ok(node)
    }
}

fn scan_tar(
    artifact: &Artifact,
    ctx: &CompareContext,
) -> Result<(BTreeMap<MemberKey, TarMember>, Vec<MemberKey>), ScanError> {
    let reader = artifact
        .open_reader()
        .map_err(|e| ScanError::Malformed(format!("failed to open TAR stream: {e}")))?;
    let mut archive = Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|e| ScanError::Malformed(format!("failed to read TAR entries: {e}")))?;

    let mut map = BTreeMap::new();
    let mut order = Vec::new();
    let mut occ = OccurrenceTracker::default();

    for entry_res in entries {
        if let Err(exceeded) = ctx.budget.check_deadline() {
            return Err(ScanError::Budget(exceeded));
        }
        if let Err(exceeded) = ctx.budget.record_entries(1) {
            return Err(ScanError::Budget(exceeded));
        }

        let mut entry = entry_res
            .map_err(|e| ScanError::Malformed(format!("corrupt TAR entry header: {e}")))?;

        let raw_name = entry.path_bytes().into_owned();
        if raw_name.len() > MAX_ARCHIVE_PATH_BYTES {
            return Err(ScanError::Malformed(format!(
                "TAR entry path exceeds {MAX_ARCHIVE_PATH_BYTES} bytes"
            )));
        }

        let header = entry.header();
        let entry_type = header.entry_type();
        let (kind, entry_type_label) = classify_tar_type(entry_type);
        let mode = header.mode().map(|m| format!("{m:o}")).unwrap_or_default();
        let uid = header.uid().map(|u| u.to_string()).unwrap_or_default();
        let gid = header.gid().map(|g| g.to_string()).unwrap_or_default();
        let mtime = header.mtime().map(|t| t.to_string()).unwrap_or_default();
        let link_target = entry.link_name_bytes().map(|c| c.into_owned());

        let data = if kind == FileKind::Regular {
            let display = escape_bytes(&raw_name);
            match spool_reader_bounded(
                &mut entry,
                &display,
                &ctx.budget,
                DEFAULT_IN_MEMORY_SPOOL_LIMIT,
                true,
            ) {
                Ok(Ok(res)) => Some((res.data, res.blake3)),
                Ok(Err(exceeded)) => return Err(ScanError::Budget(exceeded)),
                Err(err) => {
                    return Err(ScanError::Malformed(format!(
                        "failed to read TAR entry '{display}': {err}"
                    )));
                }
            }
        } else {
            None
        };

        let key = occ.next_key(raw_name);
        if ctx.is_entry_excluded(&escape_bytes(&key.0)) {
            continue;
        }
        order.push(key.clone());
        map.insert(
            key,
            TarMember {
                kind,
                entry_type_label,
                mode,
                uid,
                gid,
                mtime,
                link_target,
                data,
            },
        );
    }

    Ok((map, order))
}

fn compare_tar_member(
    lm: &TarMember,
    rm: &TarMember,
    seg: &PathSegment,
    ctx: &CompareContext,
) -> Result<Option<DiffNode>, CompareError> {
    let entry_path = ArtifactPath {
        segments: vec![seg.clone()],
    };
    let mut meta_details = Vec::new();
    compare_metadata_field(
        &mut meta_details,
        "tar.entry_type",
        lm.entry_type_label,
        rm.entry_type_label,
    );
    if !ctx.options.ignore_metadata {
        compare_metadata_field(&mut meta_details, "tar.mode", &lm.mode, &rm.mode);
        compare_metadata_field(&mut meta_details, "tar.uid", &lm.uid, &rm.uid);
        compare_metadata_field(&mut meta_details, "tar.gid", &lm.gid, &rm.gid);
        compare_metadata_field(&mut meta_details, "tar.mtime", &lm.mtime, &rm.mtime);
    }

    if lm.kind != rm.kind {
        let mut node = DiffNode::new(entry_path, DiffKind::TypeChanged);
        node.details.push(DiffDetail::TypeChange {
            left: lm.kind,
            right: rm.kind,
        });
        node.details.extend(meta_details);
        return Ok(Some(node));
    }

    match lm.kind {
        FileKind::Symlink => {
            let left_art = Artifact {
                path: entry_path.clone(),
                source: ArtifactSource::Bytes(Vec::new()),
                meta: ArtifactMeta {
                    file_kind: FileKind::Symlink,
                    size: None,
                    symlink_target: Some(lm.link_target.clone().unwrap_or_default()),
                },
                format: Format::Raw,
            };
            let right_art = Artifact {
                path: entry_path.clone(),
                source: ArtifactSource::Bytes(Vec::new()),
                meta: ArtifactMeta {
                    file_kind: FileKind::Symlink,
                    size: None,
                    symlink_target: Some(rm.link_target.clone().unwrap_or_default()),
                },
                format: Format::Raw,
            };
            let child = ctx.compare_child(&left_art, &right_art, entry_path.clone())?;
            Ok(merge_meta_and_content(
                entry_path,
                meta_details,
                Some(child),
            ))
        }
        FileKind::Directory => Ok(merge_meta_and_content(entry_path, meta_details, None)),
        FileKind::Regular => {
            let (Some((ldata, lhash)), Some((rdata, rhash))) = (&lm.data, &rm.data) else {
                return Ok(merge_meta_and_content(entry_path, meta_details, None));
            };
            // Identical content hash: skip deeper parsing, preserve metadata diffs!
            if lhash == rhash {
                return Ok(merge_meta_and_content(entry_path, meta_details, None));
            }
            let left_art = Artifact::from_spooled(entry_path.clone(), ldata.clone())?;
            let right_art = Artifact::from_spooled(entry_path.clone(), rdata.clone())?;
            let mut child = ctx.compare_child_with_digests_at(
                &left_art,
                &right_art,
                ArtifactPath::root(),
                lhash,
                rhash,
                &seg.display_escaped(),
            )?;
            prefix_subtree(&mut child, seg);
            if child.kind == DiffKind::Identical && meta_details.is_empty() {
                return Ok(None);
            }
            if child.kind == DiffKind::Identical {
                child.kind = DiffKind::MetadataChanged;
            }
            child.details.extend(meta_details);
            Ok(Some(child))
        }
        _ => {
            compare_metadata_field(
                &mut meta_details,
                "tar.link_target",
                lm.link_target
                    .as_deref()
                    .map(escape_bytes)
                    .unwrap_or_default(),
                rm.link_target
                    .as_deref()
                    .map(escape_bytes)
                    .unwrap_or_default(),
            );
            Ok(merge_meta_and_content(entry_path, meta_details, None))
        }
    }
}

fn classify_tar_type(et: EntryType) -> (FileKind, &'static str) {
    if et.is_file() {
        (FileKind::Regular, "regular")
    } else if et.is_dir() {
        (FileKind::Directory, "directory")
    } else if et.is_symlink() {
        (FileKind::Symlink, "symlink")
    } else if et.is_hard_link() {
        (FileKind::Other, "hard_link")
    } else if et.is_fifo() {
        (FileKind::Fifo, "fifo")
    } else if et.is_character_special() {
        (FileKind::CharDevice, "char_device")
    } else if et.is_block_special() {
        (FileKind::BlockDevice, "block_device")
    } else {
        (FileKind::Other, "other")
    }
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
