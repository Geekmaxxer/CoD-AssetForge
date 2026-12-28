#!/usr/bin/env python3
"""CoD-AssetForge v1.0.0 LinkerMod-SE v2.1 & AI-Asset End-to-End Test Suite.

100% offline, 100% portable, zero hardcoded machine paths, and strictly read-only
on any optional external corpus:
- All generated fixtures and test outputs go strictly under `--out-dir`
  (default: `build/v1_1_tests`).
- T3 flipbook QA PNG copy is saved to `build/qa_visuals/v1_1_flipbook_sheet.png`
  (or `--qa-visuals-dir`).

Checks:
  T1 build_loose_zero_fastfile         - Zero-FastFile LMSE v2.1.1 loose pack + bootstrap scripts
  T2 build_music_stems_zero_sample_drift - 4 mismatched stems -> 0-sample-drift 48 kHz stereo OGG
  T3 video_to_flipbook_mp4_pingpong    - MP4 -> 512x512 POT ping-pong flipbook + LMSE snippets
  T4 audit_images_anti_slop_and_sfnt   - 8 anti-slop image/icon/seam/blank + SFNT TTF audit cases
  T5 audit_asset_pack_readiness_triage - READY / PARTIAL_REPAIRABLE / INCOMPLETE_BLOCKED + optional CW probe
"""
from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass, field
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import time
from typing import Any
import wave

import numpy as np
from PIL import Image, ImageDraw


REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT_DIR = REPO_ROOT / "build" / "v1_1_tests"
DEFAULT_QA_VISUALS_DIR = REPO_ROOT / "build" / "qa_visuals"


@dataclass
class TestOutcome:
    id: str
    name: str
    status: str  # "passed" | "failed"
    duration_sec: float
    details: dict[str, Any] = field(default_factory=dict)
    errors: list[str] = field(default_factory=list)


# ---------------------------------------------------------------------------
# Portable tool & optional corpus discovery
# ---------------------------------------------------------------------------


def _resolve_existing_file(candidates: list[Path | None]) -> Path | None:
    for cand in candidates:
        if cand is not None and cand.is_file():
            return cand.resolve()
    return None


def _resolve_existing_dir(candidates: list[Path | None]) -> Path | None:
    for cand in candidates:
        if cand is not None and cand.is_dir():
            return cand.resolve()
    return None


def discover_assetforge_exe(explicit: Path | None = None) -> Path | None:
    env_val = os.environ.get("AF_ASSETFORGE_EXE")
    which_val = shutil.which("assetforge.exe") or shutil.which("assetforge")
    return _resolve_existing_file(
        [
            explicit,
            Path(env_val) if env_val else None,
            REPO_ROOT / "build" / "bin" / "assetforge.exe",
            REPO_ROOT / "target" / "release" / "assetforge.exe",
            REPO_ROOT / "target" / "debug" / "assetforge.exe",
            Path(which_val) if which_val else None,
        ]
    )


def discover_ffmpeg_exe() -> Path | None:
    env_val = os.environ.get("AF_FFMPEG_EXE")
    which_val = shutil.which("ffmpeg.exe") or shutil.which("ffmpeg")
    local_app_data = os.environ.get("LOCALAPPDATA")
    winget_cand = (
        Path(local_app_data) / "Microsoft" / "WinGet" / "Links" / "ffmpeg.exe"
        if local_app_data
        else None
    )
    return _resolve_existing_file(
        [
            Path(env_val) if env_val else None,
            Path(which_val) if which_val else None,
            winget_cand,
        ]
    )


def discover_cw_assets_dir(explicit: Path | None = None) -> Path | None:
    env_val = os.environ.get("AF_CW_ASSETS_DIR")
    sibling_cand = REPO_ROOT.parent.parent / "BO1-CW-Overhaul" / "cw-assets"
    return _resolve_existing_dir(
        [
            explicit,
            Path(env_val) if env_val else None,
            sibling_cand,
        ]
    )


# ---------------------------------------------------------------------------
# Subprocess & JSON helpers
# ---------------------------------------------------------------------------


def _run_cli(
    cmd: list[str],
    cwd: Path | None = None,
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env.setdefault("PYTHONUTF8", "1")
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd is not None else str(REPO_ROOT),
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


def _parse_json_stdout(stdout: str, context: str) -> dict[str, Any]:
    raw = (stdout or "").strip()
    if not raw:
        raise ValueError(f"{context}: empty stdout (expected JSON)")
    try:
        parsed = json.loads(raw)
    except json.JSONDecodeError as exc:
        # Fallback: locate first JSON object boundary if trailing/leading logs exist.
        start = raw.find("{")
        end = raw.rfind("}")
        if start != -1 and end > start:
            parsed = json.loads(raw[start : end + 1])
        else:
            raise ValueError(f"{context}: invalid JSON stdout: {exc}") from exc
    if not isinstance(parsed, dict):
        raise ValueError(f"{context}: expected JSON object, got {type(parsed).__name__}")
    return parsed


def _get_field(data: dict[str, Any], *keys: str, default: Any = None) -> Any:
    for key in keys:
        if key in data:
            return data[key]
    return default


def _prepare_clean_dir(path: Path) -> Path:
    if path.exists():
        shutil.rmtree(path)
    path.mkdir(parents=True, exist_ok=True)
    return path


# ---------------------------------------------------------------------------
# Synthetic asset generators (100% clean, procedural, zero copyrighted data)
# ---------------------------------------------------------------------------


def generate_rich_diffuse_png(path: Path, size: int = 256) -> None:
    """Create a rich, tileable, non-blank 256x256 RGBA brushed-metal panel diffuse PNG."""
    path.parent.mkdir(parents=True, exist_ok=True)
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    u = 2.0 * math.pi * x_idx / float(size)
    v = 2.0 * math.pi * y_idx / float(size)

    brushed = 18.0 * np.sin(12.0 * v) + 10.0 * np.cos(6.0 * u + 4.0 * v)
    macro = 36.0 * np.sin(2.0 * u) * np.cos(2.0 * v) + 22.0 * np.cos(3.0 * u - 2.0 * v)
    seams = np.where((x_idx % 64 < 3) | (y_idx % 64 < 3), -42.0, 0.0)
    rivets = np.where(
        (((x_idx % 64) - 10) ** 2 + ((y_idx % 64) - 10) ** 2) <= 12,
        48.0,
        0.0,
    )

    r = np.clip(112.0 + macro + brushed + seams + rivets, 12, 245).astype(np.uint8)
    g = np.clip(118.0 + 0.85 * macro + brushed + seams + rivets * 0.9, 12, 245).astype(np.uint8)
    b = np.clip(126.0 + 0.70 * macro + 0.8 * brushed + seams + rivets * 0.8, 12, 245).astype(np.uint8)
    a = np.full((size, size), 255, dtype=np.uint8)
    rgba = np.stack([r, g, b, a], axis=-1)
    Image.fromarray(rgba, mode="RGBA").save(path, format="PNG")


def generate_secondary_camo_png(path: Path, size: int = 256) -> None:
    """Create a second vibrant periodic RGBA PNG texture."""
    path.parent.mkdir(parents=True, exist_ok=True)
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    u = 2.0 * math.pi * x_idx / float(size)
    v = 2.0 * math.pi * y_idx / float(size)

    r = np.clip(95.0 + 65.0 * np.sin(2.0 * u + v) + 35.0 * np.cos(4.0 * v), 10, 245).astype(np.uint8)
    g = np.clip(125.0 + 55.0 * np.cos(3.0 * u - 2.0 * v) + 30.0 * np.sin(2.0 * u), 10, 245).astype(np.uint8)
    b = np.clip(85.0 + 50.0 * np.sin(3.0 * v + 2.0 * u) + 35.0 * np.cos(u), 10, 245).astype(np.uint8)
    a = np.full((size, size), 255, dtype=np.uint8)
    Image.fromarray(np.stack([r, g, b, a], axis=-1), mode="RGBA").save(path, format="PNG")


def generate_normal_map_png(path: Path, size: int = 128) -> None:
    """Create a valid tangent-space normal map PNG with subtle surface bumps."""
    path.parent.mkdir(parents=True, exist_ok=True)
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    u = 2.0 * math.pi * x_idx / float(size)
    v = 2.0 * math.pi * y_idx / float(size)
    nx = 0.25 * np.sin(4.0 * u)
    ny = 0.25 * np.cos(4.0 * v)
    nz = np.sqrt(np.clip(1.0 - nx * nx - ny * ny, 0.0, 1.0))

    r = np.clip((nx * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)
    g = np.clip((ny * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)
    b = np.clip((nz * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)
    a = np.full((size, size), 255, dtype=np.uint8)
    Image.fromarray(np.stack([r, g, b, a], axis=-1), mode="RGBA").save(path, format="PNG")


def generate_spec_map_png(path: Path, size: int = 128) -> None:
    """Create a synthetic specular+gloss RGBA PNG."""
    path.parent.mkdir(parents=True, exist_ok=True)
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    u = 2.0 * math.pi * x_idx / float(size)
    v = 2.0 * math.pi * y_idx / float(size)
    spec = np.clip(90.0 + 45.0 * np.sin(2.0 * u) * np.cos(2.0 * v), 20, 210).astype(np.uint8)
    gloss = np.clip(140.0 + 50.0 * np.cos(3.0 * u + v), 30, 235).astype(np.uint8)
    Image.fromarray(np.stack([spec, spec, spec, gloss], axis=-1), mode="RGBA").save(
        path, format="PNG"
    )


def generate_synthetic_weaponfile(path: Path) -> None:
    """Write a minimal valid CoD T5 WEAPONFILE\\ InfoString."""
    path.parent.mkdir(parents=True, exist_ok=True)
    pairs = [
        ("displayName", "WEAPON_AF_CARBINE_TEST"),
        ("weaponType", "bullet"),
        ("weaponClass", "rifle"),
        ("fireType", "Full Auto"),
        ("damage", "95"),
        ("minDamage", "45"),
        ("clipSize", "30"),
        ("maxAmmo", "240"),
        ("startAmmo", "120"),
        ("fireTime", "0.095"),
        ("reloadTime", "1.65"),
        ("reloadEmptyTime", "2.10"),
        ("adsTransInTime", "0.22"),
        ("adsTransOutTime", "0.20"),
        ("gunModel", "viewmodel_af_carbine"),
        ("worldModel", "worldmodel_af_carbine"),
        ("fireSoundPlayer", "wpn_af_carbine_fire_plr"),
        ("idleAnim", "viewmodel_af_carbine_idle"),
        ("fireAnim", "viewmodel_af_carbine_fire"),
        ("reloadAnim", "viewmodel_af_carbine_reload"),
    ]
    body = "\\".join(f"{k}\\{v}" for k, v in pairs)
    path.write_text(f"WEAPONFILE\\{body}\n", encoding="utf-8")


def generate_synthetic_wav(
    path: Path,
    duration_sec: float,
    sample_rate: int,
    channels: int,
    freq_hz: float,
    amplitude: float = 0.55,
    percussive: bool = False,
) -> None:
    """Write a deterministic 16-bit PCM WAV file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    num_frames = max(1, int(round(duration_sec * sample_rate)))
    t = np.arange(num_frames, dtype=np.float64) / float(sample_rate)

    if percussive:
        env = np.exp(-t * 14.0)
        sig_l = amplitude * env * (
            0.55 * np.sin(2.0 * math.pi * freq_hz * t)
            + 0.30 * np.sin(2.0 * math.pi * (freq_hz * 2.3) * t)
            + 0.15 * np.sin(2.0 * math.pi * (freq_hz * 5.1) * t)
        )
        sig_r = amplitude * env * (
            0.55 * np.sin(2.0 * math.pi * (freq_hz * 1.01) * t + 0.2)
            + 0.30 * np.sin(2.0 * math.pi * (freq_hz * 2.27) * t)
            + 0.15 * np.sin(2.0 * math.pi * (freq_hz * 5.05) * t)
        )
    else:
        # Smooth multi-harmonic musical stem without sharp clipping transients.
        fade = np.minimum(1.0, np.minimum(t * 25.0, (duration_sec - t) * 25.0))
        fade = np.clip(fade, 0.0, 1.0)
        sig_l = amplitude * fade * (
            0.60 * np.sin(2.0 * math.pi * freq_hz * t)
            + 0.28 * np.sin(2.0 * math.pi * (freq_hz * 1.5) * t + 0.35)
            + 0.12 * np.sin(2.0 * math.pi * (freq_hz * 2.0) * t + 0.70)
        )
        sig_r = amplitude * fade * (
            0.60 * np.sin(2.0 * math.pi * freq_hz * t + 0.15)
            + 0.28 * np.sin(2.0 * math.pi * (freq_hz * 1.5) * t + 0.65)
            + 0.12 * np.sin(2.0 * math.pi * (freq_hz * 2.0) * t + 1.05)
        )

    if channels == 1:
        interleaved = sig_l
    else:
        interleaved = np.empty(num_frames * 2, dtype=np.float64)
        interleaved[0::2] = sig_l
        interleaved[1::2] = sig_r

    pcm = np.clip(np.round(interleaved * 32767.0), -32768, 32767).astype("<i2")
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(channels)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm.tobytes())


def _sfnt_checksum(data: bytes) -> int:
    padded = data + (b"\x00" * ((4 - (len(data) % 4)) % 4))
    total = 0
    for i in range(0, len(padded), 4):
        (val,) = struct.unpack(">I", padded[i : i + 4])
        total = (total + val) & 0xFFFFFFFF
    return total


def generate_minimal_valid_ttf(path: Path) -> None:
    """Build a minimal structurally valid SFNT TrueType .ttf file.

    Includes valid sorted `cmap` (Windows Unicode BMP 3/1 format 4), `glyf`,
    `head` (54 bytes, unitsPerEm=1000), `hhea` (36 bytes), `loca`, and `maxp`
    (32 bytes, numGlyphs=2) tables.
    """
    path.parent.mkdir(parents=True, exist_ok=True)

    # head (54 bytes): unitsPerEm=1000 at offset 18
    head = struct.pack(
        ">HHIIIHHQQhhhhHHhhh",
        1,              # majorVersion
        0,              # minorVersion
        0x00010000,     # fontRevision
        0,              # checkSumAdjustment (patched below)
        0x5F0F3CF5,     # magicNumber
        0,              # flags
        1000,           # unitsPerEm
        0,              # created
        0,              # modified
        0,              # xMin
        0,              # yMin
        500,            # xMax
        700,            # yMax
        0,              # macStyle
        8,              # lowestRecPPEM
        2,              # fontDirectionHint
        0,              # indexToLocFormat (short offsets)
        0,              # glyphDataFormat
    )
    assert len(head) == 54

    # hhea (36 bytes)
    hhea = struct.pack(
        ">HHhhhHhhhhhhhhhhhH",
        1, 0,           # major, minor
        800, -200, 0,   # ascent, descent, lineGap
        600,            # advanceWidthMax
        0, 0, 500,      # minLeftSideBearing, minRightSideBearing, xMaxExtent
        1, 0, 0,        # caretSlopeRise, caretSlopeRun, caretOffset
        0, 0, 0, 0,     # reserved
        0,              # metricDataFormat
        2,              # numberOfHMetrics
    )
    assert len(hhea) == 36

    # maxp (32 bytes, v1.0): numGlyphs=2 at offset 4
    maxp = struct.pack(">IH" + "H" * 13, 0x00010000, 2, *([0] * 13))
    assert len(maxp) == 32

    # cmap (44 bytes): header (4) + 1 encoding record Windows 3/1 (8) + format 4 subtable (32)
    cmap_format4 = struct.pack(
        ">HHHHHHHHHHHHhhHH",
        4,              # format
        32,             # length
        0,              # language
        4,              # segCountX2 (2 segments)
        4,              # searchRange
        1,              # entrySelector
        0,              # rangeShift
        0x0041, 0xFFFF, # endCode['A', sentinel]
        0,              # reservedPad
        0x0041, 0xFFFF, # startCode['A', sentinel]
        -64, 1,         # idDelta ('A' 0x41 -> glyph 1, 0xFFFF -> 0)
        0, 0,           # idRangeOffset
    )
    assert len(cmap_format4) == 32
    cmap = struct.pack(">HHHHI", 0, 1, 3, 1, 12) + cmap_format4
    assert len(cmap) == 44

    # loca (short format, numGlyphs + 1 = 3 uint16s) + minimal glyf
    loca = struct.pack(">HHH", 0, 0, 0)
    glyf = b"\x00\x00\x00\x00"

    # Tables sorted strictly in ascending tag order per SFNT spec
    tables: list[tuple[bytes, bytes]] = [
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"loca", loca),
        (b"maxp", maxp),
    ]

    num_tables = len(tables)
    max_pow2 = 1
    entry_selector = 0
    while max_pow2 * 2 <= num_tables:
        max_pow2 *= 2
        entry_selector += 1
    search_range = max_pow2 * 16
    range_shift = num_tables * 16 - search_range

    header = struct.pack(
        ">IHHHH",
        0x00010000,
        num_tables,
        search_range,
        entry_selector,
        range_shift,
    )

    offset = 12 + num_tables * 16
    directory = bytearray()
    payload = bytearray()
    head_offset = 0

    for tag, data in tables:
        if tag == b"head":
            head_offset = offset
        csum = _sfnt_checksum(data)
        directory.extend(struct.pack(">4sIII", tag, csum, offset, len(data)))
        padded = data + (b"\x00" * ((4 - (len(data) % 4)) % 4))
        payload.extend(padded)
        offset += len(padded)

    font_bytes = bytearray(header + directory + payload)
    whole_csum = _sfnt_checksum(bytes(font_bytes))
    adj = (0xB1B0AFBA - whole_csum) & 0xFFFFFFFF
    struct.pack_into(">I", font_bytes, head_offset + 8, adj)

    path.write_bytes(bytes(font_bytes))


def generate_corrupt_ttf(path: Path) -> None:
    """Write a truncated/corrupt .ttf file that SFNT auditing must reject."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"NOTAFONT\x00\x01")


def generate_valid_obj(path: Path) -> None:
    """Write a clean valid triangulated Wavefront .obj mesh."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lines = [
        "# Synthetic clean OBJ mesh for CoD-AssetForge v1.0.0 readiness test",
        "o ready_rifle_mesh",
        "v 0.0 0.0 0.0",
        "v 12.0 0.0 0.0",
        "v 12.0 2.0 0.0",
        "v 0.0 2.0 0.0",
        "v 0.0 0.0 3.0",
        "v 12.0 0.0 3.0",
        "v 12.0 2.0 3.0",
        "v 0.0 2.0 3.0",
        "vt 0.0 0.0",
        "vt 1.0 0.0",
        "vt 1.0 1.0",
        "vt 0.0 1.0",
        "vn 0.0 0.0 1.0",
        "vn 0.0 0.0 -1.0",
        "vn 0.0 -1.0 0.0",
        "vn 0.0 1.0 0.0",
        "vn 1.0 0.0 0.0",
        "vn -1.0 0.0 0.0",
        "usemtl mtl_ready_rifle",
        "f 1/1/2 3/3/2 2/2/2",
        "f 1/1/2 4/4/2 3/3/2",
        "f 5/1/1 6/2/1 7/3/1",
        "f 5/1/1 7/3/1 8/4/1",
        "f 1/1/3 2/2/3 6/3/3",
        "f 1/1/3 6/3/3 5/4/3",
        "f 3/1/4 4/2/4 8/3/4",
        "f 3/1/4 8/3/4 7/4/4",
        "f 2/1/5 3/2/5 7/3/5",
        "f 2/1/5 7/3/5 6/4/5",
        "f 4/1/6 1/2/6 5/3/6",
        "f 4/1/6 5/3/6 8/4/6",
    ]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def generate_xmodel_export_with_bones(path: Path, num_bones: int, material_name: str) -> None:
    """Write a valid CoD ASCII .xmodel_export v6 file with `num_bones` bones."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lines: list[str] = [
        "// Synthetic xmodel_export v6 for CoD-AssetForge v1.0.0 readiness test",
        "MODEL",
        "VERSION 6",
        "",
        f"NUMBONES {num_bones}",
    ]
    for i in range(num_bones):
        parent = -1 if i == 0 else (i - 1 if i < 20 else (i % 16))
        name = "tag_origin" if i == 0 else f"j_boss_bone_{i:03d}"
        lines.append(f'BONE {i} {parent} "{name}"')
    lines.append("")

    for i in range(num_bones):
        z_off = float(i) * 0.45
        lines.extend(
            [
                f"BONE {i}",
                f"OFFSET 0.000000, 0.000000, {z_off:.6f}",
                "SCALE 1.000000, 1.000000, 1.000000",
                "X 1.000000, 0.000000, 0.000000",
                "Y 0.000000, 1.000000, 0.000000",
                "Z 0.000000, 0.000000, 1.000000",
                "",
            ]
        )

    last_bone = max(0, num_bones - 1)
    verts = [
        ((0.0, 0.0, 0.0), [(0, 1.0)]),
        ((10.0, 0.0, 0.0), [(min(1, last_bone), 0.5), (last_bone, 0.5)]),
        ((5.0, 0.0, 12.0), [(last_bone, 1.0)]),
    ]
    lines.append(f"NUMVERTS {len(verts)}")
    for vi, (pos, weights) in enumerate(verts):
        lines.append(f"VERT {vi}")
        lines.append(f"OFFSET {pos[0]:.6f}, {pos[1]:.6f}, {pos[2]:.6f}")
        lines.append(f"BONES {len(weights)}")
        for bi, w in weights:
            lines.append(f"BONE {bi} {w:.6f}")
        lines.append("")

    lines.extend(
        [
            "NUMFACES 1",
            "TRI 0 0 0 0",
            "VERT 0",
            "NORMAL 0.000000 1.000000 0.000000",
            "COLOR 1.000000 1.000000 1.000000 1.000000",
            "UV 1 0.000000 0.000000",
            "VERT 1",
            "NORMAL 0.000000 1.000000 0.000000",
            "COLOR 1.000000 1.000000 1.000000 1.000000",
            "UV 1 1.000000 0.000000",
            "VERT 2",
            "NORMAL 0.000000 1.000000 0.000000",
            "COLOR 1.000000 1.000000 1.000000 1.000000",
            "UV 1 0.500000 1.000000",
            "",
            "NUMOBJECTS 1",
            'OBJECT 0 "boss_body"',
            "",
            "NUMMATERIALS 1",
            f'MATERIAL 0 "{material_name}" "Lambert" "{material_name}_c.png"',
            "COLOR 1.000000 1.000000 1.000000 1.000000",
            "TRANSPARENCY 0.000000 0.000000 0.000000 1.000000",
            "AMBIENTCOLOR 0.000000 0.000000 0.000000 1.000000",
            "INCANDESCENCE 0.000000 0.000000 0.000000 1.000000",
            "COEFFS 0.800000 0.000000",
            "GLOW 0.000000 0",
            "REFRACTIVE 6 1.000000",
            "SPECULARCOLOR 0.500000 0.500000 0.500000 1.000000",
            "REFLECTIVECOLOR 0.000000 0.000000 0.000000 1.000000",
            "REFLECTIVE 1 0.500000",
            "BLINN -1.000000 -1.000000",
            "PHONG -1.000000",
            "",
        ]
    )
    path.write_text("\n".join(lines), encoding="utf-8")


def generate_xanim_export(path: Path, num_frames: int = 8) -> None:
    """Write a valid CoD ASCII .xanim_export v3 file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    lines: list[str] = [
        "// Synthetic xanim_export v3 for CoD-AssetForge v1.0.0 readiness test",
        "ANIMATION",
        "VERSION 3",
        "",
        "NUMPARTS 2",
        'PART 0 "tag_origin"',
        'PART 1 "j_gun"',
        "",
        "FRAMERATE 30",
        f"NUMFRAMES {num_frames}",
        "",
    ]
    for fidx in range(num_frames):
        offset_x = 0.05 * math.sin(2.0 * math.pi * fidx / max(1, num_frames))
        lines.extend(
            [
                f"FRAME {fidx}",
                "PART 0",
                "OFFSET 0.000000, 0.000000, 0.000000",
                "SCALE 1.000000, 1.000000, 1.000000",
                "X 1.000000, 0.000000, 0.000000",
                "Y 0.000000, 1.000000, 0.000000",
                "Z 0.000000, 0.000000, 1.000000",
                "",
                "PART 1",
                f"OFFSET {offset_x:.6f}, 0.000000, 0.000000",
                "SCALE 1.000000, 1.000000, 1.000000",
                "X 1.000000, 0.000000, 0.000000",
                "Y 0.000000, 1.000000, 0.000000",
                "Z 0.000000, 0.000000, 1.000000",
                "",
            ]
        )
    lines.append("NOTETRACKS")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def generate_corrupt_xmodel_bin(path: Path) -> None:
    """Write a deliberately corrupted .xmodel_bin payload."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"*LZ4*\xff\xff\xff\xffCORRUPT_TRUNCATED_XMODEL_PAYLOAD")


# ---------------------------------------------------------------------------
# T1: build_loose_zero_fastfile
# ---------------------------------------------------------------------------


def run_t1_build_loose(exe: Path, out_root: Path) -> TestOutcome:
    t0 = time.perf_counter()
    errors: list[str] = []
    details: dict[str, Any] = {}

    work_dir = _prepare_clean_dir(out_root / "t1_build_loose")
    inputs_dir = work_dir / "inputs"
    pack_out = work_dir / "pack_out"
    inputs_dir.mkdir(parents=True, exist_ok=True)

    diffuse_png = inputs_dir / "textures" / "af_rifle_c.png"
    second_png = inputs_dir / "textures" / "af_camo_alt.png"
    weapon_file = inputs_dir / "weapons" / "af_carbine_zm"
    fire_wav = inputs_dir / "audio" / "af_carbine_fire.wav"
    font_ttf = inputs_dir / "fonts" / "af_hud_font.ttf"

    generate_rich_diffuse_png(diffuse_png, size=256)
    generate_secondary_camo_png(second_png, size=256)
    generate_synthetic_weaponfile(weapon_file)
    generate_synthetic_wav(
        fire_wav,
        duration_sec=0.35,
        sample_rate=44_100,
        channels=1,
        freq_hz=180.0,
        amplitude=0.70,
        percussive=True,
    )
    generate_minimal_valid_ttf(font_ttf)

    spec_obj: dict[str, Any] = {
        "mod_name": "af_v1_1_loose_test",
        "author": "CoDAssetForgeQA",
        "version": "1.0.0",
        "lmse_min_version": "2.1.1",
        "description": "Synthetic zero-FastFile LinkerMod-SE v2.1.1 loose pack test.",
        "textures": [
            {
                "name": "af_rifle_c",
                "source": "textures/af_rifle_c.png",
                "derive_normal": True,
                "derive_spec_roughness": True,
                "output_format": "dds",
                "normal_strength": 1.25,
                "roughness_bias": 0.0,
                "srgb": True,
            },
            {
                "name": "af_camo_alt",
                "source": "textures/af_camo_alt.png",
                "derive_normal": False,
                "derive_spec_roughness": False,
                "output_format": "png",
                "srgb": True,
            },
        ],
        "weapon_profiles": [
            {
                "weapon": "m1911_zm",
                "weaponfile_path": "weapons/af_carbine_zm",
                "display_name": "AF Test Carbine",
                "damage": 120,
                "min_damage": 60,
                "clip_size": 30,
                "max_ammo": 240,
                "fire_time": 0.095,
                "reload_time": 1.65,
                "camo_texture": "af_rifle_c",
            }
        ],
        "sound_overrides": [
            {
                "alias": "wpn_af_carbine_fire_plr",
                "source": "audio/af_carbine_fire.wav",
                "volume": 0.92,
                "pitch_min": 0.96,
                "pitch_max": 1.04,
                "looping": False,
                "output_format": "ogg",
            }
        ],
        "fonts": [
            {
                "name": "objectivefont",
                "source": "fonts/af_hud_font.ttf",
                "pixel_height": 32,
            }
        ],
        "generate_gsc_bootstrap": True,
        "generate_gscpp_bootstrap": True,
    }
    spec_path = inputs_dir / "loose_spec.json"
    spec_path.write_text(json.dumps(spec_obj, indent=2) + "\n", encoding="utf-8")

    cmd = [
        str(exe),
        "--json",
        "build-loose",
        "--spec",
        str(spec_path),
        "--out-dir",
        str(pack_out),
    ]
    proc = _run_cli(cmd, cwd=inputs_dir)
    details["returncode"] = proc.returncode
    if proc.returncode != 0:
        errors.append(
            f"build-loose exited with code {proc.returncode}: {(proc.stderr or proc.stdout).strip()[-600:]}"
        )
        return TestOutcome("T1", "build_loose_zero_fastfile", "failed", round(time.perf_counter() - t0, 3), details, errors)

    try:
        receipt = _parse_json_stdout(proc.stdout, "T1 build-loose")
    except ValueError as exc:
        errors.append(str(exc))
        return TestOutcome("T1", "build_loose_zero_fastfile", "failed", round(time.perf_counter() - t0, 3), details, errors)

    ok_flag = _get_field(receipt, "ok", default=None)
    ff_created = _get_field(receipt, "fastFilesCreated", "fast_files_created", default=None)
    details["ok"] = ok_flag
    details["fastFilesCreated"] = ff_created

    if ok_flag is not True:
        errors.append(f"expected receipt ok == true, got {ok_flag!r}")
    if ff_created != 0:
        errors.append(f"expected fastFilesCreated == 0, got {ff_created!r}")

    ff_files = [
        str(p.relative_to(pack_out)).replace("\\", "/")
        for p in pack_out.rglob("*")
        if p.is_file() and p.suffix.lower() == ".ff"
    ]
    details["ff_files_found"] = ff_files
    if ff_files:
        errors.append(f"expected ZERO .ff files under pack_out, found: {ff_files}")

    # Validate lmse.json
    lmse_path = pack_out / "lmse.json"
    if not lmse_path.is_file():
        errors.append("missing lmse.json in loose pack output")
    else:
        try:
            lmse_data = json.loads(lmse_path.read_text(encoding="utf-8"))
            min_ver = lmse_data.get("min_lmse_version")
            details["min_lmse_version"] = min_ver
            if min_ver != "2.1.1":
                errors.append(f"expected lmse.json min_lmse_version == '2.1.1', got {min_ver!r}")
        except Exception as exc:
            errors.append(f"invalid lmse.json: {exc}")

    # Validate required loose JSON manifests
    required_manifests = [
        "se_textures.json",
        "se_weapon_profiles.json",
        "se_sound_overrides.json",
        "se_fonts.json",
    ]
    found_manifests: dict[str, str] = {}
    for mname in required_manifests:
        direct = pack_out / mname
        cand = direct if direct.is_file() else next((p for p in pack_out.rglob(mname) if p.is_file()), None)
        if cand is None:
            errors.append(f"missing required manifest: {mname}")
        else:
            found_manifests[mname] = str(cand.relative_to(pack_out)).replace("\\", "/")
            try:
                json.loads(cand.read_text(encoding="utf-8"))
            except Exception as exc:
                errors.append(f"manifest {mname} is not valid JSON: {exc}")
    details["manifests"] = found_manifests

    # Validate bootstrap scripts and required LinkerMod-SE v2.1.1 API calls
    required_calls = [
        "SE_LoadImage",
        "SE_CreateWeaponProfile",
        "SE_OverrideSoundAlias",
        "SE_LoadFont",
    ]
    for rel_script in ("scripts/af_loose_bootstrap.gsc", "scripts/af_loose_bootstrap.gscpp"):
        script_path = pack_out / rel_script
        if not script_path.is_file():
            errors.append(f"missing bootstrap script: {rel_script}")
            continue
        content = script_path.read_text(encoding="utf-8", errors="replace")
        missing_calls = [call for call in required_calls if call not in content]
        if missing_calls:
            errors.append(f"{rel_script} missing required LMSE API calls: {missing_calls}")
    details["bootstrap_scripts_checked"] = [
        "scripts/af_loose_bootstrap.gsc",
        "scripts/af_loose_bootstrap.gscpp",
    ]

    status = "passed" if not errors else "failed"
    return TestOutcome("T1", "build_loose_zero_fastfile", status, round(time.perf_counter() - t0, 3), details, errors)


# ---------------------------------------------------------------------------
# T2: build_music_stems_zero_sample_drift
# ---------------------------------------------------------------------------


def run_t2_music_stems(exe: Path, ffmpeg_exe: Path | None, out_root: Path) -> TestOutcome:
    t0 = time.perf_counter()
    errors: list[str] = []
    details: dict[str, Any] = {}

    if ffmpeg_exe is None:
        errors.append("ffmpeg executable not found (set AF_FFMPEG_EXE or add ffmpeg to PATH)")
        return TestOutcome("T2", "build_music_stems_zero_sample_drift", "failed", round(time.perf_counter() - t0, 3), details, errors)

    work_dir = _prepare_clean_dir(out_root / "t2_music_stems")
    inputs_dir = work_dir / "inputs"
    stems_out = work_dir / "stems_out"
    inputs_dir.mkdir(parents=True, exist_ok=True)

    stem_specs = [
        ("ambient", 1.80, 44_100, 1, 220.0),
        ("tension", 2.05, 48_000, 2, 277.18),
        ("combat", 1.92, 44_100, 2, 329.63),
        ("boss", 2.15, 48_000, 1, 164.81),
    ]
    stem_paths: dict[str, Path] = {}
    for name, dur, sr, ch, freq in stem_specs:
        wav_path = inputs_dir / f"{name}.wav"
        generate_synthetic_wav(wav_path, dur, sr, ch, freq, amplitude=0.55, percussive=False)
        stem_paths[name] = wav_path

    cmd = [
        str(exe),
        "--json",
        "build-music-stems",
        "--group-id",
        "af_test_ost",
        "--stem",
        f"ambient={stem_paths['ambient']}",
        "--stem",
        f"tension={stem_paths['tension']}",
        "--stem",
        f"combat={stem_paths['combat']}",
        "--stem",
        f"boss={stem_paths['boss']}",
        "--out-dir",
        str(stems_out),
        "--loop-fade-ms",
        "30",
        "--lufs",
        "-16.0",
        "--true-peak",
        "-1.0",
    ]
    proc = _run_cli(cmd)
    details["returncode"] = proc.returncode
    if proc.returncode != 0:
        errors.append(
            f"build-music-stems exited with code {proc.returncode}: {(proc.stderr or proc.stdout).strip()[-600:]}"
        )
        return TestOutcome("T2", "build_music_stems_zero_sample_drift", "failed", round(time.perf_counter() - t0, 3), details, errors)

    try:
        receipt = _parse_json_stdout(proc.stdout, "T2 build-music-stems")
    except ValueError as exc:
        errors.append(str(exc))
        return TestOutcome("T2", "build_music_stems_zero_sample_drift", "failed", round(time.perf_counter() - t0, 3), details, errors)

    zero_drift = _get_field(receipt, "zeroSampleDrift", "zero_sample_drift")
    max_drift = _get_field(receipt, "maxDriftSamples", "max_drift_samples")
    sample_rate = _get_field(receipt, "sampleRate", "sample_rate")
    channels = _get_field(receipt, "channels")
    details.update(
        {
            "zeroSampleDrift": zero_drift,
            "maxDriftSamples": max_drift,
            "sampleRate": sample_rate,
            "channels": channels,
        }
    )

    if zero_drift is not True:
        errors.append(f"expected zeroSampleDrift == true, got {zero_drift!r}")
    if max_drift != 0:
        errors.append(f"expected maxDriftSamples == 0, got {max_drift!r}")
    if sample_rate != 48_000:
        errors.append(f"expected sampleRate == 48000, got {sample_rate!r}")
    if channels != 2:
        errors.append(f"expected channels == 2, got {channels!r}")

    manifest_path = stems_out / "music_group.json"
    if not manifest_path.is_file():
        errors.append("missing music_group.json in music stems output directory")
    else:
        try:
            json.loads(manifest_path.read_text(encoding="utf-8"))
        except Exception as exc:
            errors.append(f"music_group.json is invalid JSON: {exc}")

    # Independently decode all 4 emitted .ogg stems via ffmpeg and verify exact sample counts & peak ceiling.
    decoded_frames: dict[str, int] = {}
    decoded_peaks: dict[str, float] = {}
    for name, _, _, _, _ in stem_specs:
        ogg_path = stems_out / f"{name}.ogg"
        if not ogg_path.is_file():
            errors.append(f"missing emitted stem OGG: {ogg_path.name}")
            continue
        dec = subprocess.run(
            [
                str(ffmpeg_exe),
                "-v",
                "error",
                "-i",
                str(ogg_path),
                "-f",
                "f32le",
                "-ac",
                "2",
                "-ar",
                "48000",
                "pipe:1",
            ],
            capture_output=True,
            check=False,
        )
        if dec.returncode != 0:
            errors.append(
                f"ffmpeg decode failed for {ogg_path.name}: {dec.stderr.decode('utf-8', errors='replace').strip()}"
            )
            continue
        raw = dec.stdout
        if len(raw) == 0 or (len(raw) % 8) != 0:
            errors.append(f"decoded PCM length invalid for {ogg_path.name}: {len(raw)} bytes")
            continue
        samples = np.frombuffer(raw, dtype="<f4")
        frame_count = int(samples.size // 2)
        max_abs = float(np.max(np.abs(samples)))
        decoded_frames[name] = frame_count
        decoded_peaks[name] = round(max_abs, 6)
        if max_abs > 0.90:
            errors.append(
                f"stem {name}.ogg max abs sample amplitude {max_abs:.4f} exceeds 0.90 (-0.91 dBTP ceiling)"
            )

    details["ffmpeg_decoded_frames"] = decoded_frames
    details["ffmpeg_max_abs_amplitude"] = decoded_peaks

    if len(decoded_frames) == 4:
        counts = list(decoded_frames.values())
        drift = max(counts) - min(counts)
        details["ffmpeg_measured_drift_samples"] = drift
        if min(counts) <= 0:
            errors.append(f"decoded stem frame counts must be > 0, got {decoded_frames}")
        if drift != 0:
            errors.append(f"independent ffmpeg decode detected non-zero sample drift ({drift}): {decoded_frames}")
    else:
        errors.append(f"expected 4 decoded OGG stems, only decoded {len(decoded_frames)}")

    status = "passed" if not errors else "failed"
    return TestOutcome(
        "T2", "build_music_stems_zero_sample_drift", status, round(time.perf_counter() - t0, 3), details, errors
    )


# ---------------------------------------------------------------------------
# T3: video_to_flipbook_mp4_pingpong
# ---------------------------------------------------------------------------


def run_t3_video_flipbook(
    exe: Path,
    ffmpeg_exe: Path | None,
    out_root: Path,
    qa_visuals_dir: Path,
) -> TestOutcome:
    t0 = time.perf_counter()
    errors: list[str] = []
    details: dict[str, Any] = {}

    if ffmpeg_exe is None:
        errors.append("ffmpeg executable not found (set AF_FFMPEG_EXE or add ffmpeg to PATH)")
        return TestOutcome("T3", "video_to_flipbook_mp4_pingpong", "failed", round(time.perf_counter() - t0, 3), details, errors)

    work_dir = _prepare_clean_dir(out_root / "t3_video_flipbook")
    clip_mp4 = work_dir / "inputs" / "synthetic_testsrc2.mp4"
    clip_mp4.parent.mkdir(parents=True, exist_ok=True)
    sheet_png = work_dir / "out" / "af_monitor_flipbook.png"
    sheet_png.parent.mkdir(parents=True, exist_ok=True)

    # Generate real synthetic 1.5s MP4 video via ffmpeg testsrc2
    gen_cmd = [
        str(ffmpeg_exe),
        "-y",
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=duration=1.5:size=160x160:rate=20",
        "-pix_fmt",
        "yuv420p",
        str(clip_mp4),
    ]
    gen_proc = subprocess.run(gen_cmd, capture_output=True, text=True, check=False)
    if gen_proc.returncode != 0 or not clip_mp4.is_file():
        errors.append(f"failed to synthesize MP4 video via ffmpeg: {gen_proc.stderr.strip()}")
        return TestOutcome("T3", "video_to_flipbook_mp4_pingpong", "failed", round(time.perf_counter() - t0, 3), details, errors)

    cmd = [
        str(exe),
        "--json",
        "video-to-flipbook",
        "--input",
        str(clip_mp4),
        "--out",
        str(sheet_png),
        "--cols",
        "4",
        "--rows",
        "4",
        "--tile-size",
        "128",
        "--fps",
        "15",
        "--loop-mode",
        "pingpong",
        "--target-image",
        "af_monitor_screen",
        "--overlay-id",
        "af_holo_hud",
    ]
    proc = _run_cli(cmd)
    details["returncode"] = proc.returncode
    if proc.returncode != 0:
        errors.append(
            f"video-to-flipbook exited with code {proc.returncode}: {(proc.stderr or proc.stdout).strip()[-600:]}"
        )
        return TestOutcome("T3", "video_to_flipbook_mp4_pingpong", "failed", round(time.perf_counter() - t0, 3), details, errors)

    try:
        receipt = _parse_json_stdout(proc.stdout, "T3 video-to-flipbook")
    except ValueError as exc:
        errors.append(str(exc))
        return TestOutcome("T3", "video_to_flipbook_mp4_pingpong", "failed", round(time.perf_counter() - t0, 3), details, errors)

    if not sheet_png.is_file():
        errors.append(f"missing output flipbook PNG: {sheet_png}")
    else:
        with Image.open(sheet_png) as img:
            width, height = img.size
            arr = np.asarray(img.convert("RGBA"), dtype=np.float64)
        rgb_std = float(np.std(arr[:, :, :3]))
        details["sheet_dimensions"] = [width, height]
        details["sheet_rgb_std"] = round(rgb_std, 3)
        if (width, height) != (512, 512):
            errors.append(f"expected flipbook PNG dimensions 512x512, got {width}x{height}")
        if rgb_std <= 10.0:
            errors.append(f"expected non-blank flipbook PNG (std > 10), got std={rgb_std:.3f}")

        # Copy QA visual sheet for read_file inspection
        qa_visuals_dir.mkdir(parents=True, exist_ok=True)
        qa_copy = qa_visuals_dir / "v1_1_flipbook_sheet.png"
        shutil.copy2(sheet_png, qa_copy)
        details["qa_visual_copy"] = str(qa_copy).replace("\\", "/")

    meta_json = sheet_png.with_name(f"{sheet_png.stem}.flipbook.json")
    if not meta_json.is_file():
        # Check receipt metaJsonPath if customized
        meta_from_receipt = _get_field(receipt, "metaJsonPath", "meta_json_path")
        if meta_from_receipt and Path(meta_from_receipt).is_file():
            meta_json = Path(meta_from_receipt)
    if not meta_json.is_file():
        errors.append(f"missing sibling flipbook metadata JSON: {meta_json}")
    else:
        try:
            meta = json.loads(meta_json.read_text(encoding="utf-8"))
        except Exception as exc:
            errors.append(f"invalid flipbook metadata JSON: {exc}")
            meta = {}
        cols = _get_field(meta, "cols")
        rows = _get_field(meta, "rows")
        frame_count = _get_field(meta, "frameCount", "frame_count")
        sheet_w = _get_field(meta, "sheetWidth", "sheet_width")
        sheet_h = _get_field(meta, "sheetHeight", "sheet_height")
        snippets_blob = json.dumps(meta.get("snippets", {}))
        details["meta"] = {
            "cols": cols,
            "rows": rows,
            "frameCount": frame_count,
            "sheetWidth": sheet_w,
            "sheetHeight": sheet_h,
        }
        if cols != 4:
            errors.append(f"expected cols == 4, got {cols!r}")
        if rows != 4:
            errors.append(f"expected rows == 4, got {rows!r}")
        if frame_count != 16:
            errors.append(f"expected frameCount == 16, got {frame_count!r}")
        if sheet_w != 512 or sheet_h != 512:
            errors.append(f"expected sheetWidth/sheetHeight == 512/512, got {sheet_w!r}/{sheet_h!r}")
        if "SE_LoadAnimatedImage" not in snippets_blob:
            errors.append("flipbook metadata snippets missing SE_LoadAnimatedImage")
        if "SE_OverlaySprite" not in snippets_blob:
            errors.append("flipbook metadata snippets missing SE_OverlaySprite")

    status = "passed" if not errors else "failed"
    return TestOutcome("T3", "video_to_flipbook_mp4_pingpong", status, round(time.perf_counter() - t0, 3), details, errors)


# ---------------------------------------------------------------------------
# T4: audit_images_anti_slop_and_sfnt
# ---------------------------------------------------------------------------


def _make_clean_perk_icon(path: Path, size: int = 128) -> None:
    """Case 1: Clean RGBA transparent perk icon with crisp non-white foreground."""
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.ellipse((24, 24, size - 24, size - 24), fill=(165, 32, 32, 255), outline=(220, 175, 45, 255), width=5)
    draw.rectangle((56, 38, 72, 90), fill=(235, 195, 65, 255))
    draw.rectangle((38, 56, 90, 72), fill=(235, 195, 65, 255))
    img.save(path, format="PNG")


def _make_fake_checkerboard_icon(path: Path, size: int = 128) -> None:
    """Case 2: Fake baked gray/white checkerboard opaque icon."""
    arr = np.zeros((size, size, 4), dtype=np.uint8)
    y_idx, x_idx = np.mgrid[0:size, 0:size]
    checker = ((x_idx // 8) + (y_idx // 8)) % 2
    luma = np.where(checker == 0, 204, 255).astype(np.uint8)
    arr[:, :, 0] = luma
    arr[:, :, 1] = luma
    arr[:, :, 2] = luma
    arr[:, :, 3] = 255
    img = Image.fromarray(arr, mode="RGBA")
    draw = ImageDraw.Draw(img)
    draw.ellipse((42, 42, size - 42, size - 42), fill=(32, 120, 205, 255))
    img.save(path, format="PNG")


def _make_solid_white_box_icon(path: Path, size: int = 128) -> None:
    """Case 3: Solid opaque white-box icon."""
    img = Image.new("RGBA", (size, size), (255, 255, 255, 255))
    draw = ImageDraw.Draw(img)
    draw.ellipse((32, 32, size - 32, size - 32), fill=(40, 50, 95, 255))
    img.save(path, format="PNG")


def _make_white_halo_icon(path: Path, size: int = 128) -> None:
    """Case 4: Dark foreground with bright semi-transparent white matte halo fringe."""
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    cx = (size - 1) / 2.0
    cy = (size - 1) / 2.0
    dist = np.sqrt((x_idx - cx) ** 2 + (y_idx - cy) ** 2)

    arr = np.zeros((size, size, 4), dtype=np.uint8)
    # Dark opaque interior (r < 38)
    fg_mask = dist < 38.0
    arr[fg_mask] = [28, 36, 52, 255]
    # Add inner colored accent so pixel_std is high
    accent_mask = dist < 18.0
    arr[accent_mask] = [180, 60, 45, 255]
    # 2px semi-transparent bright white halo fringe adjacent to dark foreground (38 <= r <= 40.5)
    halo_mask = (dist >= 38.0) & (dist <= 40.5)
    arr[halo_mask] = [252, 252, 252, 128]
    Image.fromarray(arr, mode="RGBA").save(path, format="PNG")


def _make_seamless_camo(path: Path, size: int = 128) -> None:
    """Case 5: Mathematically periodic seamless camo texture on [0, 2*pi)."""
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    u = 2.0 * math.pi * x_idx / float(size)
    v = 2.0 * math.pi * y_idx / float(size)
    r = np.clip(128.0 + 60.0 * np.sin(2.0 * u) + 40.0 * np.cos(3.0 * v + u), 0, 255).astype(np.uint8)
    g = np.clip(120.0 + 55.0 * np.cos(2.0 * v - u) + 35.0 * np.sin(4.0 * u), 0, 255).astype(np.uint8)
    b = np.clip(110.0 + 50.0 * np.sin(3.0 * u + 2.0 * v) + 30.0 * np.cos(v), 0, 255).astype(np.uint8)
    a = np.full((size, size), 255, dtype=np.uint8)
    Image.fromarray(np.stack([r, g, b, a], axis=-1), mode="RGBA").save(path, format="PNG")


def _make_nonseamless_gradient(path: Path, size: int = 128) -> None:
    """Case 6: Non-seamless linear gradient texture with strong wrap seam."""
    y_idx, x_idx = np.mgrid[0:size, 0:size].astype(np.float64)
    tx = x_idx / float(size - 1)
    ty = y_idx / float(size - 1)
    r = np.clip(10.0 + 235.0 * tx, 0, 255).astype(np.uint8)
    g = np.clip(20.0 + 215.0 * (0.7 * tx + 0.3 * ty), 0, 255).astype(np.uint8)
    b = np.clip(30.0 + 195.0 * ty, 0, 255).astype(np.uint8)
    a = np.full((size, size), 255, dtype=np.uint8)
    Image.fromarray(np.stack([r, g, b, a], axis=-1), mode="RGBA").save(path, format="PNG")


def _make_blank_solid(path: Path, size: int = 128) -> None:
    """Case 7: Blank solid uniform color texture."""
    Image.new("RGBA", (size, size), (128, 128, 128, 255)).save(path, format="PNG")


def _collect_audit_issue_codes(report: dict[str, Any]) -> list[str]:
    codes: list[str] = []
    for section in ("images", "fonts"):
        entries = report.get(section)
        if isinstance(entries, list):
            for entry in entries:
                if isinstance(entry, dict):
                    for issue in entry.get("issues", []):
                        if isinstance(issue, dict) and isinstance(issue.get("code"), str):
                            codes.append(issue["code"])
    for issue in report.get("issues", []):
        if isinstance(issue, dict) and isinstance(issue.get("code"), str):
            codes.append(issue["code"])
    return codes


def run_t4_audit_images(exe: Path, out_root: Path) -> TestOutcome:
    t0 = time.perf_counter()
    errors: list[str] = []
    case_results: dict[str, Any] = {}

    work_dir = _prepare_clean_dir(out_root / "t4_audit_images")

    f_clean_icon = work_dir / "perk_clean_icon.png"
    f_checker = work_dir / "perk_fake_checkerboard_icon.png"
    f_solid_white = work_dir / "perk_solid_white_icon.png"
    f_white_halo = work_dir / "perk_white_halo_icon.png"
    f_seamless = work_dir / "camo_seamless_tile.png"
    f_gradient = work_dir / "camo_nonseamless_gradient.png"
    f_blank = work_dir / "texture_blank_solid.png"
    f_valid_ttf = work_dir / "valid_hud_font.ttf"
    f_corrupt_ttf = work_dir / "corrupt_truncated_font.ttf"

    _make_clean_perk_icon(f_clean_icon)
    _make_fake_checkerboard_icon(f_checker)
    _make_solid_white_box_icon(f_solid_white)
    _make_white_halo_icon(f_white_halo)
    _make_seamless_camo(f_seamless)
    _make_nonseamless_gradient(f_gradient)
    _make_blank_solid(f_blank)
    generate_minimal_valid_ttf(f_valid_ttf)
    generate_corrupt_ttf(f_corrupt_ttf)

    cases: list[tuple[str, Path, bool, str | None]] = [
        ("1_clean_rgba_perk_icon", f_clean_icon, True, None),
        ("2_fake_checkerboard_icon", f_checker, False, "FAKE_CHECKERBOARD_BG"),
        ("3_solid_white_box_icon", f_solid_white, False, "SOLID_BACKGROUND_NO_ALPHA"),
        ("4_white_alpha_halo_icon", f_white_halo, False, "WHITE_ALPHA_HALO"),
        ("5_seamless_periodic_camo", f_seamless, True, None),
        ("6_nonseamless_gradient", f_gradient, False, "VISIBLE_TILING_SEAM"),
        ("7_blank_solid_texture", f_blank, False, "BLANK_OR_SOLID_IMAGE"),
        ("8a_valid_sfnt_ttf", f_valid_ttf, True, None),
        ("8b_corrupt_truncated_ttf", f_corrupt_ttf, False, None),
    ]

    for label, asset_path, expected_passed, expected_code in cases:
        cmd = [str(exe), "--json", "audit-images", "--input", str(asset_path)]
        proc = _run_cli(cmd)
        if expected_passed and proc.returncode != 0:
            errors.append(
                f"{label}: expected exit code 0 for passing asset, got {proc.returncode}: {(proc.stderr or proc.stdout).strip()[-300:]}"
            )
            case_results[label] = {"returncode": proc.returncode, "passed": False}
            continue
        if not expected_passed and proc.returncode not in (0, 1):
            errors.append(
                f"{label}: unexpected exit code {proc.returncode}: {(proc.stderr or proc.stdout).strip()[-300:]}"
            )
            case_results[label] = {"returncode": proc.returncode, "passed": None}
            continue

        try:
            rep = _parse_json_stdout(proc.stdout, f"T4 {label}")
        except ValueError as exc:
            errors.append(str(exc))
            case_results[label] = {"returncode": proc.returncode, "error": str(exc)}
            continue

        actual_passed = rep.get("passed")
        codes = _collect_audit_issue_codes(rep)
        case_results[label] = {
            "returncode": proc.returncode,
            "passed": actual_passed,
            "issue_codes": codes,
        }

        if actual_passed is not expected_passed:
            errors.append(
                f"{label}: expected passed == {expected_passed}, got {actual_passed!r} (issues={codes})"
            )
        if expected_code is not None and not any(expected_code in c for c in codes):
            errors.append(
                f"{label}: expected issue code containing '{expected_code}', got {codes}"
            )

    status = "passed" if not errors else "failed"
    return TestOutcome(
        "T4",
        "audit_images_anti_slop_and_sfnt",
        status,
        round(time.perf_counter() - t0, 3),
        {"cases": case_results},
        errors,
    )


# ---------------------------------------------------------------------------
# T5: audit_asset_pack_readiness_triage
# ---------------------------------------------------------------------------


def _find_asset_entry(report: dict[str, Any], folder_name: str) -> dict[str, Any] | None:
    assets = report.get("assets")
    if not isinstance(assets, list):
        return None
    target_lower = folder_name.lower()
    for item in assets:
        if not isinstance(item, dict):
            continue
        for key in ("name", "assetName", "asset_name", "id", "path", "dir", "folder"):
            val = item.get(key)
            if isinstance(val, str) and target_lower in val.lower():
                return item
    return None


def run_t5_readiness_triage(
    exe: Path,
    out_root: Path,
    cw_assets_dir: Path | None,
) -> TestOutcome:
    t0 = time.perf_counter()
    errors: list[str] = []
    details: dict[str, Any] = {}

    work_dir = _prepare_clean_dir(out_root / "t5_readiness_triage")
    pack_dir = work_dir / "synthetic_pack"

    # 1. ready_rifle/: valid .obj + _c/_n/_s PNGs + idle/fire/reload .xanim_export -> READY
    ready_dir = pack_dir / "ready_rifle"
    ready_dir.mkdir(parents=True, exist_ok=True)
    generate_valid_obj(ready_dir / "ready_rifle.obj")
    generate_rich_diffuse_png(ready_dir / "ready_rifle_c.png", size=128)
    generate_normal_map_png(ready_dir / "ready_rifle_n.png", size=128)
    generate_spec_map_png(ready_dir / "ready_rifle_s.png", size=128)
    generate_xanim_export(ready_dir / "idle.xanim_export", num_frames=8)
    generate_xanim_export(ready_dir / "fire.xanim_export", num_frames=6)
    generate_xanim_export(ready_dir / "reload.xanim_export", num_frames=12)

    # 2. partial_boss/: valid 140-bone (>128) .xmodel_export + diffuse _c.png only -> PARTIAL_REPAIRABLE
    partial_dir = pack_dir / "partial_boss"
    partial_dir.mkdir(parents=True, exist_ok=True)
    generate_xmodel_export_with_bones(
        partial_dir / "partial_boss.xmodel_export",
        num_bones=140,
        material_name="partial_boss",
    )
    generate_rich_diffuse_png(partial_dir / "partial_boss_c.png", size=128)

    # 3. blocked_smg/: corrupt .xmodel_bin + missing diffuse + missing reload anim -> INCOMPLETE_BLOCKED
    blocked_dir = pack_dir / "blocked_smg"
    blocked_dir.mkdir(parents=True, exist_ok=True)
    generate_corrupt_xmodel_bin(blocked_dir / "blocked_smg.xmodel_bin")
    generate_xanim_export(blocked_dir / "idle.xanim_export", num_frames=6)

    report_json_path = work_dir / "readiness_report.json"
    cmd = [
        str(exe),
        "--json",
        "audit-asset-pack",
        "--input",
        str(pack_dir),
        "--out-json",
        str(report_json_path),
    ]
    proc = _run_cli(cmd)
    details["returncode"] = proc.returncode
    if proc.returncode != 0:
        errors.append(
            f"audit-asset-pack exited with code {proc.returncode}: {(proc.stderr or proc.stdout).strip()[-600:]}"
        )
        return TestOutcome(
            "T5", "audit_asset_pack_readiness_triage", "failed", round(time.perf_counter() - t0, 3), details, errors
        )

    try:
        report = _parse_json_stdout(proc.stdout, "T5 audit-asset-pack")
    except ValueError as exc:
        errors.append(str(exc))
        return TestOutcome(
            "T5", "audit_asset_pack_readiness_triage", "failed", round(time.perf_counter() - t0, 3), details, errors
        )

    if not report_json_path.is_file():
        errors.append(f"expected --out-json file to be written at {report_json_path}")
    else:
        try:
            json.loads(report_json_path.read_text(encoding="utf-8"))
        except Exception as exc:
            errors.append(f"written --out-json report is invalid JSON: {exc}")

    ready_n = _get_field(report, "readyCount", "ready_count")
    partial_n = _get_field(report, "partialRepairableCount", "partial_repairable_count")
    blocked_n = _get_field(report, "incompleteBlockedCount", "incomplete_blocked_count")
    details["counts"] = {
        "readyCount": ready_n,
        "partialRepairableCount": partial_n,
        "incompleteBlockedCount": blocked_n,
    }

    if ready_n != 1:
        errors.append(f"expected readyCount == 1, got {ready_n!r}")
    if partial_n != 1:
        errors.append(f"expected partialRepairableCount == 1, got {partial_n!r}")
    if blocked_n != 1:
        errors.append(f"expected incompleteBlockedCount == 1, got {blocked_n!r}")

    # Verify per-asset classifications and repair/blocking metadata
    ready_entry = _find_asset_entry(report, "ready_rifle")
    if ready_entry is None:
        errors.append("missing 'ready_rifle' entry in readiness report assets")
    else:
        r_status = str(_get_field(ready_entry, "status", "readiness", "classification", default="")).upper()
        if r_status != "READY":
            errors.append(f"expected ready_rifle status == READY, got {r_status!r}")

    partial_entry = _find_asset_entry(report, "partial_boss")
    if partial_entry is None:
        errors.append("missing 'partial_boss' entry in readiness report assets")
    else:
        p_status = str(_get_field(partial_entry, "status", "readiness", "classification", default="")).upper()
        if p_status != "PARTIAL_REPAIRABLE":
            errors.append(f"expected partial_boss status == PARTIAL_REPAIRABLE, got {p_status!r}")
        actions = _get_field(partial_entry, "autoRepairActions", "auto_repair_actions", default=[])
        actions_text = json.dumps(actions).lower()
        details["partial_boss_actions"] = actions
        if not actions:
            errors.append("expected non-empty autoRepairActions for partial_boss")
        if not any(tok in actions_text for tok in ("bone", "collapse", "128")):
            errors.append(f"partial_boss autoRepairActions should mention bone collapse: {actions}")
        if not any(tok in actions_text for tok in ("normal", "spec", "roughness", "pbr", "deriv")):
            errors.append(f"partial_boss autoRepairActions should mention normal/spec derivation: {actions}")

    blocked_entry = _find_asset_entry(report, "blocked_smg")
    if blocked_entry is None:
        errors.append("missing 'blocked_smg' entry in readiness report assets")
    else:
        b_status = str(_get_field(blocked_entry, "status", "readiness", "classification", default="")).upper()
        if b_status != "INCOMPLETE_BLOCKED":
            errors.append(f"expected blocked_smg status == INCOMPLETE_BLOCKED, got {b_status!r}")
        missing_files = _get_field(blocked_entry, "missingFiles", "missing_files", default=[])
        blocking_reasons = _get_field(blocked_entry, "blockingReasons", "blocking_reasons", default=[])
        details["blocked_smg_missing"] = missing_files
        details["blocked_smg_reasons"] = blocking_reasons
        if not missing_files:
            errors.append("expected non-empty missingFiles for blocked_smg")
        if not blocking_reasons:
            errors.append("expected non-empty blockingReasons for blocked_smg")

    # Optional bonus read-only Cold War corpus probe (gracefully skipped when absent)
    resolved_cw = discover_cw_assets_dir(cw_assets_dir)
    weapons_dir: Path | None = None
    if resolved_cw is not None:
        if (resolved_cw / "weapons").is_dir():
            weapons_dir = resolved_cw / "weapons"
        elif resolved_cw.is_dir():
            weapons_dir = resolved_cw

    if weapons_dir is None:
        details["corpus_probe"] = {"status": "skipped_corpus_not_present"}
    else:
        subfolders = sorted(p for p in weapons_dir.iterdir() if p.is_dir())[:2]
        if not subfolders:
            details["corpus_probe"] = {"status": "skipped_corpus_not_present"}
        else:
            probe_results: list[dict[str, Any]] = []
            for idx, folder in enumerate(subfolders):
                probe_out_json = work_dir / f"corpus_probe_{idx}_{folder.name}.json"
                p_cmd = [
                    str(exe),
                    "--json",
                    "audit-asset-pack",
                    "--input",
                    str(folder),
                    "--out-json",
                    str(probe_out_json),
                ]
                p_proc = _run_cli(p_cmd)
                if p_proc.returncode != 0:
                    errors.append(
                        f"corpus probe '{folder.name}' exited with code {p_proc.returncode}: "
                        f"{(p_proc.stderr or p_proc.stdout).strip()[-400:]}"
                    )
                    probe_results.append({"folder": folder.name, "returncode": p_proc.returncode})
                    continue
                try:
                    p_rep = _parse_json_stdout(p_proc.stdout, f"T5 corpus_probe {folder.name}")
                except ValueError as exc:
                    errors.append(str(exc))
                    probe_results.append({"folder": folder.name, "error": str(exc)})
                    continue
                total_assets = _get_field(p_rep, "totalAssets", "total_assets", default=0)
                if not isinstance(total_assets, int) or total_assets < 1:
                    errors.append(
                        f"corpus probe '{folder.name}' expected totalAssets >= 1, got {total_assets!r}"
                    )
                probe_results.append(
                    {
                        "folder": folder.name,
                        "returncode": p_proc.returncode,
                        "totalAssets": total_assets,
                        "readyCount": _get_field(p_rep, "readyCount", "ready_count"),
                        "partialRepairableCount": _get_field(
                            p_rep, "partialRepairableCount", "partial_repairable_count"
                        ),
                        "incompleteBlockedCount": _get_field(
                            p_rep, "incompleteBlockedCount", "incomplete_blocked_count"
                        ),
                    }
                )
            details["corpus_probe"] = {
                "status": "passed" if not any("corpus probe" in e for e in errors) else "failed",
                "probed_count": len(subfolders),
                "results": probe_results,
            }

    status = "passed" if not errors else "failed"
    return TestOutcome(
        "T5", "audit_asset_pack_readiness_triage", status, round(time.perf_counter() - t0, 3), details, errors
    )


# ---------------------------------------------------------------------------
# Entrypoint
# ---------------------------------------------------------------------------


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="CoD-AssetForge v1.0.0 LinkerMod-SE v2.1 & AI-Asset End-to-End Test Suite."
    )
    parser.add_argument(
        "--assetforge-exe",
        "--assetforge",
        dest="assetforge_exe",
        type=Path,
        default=None,
        help="Path to assetforge.exe (auto-discovered if omitted).",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=DEFAULT_OUT_DIR,
        help="Output directory for synthetic fixtures and reports (default: build/v1_1_tests).",
    )
    parser.add_argument(
        "--qa-visuals-dir",
        type=Path,
        default=DEFAULT_QA_VISUALS_DIR,
        help="Directory for visual QA outputs such as v1_1_flipbook_sheet.png (default: build/qa_visuals).",
    )
    parser.add_argument(
        "--cw-assets-dir",
        type=Path,
        default=None,
        help="Optional read-only Cold War corpus directory for T5 bonus probe.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit structured JSON report to stdout.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    out_dir = args.out_dir if args.out_dir.is_absolute() else (REPO_ROOT / args.out_dir)
    qa_visuals_dir = (
        args.qa_visuals_dir if args.qa_visuals_dir.is_absolute() else (REPO_ROOT / args.qa_visuals_dir)
    )
    out_dir.mkdir(parents=True, exist_ok=True)

    exe = discover_assetforge_exe(args.assetforge_exe)
    ffmpeg_exe = discover_ffmpeg_exe()

    t_start = time.perf_counter()
    if exe is None:
        report: dict[str, Any] = {
            "timestamp_utc": datetime.now(timezone.utc).isoformat(),
            "status": "failed",
            "assetforge_exe": None,
            "error": "assetforge.exe not found; build the workspace or pass --assetforge-exe <path>",
            "counts": {"passed": 0, "failed": 5, "total": 5},
            "tests": [],
        }
        report_path = out_dir / "v1_1_report.json"
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        if args.json:
            print(json.dumps(report, indent=2))
        else:
            print(f"[FAIL] {report['error']}")
        return 1

    outcomes = [
        run_t1_build_loose(exe, out_dir),
        run_t2_music_stems(exe, ffmpeg_exe, out_dir),
        run_t3_video_flipbook(exe, ffmpeg_exe, out_dir, qa_visuals_dir),
        run_t4_audit_images(exe, out_dir),
        run_t5_readiness_triage(exe, out_dir, args.cw_assets_dir),
    ]

    passed_n = sum(1 for o in outcomes if o.status == "passed")
    failed_n = len(outcomes) - passed_n
    total_sec = round(time.perf_counter() - t_start, 3)

    report = {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "status": "passed" if failed_n == 0 else "failed",
        "assetforge_exe": str(exe).replace("\\", "/"),
        "ffmpeg_exe": str(ffmpeg_exe).replace("\\", "/") if ffmpeg_exe else None,
        "out_dir": str(out_dir).replace("\\", "/"),
        "total_duration_sec": total_sec,
        "counts": {
            "passed": passed_n,
            "failed": failed_n,
            "total": len(outcomes),
        },
        "tests": [asdict(o) for o in outcomes],
    }

    report_path = out_dir / "v1_1_report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print("\n=== CoD-AssetForge v1.0.0 LinkerMod-SE v2.1 & AI-Asset Test Suite ===")
        print(
            f"Status: {report['status'].upper()} | Passed: {passed_n}/{len(outcomes)} | "
            f"Failed: {failed_n} | Total: {total_sec:.2f}s"
        )
        for o in outcomes:
            badge = "PASS" if o.status == "passed" else "FAIL"
            print(f"  [{badge}] {o.id} {o.name:<38} {o.duration_sec:6.2f}s")
            for err in o.errors:
                print(f"         - {err}")
        print(f"Report: {report_path}")

    return 0 if failed_n == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
