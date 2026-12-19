use std::collections::BTreeMap;
use std::io::Read;

use artifactdiff_core::{
    bytes_to_hex, escape_bytes, Artifact, ArtifactPath, Comparator, CompareContext, CompareError,
    Diagnostic, DiffDetail, DiffKind, DiffNode, Format,
};
use object::{File as ObjectFile, Object, ObjectSection, ObjectSymbol};

use crate::archive_util::{push_detail_budgeted, OccurrenceTracker};
use crate::raw::RawComparator;

const MAX_SYMBOL_DIFFS: usize = 256;
const MAX_IMPORT_DIFFS: usize = 256;

/// Structural ELF comparator built on borrowed slice parsing via `object`.
///
/// Always retains residual raw byte-level evidence (`ByteSummary`) and never
/// masks differing raw bytes as `Identical`. Oversized or unparseable ELF
/// inputs fall back cleanly to raw comparison with explicit diagnostics.
#[derive(Debug, Default)]
pub struct ElfComparator {
    raw: RawComparator,
}

impl ElfComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for ElfComparator {
    fn name(&self) -> &'static str {
        "elf"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Elf
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        let mut raw_node = self.raw.compare(left, right, ctx)?;
        if raw_node.kind == DiffKind::Identical || raw_node.kind == DiffKind::Incomplete {
            return Ok(raw_node);
        }

        let max_elf_bytes = ctx.budget.config().max_elf_bytes;
        let (left_size, right_size) = match (left.meta.size, right.meta.size) {
            (Some(l), Some(r)) => (l, r),
            _ => {
                raw_node
                    .details
                    .push(DiffDetail::Diagnostic(Diagnostic::info(
                        "elf_size_unknown",
                        "ELF artifact size unavailable; fell back to raw comparison",
                    )));
                return Ok(raw_node);
            }
        };

        if left_size > max_elf_bytes || right_size > max_elf_bytes {
            raw_node
                .details
                .push(DiffDetail::Diagnostic(Diagnostic::info(
                    "elf_size_limit",
                    format!(
                        "ELF input exceeded {max_elf_bytes} byte limit (left={left_size}, right={right_size}); fell back to raw comparison"
                    ),
                )));
            return Ok(raw_node);
        }

        let Some(total_reserve) = left_size.checked_add(right_size) else {
            raw_node
                .details
                .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "elf_size_overflow",
                    "combined ELF size overflowed; fell back to raw comparison",
                )));
            return Ok(raw_node);
        };

        let _mem_guard = match ctx.budget.reserve_memory(total_reserve) {
            Ok(guard) => guard,
            Err(_) => {
                raw_node
                    .details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "elf_memory_fallback",
                        "insufficient managed memory for ELF parsing; fell back to raw comparison",
                    )));
                return Ok(raw_node);
            }
        };

        let left_bytes = match read_bounded(left, max_elf_bytes)? {
            Some(b) => b,
            None => {
                raw_node
                    .details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "elf_input_grew",
                    "left ELF input exceeded size limit during read; fell back to raw comparison",
                )));
                return Ok(raw_node);
            }
        };
        let right_bytes = match read_bounded(right, max_elf_bytes)? {
            Some(b) => b,
            None => {
                raw_node
                    .details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "elf_input_grew",
                    "right ELF input exceeded size limit during read; fell back to raw comparison",
                )));
                return Ok(raw_node);
            }
        };

        ctx.budget
            .record_bytes_read((left_bytes.len() as u64).saturating_add(right_bytes.len() as u64));

        let left_obj = match ObjectFile::parse(left_bytes.as_slice()) {
            Ok(obj) => obj,
            Err(err) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_elf",
                        format!("failed to parse left ELF binary: {err}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };
        let right_obj = match ObjectFile::parse(right_bytes.as_slice()) {
            Ok(obj) => obj,
            Err(err) => {
                let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Incomplete);
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_elf",
                        format!("failed to parse right ELF binary: {err}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        node.details.extend(raw_node.details);

        let mut structural_count: usize = 0;
        let mut emit = |node: &mut DiffNode, detail: DiffDetail| -> Result<bool, CompareError> {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(false);
            }
            if let Err(exceeded) = push_detail_budgeted(node, detail, ctx) {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(false);
            }
            structural_count += 1;
            Ok(true)
        };

        // Header fields.
        let header_pairs = [
            (
                "class",
                if left_obj.is_64() { "ELF64" } else { "ELF32" }.to_string(),
                if right_obj.is_64() { "ELF64" } else { "ELF32" }.to_string(),
            ),
            (
                "endianness",
                format!("{:?}", left_obj.endianness()),
                format!("{:?}", right_obj.endianness()),
            ),
            (
                "architecture",
                format!("{:?}", left_obj.architecture()),
                format!("{:?}", right_obj.architecture()),
            ),
            (
                "kind",
                format!("{:?}", left_obj.kind()),
                format!("{:?}", right_obj.kind()),
            ),
            (
                "entry_point",
                format!("0x{:x}", left_obj.entry()),
                format!("0x{:x}", right_obj.entry()),
            ),
            (
                "flags",
                format!("{:?}", left_obj.flags()),
                format!("{:?}", right_obj.flags()),
            ),
        ];
        for (item, l, r) in header_pairs {
            if l != r {
                let detail = DiffDetail::StructuralChange {
                    category: "elf.header".to_string(),
                    item: item.to_string(),
                    left: Some(l),
                    right: Some(r),
                };
                if !emit(&mut node, detail)? {
                    return Ok(node);
                }
            }
        }

        // GNU build ID note.
        let left_bid = left_obj.build_id().ok().flatten().map(bytes_to_hex);
        let right_bid = right_obj.build_id().ok().flatten().map(bytes_to_hex);
        if left_bid != right_bid {
            let detail = DiffDetail::StructuralChange {
                category: "elf.note".to_string(),
                item: "gnu_build_id".to_string(),
                left: left_bid,
                right: right_bid,
            };
            if !emit(&mut node, detail)? {
                return Ok(node);
            }
        }

        // Sections (duplicate names preserved via OccurrenceTracker).
        let left_secs = collect_sections(&left_obj);
        let right_secs = collect_sections(&right_obj);
        let mut all_sec_keys: Vec<(Vec<u8>, u32)> =
            left_secs.keys().chain(right_secs.keys()).cloned().collect();
        all_sec_keys.sort();
        all_sec_keys.dedup();

        for key in all_sec_keys {
            let label = format_key(&key);
            match (left_secs.get(&key), right_secs.get(&key)) {
                (Some(l), None) => {
                    let detail = DiffDetail::StructuralChange {
                        category: "elf.section".to_string(),
                        item: label,
                        left: Some(l.describe()),
                        right: None,
                    };
                    if !emit(&mut node, detail)? {
                        return Ok(node);
                    }
                }
                (None, Some(r)) => {
                    let detail = DiffDetail::StructuralChange {
                        category: "elf.section".to_string(),
                        item: label,
                        left: None,
                        right: Some(r.describe()),
                    };
                    if !emit(&mut node, detail)? {
                        return Ok(node);
                    }
                }
                (Some(l), Some(r)) => {
                    if l != r {
                        let detail = DiffDetail::StructuralChange {
                            category: "elf.section".to_string(),
                            item: label,
                            left: Some(l.describe()),
                            right: Some(r.describe()),
                        };
                        if !emit(&mut node, detail)? {
                            return Ok(node);
                        }
                    }
                }
                (None, None) => {}
            }
        }

        // Static and dynamic symbols (handles stripped binaries cleanly).
        if !compare_symbol_sets(
            "elf.symbol",
            collect_symbols(left_obj.symbols()),
            collect_symbols(right_obj.symbols()),
            &mut node,
            &mut emit,
        )? {
            return Ok(node);
        }
        if !compare_symbol_sets(
            "elf.dynamic_symbol",
            collect_symbols(left_obj.dynamic_symbols()),
            collect_symbols(right_obj.dynamic_symbols()),
            &mut node,
            &mut emit,
        )? {
            return Ok(node);
        }

        // Dynamic imports.
        let left_imports = collect_imports(&left_obj);
        let right_imports = collect_imports(&right_obj);
        if !compare_imports(left_imports, right_imports, &mut node, &mut emit)? {
            return Ok(node);
        }

        if structural_count > 0 {
            node.kind = DiffKind::StructureChanged;
        } else {
            node.kind = DiffKind::ContentChanged;
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "residual_raw_difference",
                "ELF parsed structures matched, but raw bytes differ",
            )));
        }

        Ok(node)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct SectionSummary {
    size: u64,
    address: u64,
    flags: String,
    blake3: Option<String>,
}

impl SectionSummary {
    fn describe(&self) -> String {
        let digest = self.blake3.as_deref().unwrap_or("<unreadable>");
        format!(
            "size={} addr=0x{:x} flags={} blake3={}",
            self.size, self.address, self.flags, digest
        )
    }
}

fn collect_sections(obj: &ObjectFile<'_>) -> BTreeMap<(Vec<u8>, u32), SectionSummary> {
    let mut map = BTreeMap::new();
    let mut occ = OccurrenceTracker::default();
    for sec in obj.sections() {
        let name = sec
            .name_bytes()
            .map(|b| b.to_vec())
            .unwrap_or_else(|_| b"<invalid-name>".to_vec());
        let key = occ.next_key(name);
        let blake3 = sec
            .data()
            .ok()
            .map(|d| blake3::hash(d).to_hex().to_string());
        map.insert(
            key,
            SectionSummary {
                size: sec.size(),
                address: sec.address(),
                flags: format!("{:?}", sec.flags()),
                blake3,
            },
        );
    }
    map
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SymbolSummary {
    name: String,
    kind: String,
    scope: String,
    address: u64,
    size: u64,
}

impl SymbolSummary {
    fn describe(&self) -> String {
        format!(
            "kind={} scope={} addr=0x{:x} size={}",
            self.kind, self.scope, self.address, self.size
        )
    }
}

fn collect_symbols<'data, 'file>(
    iter: impl Iterator<Item = object::Symbol<'data, 'file>>,
) -> BTreeMap<String, Vec<SymbolSummary>>
where
    'data: 'file,
{
    let mut map: BTreeMap<String, Vec<SymbolSummary>> = BTreeMap::new();
    for sym in iter {
        let name = sym
            .name_bytes()
            .map(escape_bytes)
            .unwrap_or_else(|_| "<invalid>".to_string());
        if name.is_empty() {
            continue;
        }
        map.entry(name.clone()).or_default().push(SymbolSummary {
            name,
            kind: format!("{:?}", sym.kind()),
            scope: format!("{:?}", sym.scope()),
            address: sym.address(),
            size: sym.size(),
        });
    }
    for vals in map.values_mut() {
        vals.sort();
    }
    map
}

fn compare_symbol_sets<F>(
    category: &str,
    left: BTreeMap<String, Vec<SymbolSummary>>,
    right: BTreeMap<String, Vec<SymbolSummary>>,
    node: &mut DiffNode,
    emit: &mut F,
) -> Result<bool, CompareError>
where
    F: FnMut(&mut DiffNode, DiffDetail) -> Result<bool, CompareError>,
{
    let mut all_names: Vec<String> = left.keys().chain(right.keys()).cloned().collect();
    all_names.sort();
    all_names.dedup();

    let mut emitted = 0usize;
    for name in all_names {
        let l = left.get(&name);
        let r = right.get(&name);
        if l == r {
            continue;
        }
        if emitted >= MAX_SYMBOL_DIFFS {
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "symbol_diffs_truncated",
                format!(
                    "{category} differences exceeded cap of {MAX_SYMBOL_DIFFS}; additional diffs omitted"
                ),
            )));
            break;
        }
        let detail = DiffDetail::StructuralChange {
            category: category.to_string(),
            item: name,
            left: l.map(|v| format_symbols(v)),
            right: r.map(|v| format_symbols(v)),
        };
        if !emit(node, detail)? {
            return Ok(false);
        }
        emitted += 1;
    }
    Ok(true)
}

fn format_symbols(syms: &[SymbolSummary]) -> String {
    syms.iter()
        .map(SymbolSummary::describe)
        .collect::<Vec<_>>()
        .join("; ")
}

fn collect_imports(obj: &ObjectFile<'_>) -> Vec<String> {
    let Ok(imports) = obj.imports() else {
        return Vec::new();
    };
    let mut out: Vec<String> = imports
        .into_iter()
        .map(|imp| {
            format!(
                "{}:{}",
                escape_bytes(imp.library()),
                escape_bytes(imp.name())
            )
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn compare_imports<F>(
    left: Vec<String>,
    right: Vec<String>,
    node: &mut DiffNode,
    emit: &mut F,
) -> Result<bool, CompareError>
where
    F: FnMut(&mut DiffNode, DiffDetail) -> Result<bool, CompareError>,
{
    let mut emitted = 0usize;
    for item in &left {
        if right.binary_search(item).is_ok() {
            continue;
        }
        if emitted >= MAX_IMPORT_DIFFS {
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "import_diffs_truncated",
                format!("elf.import differences exceeded cap of {MAX_IMPORT_DIFFS}"),
            )));
            return Ok(true);
        }
        if !emit(
            node,
            DiffDetail::StructuralChange {
                category: "elf.import".to_string(),
                item: item.clone(),
                left: Some("present".to_string()),
                right: None,
            },
        )? {
            return Ok(false);
        }
        emitted += 1;
    }
    for item in &right {
        if left.binary_search(item).is_ok() {
            continue;
        }
        if emitted >= MAX_IMPORT_DIFFS {
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "import_diffs_truncated",
                format!("elf.import differences exceeded cap of {MAX_IMPORT_DIFFS}"),
            )));
            return Ok(true);
        }
        if !emit(
            node,
            DiffDetail::StructuralChange {
                category: "elf.import".to_string(),
                item: item.clone(),
                left: None,
                right: Some("present".to_string()),
            },
        )? {
            return Ok(false);
        }
        emitted += 1;
    }
    Ok(true)
}

fn format_key(key: &(Vec<u8>, u32)) -> String {
    let base = escape_bytes(&key.0);
    if key.1 > 0 {
        format!("{base}#{}", key.1)
    } else {
        base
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
