//! Format comparators for ArtifactDiff (v0.3).

pub mod ar;
pub mod archive_util;
pub mod bzip2;
pub mod directory;
pub mod elf;
pub mod gzip;
pub mod json;
pub mod raw;
pub mod tar;
pub mod text;
pub mod xz;
pub mod zip;
pub mod zstd;

use std::sync::Arc;

use artifactdiff_core::ComparatorRegistry;

pub use ar::ArComparator;
pub use bzip2::Bzip2Comparator;
pub use directory::DirectoryComparator;
pub use elf::{ElfComparator, MachOComparator, PeComparator};
pub use gzip::GzipComparator;
pub use json::JsonComparator;
pub use raw::RawComparator;
pub use tar::TarComparator;
pub use text::TextComparator;
pub use xz::XzComparator;
pub use zip::ZipComparator;
pub use zstd::ZstdComparator;

/// Build a [`ComparatorRegistry`] with all supported v0.3 comparators registered.
pub fn default_registry() -> ComparatorRegistry {
    let mut registry = ComparatorRegistry::new(Arc::new(RawComparator::new()));
    registry.register(Arc::new(ArComparator::new()));
    registry.register(Arc::new(DirectoryComparator::new()));
    registry.register(Arc::new(ElfComparator::new()));
    registry.register(Arc::new(PeComparator::new()));
    registry.register(Arc::new(MachOComparator::new()));
    registry.register(Arc::new(Bzip2Comparator::new()));
    registry.register(Arc::new(GzipComparator::new()));
    registry.register(Arc::new(XzComparator::new()));
    registry.register(Arc::new(ZstdComparator::new()));
    registry.register(Arc::new(ZipComparator::new()));
    registry.register(Arc::new(TarComparator::new()));
    registry.register(Arc::new(TextComparator::new()));
    registry
}
