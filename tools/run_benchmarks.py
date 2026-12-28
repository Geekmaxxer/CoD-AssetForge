#!/usr/bin/env python3
"""Performance, Rayon scaling, cache speedup, and Peak RSS benchmark suite for CoD-AssetForge.

Measures 6 heavy workloads against Release assetforge.exe with exact Windows child-process
Peak Working Set (Peak RSS MiB) via GetProcessMemoryInfo:
  1. Batch PBR Bake + Mipchain + DXT5/BC5/IWI v13 (64x 1024x1024 PNGs + 1T vs MT Rayon scaling)
  2. High-Poly Skinned Model Batch x10 (160 -> 74 bone FK LBS + collapse + rebind + GLB export)
  3. Batch XAnim Retarget + T5 v19 Binary Encoding x24 (viewhands IK + weapon anims)
  4. Warm Incremental SHA-256 Cache Rebuild Latency (cold vs warm speedup)
  5. Peak RSS Audit on 4K Texture (4096x4096 -> T5 IWI v13 DXT5 + mipchain) + Multi-Asset Pack Staging
  6. 25K-Vertex Synthetic GLB Mesh CLI Inspection Telemetry

Usage:
  python tools/run_benchmarks.py --assetforge build/bin/assetforge.exe --out build/benchmarks/baseline.json
  python tools/run_benchmarks.py --verify --baseline build/benchmarks/baseline.json
"""
from __future__ import annotations

import argparse
import ctypes
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
import platform
import shutil
import statistics
import struct
import subprocess
import sys
import time
from typing import Any

import numpy as np
from PIL import Image

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_WORK_DIR = REPO_ROOT / "build" / "benchmarks"
DEFAULT_OUT_PATH = DEFAULT_WORK_DIR / "latest.json"
FIXTURES_DIR = REPO_ROOT / "tests" / "fixtures"

# Hard regression guard thresholds enforced by --verify
MIN_WARM_CACHE_SPEEDUP = 5.0
MIN_RAYON_IWI_SPEEDUP = 2.0
MAX_PEAK_RSS_4K_MIB = 512.0


# ---------------------------------------------------------------------------
# Windows exact child-process Peak RSS measurement (GetProcessMemoryInfo)
# ---------------------------------------------------------------------------
if os.name == "nt":
    import ctypes.wintypes as wt

    class _ProcessMemoryCountersEx(ctypes.Structure):
        _fields_ = [
            ("cb", wt.DWORD),
            ("PageFaultCount", wt.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
            ("PrivateUsage", ctypes.c_size_t),
        ]

    _GET_MEM_INFO = None
    for _dll_name, _fn_name in (
        ("psapi.dll", "GetProcessMemoryInfo"),
        ("kernel32.dll", "K32GetProcessMemoryInfo"),
    ):
        try:
            _dll = ctypes.WinDLL(_dll_name)
            _fn = getattr(_dll, _fn_name)
            _fn.argtypes = [
                wt.HANDLE,
                ctypes.POINTER(_ProcessMemoryCountersEx),
                wt.DWORD,
            ]
            _fn.restype = wt.BOOL
            _GET_MEM_INFO = _fn
            break
        except (OSError, AttributeError):
            continue


def _query_process_memory_mib(proc: subprocess.Popen[str]) -> tuple[float, float]:
    """Return (peak_rss_mib, peak_commit_mib) for a completed child process."""
    if os.name == "nt" and _GET_MEM_INFO is not None:
        handle = getattr(proc, "_handle", None)
        if handle is not None:
            pmc = _ProcessMemoryCountersEx()
            pmc.cb = ctypes.sizeof(pmc)
            ok = _GET_MEM_INFO(int(handle), ctypes.byref(pmc), pmc.cb)
            if ok:
                mib = 1024.0 * 1024.0
                return (
                    round(pmc.PeakWorkingSetSize / mib, 3),
                    round(pmc.PeakPagefileUsage / mib, 3),
                )
    return (0.0, 0.0)


def run_measured(
    cmd: list[str],
    cwd: Path = REPO_ROOT,
    expect_json: bool = True,
) -> dict[str, Any]:
    """Execute a subprocess, returning wall_ms, peak_rss_mib, peak_commit_mib, and parsed JSON."""
    env = os.environ.copy()
    env.setdefault("PYTHONUTF8", "1")
    t0 = time.perf_counter()
    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    stdout, stderr = proc.communicate()
    wall_ms = (time.perf_counter() - t0) * 1000.0
    peak_rss_mib, peak_commit_mib = _query_process_memory_mib(proc)
    if proc.returncode != 0:
        tail = ((stderr or "") + "\n" + (stdout or "")).strip()[-1200:]
        raise RuntimeError(
            f"Command failed (exit {proc.returncode}): {' '.join(cmd)}\n{tail}"
        )

    parsed = None
    if expect_json:
        raw_out = (stdout or "").strip()
        try:
            parsed = json.loads(raw_out)
        except json.JSONDecodeError as exc:
            raise RuntimeError(
                f"Failed parsing JSON from {' '.join(cmd)}: {exc}\nOutput head: {raw_out[:400]}"
            ) from exc

    return {
        "wall_ms": round(wall_ms, 3),
        "peak_rss_mib": peak_rss_mib,
        "peak_commit_mib": peak_commit_mib,
        "stdout_bytes": len((stdout or "").encode("utf-8")),
        "json": parsed,
    }


def resolve_assetforge_exe(explicit: Path | None, release: bool) -> Path:
    """Locate assetforge.exe cleanly without hardcoded machine paths."""
    if explicit is not None:
        resolved = explicit if explicit.is_absolute() else (REPO_ROOT / explicit)
        if resolved.is_file():
            return resolved.resolve()
        raise FileNotFoundError(f"Specified --assetforge binary not found: {resolved}")

    candidates = [
        REPO_ROOT / "build" / "bin" / "assetforge.exe",
        REPO_ROOT / "target" / "release" / "assetforge.exe",
    ]
    if not release:
        candidates.append(REPO_ROOT / "target" / "debug" / "assetforge.exe")

    for cand in candidates:
        if cand.is_file():
            return cand.resolve()

    for name in ("assetforge.exe", "assetforge"):
        found = shutil.which(name)
        if found:
            return Path(found).resolve()

    raise FileNotFoundError(
        "Could not locate assetforge.exe (checked build/bin, target/release, PATH). "
        "Pass --assetforge <path> or build Release first."
    )


# ---------------------------------------------------------------------------
# Procedural Benchmark Input Generators (100% synthetic, cached under build/)
# ---------------------------------------------------------------------------
def _make_procedural_rgba(dim: int, seed: int, normal_style: bool = False) -> np.ndarray:
    y = np.arange(dim, dtype=np.uint32)[:, None]
    x = np.arange(dim, dtype=np.uint32)[None, :]
    s = np.uint32(seed * 37 + 13)
    if normal_style:
        # Tangent-space normal variation with smooth waves + high-frequency micro-detail
        fx = np.sin((x.astype(np.float32) + seed * 11.0) * 0.045) * 0.35
        fy = np.cos((y.astype(np.float32) + seed * 7.0) * 0.045) * 0.35
        micro = (((x * 17 + y * 31 + s) & 31).astype(np.float32) - 15.5) * 0.012
        nx = np.clip(fx + micro, -0.85, 0.85)
        ny = np.clip(fy - micro, -0.85, 0.85)
        nz = np.sqrt(np.clip(1.0 - nx * nx - ny * ny, 0.05, 1.0))
        r = np.clip((nx * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)
        g = np.clip((ny * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)
        b = np.clip((nz * 0.5 + 0.5) * 255.0, 0, 255).astype(np.uint8)
        a = np.full((dim, dim), 255, dtype=np.uint8)
        return np.stack([r, g, b, a], axis=-1)

    r = ((x * 3 + y * 5 + s) & 255).astype(np.uint8)
    g = (((x ^ y) * 3 + (s >> 1)) & 255).astype(np.uint8)
    b = (((x * 7 + s) ^ (y * 11)) & 255).astype(np.uint8)
    a = ((((x + y + seed * 9) * 2) & 127) + 128).astype(np.uint8)
    return np.stack([r, g, b, a], axis=-1)


def ensure_tex_batch_64(inputs_dir: Path) -> tuple[list[Path], Path]:
    """Generate 64 procedural 1024x1024 RGBA PNGs + a 1024x1024 PBR set."""
    batch_dir = inputs_dir / "tex_batch_64"
    pbr_dir = inputs_dir / "pbr_1k"
    marker = batch_dir / ".ready_v1"
    paths = [batch_dir / f"tex_{i:02d}.png" for i in range(64)]

    if not (marker.is_file() and all(p.is_file() for p in paths) and (pbr_dir / "albedo.png").is_file()):
        batch_dir.mkdir(parents=True, exist_ok=True)
        pbr_dir.mkdir(parents=True, exist_ok=True)
        for i, dst in enumerate(paths):
            arr = _make_procedural_rgba(1024, seed=i + 1, normal_style=(i % 2 == 1))
            Image.fromarray(arr, "RGBA").save(dst, compress_level=1)

        # 1024x1024 PBR material texture set
        Image.fromarray(_make_procedural_rgba(1024, seed=101, normal_style=False), "RGBA").save(
            pbr_dir / "albedo.png", compress_level=1
        )
        Image.fromarray(_make_procedural_rgba(1024, seed=102, normal_style=True), "RGBA").save(
            pbr_dir / "normal.png", compress_level=1
        )
        y = np.arange(1024, dtype=np.uint32)[:, None]
        x = np.arange(1024, dtype=np.uint32)[None, :]
        rough = ((((x * 5 + y * 3) & 127) + 64)).astype(np.uint8)
        metal = np.where(((x // 64 + y // 64) % 2) == 0, 220, 16).astype(np.uint8)
        ao = (200 + ((x ^ y) & 55)).astype(np.uint8)
        Image.fromarray(rough, "L").save(pbr_dir / "roughness.png", compress_level=1)
        Image.fromarray(metal, "L").save(pbr_dir / "metallic.png", compress_level=1)
        Image.fromarray(ao, "L").save(pbr_dir / "ao.png", compress_level=1)
        marker.write_text("ok\n", encoding="utf-8")

    return paths, pbr_dir


def ensure_tex_4k(inputs_dir: Path) -> Path:
    """Generate a procedural 4096x4096 RGBA PNG for Peak RSS auditing."""
    tex_dir = inputs_dir / "tex_4k"
    dst = tex_dir / "tex_4096.png"
    marker = tex_dir / ".ready_v1"
    if not (marker.is_file() and dst.is_file()):
        tex_dir.mkdir(parents=True, exist_ok=True)
        arr = _make_procedural_rgba(4096, seed=4096, normal_style=False)
        Image.fromarray(arr, "RGBA").save(dst, compress_level=1)
        marker.write_text("ok\n", encoding="utf-8")
    return dst


def ensure_models_10(inputs_dir: Path) -> list[Path]:
    """Create 10 distinct 160-bone skinned humanoid .xmodel_export files from the synthetic fixture."""
    src = FIXTURES_DIR / "models" / "synth_humanoid_160bones.xmodel_export"
    if not src.is_file():
        raise FileNotFoundError(f"Synthetic 160-bone model fixture missing: {src}")
    out_dir = inputs_dir / "models_10"
    marker = out_dir / ".ready_v1"
    paths = [out_dir / f"bench_humanoid_{i:02d}.xmodel_export" for i in range(10)]

    if not (marker.is_file() and all(p.is_file() for p in paths)):
        out_dir.mkdir(parents=True, exist_ok=True)
        base_text = src.read_text(encoding="utf-8")
        for i, dst in enumerate(paths):
            variant = base_text.replace(
                "OBJECT 0 \"body\"", f"OBJECT 0 \"body_{i:02d}\"", 1
            )
            dst.write_text(variant, encoding="utf-8")
        marker.write_text("ok\n", encoding="utf-8")
    return paths


def ensure_anims_24(inputs_dir: Path) -> list[tuple[Path, bool]]:
    """Create 24 weapon animation inputs (12 viewhands IK JSONs + 12 xanim_export files)."""
    pose_src = FIXTURES_DIR / "anims" / "synth_viewhands_pose.json"
    reload_src = FIXTURES_DIR / "anims" / "synth_weapon_reload.xanim_export"
    for p in (pose_src, reload_src):
        if not p.is_file():
            raise FileNotFoundError(f"Synthetic animation fixture missing: {p}")

    out_dir = inputs_dir / "anims_24"
    marker = out_dir / ".ready_v1"
    items: list[tuple[Path, bool]] = []
    for i in range(12):
        items.append((out_dir / f"vm_ik_anim_{i:02d}.json", True))
    for i in range(12):
        items.append((out_dir / f"wpn_reload_anim_{i:02d}.xanim_export", False))

    if not (marker.is_file() and all(p.is_file() for p, _ in items)):
        out_dir.mkdir(parents=True, exist_ok=True)
        pose_data = json.loads(pose_src.read_text(encoding="utf-8"))
        reload_text = reload_src.read_text(encoding="utf-8")
        for idx, (dst, is_ik) in enumerate(items):
            if is_ik:
                cloned = dict(pose_data)
                cloned["name"] = dst.stem
                dst.write_text(json.dumps(cloned), encoding="utf-8")
            else:
                dst.write_text(reload_text, encoding="utf-8")
        marker.write_text("ok\n", encoding="utf-8")
    return items


def ensure_mesh_25k_glb(inputs_dir: Path) -> Path:
    """Generate a valid glTF 2.0 binary (.glb) with exactly 25,000 vertices and 49,352 triangles."""
    dst = inputs_dir / "mesh_25k.glb"
    marker = inputs_dir / ".mesh_25k_ready_v1"
    if marker.is_file() and dst.is_file():
        return dst

    inputs_dir.mkdir(parents=True, exist_ok=True)
    # 125 x 200 grid = 25,000 vertices exactly; 124 x 199 x 2 = 49,352 triangles
    nx, ny = 125, 200
    n_verts = nx * ny
    u = np.linspace(0.0, 1.0, nx, dtype=np.float32)
    v = np.linspace(0.0, 1.0, ny, dtype=np.float32)
    uu, vv = np.meshgrid(u, v, indexing="ij")
    theta = uu * (2.0 * math.pi)
    phi = vv * (2.0 * math.pi)
    major_r = 16.0
    minor_r = 5.0
    px = (major_r + minor_r * np.cos(phi)) * np.cos(theta)
    py = minor_r * np.sin(phi)
    pz = (major_r + minor_r * np.cos(phi)) * np.sin(theta)
    positions = np.stack([px, py, pz], axis=-1).reshape(n_verts, 3).astype("<f4")

    nx_v = np.cos(phi) * np.cos(theta)
    ny_v = np.sin(phi)
    nz_v = np.cos(phi) * np.sin(theta)
    normals = np.stack([nx_v, ny_v, nz_v], axis=-1).reshape(n_verts, 3).astype("<f4")
    uvs = np.stack([uu, vv], axis=-1).reshape(n_verts, 2).astype("<f4")

    ix = np.arange(nx - 1, dtype=np.uint32)[:, None]
    iy = np.arange(ny - 1, dtype=np.uint32)[None, :]
    v00 = ix * ny + iy
    v10 = (ix + 1) * ny + iy
    v01 = ix * ny + (iy + 1)
    v11 = (ix + 1) * ny + (iy + 1)
    tri1 = np.stack([v00, v10, v11], axis=-1)
    tri2 = np.stack([v00, v11, v01], axis=-1)
    indices = np.concatenate([tri1.reshape(-1, 3), tri2.reshape(-1, 3)], axis=0).reshape(-1).astype("<u4")

    pos_bytes = positions.tobytes()
    norm_bytes = normals.tobytes()
    uv_bytes = uvs.tobytes()
    idx_bytes = indices.tobytes()

    off_pos = 0
    off_norm = off_pos + len(pos_bytes)
    off_uv = off_norm + len(norm_bytes)
    off_idx = off_uv + len(uv_bytes)
    bin_blob = pos_bytes + norm_bytes + uv_bytes + idx_bytes
    bin_pad = (4 - (len(bin_blob) % 4)) % 4
    bin_blob += b"\x00" * bin_pad

    pos_min = [float(x) for x in positions.min(axis=0)]
    pos_max = [float(x) for x in positions.max(axis=0)]

    gltf = {
        "asset": {"version": "2.0", "generator": "CoD-AssetForge Benchmark"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "bench_mesh_25k", "mesh": 0}],
        "materials": [{"name": "mtl_mesh_bench"}],
        "meshes": [
            {
                "name": "bench_mesh_25k",
                "primitives": [
                    {
                        "attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2},
                        "indices": 3,
                        "material": 0,
                    }
                ],
            }
        ],
        "buffers": [{"byteLength": len(bin_blob)}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": off_pos, "byteLength": len(pos_bytes), "target": 34962},
            {"buffer": 0, "byteOffset": off_norm, "byteLength": len(norm_bytes), "target": 34962},
            {"buffer": 0, "byteOffset": off_uv, "byteLength": len(uv_bytes), "target": 34962},
            {"buffer": 0, "byteOffset": off_idx, "byteLength": len(idx_bytes), "target": 34963},
        ],
        "accessors": [
            {
                "bufferView": 0,
                "componentType": 5126,
                "count": n_verts,
                "type": "VEC3",
                "min": pos_min,
                "max": pos_max,
            },
            {"bufferView": 1, "componentType": 5126, "count": n_verts, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": n_verts, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5125, "count": int(indices.size), "type": "SCALAR"},
        ],
    }

    json_bytes = json.dumps(gltf, separators=(",", ":")).encode("utf-8")
    json_pad = (4 - (len(json_bytes) % 4)) % 4
    json_bytes += b" " * json_pad

    total_len = 12 + 8 + len(json_bytes) + 8 + len(bin_blob)
    header = struct.pack("<4sII", b"glTF", 2, total_len)
    json_chunk = struct.pack("<I4s", len(json_bytes), b"JSON") + json_bytes
    bin_chunk = struct.pack("<I4s", len(bin_blob), b"BIN\x00") + bin_blob
    dst.write_bytes(header + json_chunk + bin_chunk)
    marker.write_text("ok\n", encoding="utf-8")
    return dst


# ---------------------------------------------------------------------------
# Six Required Heavy Workloads
# ---------------------------------------------------------------------------
def run_workload_1(
    exe: Path,
    inputs_dir: Path,
    out_dir: Path,
    iterations: int,
) -> dict[str, Any]:
    """Workload 1: Batch PBR Bake + Mipchain + DXT5/BC5/IWI v13 (64x 1024x1024 + Rayon scaling)."""
    tex_paths, pbr_dir = ensure_tex_batch_64(inputs_dir)
    out_1t = out_dir / "w1_1t"
    out_mt = out_dir / "w1_mt"
    out_pbr = out_dir / "w1_pbr_1k"
    for d in (out_1t, out_mt, out_pbr):
        d.mkdir(parents=True, exist_ok=True)

    # 1A: Exact in-process Rayon 1T vs full-T scaling via assetforge bench --suite iwi
    iwi_bench = run_measured(
        [str(exe), "--json", "bench", "--suite", "iwi", "--iterations", str(iterations)]
    )
    iwi_entry = iwi_bench["json"]["results"][0]
    iwi_metrics = iwi_entry["metrics"]
    rayon_iwi_speedup = float(iwi_metrics["speedup"])

    # 1B: Real 64-texture batch (1024x1024 PNG -> T5 IWI v13, alternating DXT5 / BC5)
    total_mp = 64.0 * (1024.0 * 1024.0) / 1_000_000.0

    # Single-threaded (--threads 1)
    t0_1t = time.perf_counter()
    max_rss_1t = 0.0
    total_bytes_1t = 0
    for idx, src in enumerate(tex_paths):
        fmt = "dxt5" if idx % 2 == 0 else "bc5"
        dst = out_1t / f"{src.stem}.iwi"
        cmd = [
            str(exe),
            "--json",
            "--threads",
            "1",
            "convert-iwi",
            "--input",
            str(src),
            "--output",
            str(dst),
            "--target",
            "t5",
            "--format",
            fmt,
        ]
        if idx % 2 == 1:
            cmd.append("--normal-map")
        res = run_measured(cmd)
        max_rss_1t = max(max_rss_1t, res["peak_rss_mib"])
        total_bytes_1t += int(res["json"]["output_bytes"])
    wall_1t_ms = (time.perf_counter() - t0_1t) * 1000.0
    mp_per_sec_1t = total_mp / max(wall_1t_ms / 1000.0, 1e-6)

    # Multi-threaded Rayon (default full machine thread pool)
    t0_mt = time.perf_counter()
    max_rss_mt = 0.0
    total_bytes_mt = 0
    for idx, src in enumerate(tex_paths):
        fmt = "dxt5" if idx % 2 == 0 else "bc5"
        dst = out_mt / f"{src.stem}.iwi"
        cmd = [
            str(exe),
            "--json",
            "convert-iwi",
            "--input",
            str(src),
            "--output",
            str(dst),
            "--target",
            "t5",
            "--format",
            fmt,
        ]
        if idx % 2 == 1:
            cmd.append("--normal-map")
        res = run_measured(cmd)
        max_rss_mt = max(max_rss_mt, res["peak_rss_mib"])
        total_bytes_mt += int(res["json"]["output_bytes"])
    wall_mt_ms = (time.perf_counter() - t0_mt) * 1000.0
    mp_per_sec_mt = total_mp / max(wall_mt_ms / 1000.0, 1e-6)
    cli_batch_speedup = wall_1t_ms / max(wall_mt_ms, 1e-3)

    # 1C: Full 1024x1024 PBR bake-material (albedo+normal+rough+metal+ao -> IWI v13 + OAT JSON + QA sheet)
    pbr_res = run_measured(
        [
            str(exe),
            "--json",
            "bake-material",
            "--input",
            str(pbr_dir),
            "--output",
            str(out_pbr),
            "--target",
            "t5",
            "--class",
            "weapon_hero",
            "--name",
            "bench_pbr_1k",
        ]
    )
    pbr_imgs = pbr_res["json"]["images"]
    min_psnr = min(float(img["psnr_db"]) for img in pbr_imgs) if pbr_imgs else 0.0

    return {
        "name": "Batch PBR Bake + Mipchain + DXT5/BC5/IWI v13 (64x 1024x1024)",
        "bench_suite_iwi": {
            "single_thread_ms": round(float(iwi_metrics["single_thread_ms"]), 3),
            "multi_thread_ms": round(float(iwi_metrics["multi_thread_ms"]), 3),
            "threads": int(iwi_metrics["threads"]),
            "rayon_iwi_speedup": round(rayon_iwi_speedup, 3),
            "megapixels_per_sec": round(float(iwi_metrics["megapixels_per_sec"]), 3),
            "peak_rss_mib": iwi_bench["peak_rss_mib"],
        },
        "batch_64_1k_cli": {
            "texture_count": 64,
            "dimension": 1024,
            "total_megapixels": round(total_mp, 3),
            "single_thread_wall_ms": round(wall_1t_ms, 3),
            "single_thread_mp_per_sec": round(mp_per_sec_1t, 3),
            "single_thread_textures_per_sec": round(64.0 / max(wall_1t_ms / 1000.0, 1e-6), 3),
            "single_thread_max_peak_rss_mib": round(max_rss_1t, 3),
            "multi_thread_wall_ms": round(wall_mt_ms, 3),
            "multi_thread_mp_per_sec": round(mp_per_sec_mt, 3),
            "multi_thread_textures_per_sec": round(64.0 / max(wall_mt_ms / 1000.0, 1e-6), 3),
            "multi_thread_max_peak_rss_mib": round(max_rss_mt, 3),
            "cli_rayon_speedup": round(cli_batch_speedup, 3),
            "output_iwi_bytes": total_bytes_mt,
            "output_bytes_match_1t": total_bytes_1t == total_bytes_mt,
        },
        "pbr_bake_1k": {
            "wall_ms": pbr_res["wall_ms"],
            "pipeline_elapsed_ms": int(pbr_res["json"]["elapsed_ms"]),
            "peak_rss_mib": pbr_res["peak_rss_mib"],
            "images_baked": len(pbr_imgs),
            "min_psnr_db": round(min_psnr, 2),
        },
        "rayon_iwi_speedup": round(rayon_iwi_speedup, 3),
        "max_peak_rss_mib": round(
            max(iwi_bench["peak_rss_mib"], max_rss_1t, max_rss_mt, pbr_res["peak_rss_mib"]), 3
        ),
    }


def run_workload_2(
    exe: Path,
    inputs_dir: Path,
    out_dir: Path,
) -> dict[str, Any]:
    """Workload 2: High-Poly Skinned Model Batch x10 (160 -> 74 bones + GLB export)."""
    model_paths = ensure_models_10(inputs_dir)
    out_models = out_dir / "w2_models"
    out_models.mkdir(parents=True, exist_ok=True)

    # 2A: Real 10-model CLI batch via port-model
    t0 = time.perf_counter()
    max_rss = 0.0
    per_model_ms: list[float] = []
    total_bytes = 0
    final_bones_set: set[int] = set()
    for src in model_paths:
        dst = out_models / f"{src.stem}.glb"
        res = run_measured(
            [
                str(exe),
                "--json",
                "port-model",
                "--input",
                str(src),
                "--output",
                str(dst),
                "--target",
                "t5",
                "--rig-profile",
                "humanoid",
                "--format",
                "glb",
            ]
        )
        per_model_ms.append(res["wall_ms"])
        max_rss = max(max_rss, res["peak_rss_mib"])
        receipt = res["json"]
        if int(receipt["original_bones"]) != 160 or int(receipt["final_bones"]) > 128:
            raise RuntimeError(
                f"Unexpected bone collapse result on {src.name}: "
                f"{receipt['original_bones']} -> {receipt['final_bones']}"
            )
        final_bones_set.add(int(receipt["final_bones"]))
        total_bytes += int(receipt["output_bytes"])
    total_wall_ms = (time.perf_counter() - t0) * 1000.0
    ms_per_model = total_wall_ms / len(model_paths)
    models_per_sec = len(model_paths) / max(total_wall_ms / 1000.0, 1e-6)

    # 2B: In-process pure-Rust FK LBS + collapse + rebind + GLB export (10 iterations)
    rig_bench = run_measured(
        [str(exe), "--json", "bench", "--suite", "rig", "--iterations", "10"]
    )
    rig_m = rig_bench["json"]["results"][0]["metrics"]
    in_proc_ms = float(rig_m["ms_per_op"])

    return {
        "name": "High-Poly Skinned Model Batch x10 (160 -> 74 bones + GLB)",
        "model_count": len(model_paths),
        "original_bones": 160,
        "final_bones": sorted(final_bones_set),
        "cli_batch": {
            "total_wall_ms": round(total_wall_ms, 3),
            "ms_per_model": round(ms_per_model, 3),
            "median_ms_per_model": round(statistics.median(per_model_ms), 3),
            "models_per_sec": round(models_per_sec, 3),
            "total_glb_bytes": total_bytes,
            "max_peak_rss_mib": round(max_rss, 3),
        },
        "in_process_rig_bench": {
            "iterations": int(rig_m["iterations"]),
            "ms_per_model": round(in_proc_ms, 3),
            "models_per_sec": round(1000.0 / max(in_proc_ms, 1e-6), 2),
            "glb_bytes": int(rig_m["glb_bytes"]),
            "peak_rss_mib": rig_bench["peak_rss_mib"],
        },
        "max_peak_rss_mib": round(max(max_rss, rig_bench["peak_rss_mib"]), 3),
    }


def run_workload_3(
    exe: Path,
    inputs_dir: Path,
    out_dir: Path,
    iterations: int,
) -> dict[str, Any]:
    """Workload 3: Batch XAnim Retarget + T5 v19 Binary Encoding x24."""
    anim_items = ensure_anims_24(inputs_dir)
    out_anims = out_dir / "w3_anims"
    out_anims.mkdir(parents=True, exist_ok=True)

    # 3A: Real 24-animation CLI batch (12 viewhands IK + 12 weapon reload -> T5 v19 compiled xanim)
    t0 = time.perf_counter()
    max_rss = 0.0
    per_anim_ms: list[float] = []
    total_bytes = 0
    for src, is_ik in anim_items:
        dst = out_anims / f"{src.stem}.xanim"
        cmd = [
            str(exe),
            "--json",
            "port-anim",
            "--input",
            str(src),
            "--output",
            str(dst),
            "--target",
            "t5",
        ]
        if is_ik:
            cmd.append("--viewmodel-ik")
        res = run_measured(cmd)
        per_anim_ms.append(res["wall_ms"])
        max_rss = max(max_rss, res["peak_rss_mib"])
        receipt = res["json"]
        if int(receipt.get("compiled_version") or 0) != 19:
            raise RuntimeError(f"Expected T5 v19 compiled xanim for {src.name}, got {receipt}")
        total_bytes += int(receipt["output_bytes"])
    total_wall_ms = (time.perf_counter() - t0) * 1000.0
    ms_per_anim = total_wall_ms / len(anim_items)
    anims_per_sec = len(anim_items) / max(total_wall_ms / 1000.0, 1e-6)

    # 3B: In-process Rayon batch T5 v19 binary encoding (32 anims x 60 frames x 48 bones)
    xanim_bench = run_measured(
        [str(exe), "--json", "bench", "--suite", "xanim", "--iterations", str(iterations)]
    )
    xm = xanim_bench["json"]["results"][0]["metrics"]
    in_proc_aps = float(xm["anims_per_sec"])

    return {
        "name": "Batch XAnim Retarget + T5 v19 Binary Encoding x24",
        "anim_count": len(anim_items),
        "cli_batch": {
            "total_wall_ms": round(total_wall_ms, 3),
            "ms_per_anim": round(ms_per_anim, 3),
            "median_ms_per_anim": round(statistics.median(per_anim_ms), 3),
            "anims_per_sec": round(anims_per_sec, 3),
            "total_xanim_bytes": total_bytes,
            "max_peak_rss_mib": round(max_rss, 3),
        },
        "in_process_xanim_bench": {
            "anims_per_batch": int(xm["anims_per_batch"]),
            "frames": int(xm["frames"]),
            "bones": int(xm["bones"]),
            "compiled_bytes": int(xm["compiled_bytes"]),
            "anims_per_sec": round(in_proc_aps, 2),
            "ms_per_anim": round(1000.0 / max(in_proc_aps, 1e-6), 4),
            "peak_rss_mib": xanim_bench["peak_rss_mib"],
        },
        "max_peak_rss_mib": round(max(max_rss, xanim_bench["peak_rss_mib"]), 3),
    }


def run_workload_4(exe: Path, iterations: int) -> dict[str, Any]:
    """Workload 4: Warm Incremental SHA-256 Cache Rebuild Latency (cold vs warm speedup)."""
    cache_iters = max(iterations, 5)
    cache_bench = run_measured(
        [str(exe), "--json", "bench", "--suite", "cache", "--iterations", str(cache_iters)]
    )
    cm = cache_bench["json"]["results"][0]["metrics"]
    warm_speedup = float(cm["warm_speedup"])

    lz4_bench = run_measured(
        [str(exe), "--json", "bench", "--suite", "lz4", "--iterations", str(cache_iters)]
    )
    lm = lz4_bench["json"]["results"][0]["metrics"]

    return {
        "name": "Warm Incremental SHA-256 Cache Rebuild Latency",
        "entries": int(cm["entries"]),
        "entry_bytes": int(cm["entry_bytes"]),
        "iterations": int(cm["iterations"]),
        "cold_ms": round(float(cm["cold_ms"]), 3),
        "warm_ms": round(float(cm["warm_ms"]), 3),
        "warm_cache_speedup": round(warm_speedup, 3),
        "cache_hits": int(cm["hits"]),
        "peak_rss_mib": cache_bench["peak_rss_mib"],
        "lz4_companion": {
            "throughput_mb_s": round(float(lm["throughput_mb_s"]), 2),
            "compression_ratio": round(float(lm["compression_ratio"]), 4),
            "peak_rss_mib": lz4_bench["peak_rss_mib"],
        },
    }


def run_workload_5(
    exe: Path,
    inputs_dir: Path,
    out_dir: Path,
    iterations: int,
) -> dict[str, Any]:
    """Workload 5: Peak RSS Audit on 4K Texture (4096x4096) + Multi-Asset Pack Staging."""
    tex_4k = ensure_tex_4k(inputs_dir)
    out_4k = out_dir / "w5_4k"
    out_pack = out_dir / "w5_pack"
    out_4k.mkdir(parents=True, exist_ok=True)
    out_pack.mkdir(parents=True, exist_ok=True)

    # 5A: 4096x4096 RGBA PNG -> T5 IWI v13 DXT5 + full 13-level mipchain
    iwi_4k_path = out_4k / "tex_4096_t5_dxt5.iwi"
    res_4k = run_measured(
        [
            str(exe),
            "--json",
            "convert-iwi",
            "--input",
            str(tex_4k),
            "--output",
            str(iwi_4k_path),
            "--target",
            "t5",
            "--format",
            "dxt5",
        ]
    )
    j4k = res_4k["json"]
    mp_4k = (4096.0 * 4096.0) / 1_000_000.0
    mp_per_sec_4k = mp_4k / max(res_4k["wall_ms"] / 1000.0, 1e-6)

    # 5B: Multi-asset pack staging (build-pack --skip-link: OAT CSVs + pool audit + .iwd archive)
    # Reuse already-generated IWIs from Workload 1 (or the 4K IWI) to stage a realistic pack
    w1_iwis = sorted((out_dir / "w1_mt").glob("*.iwi"))[:16]
    if not w1_iwis:
        w1_iwis = [iwi_4k_path]
    iwd_entries = [
        {"archive_path": f"images/{p.name}", "source_path": str(p.resolve())}
        for p in w1_iwis
    ]
    pack_spec = {
        "stage": {
            "zone_name": "af_bench_pack",
            "target": "t5",
            "use_default_stock_ignore": True,
            "materials": [f"mc/bench_mat_{i:02d}" for i in range(16)],
            "images": [p.stem for p in w1_iwis],
            "xanims": [f"vm_bench_anim_{i:02d}" for i in range(24)],
            "xmodels": [
                {
                    "name": f"bench_model_{i:02d}",
                    "lods": [{"distance": 400.0, "file": f"model_export/bench_model_{i:02d}.glb"}],
                    "model_type": "animated",
                    "root_bone_name": "tag_origin",
                    "flags": 0,
                }
                for i in range(10)
            ],
            "rawfiles": ["scripts/bench_init.gsc"],
        },
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": "iw_af_bench_pack.iwd",
        "budget_profile": "t5_linker_mod_se",
        "stock_map": "zombie_cosmodrome",
        "max_model_bones": 74,
    }
    spec_path = out_pack / "bench_pack_spec.json"
    spec_path.write_text(json.dumps(pack_spec, indent=2), encoding="utf-8")

    stage_out = out_pack / "staged"
    if stage_out.exists():
        shutil.rmtree(stage_out)
    res_pack = run_measured(
        [
            str(exe),
            "--json",
            "build-pack",
            "--spec",
            str(spec_path),
            "--out-dir",
            str(stage_out),
            "--skip-link",
            "--skip-verify",
        ]
    )
    jpack = res_pack["json"]

    # 5C: In-process FastFile zlib + IWD benchmark
    packer_bench = run_measured(
        [str(exe), "--json", "bench", "--suite", "packer", "--iterations", str(iterations)]
    )
    pm = packer_bench["json"]["results"][0]["metrics"]

    return {
        "name": "Peak RSS Audit (4096x4096 DXT5 IWI v13 + Multi-Asset Pack Staging)",
        "tex_4k_dxt5_iwi": {
            "width": int(j4k["width"]),
            "height": int(j4k["height"]),
            "mip_count": int(j4k["mip_count"]),
            "output_bytes": int(j4k["output_bytes"]),
            "psnr_db": round(float(j4k.get("psnr_db") or 0.0), 2),
            "wall_ms": res_4k["wall_ms"],
            "pipeline_elapsed_ms": int(j4k["elapsed_ms"]),
            "megapixels_per_sec": round(mp_per_sec_4k, 3),
            "peak_rss_mib": res_4k["peak_rss_mib"],
            "peak_commit_mib": res_4k["peak_commit_mib"],
        },
        "pack_staging": {
            "wall_ms": res_pack["wall_ms"],
            "pipeline_elapsed_ms": int(jpack["elapsed_ms"]),
            "peak_rss_mib": res_pack["peak_rss_mib"],
            "iwd_entries": int((jpack.get("iwd") or {}).get("entry_count", 0)),
            "iwd_bytes": int((jpack.get("iwd") or {}).get("archive_bytes", 0)),
            "budget_passed": bool((jpack.get("budget_audit") or {}).get("passed", False)),
        },
        "in_process_packer_bench": {
            "ms_per_pack": round(float(pm["ms_per_op"]), 3),
            "ff_compressed_bytes": int(pm["ff_compressed_bytes"]),
            "iwd_bytes": int(pm["iwd_bytes"]),
            "peak_rss_mib": packer_bench["peak_rss_mib"],
        },
        "peak_rss_4k_mib": res_4k["peak_rss_mib"],
    }


def run_workload_6(exe: Path, inputs_dir: Path) -> dict[str, Any]:
    """Workload 6: High-Poly 25K-Vertex Synthetic GLB CLI Inspection Telemetry."""
    glb_25k = ensure_mesh_25k_glb(inputs_dir)
    glb_size = glb_25k.stat().st_size
    runs = [
        run_measured([str(exe), "--json", "inspect", str(glb_25k)])
        for _ in range(3)
    ]
    info = runs[0]["json"]
    verts = int(info["vertex_count"])
    tris = int(info["triangle_count"])
    if verts != 25000 or not bool(info.get("validation_ok")):
        raise RuntimeError(f"25K synthetic GLB validation mismatch: {info}")
    wall_samples = [r["wall_ms"] for r in runs]
    median_ms = statistics.median(wall_samples)
    verts_per_sec = verts / max(median_ms / 1000.0, 1e-6)

    return {
        "name": "25K-Vertex Synthetic GLB CLI Mesh Inspection",
        "mesh_25k_inspect": {
            "vertex_count": verts,
            "triangle_count": tris,
            "glb_bytes": glb_size,
            "payload_json_bytes": runs[0]["stdout_bytes"],
            "min_inspect_ms": round(min(wall_samples), 3),
            "median_inspect_ms": round(median_ms, 3),
            "verts_per_sec": round(verts_per_sec, 1),
            "max_peak_rss_mib": round(max(r["peak_rss_mib"] for r in runs), 3),
        },
    }


def _extract_w6_median_inspect_ms(workloads: dict[str, Any]) -> Any:
    """Extract Workload 6 median inspect timing from current or legacy baseline schemas."""
    w6_cur = workloads.get("w6_mesh_25k_inspect")
    if isinstance(w6_cur, dict):
        inner = w6_cur.get("mesh_25k_inspect")
        if isinstance(inner, dict) and "median_inspect_ms" in inner:
            return inner["median_inspect_ms"]
    for key, val in workloads.items():
        if key.startswith("w6_") and isinstance(val, dict):
            for sub_val in val.values():
                if isinstance(sub_val, dict) and "median_inspect_ms" in sub_val:
                    return sub_val["median_inspect_ms"]
    return None


# ---------------------------------------------------------------------------
# Verification & Baseline Comparison
# ---------------------------------------------------------------------------
def evaluate_guards(
    report: dict[str, Any],
    baseline: dict[str, Any] | None,
    max_regression_pct: float,
    fail_on_baseline_regression: bool = False,
) -> dict[str, Any]:
    """Evaluate mandatory regression guard thresholds and optional baseline deltas."""
    w1 = report["workloads"]["w1_pbr_iwi_batch"]
    w4 = report["workloads"]["w4_sha256_cache"]
    w5 = report["workloads"]["w5_4k_rss_and_pack"]

    rayon_speedup = float(w1["rayon_iwi_speedup"])
    warm_speedup = float(w4["warm_cache_speedup"])
    peak_rss_4k = float(w5["peak_rss_4k_mib"])

    checks: list[dict[str, Any]] = [
        {
            "metric": "warm_cache_speedup",
            "actual": round(warm_speedup, 3),
            "threshold": f">= {MIN_WARM_CACHE_SPEEDUP:.1f}x",
            "passed": warm_speedup >= MIN_WARM_CACHE_SPEEDUP,
        },
        {
            "metric": "rayon_iwi_speedup",
            "actual": round(rayon_speedup, 3),
            "threshold": f">= {MIN_RAYON_IWI_SPEEDUP:.1f}x",
            "passed": rayon_speedup >= MIN_RAYON_IWI_SPEEDUP,
        },
        {
            "metric": "peak_rss_4k_mib",
            "actual": round(peak_rss_4k, 3),
            "threshold": f"< {MAX_PEAK_RSS_4K_MIB:.1f} MiB",
            "passed": peak_rss_4k < MAX_PEAK_RSS_4K_MIB and peak_rss_4k > 0.0,
        },
    ]

    comparisons: list[dict[str, Any]] = []
    if baseline is not None:
        bw = baseline.get("workloads", {})
        cw = report["workloads"]
        pairs = [
            (
                "w1_iwi_bench_mt_ms",
                bw.get("w1_pbr_iwi_batch", {}).get("bench_suite_iwi", {}).get("multi_thread_ms"),
                cw["w1_pbr_iwi_batch"]["bench_suite_iwi"]["multi_thread_ms"],
                "lower",
            ),
            (
                "w1_batch_64_mt_ms",
                bw.get("w1_pbr_iwi_batch", {}).get("batch_64_1k_cli", {}).get("multi_thread_wall_ms"),
                cw["w1_pbr_iwi_batch"]["batch_64_1k_cli"]["multi_thread_wall_ms"],
                "lower",
            ),
            (
                "w2_models_10_ms_per_model",
                bw.get("w2_skinned_models_10x", {}).get("cli_batch", {}).get("ms_per_model"),
                cw["w2_skinned_models_10x"]["cli_batch"]["ms_per_model"],
                "lower",
            ),
            (
                "w3_anims_24_ms_per_anim",
                bw.get("w3_xanim_batch_24x", {}).get("cli_batch", {}).get("ms_per_anim"),
                cw["w3_xanim_batch_24x"]["cli_batch"]["ms_per_anim"],
                "lower",
            ),
            (
                "w5_4k_wall_ms",
                bw.get("w5_4k_rss_and_pack", {}).get("tex_4k_dxt5_iwi", {}).get("wall_ms"),
                cw["w5_4k_rss_and_pack"]["tex_4k_dxt5_iwi"]["wall_ms"],
                "lower",
            ),
            (
                "w5_peak_rss_4k_mib",
                bw.get("w5_4k_rss_and_pack", {}).get("peak_rss_4k_mib"),
                cw["w5_4k_rss_and_pack"]["peak_rss_4k_mib"],
                "lower",
            ),
            (
                "w6_mesh_25k_inspect_ms",
                _extract_w6_median_inspect_ms(bw),
                cw["w6_mesh_25k_inspect"]["mesh_25k_inspect"]["median_inspect_ms"],
                "lower",
            ),
        ]
        for label, base_val, cur_val, better in pairs:
            if base_val is None or float(base_val) <= 0.0:
                continue
            b = float(base_val)
            c = float(cur_val)
            delta_pct = ((c - b) / b) * 100.0
            speedup = (b / c) if (better == "lower" and c > 0.0) else (c / b)
            regressed = (delta_pct > max_regression_pct) if better == "lower" else (-delta_pct > max_regression_pct)
            comparisons.append(
                {
                    "metric": label,
                    "baseline": round(b, 3),
                    "current": round(c, 3),
                    "delta_pct": round(delta_pct, 2),
                    "improvement_x": round(speedup, 3),
                    "regressed": regressed,
                }
            )
            if regressed and fail_on_baseline_regression:
                checks.append(
                    {
                        "metric": f"regression:{label}",
                        "actual": f"{delta_pct:+.2f}%",
                        "threshold": f"<= +{max_regression_pct:.1f}%",
                        "passed": False,
                    }
                )

    all_passed = all(c["passed"] for c in checks)
    return {
        "passed": all_passed,
        "checks": checks,
        "baseline_comparisons": comparisons,
    }


def print_human_report(report: dict[str, Any]) -> None:
    w = report["workloads"]
    w1 = w["w1_pbr_iwi_batch"]
    w2 = w["w2_skinned_models_10x"]
    w3 = w["w3_xanim_batch_24x"]
    w4 = w["w4_sha256_cache"]
    w5 = w["w5_4k_rss_and_pack"]
    w6 = w["w6_mesh_25k_inspect"]

    m25 = w6["mesh_25k_inspect"]
    rows = [
        (
            "W1a IWI v13 Rayon Bench (16x256)",
            f"{w1['bench_suite_iwi']['megapixels_per_sec']:.2f} MP/s ({w1['bench_suite_iwi']['rayon_iwi_speedup']:.2f}x 1T->MT)",
            f"{w1['bench_suite_iwi']['peak_rss_mib']:.2f} MiB",
        ),
        (
            "W1b 64x 1024x1024 PNG->IWI (1T vs MT)",
            f"1T={w1['batch_64_1k_cli']['single_thread_wall_ms']/1000:.2f}s, MT={w1['batch_64_1k_cli']['multi_thread_wall_ms']/1000:.2f}s ({w1['batch_64_1k_cli']['multi_thread_mp_per_sec']:.1f} MP/s)",
            f"{w1['batch_64_1k_cli']['multi_thread_max_peak_rss_mib']:.2f} MiB",
        ),
        (
            "W1c 1024x1024 PBR Material Bake",
            f"{w1['pbr_bake_1k']['wall_ms']:.1f} ms ({w1['pbr_bake_1k']['images_baked']} IWIs, PSNR>={w1['pbr_bake_1k']['min_psnr_db']:.1f}dB)",
            f"{w1['pbr_bake_1k']['peak_rss_mib']:.2f} MiB",
        ),
        (
            "W2  Skinned Models x10 (160->74 GLB)",
            f"{w2['cli_batch']['ms_per_model']:.1f} ms/model ({w2['cli_batch']['models_per_sec']:.1f}/s; core {w2['in_process_rig_bench']['ms_per_model']:.2f}ms)",
            f"{w2['max_peak_rss_mib']:.2f} MiB",
        ),
        (
            "W3  XAnim Batch x24 (IK+T5 v19)",
            f"{w3['cli_batch']['ms_per_anim']:.1f} ms/anim ({w3['cli_batch']['anims_per_sec']:.1f}/s; core {w3['in_process_xanim_bench']['anims_per_sec']:.0f}/s)",
            f"{w3['max_peak_rss_mib']:.2f} MiB",
        ),
        (
            "W4  SHA-256 Cache Cold vs Warm",
            f"cold={w4['cold_ms']:.1f}ms, warm={w4['warm_ms']:.2f}ms ({w4['warm_cache_speedup']:.2f}x)",
            f"{w4['peak_rss_mib']:.2f} MiB",
        ),
        (
            "W5a 4K 4096x4096 PNG->DXT5 IWI v13",
            f"{w5['tex_4k_dxt5_iwi']['wall_ms']:.1f} ms ({w5['tex_4k_dxt5_iwi']['megapixels_per_sec']:.2f} MP/s, PSNR={w5['tex_4k_dxt5_iwi']['psnr_db']:.1f}dB)",
            f"{w5['peak_rss_4k_mib']:.2f} MiB",
        ),
        (
            "W5b Multi-Asset Pack Staging + IWD",
            f"{w5['pack_staging']['wall_ms']:.1f} ms ({w5['pack_staging']['iwd_entries']} IWD files, core {w5['in_process_packer_bench']['ms_per_pack']:.1f}ms)",
            f"{w5['pack_staging']['peak_rss_mib']:.2f} MiB",
        ),
        (
            "W6  25K-Vert GLB CLI Inspect",
            f"{m25['median_inspect_ms']:.1f} ms ({m25['verts_per_sec']/1000.0:.1f}k verts/s, {m25['glb_bytes']/1024:.0f} KiB)",
            f"{m25['max_peak_rss_mib']:.2f} MiB",
        ),
    ]

    print("\n=== CoD-AssetForge Performance & Memory Benchmark Report ===")
    print(
        f"Binary: {report['assetforge_binary']} | CPU Threads: {report['environment']['cpu_count']} | "
        f"Total Wall: {report['total_duration_sec']:.2f}s"
    )
    print("-" * 108)
    print(f"{'Workload':<40} {'Key Timing / Throughput':<52} {'Peak RSS':>14}")
    print("-" * 108)
    for label, metric, rss in rows:
        print(f"{label:<40} {metric:<52} {rss:>14}")
    print("-" * 108)

    ver = report["verification"]
    print(f"Regression Guards: {'PASSED' if ver['passed'] else 'FAILED'}")
    for chk in ver["checks"]:
        badge = "PASS" if chk["passed"] else "FAIL"
        print(f"  [{badge}] {chk['metric']:<28} actual={chk['actual']} (required {chk['threshold']})")

    if ver["baseline_comparisons"]:
        print("\nBaseline Delta Comparison:")
        for cmp in ver["baseline_comparisons"]:
            tag = "REGR" if cmp["regressed"] else "OK  "
            print(
                f"  [{tag}] {cmp['metric']:<28} base={cmp['baseline']:9.3f}  "
                f"cur={cmp['current']:9.3f}  delta={cmp['delta_pct']:+6.2f}%  "
                f"({cmp['improvement_x']:.2f}x)"
            )


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run CoD-AssetForge 6-workload performance and Peak RSS benchmark suite."
    )
    parser.add_argument(
        "--assetforge",
        type=Path,
        default=None,
        help="Path to assetforge.exe (default: auto-discover build/bin or target/release).",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_OUT_PATH,
        help="Path to write JSON benchmark report (default: build/benchmarks/latest.json).",
    )
    parser.add_argument(
        "--verify",
        action="store_true",
        help="Enforce regression guard thresholds and exit non-zero on failure.",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        default=None,
        help="Optional baseline JSON report to compute performance/memory deltas against.",
    )
    parser.add_argument(
        "--max-regression-pct",
        type=float,
        default=35.0,
        help="Maximum allowed percentage regression vs --baseline when --fail-on-baseline-regression is set (default: 35.0).",
    )
    parser.add_argument(
        "--fail-on-baseline-regression",
        action="store_true",
        help="Also fail --verify if any metric regresses more than --max-regression-pct vs --baseline.",
    )
    parser.add_argument(
        "--iterations",
        type=int,
        default=3,
        help="Iterations for internal assetforge bench micro-suites (default: 3).",
    )
    parser.add_argument(
        "--work-dir",
        type=Path,
        default=DEFAULT_WORK_DIR,
        help="Working directory for generated synthetic inputs and outputs (default: build/benchmarks).",
    )
    parser.add_argument(
        "--release",
        action="store_true",
        help="Prefer Release binary (for compatibility with tools/run_all_tests.py --bench --release).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit structured JSON report to stdout.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    exe = resolve_assetforge_exe(args.assetforge, release=args.release)

    work_dir = args.work_dir if args.work_dir.is_absolute() else (REPO_ROOT / args.work_dir)
    inputs_dir = work_dir / "inputs"
    out_dir = work_dir / "out"
    inputs_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)

    baseline_data: dict[str, Any] | None = None
    if args.baseline is not None:
        bpath = args.baseline if args.baseline.is_absolute() else (REPO_ROOT / args.baseline)
        if not bpath.is_file():
            raise FileNotFoundError(f"Baseline file not found: {bpath}")
        baseline_data = json.loads(bpath.read_text(encoding="utf-8"))

    t_start = time.perf_counter()
    w1 = run_workload_1(exe, inputs_dir, out_dir, iterations=max(1, args.iterations))
    w2 = run_workload_2(exe, inputs_dir, out_dir)
    w3 = run_workload_3(exe, inputs_dir, out_dir, iterations=max(1, args.iterations))
    w4 = run_workload_4(exe, iterations=max(1, args.iterations))
    w5 = run_workload_5(exe, inputs_dir, out_dir, iterations=max(1, args.iterations))
    w6 = run_workload_6(exe, inputs_dir)
    total_sec = time.perf_counter() - t_start

    try:
        rel_exe = exe.relative_to(REPO_ROOT).as_posix()
    except ValueError:
        rel_exe = exe.name

    report: dict[str, Any] = {
        "schema_version": 1,
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "assetforge_binary": rel_exe,
        "environment": {
            "os": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "cpu_count": os.cpu_count() or 1,
            "python_version": platform.python_version(),
        },
        "total_duration_sec": round(total_sec, 3),
        "workloads": {
            "w1_pbr_iwi_batch": w1,
            "w2_skinned_models_10x": w2,
            "w3_xanim_batch_24x": w3,
            "w4_sha256_cache": w4,
            "w5_4k_rss_and_pack": w5,
            "w6_mesh_25k_inspect": w6,
        },
    }

    report["verification"] = evaluate_guards(
        report,
        baseline=baseline_data,
        max_regression_pct=args.max_regression_pct,
        fail_on_baseline_regression=args.fail_on_baseline_regression,
    )

    out_path = args.out if args.out.is_absolute() else (REPO_ROOT / args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print_human_report(report)
        print(f"Report written: {out_path}")

    if args.verify and not report["verification"]["passed"]:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
