use std::sync::Arc;

use crate::artifact::{Artifact, Format};
use crate::difference::DiffNode;
use crate::engine::CompareContext;
use crate::error::CompareError;

/// Format comparator contract implemented by format crates.
///
/// Comparators emit structured observations; the engine owns recursion,
/// completeness tracking, and canonical ordering.
pub trait Comparator: Send + Sync {
    fn name(&self) -> &'static str;
    /// Comparator version included in persistent cache keys for invalidation.
    fn version(&self) -> u32 {
        1
    }
    fn supports(&self, format: Format) -> bool;
    fn compare(
        &self,
        left: &Artifact,
        right: &Artifact,
        ctx: &CompareContext,
    ) -> Result<DiffNode, CompareError>;
}

/// Registry holding specialized comparators plus a mandatory raw fallback.
pub struct ComparatorRegistry {
    comparators: Vec<Arc<dyn Comparator>>,
    raw_fallback: Arc<dyn Comparator>,
}

impl std::fmt::Debug for ComparatorRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&'static str> = self.comparators.iter().map(|c| c.name()).collect();
        f.debug_struct("ComparatorRegistry")
            .field("comparators", &names)
            .field("raw_fallback", &self.raw_fallback.name())
            .finish()
    }
}

impl ComparatorRegistry {
    pub fn new(raw_fallback: Arc<dyn Comparator>) -> Self {
        Self {
            comparators: Vec::new(),
            raw_fallback,
        }
    }

    pub fn register(&mut self, comparator: Arc<dyn Comparator>) {
        self.comparators.push(comparator);
    }

    /// Return the mandatory raw comparator used for fallbacks and `--shallow`.
    pub fn raw_fallback(&self) -> Arc<dyn Comparator> {
        Arc::clone(&self.raw_fallback)
    }

    /// Select the first comparator supporting both formats, else raw fallback.
    pub fn select(&self, left: Format, right: Format) -> Arc<dyn Comparator> {
        if left == right {
            for comp in &self.comparators {
                if comp.supports(left) {
                    return Arc::clone(comp);
                }
            }
        }
        Arc::clone(&self.raw_fallback)
    }
}
