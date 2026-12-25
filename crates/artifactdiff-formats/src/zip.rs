use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, SeekFrom};

use artifactdiff_core::{
    escape_bytes, spool_reader_bounded, Artifact, ArtifactMeta, ArtifactPath, ArtifactSource,
    Comparator, CompareContext, CompareError, Diagnostic, DiffDetail, DiffKind, DiffNode, FileKind,
    Format, PathSegment, ReadSeek, SpoolResult, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};
use flate2::read::DeflateDecoder;

use crate::archive_util::{
    compare_metadata_field, detect_order_change, ensure_residual_raw_diff, finalize_container_kind,
    make_renamed_node, match_exact_renames, merge_meta_and_content, prefix_subtree, MemberKey,
    OccurrenceTracker, MAX_ARCHIVE_PATH_BYTES,
};
use crate::raw::RawComparator;

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP64_LOCATOR_SIG: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
const CD_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

const EOCD_MIN_LEN: usize = 22;
const ZIP64_LOCATOR_LEN: usize = 20;
const ZIP64_EOCD_MIN_LEN: usize = 56;
const CD_HEADER_LEN: usize = 46;
const LFH_HEADER_LEN: usize = 30;
const MAX_EOCD_SCAN: u64 = 65_557; // 22-byte header + max 65,535-byte comment

/// Recursive ZIP and ZIP64 archive comparator.
///
/// Parses Central Directory records directly in pure Rust so duplicate member
/// names (`name#occurrence`), ZIP64 offsets/sizes, raw member names, and member
/// order are preserved without collapsing entries. Decompresses matched entries
/// in parallel using per-worker seekable handles, counts actual decompressed
/// bytes, never extracts to member-controlled paths, and skips deeper parsing
/// when decompressed BLAKE3 digests match.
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
    compression_method: u16,
    compression: String,
    unix_mode: Option<u32>,
    last_modified: String,
    kind: FileKind,
    encrypted: bool,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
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

        let mut left_reader = left.open_read_seek()?;
        let (mut left_map, left_order) = match index_zip_cd(&mut *left_reader, ctx) {
            Ok(v) => v,
            Err(IndexError::Budget(exceeded)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(IndexError::Malformed(msg)) => {
                return malformed_from_raw(
                    "malformed_zip",
                    format!("failed to parse left ZIP archive: {msg}"),
                    raw_node,
                );
            }
        };
        drop(left_reader);

        let mut right_reader = right.open_read_seek()?;
        let (mut right_map, right_order) = match index_zip_cd(&mut *right_reader, ctx) {
            Ok(v) => v,
            Err(IndexError::Budget(exceeded)) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(IndexError::Malformed(msg)) => {
                return malformed_from_raw(
                    "malformed_zip",
                    format!("failed to parse right ZIP archive: {msg}"),
                    raw_node,
                );
            }
        };
        drop(right_reader);

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Identical);
        let order_changed =
            !ctx.options.ignore_metadata && detect_order_change(&left_order, &right_order);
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
        let mut removed: Vec<(MemberKey, ZipMemberMeta)> = Vec::new();
        let mut added: Vec<(MemberKey, ZipMemberMeta)> = Vec::new();

        for key in all_keys {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }

            let seg = PathSegment::new(key.0.clone(), key.1);

            match (left_map.remove(&key), right_map.remove(&key)) {
                (Some(lm), None) => removed.push((key, lm)),
                (None, Some(rm)) => added.push((key, rm)),
                (Some(lm), Some(rm)) => matched.push((seg, lm, rm)),
                (None, None) => {}
            }
        }

        // Exact-hash rename detection for regular non-encrypted entries sharing (size, crc32).
        if !removed.is_empty() && !added.is_empty() {
            let rem_sigs: BTreeSet<(u64, u32)> = removed
                .iter()
                .filter(|(_, m)| m.kind == FileKind::Regular && !m.encrypted)
                .map(|(_, m)| (m.uncompressed_size, m.crc32))
                .collect();
            let add_sigs: BTreeSet<(u64, u32)> = added
                .iter()
                .filter(|(_, m)| m.kind == FileKind::Regular && !m.encrypted)
                .map(|(_, m)| (m.uncompressed_size, m.crc32))
                .collect();
            let shared_sigs: BTreeSet<(u64, u32)> =
                rem_sigs.intersection(&add_sigs).copied().collect();

            if !shared_sigs.is_empty() {
                let mut rem_hashed = Vec::new();
                let mut rem_other = Vec::new();
                for (key, meta) in removed {
                    if meta.kind == FileKind::Regular
                        && !meta.encrypted
                        && shared_sigs.contains(&(meta.uncompressed_size, meta.crc32))
                    {
                        let disp = escape_bytes(&key.0);
                        if let Ok(Ok(spool)) = spool_zip_entry(left, &meta, &disp, ctx) {
                            rem_hashed.push((key, spool.blake3));
                            continue;
                        }
                    }
                    rem_other.push(key);
                }

                let mut add_hashed = Vec::new();
                let mut add_other = Vec::new();
                for (key, meta) in added {
                    if meta.kind == FileKind::Regular
                        && !meta.encrypted
                        && shared_sigs.contains(&(meta.uncompressed_size, meta.crc32))
                    {
                        let disp = escape_bytes(&key.0);
                        if let Ok(Ok(spool)) = spool_zip_entry(right, &meta, &disp, ctx) {
                            add_hashed.push((key, spool.blake3));
                            continue;
                        }
                    }
                    add_other.push(key);
                }

                let (renames, rem_left, add_left) = match_exact_renames(rem_hashed, add_hashed);
                for (old_key, new_key) in renames {
                    let old_path = ArtifactPath {
                        segments: vec![PathSegment::new(old_key.0, old_key.1)],
                    };
                    let new_path = ArtifactPath {
                        segments: vec![PathSegment::new(new_key.0, new_key.1)],
                    };
                    node.children.push(make_renamed_node(&old_path, new_path));
                }
                for key in rem_other.into_iter().chain(rem_left) {
                    node.children.push(DiffNode::new(
                        ArtifactPath {
                            segments: vec![PathSegment::new(key.0, key.1)],
                        },
                        DiffKind::Removed,
                    ));
                }
                for key in add_other.into_iter().chain(add_left) {
                    node.children.push(DiffNode::new(
                        ArtifactPath {
                            segments: vec![PathSegment::new(key.0, key.1)],
                        },
                        DiffKind::Added,
                    ));
                }
            } else {
                push_unmatched_zip(&mut node, removed, added);
            }
        } else {
            push_unmatched_zip(&mut node, removed, added);
        }

        let results = ctx
            .scheduler
            .map_parallel(&ctx.budget, matched, |(seg, lm, rm)| {
                compare_zip_entry(left, right, &seg, &lm, &rm, ctx)
            })?;
        for child in results.into_iter().flatten() {
            node.children.push(child);
        }

        node.kind = finalize_container_kind(&node, order_changed);
        ensure_residual_raw_diff(&mut node, Some(raw_node));
        Ok(node)
    }
}

fn push_unmatched_zip(
    node: &mut DiffNode,
    removed: Vec<(MemberKey, ZipMemberMeta)>,
    added: Vec<(MemberKey, ZipMemberMeta)>,
) {
    for (key, _) in removed {
        node.children.push(DiffNode::new(
            ArtifactPath {
                segments: vec![PathSegment::new(key.0, key.1)],
            },
            DiffKind::Removed,
        ));
    }
    for (key, _) in added {
        node.children.push(DiffNode::new(
            ArtifactPath {
                segments: vec![PathSegment::new(key.0, key.1)],
            },
            DiffKind::Added,
        ));
    }
}

fn index_zip_cd(
    reader: &mut dyn ReadSeek,
    ctx: &CompareContext,
) -> Result<(BTreeMap<MemberKey, ZipMemberMeta>, Vec<MemberKey>), IndexError> {
    let file_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| IndexError::Malformed(format!("seek end failed: {e}")))?;
    if file_len < EOCD_MIN_LEN as u64 {
        return Err(IndexError::Malformed("file shorter than ZIP EOCD".into()));
    }

    let tail_len = file_len.min(MAX_EOCD_SCAN);
    let tail_start = file_len.saturating_sub(tail_len);
    reader
        .seek(SeekFrom::Start(tail_start))
        .map_err(|e| IndexError::Malformed(format!("seek tail failed: {e}")))?;
    let mut tail = vec![0u8; usize::try_from(tail_len).unwrap_or(0)];
    reader
        .read_exact(&mut tail)
        .map_err(|e| IndexError::Malformed(format!("read tail failed: {e}")))?;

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
        return Err(IndexError::Malformed(
            "ZIP end-of-central-directory record not found".into(),
        ));
    };

    let eocd = &tail[pos..];
    let mut total_entries = u64::from(u16::from_le_bytes([eocd[10], eocd[11]]));
    let mut cd_size = u64::from(u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]));
    let mut cd_offset = u64::from(u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]));

    // Check ZIP64 EOCD Locator immediately preceding EOCD when sentinel values are set.
    if total_entries == u64::from(u16::MAX)
        || cd_size == u64::from(u32::MAX)
        || cd_offset == u64::from(u32::MAX)
    {
        let eocd_abs = tail_start.saturating_add(pos as u64);
        if eocd_abs >= ZIP64_LOCATOR_LEN as u64 {
            let loc_offset = eocd_abs - ZIP64_LOCATOR_LEN as u64;
            reader
                .seek(SeekFrom::Start(loc_offset))
                .map_err(|e| IndexError::Malformed(format!("seek ZIP64 locator failed: {e}")))?;
            let mut loc = [0u8; ZIP64_LOCATOR_LEN];
            reader
                .read_exact(&mut loc)
                .map_err(|e| IndexError::Malformed(format!("read ZIP64 locator failed: {e}")))?;
            if loc[0..4] == ZIP64_LOCATOR_SIG {
                let z64_eocd_offset = u64::from_le_bytes([
                    loc[8], loc[9], loc[10], loc[11], loc[12], loc[13], loc[14], loc[15],
                ]);
                let z64_end = z64_eocd_offset
                    .checked_add(ZIP64_EOCD_MIN_LEN as u64)
                    .ok_or_else(|| IndexError::Malformed("ZIP64 EOCD offset overflow".into()))?;
                if z64_end > file_len {
                    return Err(IndexError::Malformed(
                        "ZIP64 EOCD offset exceeds archive size".into(),
                    ));
                }
                reader
                    .seek(SeekFrom::Start(z64_eocd_offset))
                    .map_err(|e| IndexError::Malformed(format!("seek ZIP64 EOCD failed: {e}")))?;
                let mut z64 = [0u8; ZIP64_EOCD_MIN_LEN];
                reader
                    .read_exact(&mut z64)
                    .map_err(|e| IndexError::Malformed(format!("read ZIP64 EOCD failed: {e}")))?;
                if z64[0..4] != ZIP64_EOCD_SIG {
                    return Err(IndexError::Malformed("invalid ZIP64 EOCD signature".into()));
                }
                total_entries = u64::from_le_bytes([
                    z64[32], z64[33], z64[34], z64[35], z64[36], z64[37], z64[38], z64[39],
                ]);
                cd_size = u64::from_le_bytes([
                    z64[40], z64[41], z64[42], z64[43], z64[44], z64[45], z64[46], z64[47],
                ]);
                cd_offset = u64::from_le_bytes([
                    z64[48], z64[49], z64[50], z64[51], z64[52], z64[53], z64[54], z64[55],
                ]);
            }
        }
    }

    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| IndexError::Malformed("ZIP central directory range overflow".into()))?;
    if cd_end > file_len {
        return Err(IndexError::Malformed(
            "ZIP central directory extends beyond end of archive".into(),
        ));
    }

    reader
        .seek(SeekFrom::Start(cd_offset))
        .map_err(|e| IndexError::Malformed(format!("seek central directory failed: {e}")))?;

    let mut map = BTreeMap::new();
    let mut order = Vec::new();
    let mut occ = OccurrenceTracker::default();
    let mut hdr = [0u8; CD_HEADER_LEN];

    for _ in 0..total_entries {
        if let Err(exceeded) = ctx.budget.check_deadline() {
            return Err(IndexError::Budget(exceeded));
        }
        if let Err(exceeded) = ctx.budget.record_entries(1) {
            return Err(IndexError::Budget(exceeded));
        }

        reader
            .read_exact(&mut hdr)
            .map_err(|e| IndexError::Malformed(format!("truncated CD header: {e}")))?;
        if hdr[0..4] != CD_SIG {
            return Err(IndexError::Malformed(
                "invalid ZIP central directory entry signature".into(),
            ));
        }

        let flags = u16::from_le_bytes([hdr[8], hdr[9]]);
        let method = u16::from_le_bytes([hdr[10], hdr[11]]);
        let dos_time = u16::from_le_bytes([hdr[12], hdr[13]]);
        let dos_date = u16::from_le_bytes([hdr[14], hdr[15]]);
        let crc32 = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
        let mut compressed_size =
            u64::from(u32::from_le_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]));
        let mut uncompressed_size =
            u64::from(u32::from_le_bytes([hdr[24], hdr[25], hdr[26], hdr[27]]));
        let name_len = usize::from(u16::from_le_bytes([hdr[28], hdr[29]]));
        let extra_len = usize::from(u16::from_le_bytes([hdr[30], hdr[31]]));
        let comment_len = u64::from(u16::from_le_bytes([hdr[32], hdr[33]]));
        let ext_attrs = u32::from_le_bytes([hdr[38], hdr[39], hdr[40], hdr[41]]);
        let mut local_header_offset =
            u64::from(u32::from_le_bytes([hdr[42], hdr[43], hdr[44], hdr[45]]));

        if name_len > MAX_ARCHIVE_PATH_BYTES {
            return Err(IndexError::Malformed(format!(
                "ZIP member path exceeds {MAX_ARCHIVE_PATH_BYTES} bytes"
            )));
        }

        let mut raw_name = vec![0u8; name_len];
        reader
            .read_exact(&mut raw_name)
            .map_err(|e| IndexError::Malformed(format!("truncated ZIP member name: {e}")))?;

        let mut extra = vec![0u8; extra_len];
        if extra_len > 0 {
            reader
                .read_exact(&mut extra)
                .map_err(|e| IndexError::Malformed(format!("truncated ZIP extra field: {e}")))?;
            parse_zip64_extra(
                &extra,
                &mut uncompressed_size,
                &mut compressed_size,
                &mut local_header_offset,
            );
        }

        if comment_len > 0 {
            let skip = i64::try_from(comment_len)
                .map_err(|_| IndexError::Malformed("ZIP comment length overflow".into()))?;
            reader
                .seek(SeekFrom::Current(skip))
                .map_err(|e| IndexError::Malformed(format!("seek past ZIP comment failed: {e}")))?;
        }

        let unix_mode_raw = ext_attrs >> 16;
        let unix_mode = if unix_mode_raw != 0 {
            Some(unix_mode_raw)
        } else {
            None
        };
        let is_dir =
            raw_name.ends_with(b"/") || unix_mode.is_some_and(|m| (m & 0o170000) == 0o040000);
        let is_symlink = unix_mode.is_some_and(|m| (m & 0o170000) == 0o120000);
        let kind = if is_symlink {
            FileKind::Symlink
        } else if is_dir {
            FileKind::Directory
        } else {
            FileKind::Regular
        };

        let last_modified = format_dos_datetime(dos_date, dos_time);
        let compression = compression_name(method).to_string();
        let key = occ.next_key(raw_name);
        if ctx.is_entry_excluded(&escape_bytes(&key.0)) {
            continue;
        }
        order.push(key.clone());
        map.insert(
            key,
            ZipMemberMeta {
                compression_method: method,
                compression,
                unix_mode,
                last_modified,
                kind,
                encrypted: (flags & 0x1) != 0,
                crc32,
                compressed_size,
                uncompressed_size,
                local_header_offset,
            },
        );
    }

    Ok((map, order))
}

fn parse_zip64_extra(
    extra: &[u8],
    uncompressed_size: &mut u64,
    compressed_size: &mut u64,
    local_header_offset: &mut u64,
) {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let header_id = u16::from_le_bytes([extra[pos], extra[pos + 1]]);
        let data_len = usize::from(u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]));
        pos += 4;
        let Some(end) = pos.checked_add(data_len) else {
            break;
        };
        if end > extra.len() {
            break;
        }
        if header_id == 0x0001 {
            let mut cursor = pos;
            if *uncompressed_size == u64::from(u32::MAX) && cursor + 8 <= end {
                *uncompressed_size =
                    u64::from_le_bytes(extra[cursor..cursor + 8].try_into().unwrap());
                cursor += 8;
            }
            if *compressed_size == u64::from(u32::MAX) && cursor + 8 <= end {
                *compressed_size =
                    u64::from_le_bytes(extra[cursor..cursor + 8].try_into().unwrap());
                cursor += 8;
            }
            if *local_header_offset == u64::from(u32::MAX) && cursor + 8 <= end {
                *local_header_offset =
                    u64::from_le_bytes(extra[cursor..cursor + 8].try_into().unwrap());
            }
            break;
        }
        pos = end;
    }
}

fn compression_name(method: u16) -> &'static str {
    match method {
        0 => "Stored",
        8 => "Deflated",
        12 => "Bzip2",
        14 => "Lzma",
        93 => "Zstd",
        _ => "Unsupported",
    }
}

fn format_dos_datetime(dos_date: u16, dos_time: u16) -> String {
    let year = u32::from((dos_date >> 9) & 0x7f) + 1980;
    let month = (dos_date >> 5) & 0x0f;
    let day = dos_date & 0x1f;
    let hour = (dos_time >> 11) & 0x1f;
    let minute = (dos_time >> 5) & 0x3f;
    let second = (dos_time & 0x1f) * 2;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn open_zip_entry_reader(
    archive: &Artifact,
    meta: &ZipMemberMeta,
) -> Result<Box<dyn Read>, String> {
    let mut reader = archive.open_read_seek().map_err(|e| e.to_string())?;
    let file_len = reader.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    let lfh_end = meta
        .local_header_offset
        .checked_add(LFH_HEADER_LEN as u64)
        .ok_or_else(|| "local file header offset overflow".to_string())?;
    if lfh_end > file_len {
        return Err("local file header exceeds archive size".to_string());
    }
    reader
        .seek(SeekFrom::Start(meta.local_header_offset))
        .map_err(|e| e.to_string())?;
    let mut lfh = [0u8; LFH_HEADER_LEN];
    reader.read_exact(&mut lfh).map_err(|e| e.to_string())?;
    if lfh[0..4] != LFH_SIG {
        return Err("invalid ZIP local file header signature".to_string());
    }
    let name_len = u64::from(u16::from_le_bytes([lfh[26], lfh[27]]));
    let extra_len = u64::from(u16::from_le_bytes([lfh[28], lfh[29]]));
    let data_offset = lfh_end
        .checked_add(name_len)
        .and_then(|v| v.checked_add(extra_len))
        .ok_or_else(|| "ZIP entry payload offset overflow".to_string())?;
    let data_end = data_offset
        .checked_add(meta.compressed_size)
        .ok_or_else(|| "ZIP entry payload end overflow".to_string())?;
    if data_end > file_len {
        return Err("ZIP entry compressed payload exceeds archive size".to_string());
    }
    reader
        .seek(SeekFrom::Start(data_offset))
        .map_err(|e| e.to_string())?;

    let bounded = reader.take(meta.compressed_size);
    match meta.compression_method {
        0 => Ok(Box::new(bounded)),
        8 => Ok(Box::new(DeflateDecoder::new(bounded))),
        12 => Ok(Box::new(bzip2_rs::DecoderReader::new(
            std::io::BufReader::new(bounded),
        ))),
        93 => {
            let decoder = ruzstd::StreamingDecoder::new(bounded)
                .map_err(|e| format!("invalid Zstd stream in ZIP entry: {e}"))?;
            Ok(Box::new(decoder))
        }
        other => Err(format!("unsupported ZIP compression method {other}")),
    }
}

fn spool_zip_entry(
    archive: &Artifact,
    meta: &ZipMemberMeta,
    display: &str,
    ctx: &CompareContext,
) -> Result<Result<SpoolResult, artifactdiff_core::BudgetExceeded>, String> {
    let mut reader = open_zip_entry_reader(archive, meta)?;
    spool_reader_bounded(
        &mut reader,
        display,
        &ctx.budget,
        DEFAULT_IN_MEMORY_SPOOL_LIMIT,
        true,
    )
    .map_err(|e| e.to_string())
}

fn compare_zip_entry(
    left_artifact: &Artifact,
    right_artifact: &Artifact,
    seg: &PathSegment,
    lm: &ZipMemberMeta,
    rm: &ZipMemberMeta,
    ctx: &CompareContext,
) -> Result<Option<DiffNode>, CompareError> {
    let entry_path = ArtifactPath {
        segments: vec![seg.clone()],
    };
    let mut meta_details = Vec::new();
    if !ctx.options.ignore_metadata {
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

    if lm.kind == FileKind::Directory {
        return Ok(merge_meta_and_content(entry_path, meta_details, None));
    }

    if lm.encrypted || rm.encrypted {
        let mut node = DiffNode::new(entry_path, DiffKind::Incomplete);
        node.details
            .push(DiffDetail::Diagnostic(Diagnostic::warning(
                "encrypted_zip_entry",
                "encrypted ZIP entry cannot be compared without credentials",
            )));
        node.details.extend(meta_details);
        return Ok(Some(node));
    }

    let display = entry_path.display_escaped();
    let left_spool = match spool_zip_entry(left_artifact, lm, &display, ctx) {
        Ok(Ok(res)) => res,
        Ok(Err(exceeded)) => {
            let mut node = DiffNode::new(entry_path, DiffKind::Incomplete);
            node.details.push(DiffDetail::LimitExceeded(exceeded));
            node.details.extend(meta_details);
            return Ok(Some(node));
        }
        Err(msg) => {
            return Ok(Some(incomplete_zip_entry(
                entry_path,
                meta_details,
                format!("failed to read left ZIP entry: {msg}"),
            )));
        }
    };

    let right_spool = match spool_zip_entry(right_artifact, rm, &display, ctx) {
        Ok(Ok(res)) => res,
        Ok(Err(exceeded)) => {
            let mut node = DiffNode::new(entry_path, DiffKind::Incomplete);
            node.details.push(DiffDetail::LimitExceeded(exceeded));
            node.details.extend(meta_details);
            return Ok(Some(node));
        }
        Err(msg) => {
            return Ok(Some(incomplete_zip_entry(
                entry_path,
                meta_details,
                format!("failed to read right ZIP entry: {msg}"),
            )));
        }
    };

    // Content digest matches: skip deeper parsing, preserve metadata diffs.
    if left_spool.blake3 == right_spool.blake3 {
        return Ok(merge_meta_and_content(entry_path, meta_details, None));
    }

    if lm.kind == FileKind::Symlink {
        let left_target = read_spooled_bytes(&left_spool.data, &display)?;
        let right_target = read_spooled_bytes(&right_spool.data, &display)?;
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
        let mut child = ctx.compare_child(&left_art, &right_art, ArtifactPath::root())?;
        prefix_subtree(&mut child, seg);
        child.details.extend(meta_details);
        return Ok(Some(child));
    }

    let left_art = Artifact::from_spooled(entry_path.clone(), left_spool.data)?;
    let right_art = Artifact::from_spooled(entry_path, right_spool.data)?;
    let mut child = ctx.compare_child_with_digests_at(
        &left_art,
        &right_art,
        ArtifactPath::root(),
        &left_spool.blake3,
        &right_spool.blake3,
        &seg.display_escaped(),
    )?;
    prefix_subtree(&mut child, seg);
    child.details.extend(meta_details);
    Ok(Some(child))
}

fn read_spooled_bytes(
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
