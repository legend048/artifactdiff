use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, SeekFrom};

use artifactdiff_core::{
    escape_bytes, spool_reader_bounded, Artifact, ArtifactMeta, ArtifactPath, ArtifactSource,
    Comparator, CompareContext, CompareError, Diagnostic, DiffDetail, DiffKind, DiffNode, FileKind,
    Format, PathSegment, ReadSeek, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};
use zip::ZipArchive;

use crate::archive_util::{
    compare_metadata_field, detect_order_change, ensure_residual_raw_diff, finalize_container_kind,
    merge_meta_and_content, prefix_subtree, MemberKey, OccurrenceTracker, MAX_ARCHIVE_PATH_BYTES,
};
use crate::raw::RawComparator;

/// Recursive ZIP archive comparator.
///
/// Indexes members from seekable storage, preserves raw member names,
/// duplicate occurrences, and member order, counts actual decompressed bytes,
/// never extracts to member-controlled paths, and skips deeper parsing when
/// decompressed BLAKE3 digests match.
#[derive(Debug, Default)]
pub struct ZipComparator {
    raw: RawComparator,
}

impl ZipComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct ZipMemberMeta {
    index: usize,
    compression: String,
    unix_mode: Option<u32>,
    last_modified: String,
    kind: FileKind,
    encrypted: bool,
}

enum IndexError {
    Budget(artifactdiff_core::BudgetExceeded),
    Malformed(String),
}

impl Comparator for ZipComparator {
    fn name(&self) -> &'static str {
        "zip"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Zip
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

        let left_reader = left.open_read_seek()?;
        let right_reader = right.open_read_seek()?;

        let mut left_arch = match ZipArchive::new(left_reader) {
            Ok(a) => a,
            Err(err) => {
                return malformed_from_raw(
                    "malformed_zip",
                    format!("failed to parse left ZIP archive: {err}"),
                    raw_node,
                );
            }
        };
        let mut right_arch = match ZipArchive::new(right_reader) {
            Ok(a) => a,
            Err(err) => {
                return malformed_from_raw(
                    "malformed_zip",
                    format!("failed to parse right ZIP archive: {err}"),
                    raw_node,
                );
            }
        };

        // `zip` v2.6.1 silently collapses duplicate central-directory names into
        // an IndexMap keyed by filename string. Detect duplicates directly from
        // the raw central directory so shadowed members are never dropped.
        let mut left_dup_reader = left.open_read_seek()?;
        let left_dups = detect_zip_cd_duplicates(&mut *left_dup_reader, left_arch.len())?;
        let mut right_dup_reader = right.open_read_seek()?;
        let right_dups = detect_zip_cd_duplicates(&mut *right_dup_reader, right_arch.len())?;
        if !left_dups.is_empty() || !right_dups.is_empty() {
            let mut all_dups: BTreeSet<String> = BTreeSet::new();
            for raw in left_dups.into_iter().chain(right_dups) {
                all_dups.insert(escape_bytes(&raw));
            }
            let list = all_dups.into_iter().take(16).collect::<Vec<_>>().join(", ");
            let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
            node.details
                .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "duplicate_zip_entries",
                    format!(
                        "ZIP contains duplicate member name(s) that zip v2 cannot compare independently: {list}"
                    ),
                )));
            node.details.extend(raw_node.details);
            return Ok(node);
        }

        let (left_map, left_order) = match index_zip(&mut left_arch, ctx) {
            Ok(v) => v,
            Err(IndexError::Budget(exceeded)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(IndexError::Malformed(msg)) => {
                return malformed_from_raw("malformed_zip", msg, raw_node);
            }
        };
        let (right_map, right_order) = match index_zip(&mut right_arch, ctx) {
            Ok(v) => v,
            Err(IndexError::Budget(exceeded)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(IndexError::Malformed(msg)) => {
                return malformed_from_raw("malformed_zip", msg, raw_node);
            }
        };

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Identical);
        let order_changed = detect_order_change(&left_order, &right_order);
        if order_changed {
            node.details.push(DiffDetail::MetadataChange {
                field: "zip.member_order".to_string(),
                left: format_order(&left_order),
                right: format_order(&right_order),
            });
        }

        let mut all_keys: Vec<MemberKey> =
            left_map.keys().chain(right_map.keys()).cloned().collect();
        all_keys.sort();
        all_keys.dedup();

        let mut matched: Vec<(PathSegment, ZipMemberMeta, ZipMemberMeta)> = Vec::new();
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

            match (left_map.get(&key), right_map.get(&key)) {
                (Some(_), None) => {
                    node.children
                        .push(DiffNode::new(entry_path, DiffKind::Removed));
                }
                (None, Some(_)) => {
                    node.children
                        .push(DiffNode::new(entry_path, DiffKind::Added));
                }
                (Some(lm), Some(rm)) => {
                    matched.push((seg, lm.clone(), rm.clone()));
                }
                (None, None) => {}
            }
        }

        let worker_count = ctx.scheduler.workers().min(matched.len().max(1));
        if worker_count <= 1 || matched.len() <= 1 {
            for (seg, lm, rm) in &matched {
                match prepare_zip_entry(&mut left_arch, &mut right_arch, lm, rm, seg, ctx)? {
                    ZipEntryPrep::Done(Some(c)) => node.children.push(c),
                    ZipEntryPrep::Done(None) => {}
                    ZipEntryPrep::Task(task) => {
                        if let Some(c) = execute_zip_task(task, ctx)? {
                            node.children.push(c);
                        }
                    }
                }
            }
        } else {
            // Drop parent handles before opening independent per-worker handles.
            drop(left_arch);
            drop(right_arch);

            let chunk_size = matched.len().div_ceil(worker_count);
            let mut chunks: Vec<Vec<(PathSegment, ZipMemberMeta, ZipMemberMeta)>> = Vec::new();
            let mut iter = matched.into_iter();
            loop {
                let batch: Vec<_> = iter.by_ref().take(chunk_size).collect();
                if batch.is_empty() {
                    break;
                }
                chunks.push(batch);
            }

            let chunk_results = ctx.scheduler.map_parallel(&ctx.budget, chunks, |chunk| {
                let lr = left.open_read_seek()?;
                let rr = right.open_read_seek()?;
                let mut l_arch = ZipArchive::new(lr)
                    .map_err(|e| CompareError::Format(format!("failed to reopen left ZIP: {e}")))?;
                let mut r_arch = ZipArchive::new(rr).map_err(|e| {
                    CompareError::Format(format!("failed to reopen right ZIP: {e}"))
                })?;
                let mut local_nodes = Vec::new();
                for (seg, lm, rm) in &chunk {
                    if let Err(exceeded) = ctx.budget.check_deadline() {
                        let mut inc = DiffNode::new(
                            ArtifactPath {
                                segments: vec![seg.clone()],
                            },
                            DiffKind::Incomplete,
                        );
                        inc.details.push(DiffDetail::LimitExceeded(exceeded));
                        local_nodes.push(inc);
                        break;
                    }
                    match prepare_zip_entry(&mut l_arch, &mut r_arch, lm, rm, seg, ctx)? {
                        ZipEntryPrep::Done(Some(c)) => local_nodes.push(c),
                        ZipEntryPrep::Done(None) => {}
                        ZipEntryPrep::Task(task) => {
                            if let Some(c) = execute_zip_task(task, ctx)? {
                                local_nodes.push(c);
                            }
                        }
                    }
                }
                Ok(local_nodes)
            })?;

            for batch in chunk_results {
                node.children.extend(batch);
            }
        }

        node.kind = finalize_container_kind(&node, order_changed);
        ensure_residual_raw_diff(&mut node, Some(raw_node));
        Ok(node)
    }
}

fn index_zip<R: std::io::Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    ctx: &CompareContext,
) -> Result<(BTreeMap<MemberKey, ZipMemberMeta>, Vec<MemberKey>), IndexError> {
    let mut map = BTreeMap::new();
    let mut order = Vec::with_capacity(archive.len());
    let mut occ = OccurrenceTracker::default();

    for idx in 0..archive.len() {
        if let Err(exceeded) = ctx.budget.check_deadline() {
            return Err(IndexError::Budget(exceeded));
        }
        if let Err(exceeded) = ctx.budget.record_entries(1) {
            return Err(IndexError::Budget(exceeded));
        }

        let file = archive
            .by_index_raw(idx)
            .map_err(|e| IndexError::Malformed(format!("invalid ZIP entry #{idx}: {e}")))?;

        let raw_name = file.name_raw().to_vec();
        if raw_name.len() > MAX_ARCHIVE_PATH_BYTES {
            return Err(IndexError::Malformed(format!(
                "ZIP entry path exceeds {MAX_ARCHIVE_PATH_BYTES} bytes"
            )));
        }

        let kind = if file.is_symlink() {
            FileKind::Symlink
        } else if file.is_dir() {
            FileKind::Directory
        } else {
            FileKind::Regular
        };

        let last_modified = file
            .last_modified()
            .map(|dt| {
                format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
                    dt.year(),
                    dt.month(),
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second()
                )
            })
            .unwrap_or_default();

        let meta = ZipMemberMeta {
            index: idx,
            compression: format!("{:?}", file.compression()),
            unix_mode: file.unix_mode(),
            last_modified,
            kind,
            encrypted: file.encrypted(),
        };

        let key = occ.next_key(raw_name);
        order.push(key.clone());
        map.insert(key, meta);
    }

    Ok((map, order))
}

struct ZipCompareTask {
    seg: PathSegment,
    entry_path: ArtifactPath,
    meta_details: Vec<DiffDetail>,
    left_data: artifactdiff_core::SpooledData,
    right_data: artifactdiff_core::SpooledData,
    left_blake3: String,
    right_blake3: String,
}

enum ZipEntryPrep {
    Done(Option<DiffNode>),
    Task(ZipCompareTask),
}

fn prepare_zip_entry<R: std::io::Read + std::io::Seek>(
    left_arch: &mut ZipArchive<R>,
    right_arch: &mut ZipArchive<R>,
    lm: &ZipMemberMeta,
    rm: &ZipMemberMeta,
    seg: &PathSegment,
    ctx: &CompareContext,
) -> Result<ZipEntryPrep, CompareError> {
    let entry_path = ArtifactPath {
        segments: vec![seg.clone()],
    };
    let mut meta_details = Vec::new();
    compare_metadata_field(
        &mut meta_details,
        "zip.compression",
        &lm.compression,
        &rm.compression,
    );
    compare_metadata_field(
        &mut meta_details,
        "zip.unix_mode",
        lm.unix_mode.map(|m| format!("{m:o}")).unwrap_or_default(),
        rm.unix_mode.map(|m| format!("{m:o}")).unwrap_or_default(),
    );
    compare_metadata_field(
        &mut meta_details,
        "zip.last_modified",
        &lm.last_modified,
        &rm.last_modified,
    );

    if lm.kind != rm.kind {
        let mut node = DiffNode::new(entry_path, DiffKind::TypeChanged);
        node.details.push(DiffDetail::TypeChange {
            left: lm.kind,
            right: rm.kind,
        });
        node.details.extend(meta_details);
        return Ok(ZipEntryPrep::Done(Some(node)));
    }

    if lm.kind == FileKind::Directory {
        return Ok(ZipEntryPrep::Done(merge_meta_and_content(
            entry_path,
            meta_details,
            None,
        )));
    }

    if lm.encrypted || rm.encrypted {
        let mut node = DiffNode::new(entry_path, DiffKind::Incomplete);
        node.details
            .push(DiffDetail::Diagnostic(Diagnostic::warning(
                "encrypted_zip_entry",
                "encrypted ZIP entry was not decrypted or compared",
            )));
        node.details.extend(meta_details);
        return Ok(ZipEntryPrep::Done(Some(node)));
    }

    let display = entry_path.display_escaped();
    let left_spool = {
        let mut f = match left_arch.by_index(lm.index) {
            Ok(f) => f,
            Err(err) => {
                return Ok(ZipEntryPrep::Done(Some(incomplete_zip_entry(
                    entry_path,
                    meta_details,
                    format!("failed to read left ZIP entry {display}: {err}"),
                ))));
            }
        };
        match spool_reader_bounded(
            &mut f,
            &display,
            &ctx.budget,
            DEFAULT_IN_MEMORY_SPOOL_LIMIT,
            true,
        ) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => {
                let mut node = DiffNode::new(entry_path, DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(meta_details);
                return Ok(ZipEntryPrep::Done(Some(node)));
            }
            Err(err) => {
                return Ok(ZipEntryPrep::Done(Some(incomplete_zip_entry(
                    entry_path,
                    meta_details,
                    format!("failed to decompress left ZIP entry {display}: {err}"),
                ))));
            }
        }
    };

    let right_spool = {
        let mut f = match right_arch.by_index(rm.index) {
            Ok(f) => f,
            Err(err) => {
                return Ok(ZipEntryPrep::Done(Some(incomplete_zip_entry(
                    entry_path,
                    meta_details,
                    format!("failed to read right ZIP entry {display}: {err}"),
                ))));
            }
        };
        match spool_reader_bounded(
            &mut f,
            &display,
            &ctx.budget,
            DEFAULT_IN_MEMORY_SPOOL_LIMIT,
            true,
        ) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => {
                let mut node = DiffNode::new(entry_path, DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(meta_details);
                return Ok(ZipEntryPrep::Done(Some(node)));
            }
            Err(err) => {
                return Ok(ZipEntryPrep::Done(Some(incomplete_zip_entry(
                    entry_path,
                    meta_details,
                    format!("failed to decompress right ZIP entry {display}: {err}"),
                ))));
            }
        }
    };

    if lm.kind == FileKind::Symlink {
        if left_spool.blake3 == right_spool.blake3 {
            return Ok(ZipEntryPrep::Done(merge_meta_and_content(
                entry_path,
                meta_details,
                None,
            )));
        }
        let left_target = read_all_spooled(&left_spool.data, &display)?;
        let right_target = read_all_spooled(&right_spool.data, &display)?;
        let left_art = Artifact {
            path: entry_path.clone(),
            source: ArtifactSource::Bytes(Vec::new()),
            meta: ArtifactMeta {
                file_kind: FileKind::Symlink,
                size: None,
                symlink_target: Some(left_target),
            },
            format: Format::Raw,
        };
        let right_art = Artifact {
            path: entry_path.clone(),
            source: ArtifactSource::Bytes(Vec::new()),
            meta: ArtifactMeta {
                file_kind: FileKind::Symlink,
                size: None,
                symlink_target: Some(right_target),
            },
            format: Format::Raw,
        };
        let child = ctx.compare_child(&left_art, &right_art, entry_path.clone())?;
        return Ok(ZipEntryPrep::Done(merge_meta_and_content(
            entry_path,
            meta_details,
            Some(child),
        )));
    }

    // Identical decompressed content: skip deeper parsing, keep metadata diffs!
    if left_spool.blake3 == right_spool.blake3 {
        return Ok(ZipEntryPrep::Done(merge_meta_and_content(
            entry_path,
            meta_details,
            None,
        )));
    }

    Ok(ZipEntryPrep::Task(ZipCompareTask {
        seg: seg.clone(),
        entry_path,
        meta_details,
        left_data: left_spool.data,
        right_data: right_spool.data,
        left_blake3: left_spool.blake3,
        right_blake3: right_spool.blake3,
    }))
}

fn execute_zip_task(
    task: ZipCompareTask,
    ctx: &CompareContext,
) -> Result<Option<DiffNode>, CompareError> {
    let left_art = Artifact::from_spooled(task.entry_path.clone(), task.left_data)?;
    let right_art = Artifact::from_spooled(task.entry_path, task.right_data)?;
    let mut child = ctx.compare_child_with_digests(
        &left_art,
        &right_art,
        ArtifactPath::root(),
        &task.left_blake3,
        &task.right_blake3,
    )?;
    prefix_subtree(&mut child, &task.seg);
    if child.kind == DiffKind::Identical && task.meta_details.is_empty() {
        return Ok(None);
    }
    if child.kind == DiffKind::Identical {
        child.kind = DiffKind::MetadataChanged;
    }
    child.details.extend(task.meta_details);
    Ok(Some(child))
}

fn read_all_spooled(
    data: &artifactdiff_core::SpooledData,
    display: &str,
) -> Result<Vec<u8>, CompareError> {
    let mut reader = data.open_reader(display)?;
    let mut out = Vec::new();
    reader
        .read_to_end(&mut out)
        .map_err(|e| CompareError::io(display, e))?;
    Ok(out)
}

fn incomplete_zip_entry(
    path: ArtifactPath,
    meta_details: Vec<DiffDetail>,
    msg: String,
) -> DiffNode {
    let mut node = DiffNode::new(path, DiffKind::Incomplete);
    node.details
        .push(DiffDetail::Diagnostic(Diagnostic::warning(
            "malformed_zip_entry",
            msg,
        )));
    node.details.extend(meta_details);
    node
}

fn malformed_from_raw(
    code: &str,
    msg: String,
    raw_node: DiffNode,
) -> Result<DiffNode, CompareError> {
    let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
    node.details
        .push(DiffDetail::Diagnostic(Diagnostic::warning(code, msg)));
    node.details.extend(raw_node.details);
    Ok(node)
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

/// Inspect the raw ZIP End-of-Central-Directory and Central Directory headers
/// to detect duplicate member names that `zip` v2.6.1 collapses internally.
fn detect_zip_cd_duplicates(
    reader: &mut dyn ReadSeek,
    indexed_len: usize,
) -> Result<Vec<Vec<u8>>, CompareError> {
    const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
    const EOCD_MIN_LEN: usize = 22;
    const CD_HEADER_LEN: usize = 46;
    const MAX_EOCD_SCAN: u64 = 65_557; // 22-byte header + max 65,535-byte comment

    let file_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| CompareError::io("<zip>", e))?;
    if file_len < EOCD_MIN_LEN as u64 {
        return Ok(Vec::new());
    }

    let tail_len = file_len.min(MAX_EOCD_SCAN);
    let tail_start = file_len.saturating_sub(tail_len);
    reader
        .seek(SeekFrom::Start(tail_start))
        .map_err(|e| CompareError::io("<zip>", e))?;
    let mut tail = vec![0u8; usize::try_from(tail_len).unwrap_or(0)];
    reader
        .read_exact(&mut tail)
        .map_err(|e| CompareError::io("<zip>", e))?;

    let mut eocd_pos: Option<usize> = None;
    let max_start = tail.len().saturating_sub(EOCD_MIN_LEN);
    for i in (0..=max_start).rev() {
        if tail[i..i + 4] == EOCD_SIG {
            let comment_len = usize::from(u16::from_le_bytes([tail[i + 20], tail[i + 21]]));
            if i.checked_add(EOCD_MIN_LEN)
                .and_then(|v| v.checked_add(comment_len))
                == Some(tail.len())
            {
                eocd_pos = Some(i);
                break;
            }
        }
    }

    let Some(pos) = eocd_pos else {
        return Ok(Vec::new());
    };
    let eocd = &tail[pos..];
    let total_entries = u16::from_le_bytes([eocd[10], eocd[11]]);
    let cd_size = u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]);
    let cd_offset = u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]);

    // Defer ZIP64 archives and archives whose CD entry count did not shrink.
    if total_entries == u16::MAX
        || cd_size == u32::MAX
        || cd_offset == u32::MAX
        || usize::from(total_entries) <= indexed_len
    {
        return Ok(Vec::new());
    }

    let cd_start = u64::from(cd_offset);
    let Some(cd_end) = cd_start.checked_add(u64::from(cd_size)) else {
        return Ok(Vec::new());
    };
    if cd_end > file_len {
        return Ok(Vec::new());
    }

    reader
        .seek(SeekFrom::Start(cd_start))
        .map_err(|e| CompareError::io("<zip>", e))?;

    let mut seen: BTreeSet<Vec<u8>> = BTreeSet::new();
    let mut duplicates: Vec<Vec<u8>> = Vec::new();
    let mut header = [0u8; CD_HEADER_LEN];

    for _ in 0..total_entries {
        if reader.read_exact(&mut header).is_err() || header[0..4] != CD_SIG {
            break;
        }
        let name_len = usize::from(u16::from_le_bytes([header[28], header[29]]));
        let extra_len = u64::from(u16::from_le_bytes([header[30], header[31]]));
        let comment_len = u64::from(u16::from_le_bytes([header[32], header[33]]));
        if name_len > MAX_ARCHIVE_PATH_BYTES {
            break;
        }
        let mut name = vec![0u8; name_len];
        if reader.read_exact(&mut name).is_err() {
            break;
        }
        if !seen.insert(name.clone()) {
            duplicates.push(name);
        }
        let Some(skip) = extra_len.checked_add(comment_len) else {
            break;
        };
        let Ok(skip_i64) = i64::try_from(skip) else {
            break;
        };
        if reader.seek(SeekFrom::Current(skip_i64)).is_err() {
            break;
        }
    }

    Ok(duplicates)
}
