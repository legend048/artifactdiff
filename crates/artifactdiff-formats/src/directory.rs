use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;

use artifactdiff_core::{
    escape_bytes, os_str_bytes, Artifact, ArtifactPath, ArtifactSource, Comparator, CompareContext,
    CompareError, Diagnostic, DiffDetail, DiffKind, DiffNode, FileKind, Format, PathSegment,
};

use crate::archive_util::{
    finalize_container_kind, make_renamed_node, match_exact_renames, prefix_subtree,
};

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
        let mut removed: Vec<(Vec<u8>, Artifact)> = Vec::new();
        let mut added: Vec<(Vec<u8>, Artifact)> = Vec::new();
        for name in all_names {
            if let Err(exceeded) = ctx.budget.check_deadline() {
                node.kind = DiffKind::Incomplete;
                node.details.push(DiffDetail::LimitExceeded(exceeded));
                return Ok(node);
            }

            match (left_entries.get(&name), right_entries.get(&name)) {
                (Some(left_item), None) => {
                    removed.push((name, left_item.clone()));
                }
                (None, Some(right_item)) => {
                    added.push((name, right_item.clone()));
                }
                (Some(left_item), Some(right_item)) => {
                    matched.push((name, left_item.clone(), right_item.clone()));
                }
                (None, None) => {}
            }
        }

        // Exact-hash rename detection for regular files sharing a byte size.
        if !removed.is_empty() && !added.is_empty() {
            let rem_sizes: BTreeSet<u64> = removed
                .iter()
                .filter(|(_, a)| a.meta.file_kind == FileKind::Regular)
                .filter_map(|(_, a)| a.meta.size)
                .collect();
            let add_sizes: BTreeSet<u64> = added
                .iter()
                .filter(|(_, a)| a.meta.file_kind == FileKind::Regular)
                .filter_map(|(_, a)| a.meta.size)
                .collect();
            let shared_sizes: BTreeSet<u64> = rem_sizes.intersection(&add_sizes).copied().collect();

            if !shared_sizes.is_empty() {
                let mut rem_hashed = Vec::new();
                let mut rem_unhashed = Vec::new();
                for (name, art) in removed {
                    if art.meta.file_kind == FileKind::Regular
                        && art.meta.size.is_some_and(|s| shared_sizes.contains(&s))
                    {
                        if let Some(hash) = hash_regular_file(&art, ctx) {
                            rem_hashed.push((name, hash));
                            continue;
                        }
                    }
                    rem_unhashed.push(name);
                }

                let mut add_hashed = Vec::new();
                let mut add_unhashed = Vec::new();
                for (name, art) in added {
                    if art.meta.file_kind == FileKind::Regular
                        && art.meta.size.is_some_and(|s| shared_sizes.contains(&s))
                    {
                        if let Some(hash) = hash_regular_file(&art, ctx) {
                            add_hashed.push((name, hash));
                            continue;
                        }
                    }
                    add_unhashed.push(name);
                }

                let (renames, rem_left, add_left) = match_exact_renames(rem_hashed, add_hashed);
                for (old_name, new_name) in renames {
                    let old_path = ArtifactPath {
                        segments: vec![PathSegment::new(old_name, 0)],
                    };
                    let new_path = ArtifactPath {
                        segments: vec![PathSegment::new(new_name, 0)],
                    };
                    node.children.push(make_renamed_node(&old_path, new_path));
                }
                for name in rem_unhashed.into_iter().chain(rem_left) {
                    node.children.push(DiffNode::new(
                        ArtifactPath {
                            segments: vec![PathSegment::new(name, 0)],
                        },
                        DiffKind::Removed,
                    ));
                }
                for name in add_unhashed.into_iter().chain(add_left) {
                    node.children.push(DiffNode::new(
                        ArtifactPath {
                            segments: vec![PathSegment::new(name, 0)],
                        },
                        DiffKind::Added,
                    ));
                }
            } else {
                for (name, _) in removed {
                    node.children.push(DiffNode::new(
                        ArtifactPath {
                            segments: vec![PathSegment::new(name, 0)],
                        },
                        DiffKind::Removed,
                    ));
                }
                for (name, _) in added {
                    node.children.push(DiffNode::new(
                        ArtifactPath {
                            segments: vec![PathSegment::new(name, 0)],
                        },
                        DiffKind::Added,
                    ));
                }
            }
        } else {
            for (name, _) in removed {
                node.children.push(DiffNode::new(
                    ArtifactPath {
                        segments: vec![PathSegment::new(name, 0)],
                    },
                    DiffKind::Removed,
                ));
            }
            for (name, _) in added {
                node.children.push(DiffNode::new(
                    ArtifactPath {
                        segments: vec![PathSegment::new(name, 0)],
                    },
                    DiffKind::Added,
                ));
            }
        }

        let results =
            ctx.scheduler
                .map_parallel(&ctx.budget, matched, |(name, left_item, right_item)| {
                    let name_escaped = escape_bytes(&name);
                    let seg = PathSegment::new(name, 0);
                    let mut child = ctx.compare_child_at(
                        &left_item,
                        &right_item,
                        ArtifactPath::root(),
                        &name_escaped,
                    )?;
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
        if ctx.is_entry_excluded(&escape_bytes(&name)) {
            continue;
        }
        let artifact = Artifact::from_path(&entry.path()).map_err(DirReadError::Io)?;
        map.insert(name, artifact);
    }

    Ok(map)
}

fn hash_regular_file(artifact: &Artifact, ctx: &CompareContext) -> Option<String> {
    if ctx.budget.check_deadline().is_err() {
        return None;
    }
    let mut reader = artifact.open_reader().ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        if ctx.budget.check_deadline().is_err() {
            return None;
        }
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                ctx.budget.record_bytes_read(n as u64);
                hasher.update(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(hasher.finalize().to_hex().to_string())
}
