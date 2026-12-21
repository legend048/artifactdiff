use std::io::BufReader;

use artifactdiff_core::{
    spool_reader_bounded, Artifact, ArtifactPath, Comparator, CompareContext, CompareError,
    Diagnostic, DiffDetail, DiffKind, DiffNode, Format, PathSegment, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};

use crate::archive_util::prefix_subtree;
use crate::raw::RawComparator;

const BZIP2_PAYLOAD_NAME: &[u8] = b"<bzip2-payload>";

/// Recursive Bzip2 stream comparator built on pure-Rust `bzip2-rs`.
///
/// Streams decompression through `spool_reader_bounded`, skips deeper parsing
/// when decompressed BLAKE3 digests match, and preserves residual raw byte diffs.
#[derive(Debug, Default)]
pub struct Bzip2Comparator {
    raw: RawComparator,
}

impl Bzip2Comparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for Bzip2Comparator {
    fn name(&self) -> &'static str {
        "bzip2"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Bzip2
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

        let left_spool = match decompress_bzip2(left, ctx) {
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
                        "malformed_bzip2",
                        format!("failed to decompress left Bzip2 stream: {msg}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let right_spool = match decompress_bzip2(right, ctx) {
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
                        "malformed_bzip2",
                        format!("failed to decompress right Bzip2 stream: {msg}"),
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
                    "decompressed Bzip2 payloads are identical ({} bytes, blake3={}), but compressed streams differ",
                    left_spool.size, left_spool.blake3
                ),
            )));
            return Ok(node);
        }

        let payload_seg = PathSegment::new(BZIP2_PAYLOAD_NAME.to_vec(), 0);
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

fn decompress_bzip2(
    artifact: &Artifact,
    ctx: &CompareContext,
) -> Result<Result<artifactdiff_core::SpoolResult, artifactdiff_core::BudgetExceeded>, String> {
    let reader = artifact.open_reader().map_err(|e| e.to_string())?;
    let buffered = BufReader::new(reader);
    let mut decoder = bzip2_rs::DecoderReader::new(buffered);
    let display = artifact.path.display_escaped();
    spool_reader_bounded(
        &mut decoder,
        &display,
        &ctx.budget,
        DEFAULT_IN_MEMORY_SPOOL_LIMIT,
        true,
    )
    .map_err(|e| e.to_string())
}
