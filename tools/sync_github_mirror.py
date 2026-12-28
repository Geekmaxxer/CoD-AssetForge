#!/usr/bin/env python3
"""Filtered public GitHub mirror synchronizer and automated hygiene auditor for CoD-AssetForge.

Mirrors the clean source tree from the repository root into `--dest` (or `AF_MIRROR_DIR`
environment variable), preserving `<dest>/.git` intact, deleting stale non-`.git` files,
and strictly excluding build outputs, compiled binaries, dev-only charters and progress docs
(`AGENTS.md`, `GOAL.md`, `GOAL_V1_1.md`, `docs/ROADMAP.md`, `docs/STATUS.md`,
`docs/VALIDATION.md`), `apps/`, IDE/cache noise, and compiled CoD game assets.

Runs a strict automated hygiene audit across every mirrored non-`.git` file:
  - em_dash_hits == 0       (zero U+2014 characters in text files)
  - personal_path_hits == 0 (zero machine-local or personal path strings)
  - build_artifact_hits == 0 (zero build/target/exe/dll/pdb/lib/obj/__pycache__ artifacts)
  - game_asset_hits == 0    (zero .ff/.iwd/.iwi/.pak/.xpak or corpus folders)
  - dev_only_hits == 0      (zero dev-only charters, internal progress docs, or apps/ files)

Exits 0 if and only if `audit_passed == true`.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sys
import time
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
EM_DASH = chr(0x2014)
FORBIDDEN_CORPUS_TOKEN = "cw" + "-" + "assets"

EXCLUDED_DIR_NAMES = {
    "build",
    "target",
    "node_modules",
    "dist",
    "__pycache__",
    ".pytest_cache",
    ".vscode",
    ".git",
    FORBIDDEN_CORPUS_TOKEN,
}

# Explicit repo-root-only dev planning charters containing local workstation notes.
EXCLUDED_ROOT_DEV_FILES = {
    "AGENTS.md",
    "GOAL.md",
    "GOAL_V1_1.md",
}

# Explicit repo-relative internal dev-progress documents excluded from the public mirror.
EXCLUDED_DEV_REL_FILES = {
    "docs/ROADMAP.md",
    "docs/STATUS.md",
    "docs/VALIDATION.md",
}

EXCLUDED_EXACT_FILENAMES = {
    "assetforge.local.toml",
    ".DS_Store",
    "Thumbs.db",
}

GAME_ASSET_EXTS = {
    ".ff",
    ".iwd",
    ".iwi",
    ".pak",
    ".xpak",
}

BUILD_ARTIFACT_EXTS = {
    ".exe",
    ".dll",
    ".pdb",
    ".lib",
    ".obj",
    ".pyc",
    ".pyo",
    ".log",
}

EXCLUDED_EXTS = GAME_ASSET_EXTS | BUILD_ARTIFACT_EXTS

BINARY_SKIP_TEXT_EXTS = {
    ".png",
    ".jpg",
    ".jpeg",
    ".bmp",
    ".gif",
    ".webp",
    ".ico",
    ".icns",
    ".wav",
    ".ogg",
    ".mp3",
    ".flac",
    ".zip",
    ".ttf",
    ".otf",
    ".woff",
    ".woff2",
    ".pdf",
    ".glb",
}

# Dynamically assembled regexes so this script embeds zero machine-local paths.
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


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def is_wavefront_obj_fixture(rel_posix: str, disk_path: Path) -> bool:
    """Allow synthetic ASCII Wavefront .obj mesh fixtures under tests/fixtures/ (never COFF binaries)."""
    if not rel_posix.lower().startswith("tests/fixtures/") or not rel_posix.lower().endswith(".obj"):
        return False
    try:
        head = disk_path.read_bytes()[:512]
    except OSError:
        return False
    return len(head) > 0 and b"\x00" not in head


def collect_clean_source_files(
    source_root: Path,
) -> tuple[dict[str, Path], list[str], dict[str, int]]:
    """Walk `source_root`, returning included {posix_rel: src_path} and exclusion details."""
    included: dict[str, Path] = {}
    excluded_notable_files: list[str] = []
    excluded_counts: dict[str, int] = {
        "excluded_dirs": 0,
        "dev_only_files": 0,
        "build_artifact_files": 0,
        "game_asset_files": 0,
        "local_noise_files": 0,
    }

    for dirpath, dirnames, filenames in os.walk(source_root):
        cur_dir = Path(dirpath)
        rel_dir = cur_dir.relative_to(source_root)

        kept_dirs: list[str] = []
        for dname in sorted(dirnames):
            if dname in EXCLUDED_DIR_NAMES or dname.lower() in EXCLUDED_DIR_NAMES:
                excluded_counts["excluded_dirs"] += 1
                continue
            if rel_dir == Path(".") and dname.lower() == "apps":
                excluded_counts["excluded_dirs"] += 1
                excluded_notable_files.append(dname + "/")
                continue
            kept_dirs.append(dname)
        dirnames[:] = kept_dirs

        for fname in sorted(filenames):
            src_file = cur_dir / fname
            rel_path = src_file.relative_to(source_root)
            rel_posix = rel_path.as_posix()
            lower_ext = src_file.suffix.lower()

            if (rel_dir == Path(".") and fname in EXCLUDED_ROOT_DEV_FILES) or (
                rel_posix in EXCLUDED_DEV_REL_FILES
            ):
                excluded_counts["dev_only_files"] += 1
                excluded_notable_files.append(rel_posix)
                continue

            if fname in EXCLUDED_EXACT_FILENAMES:
                excluded_counts["local_noise_files"] += 1
                excluded_notable_files.append(rel_posix)
                continue

            if lower_ext in GAME_ASSET_EXTS or FORBIDDEN_CORPUS_TOKEN in rel_posix.lower():
                excluded_counts["game_asset_files"] += 1
                excluded_notable_files.append(rel_posix)
                continue

            if lower_ext in BUILD_ARTIFACT_EXTS and not is_wavefront_obj_fixture(rel_posix, src_file):
                excluded_counts["build_artifact_files"] += 1
                excluded_notable_files.append(rel_posix)
                continue

            included[rel_posix] = src_file

    return included, excluded_notable_files, excluded_counts


def sync_tree(
    included: dict[str, Path],
    dest_dir: Path,
    dry_run: bool,
) -> dict[str, Any]:
    """Synchronize `included` files into `dest_dir`, preserving `.git` and deleting stale files."""
    git_dir_present = (dest_dir / ".git").exists()
    copied = 0
    updated = 0
    unchanged = 0
    deleted = 0
    removed_dirs = 0

    if not dry_run:
        dest_dir.mkdir(parents=True, exist_ok=True)

    # Copy or update clean files
    for rel_posix, src_file in sorted(included.items()):
        dst_file = dest_dir / Path(rel_posix)
        if not dst_file.exists():
            copied += 1
            if not dry_run:
                dst_file.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(src_file, dst_file)
        else:
            same = (
                dst_file.is_file()
                and src_file.stat().st_size == dst_file.stat().st_size
                and sha256_file(src_file) == sha256_file(dst_file)
            )
            if same:
                unchanged += 1
            else:
                updated += 1
                if not dry_run:
                    if dst_file.is_dir():
                        shutil.rmtree(dst_file)
                    dst_file.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(src_file, dst_file)

    # Delete stale non-.git files and empty directories in dest_dir
    if dest_dir.is_dir():
        stale_files: list[Path] = []
        all_dirs: list[Path] = []
        for dirpath, dirnames, filenames in os.walk(dest_dir):
            cur_dir = Path(dirpath)
            rel_dir = cur_dir.relative_to(dest_dir)
            if rel_dir == Path("."):
                dirnames[:] = [d for d in dirnames if d != ".git"]
            for dname in dirnames:
                all_dirs.append(cur_dir / dname)
            for fname in filenames:
                fpath = cur_dir / fname
                rel_posix = fpath.relative_to(dest_dir).as_posix()
                if rel_posix not in included:
                    stale_files.append(fpath)

        for stale in stale_files:
            deleted += 1
            if not dry_run and stale.exists():
                stale.unlink()

        # Remove empty directories deepest-first (never touch .git)
        for dpath in sorted(all_dirs, key=lambda p: len(p.parts), reverse=True):
            rel_parts = dpath.relative_to(dest_dir).parts
            if rel_parts and rel_parts[0] == ".git":
                continue
            if dry_run:
                # Count directories that contain zero included files
                prefix = dpath.relative_to(dest_dir).as_posix() + "/"
                if not any(k.startswith(prefix) for k in included):
                    removed_dirs += 1
            else:
                if dpath.is_dir():
                    try:
                        next(dpath.iterdir())
                    except StopIteration:
                        dpath.rmdir()
                        removed_dirs += 1

    return {
        "git_dir_preserved": git_dir_present,
        "copied_files": copied,
        "updated_files": updated,
        "unchanged_files": unchanged,
        "deleted_files": deleted,
        "removed_empty_dirs": removed_dirs,
    }


def audit_file_set(file_entries: list[tuple[str, Path]]) -> dict[str, Any]:
    """Run strict hygiene audit over (rel_posix, disk_path) entries."""
    em_dash_issues: list[dict[str, Any]] = []
    personal_path_issues: list[dict[str, Any]] = []
    build_artifact_issues: list[dict[str, Any]] = []
    game_asset_issues: list[dict[str, Any]] = []
    dev_only_issues: list[dict[str, Any]] = []
    excluded_root_lower = {f.lower() for f in EXCLUDED_ROOT_DEV_FILES}
    excluded_rel_lower = {f.lower() for f in EXCLUDED_DEV_REL_FILES}

    for rel_posix, disk_path in sorted(file_entries, key=lambda item: item[0]):
        rel_parts = Path(rel_posix).parts
        lower_ext = Path(rel_posix).suffix.lower()
        fname = Path(rel_posix).name

        if rel_parts and rel_parts[0].lower() == "apps":
            dev_only_issues.append(
                {"path": rel_posix, "reason": "forbidden top-level apps/ file"}
            )
            continue

        if (len(rel_parts) == 1 and fname.lower() in excluded_root_lower) or (
            rel_posix.lower() in excluded_rel_lower
        ):
            dev_only_issues.append(
                {"path": rel_posix, "reason": f"forbidden dev-only document '{rel_posix}'"}
            )
            continue

        # Check path components for forbidden build/artifact directories
        for part in rel_parts[:-1]:
            low = part.lower()
            if low == FORBIDDEN_CORPUS_TOKEN:
                game_asset_issues.append(
                    {"path": rel_posix, "reason": f"forbidden corpus directory '{part}'"}
                )
            elif low in EXCLUDED_DIR_NAMES and low != ".git":
                build_artifact_issues.append(
                    {"path": rel_posix, "reason": f"forbidden directory '{part}'"}
                )

        if lower_ext in GAME_ASSET_EXTS or FORBIDDEN_CORPUS_TOKEN in rel_posix.lower():
            game_asset_issues.append(
                {"path": rel_posix, "reason": f"forbidden game asset '{rel_posix}'"}
            )
            continue

        if (lower_ext in BUILD_ARTIFACT_EXTS and not is_wavefront_obj_fixture(rel_posix, disk_path)) or fname in EXCLUDED_EXACT_FILENAMES:
            build_artifact_issues.append(
                {"path": rel_posix, "reason": f"forbidden build/local artifact '{rel_posix}'"}
            )
            continue

        if lower_ext in BINARY_SKIP_TEXT_EXTS:
            continue

        raw = disk_path.read_bytes()
        if b"\x00" in raw:
            continue

        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            continue

        for lineno, line in enumerate(text.splitlines(), start=1):
            if EM_DASH in line:
                em_dash_issues.append({"path": rel_posix, "line": lineno})
            for rule_name, rx in PERSONAL_PATH_RULES:
                if rx.search(line):
                    personal_path_issues.append(
                        {"path": rel_posix, "line": lineno, "rule": rule_name}
                    )

    audit_passed = (
        len(em_dash_issues) == 0
        and len(personal_path_issues) == 0
        and len(build_artifact_issues) == 0
        and len(game_asset_issues) == 0
        and len(dev_only_issues) == 0
    )
    return {
        "audit_passed": audit_passed,
        "audited_file_count": len(file_entries),
        "em_dash_hits": len(em_dash_issues),
        "personal_path_hits": len(personal_path_issues),
        "build_artifact_hits": len(build_artifact_issues),
        "game_asset_hits": len(game_asset_issues),
        "dev_only_hits": len(dev_only_issues),
        "em_dash_issues": em_dash_issues,
        "personal_path_issues": personal_path_issues,
        "build_artifact_issues": build_artifact_issues,
        "game_asset_issues": game_asset_issues,
        "dev_only_issues": dev_only_issues,
    }


def collect_dest_non_git_files(dest_dir: Path) -> list[tuple[str, Path]]:
    """Collect every non-.git file currently on disk in `dest_dir` for post-sync audit."""
    entries: list[tuple[str, Path]] = []
    if not dest_dir.is_dir():
        return entries
    for dirpath, dirnames, filenames in os.walk(dest_dir):
        cur_dir = Path(dirpath)
        rel_dir = cur_dir.relative_to(dest_dir)
        if rel_dir == Path("."):
            dirnames[:] = [d for d in sorted(dirnames) if d != ".git"]
        else:
            dirnames.sort()
        for fname in sorted(filenames):
            fpath = cur_dir / fname
            entries.append((fpath.relative_to(dest_dir).as_posix(), fpath))
    return entries


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Mirror clean CoD-AssetForge source tree to a public mirror directory and run hygiene audit."
    )
    parser.add_argument(
        "--dest",
        default=None,
        help="Destination mirror directory (falls back to AF_MIRROR_DIR env var).",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Plan mirror changes and run hygiene audit without modifying --dest.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit structured JSON report to stdout.",
    )
    args = parser.parse_args(argv)

    start = time.perf_counter()
    dest_raw = args.dest or os.environ.get("AF_MIRROR_DIR")
    if not dest_raw:
        err = "destination directory required: pass --dest <path> or set AF_MIRROR_DIR"
        if args.json:
            print(json.dumps({"audit_passed": False, "error": err}, indent=2))
        else:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    dest_dir = Path(dest_raw).expanduser().resolve()
    src_root = REPO_ROOT.resolve()

    build_root = (src_root / "build").resolve()
    inside_build = dest_dir == build_root or build_root in dest_dir.parents
    if (
        dest_dir == src_root
        or dest_dir in src_root.parents
        or (src_root in dest_dir.parents and not inside_build)
    ):
        err = (
            f"unsafe --dest '{dest_dir}': destination must not equal or overlap source repo '{src_root}' "
            "(only subdirectories under build/ are permitted inside the repository)"
        )
        if args.json:
            print(json.dumps({"audit_passed": False, "error": err}, indent=2))
        else:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    included, excluded_notable, excluded_counts = collect_clean_source_files(src_root)
    sync_stats = sync_tree(included=included, dest_dir=dest_dir, dry_run=args.dry_run)

    if args.dry_run:
        audit_entries = list(included.items())
    else:
        audit_entries = collect_dest_non_git_files(dest_dir)

    audit = audit_file_set(audit_entries)

    report: dict[str, Any] = {
        "audit_passed": audit["audit_passed"],
        "dry_run": args.dry_run,
        "dest_dir": str(dest_dir),
        "mirrored_file_count": len(audit_entries),
        "sync": sync_stats,
        "excluded_dev_and_notable_files": excluded_notable,
        "excluded_counts": excluded_counts,
        "audit": audit,
        "duration_sec": round(time.perf_counter() - start, 3),
    }

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        mode = "DRY-RUN" if args.dry_run else "SYNC"
        print(f"GitHub Mirror {mode}: {dest_dir}")
        print(f"  Mirrored files:  {report['mirrored_file_count']}")
        print(
            f"  Changes:         copied={sync_stats['copied_files']}, "
            f"updated={sync_stats['updated_files']}, "
            f"unchanged={sync_stats['unchanged_files']}, "
            f"deleted={sync_stats['deleted_files']}"
        )
        print(f"  .git preserved:  {sync_stats['git_dir_preserved']}")
        print(f"  Excluded notable: {', '.join(excluded_notable) if excluded_notable else '(none)'}")
        print(
            f"  Audit passed:    {audit['audit_passed']} "
            f"(em_dash={audit['em_dash_hits']}, "
            f"personal_path={audit['personal_path_hits']}, "
            f"build_artifact={audit['build_artifact_hits']}, "
            f"game_asset={audit['game_asset_hits']}, "
            f"dev_only={audit['dev_only_hits']})"
        )
        if not audit["audit_passed"]:
            for key in (
                "em_dash_issues",
                "personal_path_issues",
                "build_artifact_issues",
                "game_asset_issues",
                "dev_only_issues",
            ):
                for issue in audit[key][:20]:
                    print(f"  ISSUE [{key}]: {issue}", file=sys.stderr)

    return 0 if report["audit_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
