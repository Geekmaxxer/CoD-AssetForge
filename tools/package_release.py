#!/usr/bin/env python3
"""Deterministic release packager and extract-smoke verifier for CoD-AssetForge.

Builds a clean, deterministic ZIP archive and SHA256SUMS.txt containing strictly
user-facing CLI deliverables (CLI binary, native zone verifier, presets, user
documentation, README, CHANGELOG, LICENSE, and bundled SHA256SUMS.txt).

Enforces strict pre-ZIP exclusion and hygiene checks:
  - Zero compiled game assets (.ff, .iwd, .iwi, .pak, .xpak) or corpus files
  - Zero internal dev-progress documents (docs/ROADMAP.md, docs/STATUS.md, docs/VALIDATION.md)
  - Zero build/dev directories (build/, target/, __pycache__/)
  - Zero em dashes (U+2014) in any shipped text file
  - Zero machine-local or personal filesystem paths in any shipped text file

Optionally extracts the archive to `--verify-extract <dir>`, verifies every SHA-256
entry, runs `assetforge.exe --json doctor`, and executes a self-contained synthetic
end-to-end smoke test (T4 IWI v6 + T5 IWI v13 + pool-budget audit + staged pack/IWD/LMSE
+ audit-images).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import time
import zipfile
import zlib
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
EM_DASH = chr(0x2014)
DETERMINISTIC_ZIP_TIME = (2026, 1, 1, 0, 0, 0)

FORBIDDEN_DEV_REL_FILES = {
    "docs/ROADMAP.md",
    "docs/STATUS.md",
    "docs/VALIDATION.md",
    "AGENTS.md",
    "GOAL.md",
    "GOAL_V1_1.md",
}

FORBIDDEN_ARCHIVE_EXTS = {
    ".ff",
    ".iwd",
    ".iwi",
    ".pak",
    ".xpak",
    ".pdb",
    ".lib",
    ".obj",
    ".pyc",
    ".pyo",
    ".log",
}

FORBIDDEN_CORPUS_TOKEN = "cw" + "-" + "assets"

FORBIDDEN_DIR_NAMES = {
    "build",
    "target",
    "node_modules",
    "dist",
    "__pycache__",
    ".pytest_cache",
    ".git",
    ".vscode",
    FORBIDDEN_CORPUS_TOKEN,
}

# Dynamically assembled patterns so this script embeds zero machine-local paths.
PERSONAL_PATH_RULES: list[tuple[str, re.Pattern[str]]] = [
    (
        "windows_user_profile_path",
        re.compile(
            r"(?i)(?<![A-Za-z0-9_])[A-Z]:[\\/]+"
            + ("Us" + "ers")
            + r"[\\/]+[A-Za-z0-9._-]+"
        ),
    ),
    (
        "local_workspace_root_path",
        re.compile(
            r"(?i)(?<![A-Za-z0-9_])[A-Z]:[\\/]+"
            + ("T5" + "-" + "Mods")
        ),
    ),
    (
        "local_steam_library_path",
        re.compile(
            r"(?i)(?<![A-Za-z0-9_])[A-Z]:[\\/]+"
            + ("Steam" + "Library")
        ),
    ),
    (
        "local_drive_mount_path",
        re.compile(
            r"(?i)(?<![A-Za-z0-9_])[A-Z]:[\\/]+"
            + ("dri" + "ve")
            + r"[\\/]+"
        ),
    ),
    (
        "local_game_archive_path",
        re.compile(
            r"(?i)(?<![A-Za-z0-9_])[A-Z]:[\\/]+"
            + ("Old " + "Call of " + "Duty")
        ),
    ),
    (
        "local_owner_handle",
        re.compile(r"(?i)" + ("Mega" + "tard")),
    ),
]

BINARY_EXTS = {
    ".exe",
    ".dll",
    ".png",
    ".jpg",
    ".jpeg",
    ".bmp",
    ".ico",
    ".icns",
    ".wav",
    ".ogg",
    ".mp3",
    ".flac",
    ".zip",
    ".ttf",
    ".woff",
    ".woff2",
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def validate_version(version: str) -> str:
    cleaned = version.strip()
    if cleaned.startswith("v") or cleaned.startswith("V"):
        cleaned = cleaned[1:]
    if not cleaned or not re.fullmatch(r"[0-9A-Za-z._-]+", cleaned):
        raise ValueError(f"invalid release version '{version}'")
    return cleaned


def collect_deliverables(bin_dir: Path) -> tuple[list[tuple[str, Path]], list[str]]:
    """Collect exact clean user deliverables as (archive_posix_path, source_path)."""
    items: list[tuple[str, Path]] = []
    missing: list[str] = []

    fixed_files: list[tuple[str, Path]] = [
        ("bin/assetforge.exe", bin_dir / "assetforge.exe"),
        ("bin/af_zone_verify.exe", bin_dir / "af_zone_verify.exe"),
        ("docs/USER_GUIDE.md", REPO_ROOT / "docs" / "USER_GUIDE.md"),
        ("docs/CLI_REFERENCE.md", REPO_ROOT / "docs" / "CLI_REFERENCE.md"),
        ("docs/T4_T5_PORTING_GUIDE.md", REPO_ROOT / "docs" / "T4_T5_PORTING_GUIDE.md"),
        ("docs/ARCHITECTURE.md", REPO_ROOT / "docs" / "ARCHITECTURE.md"),
        ("docs/FORMATS.md", REPO_ROOT / "docs" / "FORMATS.md"),
        ("docs/BENCHMARKS.md", REPO_ROOT / "docs" / "BENCHMARKS.md"),
        ("README.md", REPO_ROOT / "README.md"),
        ("CHANGELOG.md", REPO_ROOT / "CHANGELOG.md"),
        ("LICENSE", REPO_ROOT / "LICENSE"),
    ]

    for arc_path, src_path in fixed_files:
        if not src_path.is_file():
            missing.append(f"{arc_path} (expected at {src_path})")
        else:
            items.append((arc_path, src_path))

    presets_root = REPO_ROOT / "presets"
    if not presets_root.is_dir():
        missing.append(f"presets/ directory (expected at {presets_root})")
    else:
        preset_files: list[tuple[str, Path]] = []
        for path in sorted(presets_root.rglob("*")):
            if not path.is_file():
                continue
            rel_parts = path.relative_to(presets_root).parts
            if any(part.lower() == "__pycache__" for part in rel_parts):
                continue
            if path.suffix.lower() not in {".json", ".py"}:
                continue
            arc_path = "presets/" + path.relative_to(presets_root).as_posix()
            preset_files.append((arc_path, path))
        if not preset_files:
            missing.append("presets/ contains no .json or .py preset files")
        items.extend(preset_files)

    items.sort(key=lambda pair: pair[0])
    return items, missing


def audit_shipped_items(items: list[tuple[str, Path]]) -> dict[str, Any]:
    """Run strict pre-ZIP exclusion, em-dash, and personal-path hygiene checks."""
    exclusion_issues: list[dict[str, Any]] = []
    em_dash_issues: list[dict[str, Any]] = []
    personal_path_issues: list[dict[str, Any]] = []
    forbidden_dev_lower = {p.lower() for p in FORBIDDEN_DEV_REL_FILES}

    for arc_path, src_path in items:
        arc_parts = Path(arc_path).parts
        lower_ext = Path(arc_path).suffix.lower()

        if arc_path.lower() in forbidden_dev_lower:
            exclusion_issues.append(
                {
                    "archive_path": arc_path,
                    "reason": f"forbidden internal dev document '{arc_path}'",
                }
            )
            continue

        if lower_ext in FORBIDDEN_ARCHIVE_EXTS:
            exclusion_issues.append(
                {
                    "archive_path": arc_path,
                    "reason": f"forbidden extension '{lower_ext}'",
                }
            )
            continue

        for part in arc_parts[:-1]:
            if part.lower() in FORBIDDEN_DIR_NAMES:
                exclusion_issues.append(
                    {
                        "archive_path": arc_path,
                        "reason": f"forbidden directory component '{part}'",
                    }
                )
                break

        if FORBIDDEN_CORPUS_TOKEN in arc_path.lower():
            exclusion_issues.append(
                {
                    "archive_path": arc_path,
                    "reason": "forbidden corpus reference in archive path",
                }
            )

        if lower_ext in BINARY_EXTS:
            continue

        raw = src_path.read_bytes()
        if b"\x00" in raw:
            continue

        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as exc:
            exclusion_issues.append(
                {
                    "archive_path": arc_path,
                    "reason": f"non-UTF-8 text deliverable: {exc}",
                }
            )
            continue

        for lineno, line in enumerate(text.splitlines(), start=1):
            if EM_DASH in line:
                em_dash_issues.append(
                    {
                        "archive_path": arc_path,
                        "line": lineno,
                    }
                )
            for rule_name, rx in PERSONAL_PATH_RULES:
                if rx.search(line):
                    personal_path_issues.append(
                        {
                            "archive_path": arc_path,
                            "line": lineno,
                            "rule": rule_name,
                        }
                    )

    passed = (
        len(exclusion_issues) == 0
        and len(em_dash_issues) == 0
        and len(personal_path_issues) == 0
    )
    return {
        "passed": passed,
        "exclusion_hits": len(exclusion_issues),
        "em_dash_hits": len(em_dash_issues),
        "personal_path_hits": len(personal_path_issues),
        "exclusion_issues": exclusion_issues,
        "em_dash_issues": em_dash_issues,
        "personal_path_issues": personal_path_issues,
    }


def _add_deterministic_bytes(
    zf: zipfile.ZipFile,
    arc_path: str,
    data: bytes,
    executable: bool = False,
) -> None:
    info = zipfile.ZipInfo(filename=arc_path, date_time=DETERMINISTIC_ZIP_TIME)
    info.compress_type = zipfile.ZIP_DEFLATED
    info.create_system = 3
    mode = 0o100755 if executable else 0o100644
    info.external_attr = mode << 16
    zf.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)


def build_release_archive(
    version: str,
    items: list[tuple[str, Path]],
    out_dir: Path,
) -> dict[str, Any]:
    """Create deterministic ZIP and companion SHA256SUMS.txt."""
    out_dir.mkdir(parents=True, exist_ok=True)
    zip_name = f"CoD-AssetForge-v{version}.zip"
    zip_path = out_dir / zip_name
    tmp_zip = out_dir / f".{zip_name}.tmp"

    file_records: list[dict[str, Any]] = []
    inner_sum_lines: list[str] = []

    for arc_path, src_path in items:
        data = src_path.read_bytes()
        digest = sha256_bytes(data)
        file_records.append(
            {
                "archive_path": arc_path,
                "size_bytes": len(data),
                "sha256": digest,
            }
        )
        inner_sum_lines.append(f"{digest}  {arc_path}")

    inner_sums_text = "\n".join(inner_sum_lines) + "\n"
    inner_sums_bytes = inner_sums_text.encode("utf-8")

    all_entries: list[tuple[str, bytes, bool]] = []
    for arc_path, src_path in items:
        is_exec = arc_path.lower().endswith((".exe", ".py"))
        all_entries.append((arc_path, src_path.read_bytes(), is_exec))
    all_entries.append(("SHA256SUMS.txt", inner_sums_bytes, False))
    all_entries.sort(key=lambda entry: entry[0])

    with zipfile.ZipFile(tmp_zip, mode="w", compression=zipfile.ZIP_DEFLATED) as zf:
        for arc_path, data, is_exec in all_entries:
            _add_deterministic_bytes(zf, arc_path, data, executable=is_exec)

    if zip_path.exists():
        zip_path.unlink()
    tmp_zip.replace(zip_path)

    zip_digest = sha256_file(zip_path)
    zip_size = zip_path.stat().st_size

    outer_sum_lines = [
        f"{zip_digest}  {zip_name}",
        f"# CoD-AssetForge v{version} shipped archive contents (verify extracted files with bundled SHA256SUMS.txt):",
    ]
    for rec in file_records:
        outer_sum_lines.append(f"# {rec['sha256']}  {rec['archive_path']}")
    outer_sums_path = out_dir / "SHA256SUMS.txt"
    outer_sums_path.write_text("\n".join(outer_sum_lines) + "\n", encoding="utf-8", newline="\n")

    return {
        "zip_path": str(zip_path),
        "zip_filename": zip_name,
        "zip_size_bytes": zip_size,
        "zip_sha256": zip_digest,
        "sha256sums_path": str(outer_sums_path),
        "bundled_sha256sums_sha256": sha256_bytes(inner_sums_bytes),
        "shipped_file_count": len(file_records),
        "archive_entry_count": len(all_entries),
        "files": file_records,
    }


def _write_synthetic_rgba_png(path: Path, width: int = 64, height: int = 64) -> None:
    """Write a deterministic RGBA PNG using Python stdlib only (no external deps)."""
    def _chunk(chunk_type: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(chunk_type + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + chunk_type + payload + struct.pack(">I", crc)

    raw_rows = bytearray()
    for y in range(height):
        raw_rows.append(0)  # PNG filter type 0 (None)
        for x in range(width):
            checker = ((x // 8) + (y // 8)) % 2
            r = (x * 4) & 0xFF
            g = (y * 4) & 0xFF
            b = 220 if checker == 0 else 48
            a = 255 if (x + y) % 7 != 0 else 192
            raw_rows.extend((r, g, b, a))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw_rows), level=6)
    png_bytes = (
        b"\x89PNG\r\n\x1a\n"
        + _chunk(b"IHDR", ihdr)
        + _chunk(b"IDAT", idat)
        + _chunk(b"IEND", b"")
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(png_bytes)


def _safe_extract_zip(zip_path: Path, extract_dir: Path) -> list[str]:
    if extract_dir.exists():
        shutil.rmtree(extract_dir)
    extract_dir.mkdir(parents=True, exist_ok=True)
    root_resolved = extract_dir.resolve()
    extracted: list[str] = []

    with zipfile.ZipFile(zip_path, mode="r") as zf:
        for info in zf.infolist():
            member = info.filename
            if member.startswith(("/", "\\")) or ".." in Path(member).parts:
                raise RuntimeError(f"unsafe zip member path '{member}'")
            target = (extract_dir / member).resolve()
            if root_resolved != target and root_resolved not in target.parents:
                raise RuntimeError(f"zip slip detected for member '{member}'")
            if info.is_dir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(zf.read(info))
            extracted.append(member)

    return sorted(extracted)


def _run_checked_json_cli(
    cmd: list[str],
    cwd: Path,
    env: dict[str, str],
    step_name: str,
) -> dict[str, Any]:
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"{step_name} failed (exit={proc.returncode}): "
            f"stderr={proc.stderr.strip()[-800:]} stdout={proc.stdout.strip()[-800:]}"
        )
    try:
        payload = json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"{step_name} returned invalid JSON: {exc}; raw={proc.stdout[:500]}"
        ) from exc
    return payload


def verify_extracted_release(zip_path: Path, extract_dir: Path) -> dict[str, Any]:
    """Extract ZIP, verify all SHA-256 sums, run doctor, and execute synthetic smoke tests."""
    start = time.perf_counter()
    extracted_members = _safe_extract_zip(zip_path, extract_dir)

    sums_file = extract_dir / "SHA256SUMS.txt"
    if not sums_file.is_file():
        raise RuntimeError("extracted archive is missing SHA256SUMS.txt")

    expected_hashes: dict[str, str] = {}
    for line in sums_file.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        parts = stripped.split(None, 1)
        if len(parts) != 2:
            raise RuntimeError(f"malformed SHA256SUMS.txt line: '{line}'")
        expected_hashes[parts[1].strip()] = parts[0].strip().lower()

    verified_count = 0
    for rel_path, expected_digest in expected_hashes.items():
        disk_path = extract_dir / rel_path
        if not disk_path.is_file():
            raise RuntimeError(f"SHA256SUMS.txt references missing file '{rel_path}'")
        actual_digest = sha256_file(disk_path)
        if actual_digest != expected_digest:
            raise RuntimeError(
                f"SHA-256 mismatch for '{rel_path}': expected {expected_digest}, got {actual_digest}"
            )
        verified_count += 1

    extra_files = [
        m for m in extracted_members if m != "SHA256SUMS.txt" and m not in expected_hashes
    ]
    if extra_files:
        raise RuntimeError(f"extracted archive contains unlisted files: {extra_files}")

    cli_exe = extract_dir / "bin" / "assetforge.exe"
    verifier_exe = extract_dir / "bin" / "af_zone_verify.exe"
    for req_bin in (cli_exe, verifier_exe):
        if not req_bin.is_file():
            raise RuntimeError(f"missing extracted executable: {req_bin}")

    clean_env = os.environ.copy()
    clean_env.setdefault("PYTHONUTF8", "1")
    for override_key in ("AF_ZONE_VERIFY_EXE", "AF_CONFIG"):
        clean_env.pop(override_key, None)

    # 1. Verify af_zone_verify.exe runs directly (zero missing runtime DLLs)
    zv_proc = subprocess.run(
        [str(verifier_exe), "--help"],
        cwd=str(extract_dir),
        env=clean_env,
        capture_output=True,
        text=True,
        check=False,
    )
    if zv_proc.returncode != 0:
        raise RuntimeError(
            f"af_zone_verify.exe --help failed (exit={zv_proc.returncode}): {zv_proc.stderr.strip()}"
        )

    # 2. Run assetforge.exe --json doctor and assert it discovers extracted af_zone_verify.exe
    doctor_json = _run_checked_json_cli(
        [str(cli_exe), "--json", "doctor"],
        cwd=extract_dir,
        env=clean_env,
        step_name="doctor",
    )
    zv_info = doctor_json.get("tools", {}).get("af_zone_verify", {})
    if not zv_info.get("found"):
        raise RuntimeError(f"doctor failed to discover af_zone_verify.exe: {zv_info}")
    discovered_zv = Path(zv_info.get("path", "")).resolve()
    if discovered_zv != verifier_exe.resolve():
        raise RuntimeError(
            f"doctor discovered wrong af_zone_verify.exe: expected {verifier_exe.resolve()}, got {discovered_zv}"
        )

    # 3. Synthetic end-to-end smoke test inside <extract_dir>/_smoke/
    smoke_dir = extract_dir / "_smoke"
    if smoke_dir.exists():
        shutil.rmtree(smoke_dir)
    smoke_dir.mkdir(parents=True, exist_ok=True)

    synth_png = smoke_dir / "synth_checker.png"
    _write_synthetic_rgba_png(synth_png, width=64, height=64)

    t4_iwi = smoke_dir / "synth_t4.iwi"
    t4_json = _run_checked_json_cli(
        [
            str(cli_exe),
            "--json",
            "convert-iwi",
            "--input",
            str(synth_png),
            "--output",
            str(t4_iwi),
            "--target",
            "t4",
            "--format",
            "dxt5",
        ],
        cwd=extract_dir,
        env=clean_env,
        step_name="convert-iwi-t4",
    )
    t4_magic = t4_iwi.read_bytes()[:4]
    if t4_magic != b"IWi\x06":
        raise RuntimeError(f"expected T4 IWI v6 magic b'IWi\\x06', got {t4_magic!r}")

    t5_iwi = smoke_dir / "synth_t5.iwi"
    t5_json = _run_checked_json_cli(
        [
            str(cli_exe),
            "--json",
            "convert-iwi",
            "--input",
            str(synth_png),
            "--output",
            str(t5_iwi),
            "--target",
            "t5",
            "--format",
            "dxt5",
        ],
        cwd=extract_dir,
        env=clean_env,
        step_name="convert-iwi-t5",
    )
    t5_magic = t5_iwi.read_bytes()[:4]
    if t5_magic != b"IWi\x0d":
        raise RuntimeError(f"expected T5 IWI v13 magic b'IWi\\x0d', got {t5_magic!r}")

    budget_json = _run_checked_json_cli(
        [
            str(cli_exe),
            "--json",
            "audit-budget",
            "--target",
            "t5",
            "--profile",
            "t5-linker-mod-se",
            "--weapons",
            "2",
            "--materials",
            "4",
            "--images",
            "8",
            "--xmodels",
            "2",
            "--xanims",
            "4",
            "--max-bones",
            "64",
        ],
        cwd=extract_dir,
        env=clean_env,
        step_name="audit-budget",
    )
    if not budget_json.get("passed"):
        raise RuntimeError(f"audit-budget did not pass: {budget_json}")

    pack_out = smoke_dir / "pack_out"
    iwd_out = pack_out / "af_release_smoke.iwd"
    lmse_out = pack_out / "lmse.json"
    pack_spec = {
        "stage": {
            "zone_name": "af_release_smoke",
            "target": "t5",
            "use_default_stock_ignore": True,
            "images": ["af_smoke_tex"],
        },
        "iwd_entries": [
            {
                "archive_path": "images/af_smoke_tex.iwi",
                "source_path": str(t5_iwi),
            }
        ],
        "iwd_compress": True,
        "iwd_filename": "af_release_smoke.iwd",
        "lmse": {
            "name": "af_release_smoke",
            "version": "1.0.0",
            "min_lmse_version": "2.0.0",
            "pool_requests": {
                "material": 4096,
            },
            "autoload_scripts": [],
            "plugins": [],
        },
        "budget_profile": "t5_linker_mod_se",
        "max_model_bones": 64,
        "allow_budget_overflow": False,
    }
    spec_path = smoke_dir / "smoke_pack_spec.json"
    spec_path.write_text(json.dumps(pack_spec, indent=2) + "\n", encoding="utf-8", newline="\n")

    pack_json = _run_checked_json_cli(
        [
            str(cli_exe),
            "--json",
            "build-pack",
            "--spec",
            str(spec_path),
            "--out-dir",
            str(pack_out),
            "--iwd-out",
            str(iwd_out),
            "--lmse-manifest",
            str(lmse_out),
            "--skip-link",
        ],
        cwd=extract_dir,
        env=clean_env,
        step_name="build-pack-skip-link",
    )

    if not iwd_out.is_file():
        raise RuntimeError(f"smoke build-pack did not produce IWD at {iwd_out}")
    with zipfile.ZipFile(iwd_out, mode="r") as iwd_zf:
        iwd_names = iwd_zf.namelist()
        if "images/af_smoke_tex.iwi" not in iwd_names:
            raise RuntimeError(f"smoke IWD missing images/af_smoke_tex.iwi; entries={iwd_names}")
        if iwd_zf.read("images/af_smoke_tex.iwi")[:4] != b"IWi\x0d":
            raise RuntimeError("smoke IWD entry images/af_smoke_tex.iwi has invalid IWI v13 magic")

    if not lmse_out.is_file():
        raise RuntimeError(f"smoke build-pack did not produce lmse.json at {lmse_out}")
    lmse_loaded = json.loads(lmse_out.read_text(encoding="utf-8"))
    if lmse_loaded.get("name") != "af_release_smoke":
        raise RuntimeError(f"unexpected lmse.json payload: {lmse_loaded}")

    zone_file = pack_out / "zone_source" / "af_release_smoke.zone"
    if not zone_file.is_file():
        raise RuntimeError(f"smoke build-pack did not stage zone file at {zone_file}")

    audit_images_json = _run_checked_json_cli(
        [
            str(cli_exe),
            "--json",
            "audit-images",
            "--input",
            str(synth_png),
            "--mode",
            "texture",
        ],
        cwd=extract_dir,
        env=clean_env,
        step_name="audit-images",
    )
    if audit_images_json.get("passed") is not True:
        raise RuntimeError(f"audit-images did not pass: {audit_images_json}")

    return {
        "passed": True,
        "extract_dir": str(extract_dir),
        "verified_sha256_files": verified_count,
        "doctor_af_zone_verify_path": str(discovered_zv),
        "doctor_af_zone_verify_source": zv_info.get("source"),
        "smoke": {
            "t4_iwi_bytes": t4_iwi.stat().st_size,
            "t4_iwi_version": t4_json.get("iwi_version", t4_magic[3]),
            "t5_iwi_bytes": t5_iwi.stat().st_size,
            "t5_iwi_version": t5_json.get("iwi_version", t5_magic[3]),
            "budget_status": budget_json.get("overall_status"),
            "iwd_path": str(iwd_out),
            "iwd_entries": iwd_names,
            "lmse_path": str(lmse_out),
            "zone_file": str(zone_file),
            "pack_build_keys": sorted(pack_json.keys()),
            "audit_images_passed": True,
        },
        "duration_sec": round(time.perf_counter() - start, 3),
    }


def _resolve_repo_relative(raw: str) -> Path:
    p = Path(raw)
    return p if p.is_absolute() else (REPO_ROOT / p)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build deterministic CoD-AssetForge release ZIP + SHA256SUMS.txt with optional extract smoke verification."
    )
    parser.add_argument(
        "--version",
        default="1.0.0",
        help="Release version string without leading 'v' (default: 1.0.0).",
    )
    parser.add_argument(
        "--out-dir",
        default="build/releases",
        help="Output directory for release ZIP and SHA256SUMS.txt (default: build/releases).",
    )
    parser.add_argument(
        "--bin-dir",
        default="build/bin",
        help="Directory containing compiled binaries (default: build/bin).",
    )
    parser.add_argument(
        "--verify-extract",
        default=None,
        help="Optional directory to cleanly extract the ZIP and run SHA-256 + doctor + synthetic smoke verification.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit structured JSON report to stdout.",
    )
    args = parser.parse_args(argv)

    start = time.perf_counter()
    report: dict[str, Any] = {
        "ok": False,
        "version": args.version,
        "missing_deliverables": [],
        "audit": None,
        "archive": None,
        "verify_extract": None,
        "error": None,
    }

    try:
        version = validate_version(args.version)
        report["version"] = version
        bin_dir = _resolve_repo_relative(args.bin_dir)
        out_dir = _resolve_repo_relative(args.out_dir)

        items, missing = collect_deliverables(bin_dir)
        report["missing_deliverables"] = missing
        if missing:
            raise RuntimeError(
                "missing required release deliverables: " + "; ".join(missing)
            )

        audit = audit_shipped_items(items)
        report["audit"] = audit
        if not audit["passed"]:
            raise RuntimeError(
                "pre-ZIP hygiene audit failed: "
                f"exclusion_hits={audit['exclusion_hits']}, "
                f"em_dash_hits={audit['em_dash_hits']}, "
                f"personal_path_hits={audit['personal_path_hits']}"
            )

        archive_info = build_release_archive(version=version, items=items, out_dir=out_dir)
        report["archive"] = archive_info

        if args.verify_extract:
            extract_dir = _resolve_repo_relative(args.verify_extract)
            verify_info = verify_extracted_release(
                zip_path=Path(archive_info["zip_path"]),
                extract_dir=extract_dir,
            )
            report["verify_extract"] = verify_info

        report["ok"] = True
    except Exception as exc:
        report["error"] = str(exc)

    report["duration_sec"] = round(time.perf_counter() - start, 3)

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        if report["ok"]:
            arch = report["archive"]
            print(f"Release archive ready: {arch['zip_path']}")
            print(f"  Version:  v{report['version']}")
            print(f"  Files:    {arch['shipped_file_count']} deliverables (+ SHA256SUMS.txt)")
            print(f"  Size:     {arch['zip_size_bytes']:,} bytes")
            print(f"  SHA-256:  {arch['zip_sha256']}")
            print(f"  Sums:     {arch['sha256sums_path']}")
            if report["verify_extract"]:
                ve = report["verify_extract"]
                print(
                    f"  Verify:   PASSED ({ve['verified_sha256_files']} hashes, "
                    f"doctor OK, T4/T5 IWI + budget + skip-link pack + audit-images OK)"
                )
        else:
            print(f"ERROR: {report['error']}", file=sys.stderr)
            if report["missing_deliverables"]:
                for m in report["missing_deliverables"]:
                    print(f"  missing: {m}", file=sys.stderr)
            if report["audit"] and not report["audit"]["passed"]:
                for bucket in ("exclusion_issues", "em_dash_issues", "personal_path_issues"):
                    for issue in report["audit"][bucket][:20]:
                        print(f"  {bucket}: {issue}", file=sys.stderr)

    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
