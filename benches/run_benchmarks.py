#!/usr/bin/env python3
"""Reproducible end-to-end benchmark harness for ArtifactDiff.

Generates deterministic fixtures on demand in a temporary directory, runs
repeated CLI trials (default: 5), and emits JSON + Markdown summary metrics.
Does not modify or commit large fixtures.
"""

import argparse
import gzip
import io
import json
import os
import platform
import statistics
import subprocess
import sys
import tarfile
import tempfile
import time
import zipfile
from pathlib import Path


def make_tar(path: Path, entry_count: int, modify_every: int | None, variant: str) -> None:
    with tarfile.open(path, "w") as tf:
        for i in range(entry_count):
            lines = [f"entry {i} line {j}\n" for j in range(60)]
            if variant == "b" and modify_every and i % modify_every == 0:
                lines[30] = f"entry {i} CHANGED line 30\n"
            data = "".join(lines).encode("utf-8")
            info = tarfile.TarInfo(name=f"file_{i:04d}.txt")
            info.size = len(data)
            info.mode = 0o644
            info.mtime = 0
            tf.addfile(info, io.BytesIO(data))


def make_zip(path: Path, entry_count: int, modify_every: int | None, variant: str) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for i in range(entry_count):
            lines = [f"entry {i} line {j}\n" for j in range(40)]
            if variant == "b" and modify_every and i % modify_every == 0:
                lines[20] = f"entry {i} CHANGED line 20\n"
            data = "".join(lines).encode("utf-8")
            zi = zipfile.ZipInfo(filename=f"file_{i:04d}.txt", date_time=(2025, 1, 1, 0, 0, 0))
            zi.compress_type = zipfile.ZIP_DEFLATED
            zf.writestr(zi, data)


def make_nested_targz(path: Path, entry_count: int, variant: str) -> None:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w") as tf:
        for i in range(entry_count):
            payload = (f"member {i} stable payload\n" * 100).encode("utf-8")
            if variant == "b" and i == entry_count - 1:
                payload = payload + b"modified leaf\n"
            info = tarfile.TarInfo(name=f"pkg/item_{i:03d}.txt")
            info.size = len(payload)
            info.mode = 0o644
            info.mtime = 0
            tf.addfile(info, io.BytesIO(payload))
    with open(path, "wb") as f:
        with gzip.GzipFile(filename="nested.tar", mode="wb", fileobj=f, mtime=0) as gz:
            gz.write(raw.getvalue())


def run_trial(binary: str, left: Path, right: Path, extra_args: list[str], report_path: Path) -> dict:
    cmd = [binary, str(left), str(right), "--stats", "--json", str(report_path), *extra_args]
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
    wall_ms = (time.perf_counter() - t0) * 1000.0
    report = json.loads(report_path.read_text(encoding="utf-8"))
    stats = report.get("stats", {})
    return {
        "exit_code": proc.returncode,
        "complete": report.get("complete"),
        "wall_ms": wall_ms,
        "elapsed_ms": stats.get("elapsed_ms", 0),
        "bytes_read": stats.get("bytes_read", 0),
        "expanded_bytes": stats.get("expanded_bytes", 0),
        "peak_memory_bytes": stats.get("peak_memory_bytes", 0),
        "peak_temp_bytes": stats.get("peak_temp_bytes", 0),
        "cache_hits": stats.get("cache_hits", 0),
        "peak_queued_tasks": stats.get("peak_queued_tasks", 0),
    }


def summarize(name: str, trials: list[dict]) -> dict:
    walls = [t["wall_ms"] for t in trials]
    last = trials[-1]
    return {
        "workload": name,
        "trials": len(trials),
        "median_wall_ms": round(statistics.median(walls), 2),
        "min_wall_ms": round(min(walls), 2),
        "max_wall_ms": round(max(walls), 2),
        "exit_code": last["exit_code"],
        "complete": last["complete"],
        "bytes_read": last["bytes_read"],
        "expanded_bytes": last["expanded_bytes"],
        "peak_memory_bytes": last["peak_memory_bytes"],
        "peak_temp_bytes": last["peak_temp_bytes"],
        "cache_hits": last["cache_hits"],
        "peak_queued_tasks": last["peak_queued_tasks"],
    }


def run_diffoscope_trial(
    diffoscope: str, left: Path, right: Path, report_path: Path, timeout: float
) -> dict:
    cmd = [diffoscope, "--json", str(report_path), str(left), str(right)]
    t0 = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=timeout,
            check=False,
        )
        return {
            "exit_code": proc.returncode,
            "wall_ms": (time.perf_counter() - t0) * 1000.0,
            "timed_out": False,
        }
    except subprocess.TimeoutExpired:
        return {
            "exit_code": None,
            "wall_ms": timeout * 1000.0,
            "timed_out": True,
        }


def get_diffoscope_version(diffoscope: str) -> str:
    proc = subprocess.run(
        [diffoscope, "--version"],
        capture_output=True,
        text=True,
        check=False,
    )
    out = (proc.stdout or proc.stderr).strip()
    return out.splitlines()[0] if out else "unknown"


def main() -> int:
    parser = argparse.ArgumentParser(description="Run ArtifactDiff end-to-end benchmarks.")
    parser.add_argument(
        "--bin",
        default=str(Path(__file__).resolve().parent.parent / "target" / "release" / ("artifactdiff.exe" if os.name == "nt" else "artifactdiff")),
        help="Path to artifactdiff release binary.",
    )
    parser.add_argument(
        "--diffoscope",
        help="Optional path to a pinned diffoscope binary for head-to-head comparison.",
    )
    parser.add_argument("--trials", type=int, default=5, help="Trials per workload.")
    parser.add_argument(
        "--timeout",
        type=float,
        default=30.0,
        help="Per-trial timeout in seconds for Diffoscope runs (default: 30).",
    )
    parser.add_argument("--json-out", help="Optional path to write raw JSON results.")
    args = parser.parse_args()

    binary = args.bin
    if not Path(binary).exists():
        print(f"error: binary not found at {binary}", file=sys.stderr)
        return 2
    if args.diffoscope and not Path(args.diffoscope).exists():
        print(f"error: diffoscope not found at {args.diffoscope}", file=sys.stderr)
        return 2

    diffoscope_version = get_diffoscope_version(args.diffoscope) if args.diffoscope else None
    results = []
    comparisons = []
    with tempfile.TemporaryDirectory(prefix="artifactdiff_bench_") as td:
        base = Path(td)
        report_path = base / "report.json"

        # 64 MiB raw files (identical, early diff, late diff).
        size_64m = 64 * 1024 * 1024
        chunk = (b"\x00\x01\x02\x03\x04\x05\x06\x07" * (1024 * 128))  # 1 MiB
        f_id_a = base / "id_a.bin"
        f_id_b = base / "id_b.bin"
        f_early_b = base / "early_b.bin"
        f_late_b = base / "late_b.bin"
        for p in (f_id_a, f_id_b, f_early_b, f_late_b):
            with open(p, "wb") as f:
                for _ in range(size_64m // len(chunk)):
                    f.write(chunk)
        with open(f_early_b, "r+b") as f:
            f.seek(16)
            f.write(b"\xff")
        with open(f_late_b, "r+b") as f:
            f.seek(size_64m - 16)
            f.write(b"\xff")

        # 1,000-entry TAR & ZIP fixtures.
        tar_a, tar_b = base / "t_a.tar", base / "t_b.tar"
        make_tar(tar_a, 1000, None, "a")
        make_tar(tar_b, 1000, 5, "b")

        zip_a, zip_b = base / "z_a.zip", base / "z_b.zip"
        make_zip(zip_a, 1000, None, "a")
        make_zip(zip_b, 1000, 10, "b")

        # Nested .tar.gz pruning fixture (100 members, 1 changed leaf).
        tgz_a, tgz_b = base / "n_a.tar.gz", base / "n_b.tar.gz"
        make_nested_targz(tgz_a, 100, "a")
        make_nested_targz(tgz_b, 100, "b")

        # Compressible gzip fixture for expanded-byte limit test.
        gz_a, gz_b = base / "bomb_a.gz", base / "bomb_b.gz"
        with open(gz_a, "wb") as f:
            f.write(gzip.compress(b"A" * (4 * 1024 * 1024)))
        with open(gz_b, "wb") as f:
            f.write(gzip.compress(b"B" * (4 * 1024 * 1024)))

        workloads = [
            ("identical_64m", f_id_a, f_id_b, ["--threads", "1"]),
            ("changed_64m_early", f_id_a, f_early_b, ["--threads", "1"]),
            ("changed_64m_late", f_id_a, f_late_b, ["--threads", "1"]),
            ("tar_1000_t1", tar_a, tar_b, ["--threads", "1"]),
            ("tar_1000_t2", tar_a, tar_b, ["--threads", "2"]),
            ("tar_1000_t4", tar_a, tar_b, ["--threads", "4"]),
            ("tar_1000_t8", tar_a, tar_b, ["--threads", "8"]),
            ("zip_1000_t1", zip_a, zip_b, ["--threads", "1"]),
            ("zip_1000_t4", zip_a, zip_b, ["--threads", "4"]),
            ("zip_1000_t8", zip_a, zip_b, ["--threads", "8"]),
            ("nested_targz_pruning", tgz_a, tgz_b, ["--threads", "4"]),
            ("limit_gzip_1m", gz_a, gz_b, ["--max-expanded-size", "1MiB"]),
        ]

        for name, left, right, extra in workloads:
            trials = [run_trial(binary, left, right, extra, report_path) for _ in range(args.trials)]
            summary = summarize(name, trials)
            results.append(summary)

        if args.diffoscope:
            ds_report_path = base / "diffoscope_report.json"
            shared_workloads = [
                ("identical_64m", f_id_a, f_id_b),
                ("changed_64m_early", f_id_a, f_early_b),
                ("changed_64m_late", f_id_a, f_late_b),
                ("tar_1000_t8", tar_a, tar_b),
                ("zip_1000_t8", zip_a, zip_b),
                ("nested_targz_pruning", tgz_a, tgz_b),
            ]
            by_name = {r["workload"]: r for r in results}
            for name, left, right in shared_workloads:
                ds_trials = [
                    run_diffoscope_trial(
                        args.diffoscope, left, right, ds_report_path, args.timeout
                    )
                    for _ in range(args.trials)
                ]
                timed_out = any(t["timed_out"] for t in ds_trials)
                ad_median = by_name[name]["median_wall_ms"]
                if timed_out:
                    comparisons.append(
                        {
                            "workload": name,
                            "artifactdiff_median_ms": ad_median,
                            "diffoscope_median_ms": None,
                            "diffoscope_exit_code": "timeout",
                            "speedup_ratio": None,
                            "timeout_ms": round(args.timeout * 1000.0),
                        }
                    )
                else:
                    ds_median = round(statistics.median([t["wall_ms"] for t in ds_trials]), 2)
                    ratio = round(ds_median / ad_median, 2) if ad_median > 0 else None
                    comparisons.append(
                        {
                            "workload": name,
                            "artifactdiff_median_ms": ad_median,
                            "diffoscope_median_ms": ds_median,
                            "diffoscope_exit_code": ds_trials[-1]["exit_code"],
                            "speedup_ratio": ratio,
                        }
                    )

        # Cold vs warm persistent cache on 1,000-entry TAR.
        cache_dir = base / "cache"
        cold = run_trial(binary, tar_a, tar_b, ["--threads", "4", "--cache-dir", str(cache_dir)], report_path)
        results.append(summarize("cache_tar_1000_cold", [cold]))
        warm_trials = [
            run_trial(binary, tar_a, tar_b, ["--threads", "4", "--cache-dir", str(cache_dir)], report_path)
            for _ in range(args.trials)
        ]
        results.append(summarize("cache_tar_1000_warm", warm_trials))

    payload = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "binary": binary,
        "diffoscope": args.diffoscope,
        "diffoscope_version": diffoscope_version,
        "trials": args.trials,
        "results": results,
        "comparisons": comparisons,
    }
    if args.json_out:
        Path(args.json_out).write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

    print(f"Platform: {payload['platform']}")
    print("| Workload | Median ms | Min ms | Max ms | Exit | Complete | Peak Mem B | Cache Hits |")
    print("|---|---:|---:|---:|---:|---|---:|---:|")
    for r in results:
        print(
            f"| {r['workload']} | {r['median_wall_ms']} | {r['min_wall_ms']} | {r['max_wall_ms']} | "
            f"{r['exit_code']} | {r['complete']} | {r['peak_memory_bytes']} | {r['cache_hits']} |"
        )
    if comparisons:
        print(f"\nDiffoscope version: {diffoscope_version}")
        print("| Workload | ArtifactDiff ms | Diffoscope ms | Ratio (DS/AD) | DS Exit |")
        print("|---|---:|---:|---:|---:|")
        for c in comparisons:
            if c["diffoscope_median_ms"] is None:
                ds_str = f">{c['timeout_ms']} (timeout)"
                ratio_str = "n/a"
            else:
                ds_str = f"{c['diffoscope_median_ms']:.2f}"
                ratio_str = f"{c['speedup_ratio']}x" if c["speedup_ratio"] is not None else "n/a"
            print(
                f"| {c['workload']} | {c['artifactdiff_median_ms']} | {ds_str} | "
                f"{ratio_str} | {c['diffoscope_exit_code']} |"
            )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
