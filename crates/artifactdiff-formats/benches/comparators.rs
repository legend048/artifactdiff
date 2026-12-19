use std::io::Cursor;
use std::sync::Arc;

use artifactdiff_core::{
    detect_format_from_sample, spool_reader_bounded, Artifact, ArtifactPath, BudgetConfig,
    BudgetTracker, CompareOptions, ComparisonEngine, DEFAULT_IN_MEMORY_SPOOL_LIMIT,
};
use artifactdiff_formats::default_registry;
use criterion::{black_box, criterion_group, criterion_main, Criterion};

fn bench_raw_1m(c: &mut Criterion) {
    let engine = ComparisonEngine::new(Arc::new(default_registry()));
    let size = 1024 * 1024;
    let base = vec![0x5au8; size];
    let mut early = base.clone();
    early[16] = 0xa5;
    let mut late = base.clone();
    late[size - 16] = 0xa5;

    let a = Artifact::from_bytes(ArtifactPath::from_bytes(b"a.bin"), base.clone());
    let b_same = Artifact::from_bytes(ArtifactPath::from_bytes(b"b.bin"), base);
    let b_early = Artifact::from_bytes(ArtifactPath::from_bytes(b"b.bin"), early);
    let b_late = Artifact::from_bytes(ArtifactPath::from_bytes(b"b.bin"), late);

    let opts = CompareOptions {
        shallow: true,
        threads: 1,
        ..CompareOptions::default()
    };

    c.bench_function("raw_identical_1m", |b| {
        b.iter(|| {
            let report = engine
                .compare_artifacts(black_box(&a), black_box(&b_same), opts.clone())
                .unwrap();
            black_box(report.status)
        });
    });

    c.bench_function("raw_diff_1m_early", |b| {
        b.iter(|| {
            let report = engine
                .compare_artifacts(black_box(&a), black_box(&b_early), opts.clone())
                .unwrap();
            black_box(report.status)
        });
    });

    c.bench_function("raw_diff_1m_late", |b| {
        b.iter(|| {
            let report = engine
                .compare_artifacts(black_box(&a), black_box(&b_late), opts.clone())
                .unwrap();
            black_box(report.status)
        });
    });
}

fn bench_text_500_lines(c: &mut Criterion) {
    let engine = ComparisonEngine::new(Arc::new(default_registry()));
    let left_lines: Vec<String> = (0..500)
        .map(|i| format!("record {i:04} value alpha\n"))
        .collect();
    let mut right_lines = left_lines.clone();
    for i in (0..500).step_by(50) {
        right_lines[i] = format!("record {i:04} value BETA\n");
    }
    let a = Artifact::from_bytes(
        ArtifactPath::from_bytes(b"a.txt"),
        left_lines.concat().into_bytes(),
    );
    let b = Artifact::from_bytes(
        ArtifactPath::from_bytes(b"b.txt"),
        right_lines.concat().into_bytes(),
    );
    let opts = CompareOptions {
        threads: 1,
        ..CompareOptions::default()
    };

    c.bench_function("text_diff_500_lines", |bencher| {
        bencher.iter(|| {
            let report = engine
                .compare_artifacts(black_box(&a), black_box(&b), opts.clone())
                .unwrap();
            black_box(report.status)
        });
    });
}

fn bench_format_detection(c: &mut Criterion) {
    let mut tar_hdr = [0u8; 512];
    tar_hdr[0..5].copy_from_slice(b"hello");
    tar_hdr[257..263].copy_from_slice(b"ustar\0");
    tar_hdr[263..265].copy_from_slice(b"00");
    tar_hdr[148..156].fill(b' ');
    let sum: u64 = tar_hdr.iter().map(|&b| u64::from(b)).sum();
    tar_hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());

    let samples: [&[u8]; 6] = [
        b"\x7fELF\x02\x01\x01\x00",
        b"PK\x03\x04\x14\x00\x00\x00",
        b"\x1f\x8b\x08\x00\x00\x00\x00\x00",
        &tar_hdr,
        b"plain utf-8 text sample\n",
        b"\x00\x01\x02\xff\xfe",
    ];

    c.bench_function("format_detect_sample", |bencher| {
        bencher.iter(|| {
            for sample in &samples {
                black_box(detect_format_from_sample(black_box(sample)));
            }
        });
    });
}

fn bench_spool_64k(c: &mut Criterion) {
    let payload = vec![0x33u8; 64 * 1024];
    c.bench_function("spool_64k_in_memory", |bencher| {
        bencher.iter(|| {
            let budget = BudgetTracker::new(BudgetConfig::default());
            let mut cursor = Cursor::new(payload.as_slice());
            let res = spool_reader_bounded(
                &mut cursor,
                "bench",
                &budget,
                DEFAULT_IN_MEMORY_SPOOL_LIMIT,
                true,
            )
            .unwrap()
            .unwrap();
            black_box(res.blake3)
        });
    });
}

criterion_group!(
    benches,
    bench_raw_1m,
    bench_text_500_lines,
    bench_format_detection,
    bench_spool_64k
);
criterion_main!(benches);
