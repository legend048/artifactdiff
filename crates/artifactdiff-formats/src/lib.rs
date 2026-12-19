//! Format comparators for ArtifactDiff (Milestones 1 through 4).

pub mod ar;
pub mod archive_util;
pub mod directory;
pub mod elf;
pub mod gzip;
pub mod raw;
pub mod tar;
pub mod text;
pub mod zip;

use std::sync::Arc;

use artifactdiff_core::ComparatorRegistry;

pub use ar::ArComparator;
pub use directory::DirectoryComparator;
pub use elf::ElfComparator;
pub use gzip::GzipComparator;
pub use raw::RawComparator;
pub use tar::TarComparator;
pub use text::TextComparator;
pub use zip::ZipComparator;

/// Build a [`ComparatorRegistry`] with all Milestone 1 through 4 comparators registered.
pub fn default_registry() -> ComparatorRegistry {
    let mut registry = ComparatorRegistry::new(Arc::new(RawComparator::new()));
    registry.register(Arc::new(ArComparator::new()));
    registry.register(Arc::new(DirectoryComparator::new()));
    registry.register(Arc::new(ElfComparator::new()));
    registry.register(Arc::new(GzipComparator::new()));
    registry.register(Arc::new(ZipComparator::new()));
    registry.register(Arc::new(TarComparator::new()));
    registry.register(Arc::new(TextComparator::new()));
    registry
}
