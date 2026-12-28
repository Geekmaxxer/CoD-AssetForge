#!/usr/bin/env python3
"""Unified multi-layer test, fuzz, parity, scenario, and benchmark runner for CoD-AssetForge.

Layers:
  --unit           Rust workspace unit tests and native af_zone_verify tests
  --fuzz           Rust fuzz integration tests and tests/fuzz/run_fuzz.py
  --parity         Rust parity integration tests and tests/parity/run_parity.py
  --scenarios      Real-world end-to-end T4 and T5 scenario runner (tests/scenarios/run_scenarios.py)
  --loose/--v1-1   LinkerMod-SE v2.1 loose pack, music stems, flipbook, anti-slop & readiness triage
  --bench          Performance and memory regression check (tools/run_benchmarks.py --verify)
  --full           Runs all layers in dependency order and writes build/test_summary.json
"""
from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
BUILD_DIR = REPO_ROOT / "build"
SUMMARY_PATH = BUILD_DIR / "test_summary.json"


@dataclass
class CheckResult:
    layer: str
    name: str
    status: str  # "passed", "failed", "skipped"
    duration_sec: float
    command: list[str]
    returncode: int = 0
    message: str = ""
    output_tail: str = ""


def _find_executable(names: list[str]) -> Path | None:
    for name in names:
        found = shutil.which(name)
        if found:
            return Path(found)
    return None


def _find_rust_integration_tests(pattern: str) -> list[str]:
    crates_dir = REPO_ROOT / "crates"
    if not crates_dir.is_dir():
        return []
    names: list[str] = []
    for test_file in sorted(crates_dir.glob(f"*/tests/{pattern}.rs")):
        if test_file.is_file():
            names.append(test_file.stem)
    return names


def _resolve_assetforge_exe(release: bool) -> Path:
    candidates = [
        BUILD_DIR / "bin" / "assetforge.exe",
        REPO_ROOT / "target" / ("release" if release else "debug") / "assetforge.exe",
        REPO_ROOT / "target" / ("debug" if release else "release") / "assetforge.exe",
    ]
    for cand in candidates:
        if cand.is_file():
            return cand
    return candidates[0]


def _resolve_verify_exe() -> Path:
    candidates = [
        BUILD_DIR / "bin" / "af_zone_verify.exe",
        BUILD_DIR / "native" / "af_zone_verify" / "af_zone_verify.exe",
        BUILD_DIR / "native" / "af_zone_verify" / "Release" / "af_zone_verify.exe",
    ]
    for cand in candidates:
        if cand.is_file():
            return cand
    return candidates[0]


def _run_cmd(
    layer: str,
    name: str,
    cmd: list[str],
    cwd: Path,
    quiet: bool,
) -> CheckResult:
    start = time.perf_counter()
    env = os.environ.copy()
    env.setdefault("PYTHONUTF8", "1")
    if quiet:
        proc = subprocess.run(cmd, cwd=str(cwd), env=env, capture_output=True, text=True, check=False)
        combined = ((proc.stdout or "") + "\n" + (proc.stderr or "")).strip()
    else:
        proc = subprocess.run(cmd, cwd=str(cwd), env=env, check=False, text=True)
        combined = ""
    elapsed = time.perf_counter() - start
    status = "passed" if proc.returncode == 0 else "failed"
    msg = "ok" if proc.returncode == 0 else f"exit code {proc.returncode}"
    return CheckResult(
        layer=layer,
        name=name,
        status=status,
        duration_sec=round(elapsed, 3),
        command=cmd,
        returncode=proc.returncode,
        message=msg,
        output_tail=combined[-1500:] if status == "failed" else "",
    )


def run_unit_layer(release: bool, quiet: bool) -> list[CheckResult]:
    results: list[CheckResult] = []
    cargo = _find_executable(["cargo.exe", "cargo"])
    if not cargo:
        results.append(CheckResult("unit", "rust-cargo-test", "failed", 0.0, ["cargo"], 1, "cargo not found on PATH"))
    else:
        cmd = [str(cargo), "test", "--workspace"]
        if release:
            cmd.append("--release")
        results.append(_run_cmd("unit", "rust-cargo-test", cmd, REPO_ROOT, quiet))

    # Native C++23 af_zone_verify test runner
    native_test_script = REPO_ROOT / "native" / "af_zone_verify" / "tests" / "run_verify_tests.py"
    if native_test_script.is_file():
        verify_exe = _resolve_verify_exe()
        cmd = [sys.executable, str(native_test_script), "--exe", str(verify_exe)]
        results.append(_run_cmd("unit", "native-af-zone-verify-tests", cmd, REPO_ROOT, quiet))
    else:
        results.append(
            CheckResult(
                "unit",
                "native-af-zone-verify-tests",
                "skipped",
                0.0,
                [],
                0,
                "native/af_zone_verify/tests/run_verify_tests.py not present yet",
            )
        )

    return results


def run_fuzz_layer(release: bool, quiet: bool) -> list[CheckResult]:
    results: list[CheckResult] = []
    fuzz_targets = _find_rust_integration_tests("*fuzz*")
    if fuzz_targets:
        cargo = _find_executable(["cargo.exe", "cargo"])
        if not cargo:
            results.append(CheckResult("fuzz", "rust-fuzz-tests", "failed", 0.0, ["cargo"], 1, "cargo not found on PATH"))
        else:
            for target_name in fuzz_targets:
                cmd = [str(cargo), "test", "--workspace", "--test", target_name]
                if release:
                    cmd.append("--release")
                results.append(_run_cmd("fuzz", f"rust-{target_name}", cmd, REPO_ROOT, quiet))
    else:
        results.append(
            CheckResult(
                "fuzz",
                "rust-fuzz-tests",
                "skipped",
                0.0,
                [],
                0,
                "no crates/*/tests/*fuzz*.rs targets present yet",
            )
        )

    fuzz_script = REPO_ROOT / "tests" / "fuzz" / "run_fuzz.py"
    if fuzz_script.is_file():
        af_exe = _resolve_assetforge_exe(release)
        verify_exe = _resolve_verify_exe()
        cmd = [
            sys.executable,
            str(fuzz_script),
            "--assetforge",
            str(af_exe),
            "--verify-exe",
            str(verify_exe),
        ]
        results.append(_run_cmd("fuzz", "python-fuzz-suite", cmd, REPO_ROOT, quiet))
    else:
        results.append(
            CheckResult(
                "fuzz",
                "python-fuzz-suite",
                "skipped",
                0.0,
                [],
                0,
                "tests/fuzz/run_fuzz.py not present yet",
            )
        )
    return results


def run_parity_layer(release: bool, quiet: bool) -> list[CheckResult]:
    results: list[CheckResult] = []
    parity_targets = _find_rust_integration_tests("*parity*")
    if parity_targets:
        cargo = _find_executable(["cargo.exe", "cargo"])
        if not cargo:
            results.append(CheckResult("parity", "rust-parity-tests", "failed", 0.0, ["cargo"], 1, "cargo not found on PATH"))
        else:
            for target_name in parity_targets:
                cmd = [str(cargo), "test", "--workspace", "--test", target_name]
                if release:
                    cmd.append("--release")
                results.append(_run_cmd("parity", f"rust-{target_name}", cmd, REPO_ROOT, quiet))

    parity_script = REPO_ROOT / "tests" / "parity" / "run_parity.py"
    if parity_script.is_file():
        af_exe = _resolve_assetforge_exe(release)
        verify_exe = _resolve_verify_exe()
        cmd = [
            sys.executable,
            str(parity_script),
            "--assetforge",
            str(af_exe),
            "--verify-exe",
            str(verify_exe),
        ]
        results.append(_run_cmd("parity", "python-parity-suite", cmd, REPO_ROOT, quiet))
    else:
        results.append(
            CheckResult(
                "parity",
                "python-parity-suite",
                "skipped",
                0.0,
                [],
                0,
                "tests/parity/run_parity.py not present yet",
            )
        )
    return results


def run_scenarios_layer(release: bool, quiet: bool) -> list[CheckResult]:
    scenarios_script = REPO_ROOT / "tests" / "scenarios" / "run_scenarios.py"
    if not scenarios_script.is_file():
        return [
            CheckResult(
                "scenarios",
                "real-world-scenarios",
                "skipped",
                0.0,
                [],
                0,
                "tests/scenarios/run_scenarios.py not present yet",
            )
        ]
    af_exe = _resolve_assetforge_exe(release)
    verify_exe = _resolve_verify_exe()
    cmd = [
        sys.executable,
        str(scenarios_script),
        "--assetforge",
        str(af_exe),
        "--verify-exe",
        str(verify_exe),
    ]
    return [_run_cmd("scenarios", "real-world-scenarios", cmd, REPO_ROOT, quiet)]


def run_loose_layer(release: bool, quiet: bool) -> list[CheckResult]:
    loose_script = REPO_ROOT / "tests" / "v1_1" / "run_v1_1_tests.py"
    if not loose_script.is_file():
        return [
            CheckResult(
                "loose",
                "loose-lmse-and-ai-suite",
                "skipped",
                0.0,
                [],
                0,
                "tests/v1_1/run_v1_1_tests.py not present yet",
            )
        ]
    af_exe = _resolve_assetforge_exe(release)
    cmd = [
        sys.executable,
        str(loose_script),
        "--assetforge-exe",
        str(af_exe),
        "--json",
    ]
    return [_run_cmd("loose", "loose-lmse-and-ai-suite", cmd, REPO_ROOT, quiet)]


def run_bench_layer(release: bool, quiet: bool) -> list[CheckResult]:
    bench_script = REPO_ROOT / "tools" / "run_benchmarks.py"
    if not bench_script.is_file():
        return [
            CheckResult(
                "bench",
                "benchmark-verify",
                "skipped",
                0.0,
                [],
                0,
                "tools/run_benchmarks.py not present yet",
            )
        ]
    af_exe = _resolve_assetforge_exe(release)
    cmd = [sys.executable, str(bench_script), "--verify", "--assetforge", str(af_exe)]
    if release:
        cmd.append("--release")
    return [_run_cmd("bench", "benchmark-verify", cmd, REPO_ROOT, quiet)]


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Unified multi-layer test runner for CoD-AssetForge."
    )
    parser.add_argument("--unit", action="store_true", help="Run Rust workspace and native af_zone_verify unit tests.")
    parser.add_argument("--fuzz", action="store_true", help="Run adversarial fuzz and torture tests.")
    parser.add_argument("--parity", action="store_true", help="Run golden-math parity verification.")
    parser.add_argument("--scenarios", action="store_true", help="Run 5 real-world T4 and T5 scenarios.")
    parser.add_argument(
        "--loose",
        "--v1-1",
        dest="loose",
        action="store_true",
        help="Run LinkerMod-SE v2.1 loose pack, music stems, flipbook, anti-slop, and readiness triage suite.",
    )
    parser.add_argument("--bench", action="store_true", help="Run benchmark regression verification.")
    parser.add_argument("--full", action="store_true", help="Run all layers in order.")
    parser.add_argument("--release", action="store_true", help="Run tests against Release binaries.")
    parser.add_argument("--json", action="store_true", help="Emit JSON summary to stdout.")
    return parser.parse_args(argv)


def _print_summary(report: dict[str, Any], as_json: bool) -> None:
    if as_json:
        print(json.dumps(report, indent=2))
        return

    counts = report["counts"]
    print("\n=== CoD-AssetForge Test Summary ===")
    print(
        f"Status: {report['status'].upper()} | Profile: {report['profile']} | "
        f"Passed: {counts['passed']} | Failed: {counts['failed']} | Skipped: {counts['skipped']} | "
        f"Total: {report['total_duration_sec']:.2f}s"
    )
    for chk in report["checks"]:
        badge = chk["status"].upper().ljust(7)
        print(f"  [{badge}] [{chk['layer']:<9}] {chk['name']:<30} {chk['duration_sec']:6.2f}s  {chk['message']}")
    print(f"Receipt: {SUMMARY_PATH}")


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    selected_layers: list[str] = []
    if args.full:
        selected_layers = ["unit", "fuzz", "parity", "scenarios", "loose", "bench"]
    else:
        if args.unit:
            selected_layers.append("unit")
        if args.fuzz:
            selected_layers.append("fuzz")
        if args.parity:
            selected_layers.append("parity")
        if args.scenarios:
            selected_layers.append("scenarios")
        if args.loose:
            selected_layers.append("loose")
        if args.bench:
            selected_layers.append("bench")
        if not selected_layers:
            selected_layers = ["unit"]

    runners = {
        "unit": run_unit_layer,
        "fuzz": run_fuzz_layer,
        "parity": run_parity_layer,
        "scenarios": run_scenarios_layer,
        "loose": run_loose_layer,
        "bench": run_bench_layer,
    }

    total_start = time.perf_counter()
    checks: list[CheckResult] = []
    for layer in selected_layers:
        checks.extend(runners[layer](release=args.release, quiet=args.json))
    total_elapsed = time.perf_counter() - total_start

    passed_n = sum(1 for c in checks if c.status == "passed")
    failed_n = sum(1 for c in checks if c.status == "failed")
    skipped_n = sum(1 for c in checks if c.status == "skipped")

    report: dict[str, Any] = {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "status": "failed" if failed_n > 0 else "passed",
        "profile": "release" if args.release else "debug",
        "layers": selected_layers,
        "total_duration_sec": round(total_elapsed, 3),
        "counts": {
            "passed": passed_n,
            "failed": failed_n,
            "skipped": skipped_n,
            "total": len(checks),
        },
        "checks": [asdict(c) for c in checks],
    }

    BUILD_DIR.mkdir(parents=True, exist_ok=True)
    SUMMARY_PATH.write_text(json.dumps(report, indent=2), encoding="utf-8")
    _print_summary(report, as_json=args.json)
    return 1 if failed_n > 0 else 0


if __name__ == "__main__":
    raise SystemExit(main())
