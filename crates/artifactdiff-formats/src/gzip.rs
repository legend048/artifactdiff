use artifactdiff_core::{
    escape_bytes, spool_reader_bounded, Artifact, ArtifactPath, Comparator, CompareContext,
    CompareError, Diagnostic, DiffDetail, DiffKind, DiffNode, Format, PathSegment,
    DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};
use flate2::read::GzDecoder;

use crate::archive_util::{compare_metadata_field, prefix_subtree};
use crate::raw::RawComparator;

const GZIP_PAYLOAD_NAME: &[u8] = b"<gzip-payload>";

/// Recursive gzip stream comparator.
///
/// Compares gzip headers, streams decompression through bounded spooling,
/// skips deeper parsing when decompressed BLAKE3 digests match, and preserves
/// residual raw byte-level differences.
#[derive(Debug, Default)]
pub struct GzipComparator {
    raw: RawComparator,
}

impl GzipComparator {
    pub fn new() -> Self {
        Self {
            raw: RawComparator::new(),
        }
    }
}

impl Comparator for GzipComparator {
    fn name(&self) -> &'static str {
        "gzip"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Gzip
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

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::ContentChanged);
        if raw_node.kind == DiffKind::Incomplete {
            node.kind = DiffKind::Incomplete;
            node.details.extend(raw_node.details);
            return Ok(node);
        }

        let left_reader = left.open_reader()?;
        let right_reader = right.open_reader()?;
        let mut left_dec = GzDecoder::new(left_reader);
        let mut right_dec = GzDecoder::new(right_reader);

        compare_gzip_headers(&left_dec, &right_dec, &mut node.details);

        let left_spool = match spool_reader_bounded(
            &mut left_dec,
            &left.path.display_escaped(),
            &ctx.budget,
            DEFAULT_IN_MEMORY_SPOOL_LIMIT,
            true,
        ) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(err) => {
                node.kind = DiffKind::Incomplete;
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_gzip",
                        format!("failed to decompress left gzip stream: {err}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        let right_spool = match spool_reader_bounded(
            &mut right_dec,
            &right.path.display_escaped(),
            &ctx.budget,
            DEFAULT_IN_MEMORY_SPOOL_LIMIT,
            true,
        ) {
            Ok(Ok(res)) => res,
            Ok(Err(exceeded)) => {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
            Err(err) => {
                node.kind = DiffKind::Incomplete;
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "malformed_gzip",
                        format!("failed to decompress right gzip stream: {err}"),
                    )));
                node.details.extend(raw_node.details);
                return Ok(node);
            }
        };

        // Always keep residual raw byte summary on the container node.
        node.details.extend(raw_node.details);

        if left_spool.blake3 == right_spool.blake3 {
            // Identical decompressed content: skip deeper parsing!
            let has_header_diff = node
                .details
                .iter()
                .any(|d| matches!(d, DiffDetail::MetadataChange { .. }));
            node.kind = if has_header_diff {
                DiffKind::MetadataChanged
            } else {
                DiffKind::ContentChanged
            };
            node.details.push(DiffDetail::Diagnostic(Diagnostic::info(
                "identical_decompressed_content",
                format!(
                    "decompressed gzip payloads are identical ({} bytes, blake3={}), but compressed streams differ",
                    left_spool.size, left_spool.blake3
                ),
            )));
            return Ok(node);
        }

        let payload_seg = PathSegment::new(GZIP_PAYLOAD_NAME.to_vec(), 0);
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

fn compare_gzip_headers<L: std::io::Read, R: std::io::Read>(
    left: &GzDecoder<L>,
    right: &GzDecoder<R>,
    details: &mut Vec<DiffDetail>,
) {
    let lh = left.header();
    let rh = right.header();

    let l_name = lh
        .and_then(|h| h.filename())
        .map(escape_bytes)
        .unwrap_or_default();
    let r_name = rh
        .and_then(|h| h.filename())
        .map(escape_bytes)
        .unwrap_or_default();
    compare_metadata_field(details, "gzip.filename", l_name, r_name);

    let l_mtime = lh.map(|h| h.mtime().to_string()).unwrap_or_default();
    let r_mtime = rh.map(|h| h.mtime().to_string()).unwrap_or_default();
    compare_metadata_field(details, "gzip.mtime", l_mtime, r_mtime);

    let l_os = lh
        .map(|h| h.operating_system().to_string())
        .unwrap_or_default();
    let r_os = rh
        .map(|h| h.operating_system().to_string())
        .unwrap_or_default();
    compare_metadata_field(details, "gzip.os", l_os, r_os);

    let l_comment = lh
        .and_then(|h| h.comment())
        .map(escape_bytes)
        .unwrap_or_default();
    let r_comment = rh
        .and_then(|h| h.comment())
        .map(escape_bytes)
        .unwrap_or_default();
    compare_metadata_field(details, "gzip.comment", l_comment, r_comment);
}
