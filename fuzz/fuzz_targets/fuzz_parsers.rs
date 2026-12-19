#![no_main]

use std::sync::Arc;

use artifactdiff_core::{
    Artifact, ArtifactPath, BudgetConfig, CompareOptions, ComparisonEngine, ComparisonStatus,
};
use artifactdiff_formats::default_registry;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mid = data.len() / 2;
    let left_bytes = data[..mid].to_vec();
    let right_bytes = data[mid..].to_vec();
    let different = left_bytes != right_bytes;

    let engine = ComparisonEngine::new(Arc::new(default_registry()));
    let left = Artifact::from_bytes(ArtifactPath::from_bytes(b"fuzz_left"), left_bytes);
    let right = Artifact::from_bytes(ArtifactPath::from_bytes(b"fuzz_right"), right_bytes);
    let options = CompareOptions {
        threads: 1,
        budget: BudgetConfig {
            max_depth: 3,
            max_entries: 64,
            max_expanded_bytes: 512 * 1024,
            max_memory_bytes: 2 * 1024 * 1024,
            max_temp_bytes: 2 * 1024 * 1024,
            ..BudgetConfig::default()
        },
        ..CompareOptions::default()
    };

    if let Ok(report) = engine.compare_artifacts(&left, &right, options) {
        if different {
            assert_ne!(report.status, ComparisonStatus::Identical);
        }
    }
});
