#!/usr/bin/env python3
"""Cached incremental build orchestrator for CoD-AssetForge.

Orchestrates:
  1. Rust workspace build (`cargo build --workspace [--release]`) -> `build/bin/assetforge.exe`
  2. Native x64 C++23 verifier (`native/af_zone_verify/`) -> `build/bin/af_zone_verify.exe`

Zero hardcoded personal or machine paths: external toolchains are resolved via CLI flags,
environment variables (`AF_OAT_SRC_ROOT`), `vswhere.exe`, sibling relative probes, and `PATH`.
"""
from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
import hashlib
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
BIN_DIR = BUILD_DIR / "bin"
NATIVE_SRC_DIR = REPO_ROOT / "native" / "af_zone_verify"
NATIVE_BUILD_DIR = BUILD_DIR / "native" / "af_zone_verify"


@dataclass
class StepResult:
    name: str
    status: str  # "passed", "failed", "skipped"
    duration_sec: float
    command: list[str]
    message: str = ""
    artifact: str | None = None
    returncode: int = 0


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def _copy_if_changed(src: Path, dst: Path) -> bool:
    """Copy `src` to `dst` only if missing or content differs (size/mtime/hash)."""
    dst.parent.mkdir(parents=True, exist_ok=True)
    if dst.is_file():
        s_stat = src.stat()
        d_stat = dst.stat()
        if s_stat.st_size == d_stat.st_size:
            if abs(s_stat.st_mtime - d_stat.st_mtime) < 1e-3 or _sha256_file(src) == _sha256_file(dst):
                return False
    shutil.copy2(src, dst)
    return True


def _is_posix_shim_path(path: Path) -> bool:
    """Return True for MSYS2/Cygwin/Git-bash POSIX tool paths that mangle Windows paths under MSVC."""
    lower = str(path).replace("/", "\\").lower()
    return any(
        token in lower
        for token in (
            "\\msys64\\",
            "\\msys32\\",
            "\\msys2\\",
            "\\cygwin\\",
            "\\cygwin64\\",
            "\\usr\\bin\\",
            "\\devkitpro\\",
        )
    )


def _find_executable(
    names: list[str],
    extra_candidates: list[Path] | None = None,
    prefer_candidates: bool = False,
    skip_posix_shims: bool = False,
) -> Path | None:
    def _scan_candidates() -> Path | None:
        if extra_candidates:
            for cand in extra_candidates:
                if cand.is_file():
                    return cand
        return None

    def _scan_path() -> Path | None:
        for name in names:
            found = shutil.which(name)
            if found:
                p = Path(found)
                if skip_posix_shims and _is_posix_shim_path(p):
                    continue
                return p
        return None

    if prefer_candidates:
        return _scan_candidates() or _scan_path()
    return _scan_path() or _scan_candidates()


def _locate_vs_installation() -> Path | None:
    """Locate Visual Studio installation containing MSVC x64 tools via vswhere.exe."""
    prog_x86 = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
    prog_x64 = Path(os.environ.get("ProgramFiles", r"C:\Program Files"))
    vswhere_candidates = [
        prog_x86 / "Microsoft Visual Studio" / "Installer" / "vswhere.exe",
        prog_x64 / "Microsoft Visual Studio" / "Installer" / "vswhere.exe",
    ]
    vswhere = _find_executable(["vswhere.exe", "vswhere"], vswhere_candidates)
    if vswhere:
        cmd = [
            str(vswhere),
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ]
        proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
        if proc.returncode == 0:
            for line in proc.stdout.splitlines():
                line = line.strip()
                if line:
                    p = Path(line)
                    if p.is_dir():
                        return p

    # Fallback: probe standard Program Files Visual Studio layouts without hardcoding version
    for root in (prog_x64, prog_x86):
        vs_base = root / "Microsoft Visual Studio"
        if not vs_base.is_dir():
            continue
        for vcvars in sorted(vs_base.glob("*/*/VC/Auxiliary/Build/vcvars64.bat"), reverse=True):
            if vcvars.is_file():
                return vcvars.parents[3]
    return None


def _locate_vcvars64(vs_root: Path | None) -> Path | None:
    if vs_root:
        cand = vs_root / "VC" / "Auxiliary" / "Build" / "vcvars64.bat"
        if cand.is_file():
            return cand
    return None


def _locate_cmake(vs_root: Path | None) -> Path | None:
    prog_x64 = Path(os.environ.get("ProgramFiles", r"C:\Program Files"))
    prog_x86 = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
    candidates = [
        prog_x64 / "CMake" / "bin" / "cmake.exe",
        prog_x86 / "CMake" / "bin" / "cmake.exe",
    ]
    if vs_root:
        candidates.append(
            vs_root
            / "Common7"
            / "IDE"
            / "CommonExtensions"
            / "Microsoft"
            / "CMake"
            / "CMake"
            / "bin"
            / "cmake.exe"
        )
    return _find_executable(
        ["cmake.exe", "cmake"],
        candidates,
        prefer_candidates=True,
        skip_posix_shims=True,
    )


def _locate_ninja(vs_root: Path | None) -> Path | None:
    candidates: list[Path] = []
    if vs_root:
        candidates.append(
            vs_root
            / "Common7"
            / "IDE"
            / "CommonExtensions"
            / "Microsoft"
            / "CMake"
            / "Ninja"
            / "ninja.exe"
        )
    return _find_executable(
        ["ninja.exe", "ninja"],
        candidates,
        prefer_candidates=True,
        skip_posix_shims=True,
    )


def _locate_oat_src_root(cli_value: str | None) -> Path | None:
    """Resolve OAT source root via CLI flag, AF_OAT_SRC_ROOT env var, or sibling ../OpenAssetTools."""
    candidates: list[Path] = []
    if cli_value:
        candidates.append(Path(cli_value))
    env_val = os.environ.get("AF_OAT_SRC_ROOT")
    if env_val:
        candidates.append(Path(env_val))
    candidates.append(REPO_ROOT.parent / "OpenAssetTools")

    for cand in candidates:
        resolved = cand.expanduser().resolve()
        if (resolved / "src" / "ZoneLoading").is_dir():
            return resolved
    return None


def _run_subprocess(
    cmd: list[str],
    cwd: Path,
    env: dict[str, str] | None = None,
    quiet: bool = False,
) -> subprocess.CompletedProcess[str]:
    run_env = os.environ.copy()
    run_env.setdefault("PYTHONUTF8", "1")
    if env:
        run_env.update(env)
    if quiet:
        return subprocess.run(cmd, cwd=str(cwd), env=run_env, capture_output=True, text=True, check=False)
    return subprocess.run(cmd, cwd=str(cwd), env=run_env, check=False, text=True)


def build_rust_workspace(
    release: bool,
    jobs: int | None,
    quiet: bool,
) -> StepResult:
    start = time.perf_counter()
    cargo = _find_executable(["cargo.exe", "cargo"])
    if not cargo:
        return StepResult(
            name="rust-workspace",
            status="failed",
            duration_sec=time.perf_counter() - start,
            command=["cargo"],
            message="cargo executable not found on PATH",
            returncode=1,
        )

    cmd = [str(cargo), "build", "--workspace"]
    if release:
        cmd.append("--release")
    if jobs and jobs > 0:
        cmd.extend(["-j", str(jobs)])

    proc = _run_subprocess(cmd, cwd=REPO_ROOT, quiet=quiet)
    elapsed = time.perf_counter() - start
    if proc.returncode != 0:
        err_tail = ((proc.stderr or "") + "\n" + (proc.stdout or "")).strip()[-1200:]
        return StepResult(
            name="rust-workspace",
            status="failed",
            duration_sec=elapsed,
            command=cmd,
            message=err_tail or f"cargo build failed with exit code {proc.returncode}",
            returncode=proc.returncode,
        )

    profile = "release" if release else "debug"
    cli_src = REPO_ROOT / "target" / profile / "assetforge.exe"
    artifact_str: str | None = None
    msg = f"profile={profile}"
    if cli_src.is_file():
        cli_dst = BIN_DIR / "assetforge.exe"
        copied = _copy_if_changed(cli_src, cli_dst)
        artifact_str = str(cli_dst)
        msg += f", cli={'updated' if copied else 'up-to-date'}"
    else:
        msg += ", assetforge.exe not produced"

    return StepResult(
        name="rust-workspace",
        status="passed",
        duration_sec=elapsed,
        command=cmd,
        message=msg,
        artifact=artifact_str,
        returncode=0,
    )


def build_native_verifier(
    release: bool,
    jobs: int | None,
    oat_src_cli: str | None,
    quiet: bool,
) -> StepResult:
    start = time.perf_counter()
    cmakelists = NATIVE_SRC_DIR / "CMakeLists.txt"
    if not cmakelists.is_file():
        return StepResult(
            name="native-af-zone-verify",
            status="skipped",
            duration_sec=time.perf_counter() - start,
            command=[],
            message="native/af_zone_verify/CMakeLists.txt not present yet",
            returncode=0,
        )

    vs_root = _locate_vs_installation()
    vcvars64 = _locate_vcvars64(vs_root)
    if not vcvars64:
        return StepResult(
            name="native-af-zone-verify",
            status="failed",
            duration_sec=time.perf_counter() - start,
            command=[],
            message="MSVC x64 vcvars64.bat not found via vswhere.exe",
            returncode=1,
        )

    cmake = _locate_cmake(vs_root)
    if not cmake:
        return StepResult(
            name="native-af-zone-verify",
            status="failed",
            duration_sec=time.perf_counter() - start,
            command=[],
            message="cmake.exe not found on PATH or standard install locations",
            returncode=1,
        )

    oat_src = _locate_oat_src_root(oat_src_cli)
    if not oat_src:
        return StepResult(
            name="native-af-zone-verify",
            status="failed",
            duration_sec=time.perf_counter() - start,
            command=[],
            message=(
                "OpenAssetTools source root not found. Pass --oat-src-root <path>, "
                "set AF_OAT_SRC_ROOT, or place OpenAssetTools as sibling ../OpenAssetTools."
            ),
            returncode=1,
        )

    ninja = _locate_ninja(vs_root)
    build_type = "Release" if release else "Debug"
    NATIVE_BUILD_DIR.mkdir(parents=True, exist_ok=True)
    stamp_file = NATIVE_BUILD_DIR / ".af_build_stamp.json"
    cmake_cache = NATIVE_BUILD_DIR / "CMakeCache.txt"

    generator = "Ninja" if ninja else "NMake Makefiles"
    desired_stamp = {
        "oat_src_root": str(oat_src),
        "build_type": build_type,
        "generator": generator,
        "cmakelists_mtime_ns": cmakelists.stat().st_mtime_ns,
    }
    need_configure = True
    if cmake_cache.is_file() and stamp_file.is_file():
        try:
            old_stamp = json.loads(stamp_file.read_text(encoding="utf-8"))
            if old_stamp == desired_stamp:
                need_configure = False
        except (OSError, json.JSONDecodeError):
            need_configure = True

    def _quote_cmd(arg: str) -> str:
        return f'"{arg}"'

    if need_configure and cmake_cache.is_file():
        try:
            cache_text = cmake_cache.read_text(encoding="utf-8", errors="ignore")
            if f"CMAKE_GENERATOR:INTERNAL={generator}" not in cache_text:
                cmake_cache.unlink()
                cmake_files_dir = NATIVE_BUILD_DIR / "CMakeFiles"
                if cmake_files_dir.is_dir():
                    shutil.rmtree(cmake_files_dir)
        except OSError:
            pass

    bat_lines: list[str] = [
        "@echo off",
        f"call {_quote_cmd(str(vcvars64))} >nul",
        "if errorlevel 1 exit /b %errorlevel%",
    ]
    if need_configure:
        cfg_parts = [
            _quote_cmd(str(cmake)),
            "-S",
            _quote_cmd(str(NATIVE_SRC_DIR)),
            "-B",
            _quote_cmd(str(NATIVE_BUILD_DIR)),
            "-G",
            _quote_cmd(generator),
            f"-DCMAKE_BUILD_TYPE={build_type}",
            f"-DOAT_SRC_ROOT={_quote_cmd(str(oat_src))}",
            "-DCMAKE_CXX_STANDARD=23",
        ]
        if ninja:
            cfg_parts.append(f"-DCMAKE_MAKE_PROGRAM={_quote_cmd(str(ninja))}")
        bat_lines.append(" ".join(cfg_parts))
        bat_lines.append("if errorlevel 1 exit /b %errorlevel%")

    build_parts = [
        _quote_cmd(str(cmake)),
        "--build",
        _quote_cmd(str(NATIVE_BUILD_DIR)),
        "--config",
        build_type,
    ]
    if jobs and jobs > 0:
        build_parts.extend(["--parallel", str(jobs)])
    elif ninja:
        build_parts.append("--parallel")
    bat_lines.append(" ".join(build_parts))
    bat_lines.append("exit /b %errorlevel%")

    bat_path = NATIVE_BUILD_DIR / "_run_build.bat"
    bat_path.write_text("\r\n".join(bat_lines) + "\r\n", encoding="utf-8")
    cmd = ["cmd.exe", "/d", "/c", str(bat_path)]
    proc = _run_subprocess(cmd, cwd=REPO_ROOT, quiet=quiet)
    elapsed = time.perf_counter() - start

    if proc.returncode != 0:
        err_tail = ((proc.stderr or "") + "\n" + (proc.stdout or "")).strip()[-1200:]
        return StepResult(
            name="native-af-zone-verify",
            status="failed",
            duration_sec=elapsed,
            command=cmd,
            message=err_tail or f"native CMake build failed with exit code {proc.returncode}",
            returncode=proc.returncode,
        )

    stamp_file.write_text(json.dumps(desired_stamp, indent=2), encoding="utf-8")

    exe_candidates = [
        NATIVE_BUILD_DIR / "af_zone_verify.exe",
        NATIVE_BUILD_DIR / build_type / "af_zone_verify.exe",
        NATIVE_BUILD_DIR / "bin" / "af_zone_verify.exe",
    ]
    built_exe = next((p for p in exe_candidates if p.is_file()), None)
    if not built_exe:
        return StepResult(
            name="native-af-zone-verify",
            status="failed",
            duration_sec=elapsed,
            command=cmd,
            message=f"af_zone_verify.exe not found under {NATIVE_BUILD_DIR}",
            returncode=1,
        )

    dst_exe = BIN_DIR / "af_zone_verify.exe"
    copied = _copy_if_changed(built_exe, dst_exe)
    return StepResult(
        name="native-af-zone-verify",
        status="passed",
        duration_sec=elapsed,
        command=cmd,
        message=f"config={build_type}, generator={generator}, binary={'updated' if copied else 'up-to-date'}",
        artifact=str(dst_exe),
        returncode=0,
    )


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Cached incremental build orchestrator for CoD-AssetForge."
    )
    parser.add_argument(
        "--release",
        action="store_true",
        help="Build optimized Release artifacts (default: Debug).",
    )
    parser.add_argument(
        "--skip-rust",
        action="store_true",
        help="Skip Cargo Rust workspace build.",
    )
    parser.add_argument(
        "--skip-native",
        action="store_true",
        help="Skip x64 C++23 af_zone_verify native build.",
    )
    parser.add_argument(
        "--oat-src-root",
        type=str,
        default=None,
        help="Path to OpenAssetTools source root (overrides AF_OAT_SRC_ROOT and ../OpenAssetTools).",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=None,
        help="Parallel job count passed to Cargo and CMake.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON build report to stdout.",
    )
    return parser.parse_args(argv)


def _print_summary(report: dict[str, Any], as_json: bool) -> None:
    if as_json:
        print(json.dumps(report, indent=2))
        return

    print("\n=== CoD-AssetForge Build Summary ===")
    print(f"Profile: {report['profile']} | Total: {report['total_duration_sec']:.2f}s | Status: {report['status'].upper()}")
    for step in report["steps"]:
        badge = step["status"].upper().ljust(7)
        line = f"  [{badge}] {step['name']:<24} {step['duration_sec']:6.2f}s  {step['message']}"
        print(line)
        if step.get("artifact"):
            print(f"            artifact: {step['artifact']}")


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    total_start = time.perf_counter()
    steps: list[StepResult] = []
    failed = False

    if not args.skip_rust:
        res = build_rust_workspace(
            release=args.release,
            jobs=args.jobs,
            quiet=args.json,
        )
        steps.append(res)
        if res.status == "failed":
            failed = True
    else:
        steps.append(StepResult("rust-workspace", "skipped", 0.0, [], "skipped via --skip-rust"))

    if not failed:
        if not args.skip_native:
            res = build_native_verifier(
                release=args.release,
                jobs=args.jobs,
                oat_src_cli=args.oat_src_root,
                quiet=args.json,
            )
            steps.append(res)
            if res.status == "failed":
                failed = True
        else:
            steps.append(StepResult("native-af-zone-verify", "skipped", 0.0, [], "skipped via --skip-native"))

    total_elapsed = time.perf_counter() - total_start
    report: dict[str, Any] = {
        "status": "failed" if failed else "passed",
        "profile": "release" if args.release else "debug",
        "total_duration_sec": round(total_elapsed, 3),
        "steps": [asdict(s) for s in steps],
    }

    BUILD_DIR.mkdir(parents=True, exist_ok=True)
    (BUILD_DIR / "build_summary.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    _print_summary(report, as_json=args.json)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
