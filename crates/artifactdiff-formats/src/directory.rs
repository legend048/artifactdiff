use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use artifactdiff_core::{
    os_str_bytes, Artifact, ArtifactPath, ArtifactSource, Comparator, CompareContext, CompareError,
    Diagnostic, DiffDetail, DiffKind, DiffNode, Format, PathSegment,
};

use crate::archive_util::{finalize_container_kind, prefix_subtree};

/// Recursive filesystem directory comparator.
///
/// Never follows symlinks and never opens special files.
#[derive(Debug, Default)]
pub struct DirectoryComparator;

impl DirectoryComparator {
    pub fn new() -> Self {
        Self
    }
}

impl Comparator for DirectoryComparator {
    fn name(&self) -> &'static str {
        "directory"
    }

    fn supports(&self, format: Format) -> bool {
        format == Format::Directory
    }

    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError> {
        let (ArtifactSource::File(left_dir), ArtifactSource::File(right_dir)) =
            (&left.source, &right.source)
        else {
            return Err(CompareError::InvalidInput(
                "directory artifact must be backed by a filesystem path".to_string(),
            ));
        };

        let mut node = DiffNode::new(ArtifactPath::root(), DiffKind::Identical);

        let left_entries = match read_dir_map(left_dir, ctx) {
            Ok(map) => map,
            Err(DirReadError::Budget(exceeded)) => {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }
            Err(DirReadError::Io(err)) => {
                node.kind = DiffKind::Incomplete;
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "directory_read_error",
                        err.to_string(),
                    )));
                return Ok(node);
            }
        };

        let right_entries = match read_dir_map(right_dir, ctx) {
            Ok(map) => map,
            Err(DirReadError::Budget(exceeded)) => {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }
            Err(DirReadError::Io(err)) => {
                node.kind = DiffKind::Incomplete;
                node.details
                    .push(DiffDetail::Diagnostic(Diagnostic::warning(
                        "directory_read_error",
                        err.to_string(),
                    )));
                return Ok(node);
            }
        };

        let mut all_names: Vec<Vec<u8>> = left_entries
            .keys()
            .chain(right_entries.keys())
            .cloned()
            .collect();
        all_names.sort();
        all_names.dedup();

        let mut matched: Vec<(Vec<u8>, Artifact, Artifact)> = Vec::new();
        for name in all_names {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }

            let entry_path = ArtifactPath {
                segments: vec![PathSegment::new(name.clone(), 0)],
            };
            match (left_entries.get(&name), right_entries.get(&name)) {
                (Some(_), None) => {
                    node.children
                        .push(DiffNode::new(entry_path, DiffKind::Removed));
                }
                (None, Some(_)) => {
                    node.children
                        .push(DiffNode::new(entry_path, DiffKind::Added));
                }
                (Some(left_item), Some(right_item)) => {
                    matched.push((name, left_item.clone(), right_item.clone()));
                }
                (None, None) => {}
            }
        }

        let results =
            ctx.scheduler
                .map_parallel(&ctx.budget, matched, |(name, left_item, right_item)| {
                    let seg = PathSegment::new(name, 0);
                    let mut child =
                        ctx.compare_child(&left_item, &right_item, ArtifactPath::root())?;
                    if child.kind != DiffKind::Identical {
                        prefix_subtree(&mut child, &seg);
                        Ok(Some(child))
                    } else {
                        Ok(None)
                    }
                })?;
        for child in results.into_iter().flatten() {
            node.children.push(child);
        }

        node.kind = finalize_container_kind(&node, false);
        Ok(node)
    }
}

enum DirReadError {
    Budget(artifactdiff_core::BudgetExceeded),
    Io(CompareError),
}

fn read_dir_map(
    dir: &Path,
    ctx: &CompareContext,
) -> Result<BTreeMap<Vec<u8>, Artifact>, DirReadError> {
    let display = dir.to_string_lossy().into_owned();
    let iter = fs::read_dir(dir).map_err(|e| DirReadError::Io(CompareError::io(&display, e)))?;
    let mut map = BTreeMap::new();

    for entry_res in iter {
        if let Err(exceeded) = ctx.budget.check_deadline() {
            return Err(DirReadError::Budget(exceeded));
        }
        if let Err(exceeded) = ctx.budget.record_entries(1) {
            return Err(DirReadError::Budget(exceeded));
        }
        let entry = entry_res.map_err(|e| DirReadError::Io(CompareError::io(&display, e)))?;
        let name = os_str_bytes(&entry.file_name()).to_vec();
        let artifact = Artifact::from_path(&entry.path()).map_err(DirReadError::Io)?;
        map.insert(name, artifact);
    }

    Ok(map)
}
