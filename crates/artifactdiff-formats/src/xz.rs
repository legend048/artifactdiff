use std::io::BufReader;

use artifactdiff_core::{
    Artifact, ArtifactPath, BoundedSpoolWriter, Comparator, CompareContext, CompareError,
    Diagnostic, DiffDetail, DiffKind, DiffNode, Format, PathSegment, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};

use crate::archive_util::prefix_subtree;
use crate::raw::RawComparator;

const XZ_PAYLOAD_NAME: &[u8] = b"<xz-payload>";

/// Recursive XZ stream comparator built on pure-Rust `lzma-rs`.
///
/// Streams decompression through [`BoundedSpoolWriter`], skips deeper parsing
/// when decompressed BLAKE3 digests match, and preserves residual raw byte diffs.
#[derive(Debug, Default)]
pub struct XzComparator {
    raw: RawComparator,
}

impl XzComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for XzComparator {
    fn name(&self) -> &'static str {
        "xz"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Xz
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

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);

        let left_spool = match decompress_xz(left, ctx) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(msg) => {
                node.kind = DiffKind::Incomplete;
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_xz",
                        format!("failed to decompress left XZ stream: {msg}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let right_spool = match decompress_xz(right, ctx) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(msg) => {
                node.kind = DiffKind::Incomplete;
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_xz",
                        format!("failed to decompress right XZ stream: {msg}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        node.details.extend(raw_node.details);

        if left_spool.blake3 == right_spool.blake3 {
            node.kind = DiffKind::ContentChanged;
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "identical_decompressed_content",
                format!(
                    "decompressed XZ payloads are identical ({} bytes, blake3={}), but compressed streams differ",
                    left_spool.size, left_spool.blake3
                ),
            )));
            return Ok(node);
        }

        let payload_seg = PathSegment::new(XZ_PAYLOAD_NAME.to_vec(), 0);
        let left_inner = Artifact::from_spooled(
            ArtifactPath {
                segments: vec![payload_seg.clone()],
            },
            left_spool.data,
        )?;
        let right_inner = Artifact::from_spooled(
            ArtifactPath {
                segments: vec![payload_seg.clone()],
            },
            right_spool.data,
        )?;

        let mut child = ctx.compare_child_with_digests(
            &left_inner,
            &right_inner,
            ArtifactPath::root(),
            &left_spool.blake3,
            &right_spool.blake3,
        )?;
        if child.kind == DiffKind::Incomplete {
            node.kind = DiffKind::Incomplete;
        }
        prefix_subtree(&mut child, &payload_seg);
        if child.kind != DiffKind::Identical {
            node.children.push(child);
        }

        Ok(node)
    }
}

fn decompress_xz(
    artifact: &Artifact,
    ctx: &CompareContext,
) -> Result<Result<artifactdiff_core::SpoolResult, artifactdiff_core::BudgetExceeded>, String> {
    let reader = artifact.open_reader().map_err(|e| e.to_string())?;
    let mut buffered = BufReader::new(reader);
    let display = artifact.path.display_escaped();
    let mut writer =
        match BoundedSpoolWriter::new(&display, &ctx.budget, DEFAULT_IN_MEMORY_SPOOL_LIMIT, true) {
            Ok(w) => w,
            Err(exceeded) => return Ok(Err(exceeded)),
        };

    if let Err(err) = lzma_rs::xz_decompress(&mut buffered, &mut writer) {
        if let Some(exceeded) = writer.take_budget_exceeded() {
            return Ok(Err(exceeded));
        }
        return Err(err.to_string());
    }

    writer.finish().map_err(|e| e.to_string())
}
