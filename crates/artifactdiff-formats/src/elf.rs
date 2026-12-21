use std::collections::BTreeMap;
use std::io::Read;

use artifactdiff_core::{
    bytes_to_hex, escape_bytes, Artifact, ArtifactPath, Comparator, CompareContext, CompareError,
    Diagnostic, DiffDetail, DiffKind, DiffNode, Format,
};
use gimli::{Dwarf, EndianSlice, Reader, RunTimeEndian, SectionId};
use object::{Endianness, File as ObjectFile, Object, ObjectSection, ObjectSymbol};

use crate::archive_util::{push_detail_budgeted, OccurrenceTracker};
use crate::raw::RawComparator;

const MAX_SYMBOL_DIFFS: usize = 256;
const MAX_IMPORT_DIFFS: usize = 256;
const MAX_DWARF_UNITS: usize = 64;
const MAX_DWARF_DIFFS: usize = 128;

/// Structural ELF comparator built on borrowed slice parsing via `object` and `gimli`.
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
        compare_object_binary(&self.raw, "elf", "ELF", "PE", "MachO", left, right, ctx)
    }
}

/// Structural PE/COFF comparator built on `object` and `gimli`.
#[derive(Debug, Default)]
pub struct PeComparator {
    raw: RawComparator,
}

impl PeComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for PeComparator {
    fn name(&self) -> &'static str {
        "pe"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Pe
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        compare_object_binary(&self.raw, "pe", "PE", "PE", "MachO", left, right, ctx)
    }
}

/// Structural Mach-O comparator built on `object` and `gimli`.
#[derive(Debug, Default)]
pub struct MachOComparator {
    raw: RawComparator,
}

impl MachOComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for MachOComparator {
    fn name(&self) -> &'static str {
        "macho"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::MachO
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        compare_object_binary(
            &self.raw, "macho", "Mach-O", "PE", "MachO", left, right, ctx,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn compare_object_binary(
    raw: &RawComparator,
    format_prefix: &str,
    format_label: &str,
    _pe_label: &str,
    _macho_label: &str,
    left: &Artifact,
    right: &Artifact,
    ctx: &CompareContext,
) -> Result<DiffNode, CompareError> {
    let mut raw_node = raw.compare(left, right, ctx)?;
    if raw_node.kind == DiffKind::Identical || raw_node.kind == DiffKind::Incomplete {
        return Ok(raw_node);
    }

    let max_bin_bytes = ctx.budget.config().max_elf_bytes;
    let (left_size, right_size) = match (left.meta.size, right.meta.size) {
        (Some(l), Some(r)) => (l, r),
        _ => {
            raw_node
                .details
                .push(DiffDetail::Diagnostic(Diagnostic::info(
                    format!("{format_prefix}_size_unknown"),
                    format!(
                        "{format_label} artifact size unavailable; fell back to raw comparison"
                    ),
                )));
            return Ok(raw_node);
        }
    };

    if left_size > max_bin_bytes || right_size > max_bin_bytes {
        raw_node
            .details
            .push(DiffDetail::Diagnostic(Diagnostic::info(
                format!("{format_prefix}_size_limit"),
                format!(
                    "{format_label} input exceeded {max_bin_bytes} byte limit (left={left_size}, right={right_size}); fell back to raw comparison"
                ),
            )));
        return Ok(raw_node);
    }

    let Some(total_reserve) = left_size.checked_add(right_size) else {
        raw_node
            .details
            .push(DiffDetail::Diagnostic(Diagnostic::warning(
                format!("{format_prefix}_size_overflow"),
                format!("combined {format_label} size overflowed; fell back to raw comparison"),
            )));
        return Ok(raw_node);
    };

    let _mem_guard = match ctx.budget.reserve_memory(total_reserve) {
        Ok(guard) => guard,
        Err(_) => {
            raw_node
                .details
                .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    format!("{format_prefix}_memory_fallback"),
                    format!(
                        "insufficient managed memory for {format_label} parsing; fell back to raw comparison"
                    ),
                )));
            return Ok(raw_node);
        }
    };

    let left_bytes = match read_bounded(left, max_bin_bytes)? {
        Some(b) => b,
        None => {
            raw_node
                .details
                .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    format!("{format_prefix}_input_grew"),
                    format!(
                        "left {format_label} input exceeded size limit during read; fell back to raw comparison"
                    ),
                )));
            return Ok(raw_node);
        }
    };
    let right_bytes = match read_bounded(right, max_bin_bytes)? {
        Some(b) => b,
        None => {
            raw_node
                .details
                .push(DiffDetail::Diagnostic(Diagnostic::warning(
                    format!("{format_prefix}_input_grew"),
                    format!(
                        "right {format_label} input exceeded size limit during read; fell back to raw comparison"
                    ),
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
                    format!("malformed_{format_prefix}"),
                    format!("failed to parse left {format_label} binary: {err}"),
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
                    format!("malformed_{format_prefix}"),
                    format!("failed to parse right {format_label} binary: {err}"),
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

    let class_label = |is_64: bool| -> String {
        match format_prefix {
            "pe" => {
                if is_64 {
                    "PE64"
                } else {
                    "PE32"
                }
            }
            "macho" => {
                if is_64 {
                    "MachO64"
                } else {
                    "MachO32"
                }
            }
            _ => {
                if is_64 {
                    "ELF64"
                } else {
                    "ELF32"
                }
            }
        }
        .to_string()
    };

    // Header fields.
    let header_pairs = [
        (
            "class",
            class_label(left_obj.is_64()),
            class_label(right_obj.is_64()),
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
    let header_cat = format!("{format_prefix}.header");
    for (item, l, r) in header_pairs {
        if l != r {
            let detail = DiffDetail::StructuralChange {
                category: header_cat.clone(),
                item: item.to_string(),
                left: Some(l),
                right: Some(r),
            };
            if !emit(&mut node, detail)? {
                return Ok(node);
            }
        }
    }

    // Build ID note (GNU build ID on ELF, PDB/UUID where exposed by `object`).
    let left_bid = left_obj.build_id().ok().flatten().map(bytes_to_hex);
    let right_bid = right_obj.build_id().ok().flatten().map(bytes_to_hex);
    if left_bid != right_bid {
        let item = if format_prefix == "elf" {
            "gnu_build_id"
        } else {
            "build_id"
        };
        let detail = DiffDetail::StructuralChange {
            category: format!("{format_prefix}.note"),
            item: item.to_string(),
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

    let section_cat = format!("{format_prefix}.section");
    for key in all_sec_keys {
        let label = format_key(&key);
        match (left_secs.get(&key), right_secs.get(&key)) {
            (Some(l), None) => {
                let detail = DiffDetail::StructuralChange {
                    category: section_cat.clone(),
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
                    category: section_cat.clone(),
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
                        category: section_cat.clone(),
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
    let sym_cat = format!("{format_prefix}.symbol");
    if !compare_symbol_sets(
        &sym_cat,
        collect_symbols(left_obj.symbols()),
        collect_symbols(right_obj.symbols()),
        &mut node,
        &mut emit,
    )? {
        return Ok(node);
    }
    let dyn_sym_cat = format!("{format_prefix}.dynamic_symbol");
    if !compare_symbol_sets(
        &dyn_sym_cat,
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
    if !compare_imports(
        format_prefix,
        left_imports,
        right_imports,
        &mut node,
        &mut emit,
    )? {
        return Ok(node);
    }

    // Bounded DWARF compilation-unit metadata diffing (`gimli`).
    let left_dwarf = collect_dwarf_units(&left_obj, ctx, "left", &mut node.details);
    let right_dwarf = collect_dwarf_units(&right_obj, ctx, "right", &mut node.details);
    if (!left_dwarf.is_empty() || !right_dwarf.is_empty())
        && !compare_dwarf_units(format_prefix, left_dwarf, right_dwarf, &mut node, &mut emit)?
    {
        return Ok(node);
    }

    if structural_count > 0 {
        node.kind = DiffKind::StructureChanged;
    } else {
        node.kind = DiffKind::ContentChanged;
        node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
            "residual_raw_difference",
            format!("{format_label} parsed structures matched, but raw bytes differ"),
        )));
    }

    Ok(node)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DwarfUnitSummary {
    name: Option<String>,
    comp_dir: Option<String>,
    producer: Option<String>,
}

fn find_dwarf_section<'a>(obj: &'a ObjectFile<'a>, id: SectionId) -> &'a [u8] {
    let name = id.name();
    if let Some(sec) = obj.section_by_name(name) {
        if let Ok(data) = sec.data() {
            return data;
        }
    }
    // Mach-O prefixes DWARF section names with `__` instead of `.`.
    if let Some(stripped) = name.strip_prefix('.') {
        let macho_name = format!("__{stripped}");
        if let Some(sec) = obj.section_by_name(&macho_name) {
            if let Ok(data) = sec.data() {
                return data;
            }
        }
    }
    &[]
}

fn has_dwarf_sections(obj: &ObjectFile<'_>) -> bool {
    let has_info = obj.section_by_name(".debug_info").is_some()
        || obj.section_by_name("__debug_info").is_some();
    let has_abbrev = obj.section_by_name(".debug_abbrev").is_some()
        || obj.section_by_name("__debug_abbrev").is_some();
    has_info && has_abbrev
}

fn collect_dwarf_units(
    obj: &ObjectFile<'_>,
    ctx: &CompareContext,
    side: &str,
    diagnostics: &mut Vec<DiffDetail>,
) -> Vec<DwarfUnitSummary> {
    if !has_dwarf_sections(obj) {
        return Vec::new();
    }

    let endian = match obj.endianness() {
        Endianness::Little => RunTimeEndian::Little,
        Endianness::Big => RunTimeEndian::Big,
    };

    let dwarf = match Dwarf::load(
        |id| -> Result<EndianSlice<'_, RunTimeEndian>, gimli::Error> {
            Ok(EndianSlice::new(find_dwarf_section(obj, id), endian))
        },
    ) {
        Ok(d) => d,
        Err(err) => {
            diagnostics.push(DiffDetail::Diagnostic(Diagnostic::warning(
                "malformed_dwarf",
                format!("failed to load {side} DWARF sections: {err}"),
            )));
            return Vec::new();
        }
    };

    let mut units = Vec::new();
    let mut headers = dwarf.units();
    loop {
        if ctx.budget.check_deadline().is_err() {
            break;
        }
        if units.len() >= MAX_DWARF_UNITS {
            diagnostics.push(DiffDetail::Diagnostic(Diagnostic::info(
                "dwarf_units_truncated",
                format!("{side} DWARF compilation units exceeded cap of {MAX_DWARF_UNITS}"),
            )));
            break;
        }
        let header = match headers.next() {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(err) => {
                diagnostics.push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "malformed_dwarf",
                    format!("failed to read {side} DWARF unit header: {err}"),
                )));
                break;
            }
        };
        let unit = match dwarf.unit(header) {
            Ok(u) => u,
            Err(err) => {
                diagnostics.push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "malformed_dwarf",
                    format!("failed to parse {side} DWARF unit: {err}"),
                )));
                break;
            }
        };
        let mut entries = unit.entries();
        let root_opt = match entries.next_dfs() {
            Ok(pair) => pair.map(|(_, entry)| entry),
            Err(err) => {
                diagnostics.push(DiffDetail::Diagnostic(Diagnostic::warning(
                    "malformed_dwarf",
                    format!("failed to traverse {side} DWARF DIE: {err}"),
                )));
                break;
            }
        };
        let Some(root) = root_opt else {
            continue;
        };
        if root.tag() != gimli::DW_TAG_compile_unit {
            continue;
        }

        let mut summary = DwarfUnitSummary::default();
        for (attr_id, slot) in [
            (gimli::DW_AT_name, &mut summary.name),
            (gimli::DW_AT_comp_dir, &mut summary.comp_dir),
            (gimli::DW_AT_producer, &mut summary.producer),
        ] {
            if let Ok(Some(attr)) = root.attr_value(attr_id) {
                if let Ok(val) = dwarf.attr_string(&unit, attr) {
                    if let Ok(slice) = val.to_slice() {
                        *slot = Some(escape_bytes(&slice));
                    }
                }
            }
        }
        if summary.name.is_some() || summary.comp_dir.is_some() || summary.producer.is_some() {
            units.push(summary);
        }
    }

    units
}

fn compare_dwarf_units<F>(
    format_prefix: &str,
    left: Vec<DwarfUnitSummary>,
    right: Vec<DwarfUnitSummary>,
    node: &mut DiffNode,
    emit: &mut F,
) -> Result<bool, CompareError>
where
    F: FnMut(&mut DiffNode, DiffDetail) -> Result<bool, CompareError>,
{
    let category = format!("{format_prefix}.dwarf");
    let max_len = left.len().max(right.len());
    let mut emitted = 0usize;

    for idx in 0..max_len {
        let l = left.get(idx);
        let r = right.get(idx);
        if l == r {
            continue;
        }
        let fields = [
            (
                "name",
                l.and_then(|u| u.name.clone()),
                r.and_then(|u| u.name.clone()),
            ),
            (
                "comp_dir",
                l.and_then(|u| u.comp_dir.clone()),
                r.and_then(|u| u.comp_dir.clone()),
            ),
            (
                "producer",
                l.and_then(|u| u.producer.clone()),
                r.and_then(|u| u.producer.clone()),
            ),
        ];
        for (field, lv, rv) in fields {
            if lv == rv {
                continue;
            }
            if emitted >= MAX_DWARF_DIFFS {
                node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                    "dwarf_diffs_truncated",
                    format!("{category} differences exceeded cap of {MAX_DWARF_DIFFS}"),
                )));
                return Ok(true);
            }
            let detail = DiffDetail::StructuralChange {
                category: category.clone(),
                item: format!("cu[{idx}].{field}"),
                left: lv,
                right: rv,
            };
            if !emit(node, detail)? {
                return Ok(false);
            }
            emitted += 1;
        }
    }
    Ok(true)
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
    format_prefix: &str,
    left: Vec<String>,
    right: Vec<String>,
    node: &mut DiffNode,
    emit: &mut F,
) -> Result<bool, CompareError>
where
    F: FnMut(&mut DiffNode, DiffDetail) -> Result<bool, CompareError>,
{
    let category = format!("{format_prefix}.import");
    let mut emitted = 0usize;
    for item in &left {
        if right.binary_search(item).is_ok() {
            continue;
        }
        if emitted >= MAX_IMPORT_DIFFS {
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "import_diffs_truncated",
                format!("{category} differences exceeded cap of {MAX_IMPORT_DIFFS}"),
            )));
            return Ok(true);
        }
        if !emit(
            node,
            DiffDetail::StructuralChange {
                category: category.clone(),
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
                format!("{category} differences exceeded cap of {MAX_IMPORT_DIFFS}"),
            )));
            return Ok(true);
        }
        if !emit(
            node,
            DiffDetail::StructuralChange {
                category: category.clone(),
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
