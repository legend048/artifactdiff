use std::sync::Arc;

use artifactdiff_core::{
    Artifact, ArtifactPath, BudgetConfig, CompareOptions, ComparisonEngine, ComparisonStatus,
    DiffDetail, LineTag,
};
use artifactdiff_formats::default_registry;
use proptest::prelude::*;

fn make_engine() -> ComparisonEngine {
    ComparisonEngine::new(Arc::new(default_registry()))
}

fn compare_bytes(
    left: Vec<u8>,
    right: Vec<u8>,
    threads: usize,
) -> artifactdiff_core::ComparisonReport {
    let engine = make_engine();
    let l = Artifact::from_bytes(ArtifactPath::from_bytes(b"left"), left);
    let r = Artifact::from_bytes(ArtifactPath::from_bytes(b"right"), right);
    let opts = CompareOptions {
        threads,
        budget: BudgetConfig {
            max_depth: 4,
            max_entries: 128,
            max_expanded_bytes: 2 * 1024 * 1024,
            max_memory_bytes: 4 * 1024 * 1024,
            max_temp_bytes: 4 * 1024 * 1024,
            ..BudgetConfig::default()
        },
        ..CompareOptions::default()
    };
    engine.compare_artifacts(&l, &r, opts).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn identical_bytes_always_identical(data in prop::collection::vec(any::<u8>(), 0..512)) {
        let report = compare_bytes(data.clone(), data, 1);
        prop_assert_eq!(report.status, ComparisonStatus::Identical);
        prop_assert!(report.complete);
        prop_assert!(!report.has_differences);
    }

    #[test]
    fn different_bytes_never_reported_identical(
        a in prop::collection::vec(any::<u8>(), 0..256),
        b in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        prop_assume!(a != b);
        let report = compare_bytes(a, b, 1);
        prop_assert_ne!(report.status, ComparisonStatus::Identical);
    }

    #[test]
    fn text_diff_is_directional(
        left_lines in prop::collection::vec("[a-z0-9 ]{0,16}\n", 1..12),
        right_lines in prop::collection::vec("[a-z0-9 ]{0,16}\n", 1..12),
    ) {
        let a = left_lines.concat();
        let b = right_lines.concat();
        prop_assume!(a != b);

        let fwd = compare_bytes(a.as_bytes().to_vec(), b.as_bytes().to_vec(), 1);
        let rev = compare_bytes(b.as_bytes().to_vec(), a.as_bytes().to_vec(), 1);

        let mut fwd_del = Vec::new();
        let mut fwd_ins = Vec::new();
        for d in &fwd.root.details {
            if let DiffDetail::TextHunk { lines, .. } = d {
                for l in lines {
                    match l.tag {
                        LineTag::Delete => fwd_del.push(l.content.clone()),
                        LineTag::Insert => fwd_ins.push(l.content.clone()),
                        LineTag::Equal => {}
                    }
                }
            }
        }
        let mut rev_del = Vec::new();
        let mut rev_ins = Vec::new();
        for d in &rev.root.details {
            if let DiffDetail::TextHunk { lines, .. } = d {
                for l in lines {
                    match l.tag {
                        LineTag::Delete => rev_del.push(l.content.clone()),
                        LineTag::Insert => rev_ins.push(l.content.clone()),
                        LineTag::Equal => {}
                    }
                }
            }
        }
        fwd_del.sort();
        fwd_ins.sort();
        rev_del.sort();
        rev_ins.sort();
        prop_assert_eq!(fwd_del, rev_ins);
        prop_assert_eq!(fwd_ins, rev_del);
    }

    #[test]
    fn worker_count_determinism(
        a in prop::collection::vec(any::<u8>(), 0..256),
        b in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        let r1 = compare_bytes(a.clone(), b.clone(), 1);
        let r4 = compare_bytes(a, b, 4);
        let j1 = serde_json::to_string(&r1).unwrap();
        let j4 = serde_json::to_string(&r4).unwrap();
        prop_assert_eq!(j1, j4);
    }

    #[test]
    fn malformed_magic_prefixed_inputs_never_panic(
        prefix_idx in 0usize..12,
        tail_a in prop::collection::vec(any::<u8>(), 0..256),
        tail_b in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        let mut pe_prefix = vec![0u8; 68];
        pe_prefix[0..2].copy_from_slice(b"MZ");
        pe_prefix[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe_prefix[64..68].copy_from_slice(b"PE\0\0");

        let prefixes: [&[u8]; 12] = [
            b"\x7fELF",
            b"PK\x03\x04",
            b"\x1f\x8b\x08",
            b"!<arch>\n",
            b"ustar\0",
            b"BZh9",
            b"\xfd7zXZ\x00",
            b"\x28\xb5\x2f\xfd",
            b"\xcf\xfa\xed\xfe",
            pe_prefix.as_slice(),
            b"{\"k\":",
            b"[1,2,",
        ];
        let mut a = prefixes[prefix_idx].to_vec();
        let mut b = prefixes[prefix_idx].to_vec();
        a.extend_from_slice(&tail_a);
        b.extend_from_slice(&tail_b);
        let different = a != b;
        let report = compare_bytes(a, b, 1);
        if different {
            prop_assert_ne!(report.status, ComparisonStatus::Identical);
        } else {
            prop_assert_eq!(report.status, ComparisonStatus::Identical);
        }
    }
}
