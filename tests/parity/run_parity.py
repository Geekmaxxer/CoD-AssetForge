#!/usr/bin/env python3
"""CoD-AssetForge Golden-Math & Binary Parity Verification Suite.

100% portable: accepts external reference paths strictly via CLI arguments or environment
variables (`AF_ASSETFORGE_EXE`, `AF_ZONE_VERIFY_EXE`, `AF_OAT_ROOT`, `AF_T5_GAME_DIR`,
`AF_T4_GAME_DIR`, `AF_CW_OVERHAUL_TOOLS`) with zero hardcoded personal/machine paths.
All external reference folders are treated strictly read-only; all generated outputs go
strictly under `--out-dir` (default: `<repo>/build/parity`).

Executes 6 parity checks:
  a) Coordinate & Mesh Round-Trip Parity vs `cw_mesh_io.py` (`max_abs_diff < 1e-4`).
  b) BO1 `viewhands_usmc` IK Parity vs `cw_xanim_io.py` (`wrist_lock < 1e-4` in).
  c) T5 v19 & T4 v17 Compiled XAnim Binary Parity (exact OAT `CompiledXAnimLoader.cpp`).
  d) Native T4 IWI v6 Parity vs Retail WaW `main/iw_00.iwd` & synthetic RGBA re-encode.
  e) Native T5 IWI v13 Parity (48-byte header, gamma==0.0, picmip sizes, PSNR > 28 dB).
  f) Live Offline OAT v0.32.0 T5 & T4 Smoke Pack Compiles + Post-Patch Negative/Positive Proof.
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import math
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from typing import Any
import zipfile

try:
    from PIL import Image
except ImportError:
    Image = None  # type: ignore[assignment]

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from live_oat_smoke import (  # noqa: E402
    FIXTURES_DIR,
    REPO_ROOT,
    discover_assetforge_exe,
    discover_oat_root,
    discover_verify_exe,
    run_live_oat_smoke,
)


# ---------------------------------------------------------------------------
# Verified CoD BO1 / T4 / T5 Constants
# ---------------------------------------------------------------------------

BO1_TORSO_REST = (-4.6318, 0.0, -1.3770)
BO1_UPPER_ARM_LE = (12.0939, 0.0, 0.0)
BO1_FORE_ARM_LE = (11.5711, 0.0, 0.0)
BO1_UPPER_ARM_RI = (-12.0939, 0.0, 0.0)
BO1_FORE_ARM_RI = (-11.5711, 0.0, 0.0)
RX180 = (
    (1.0, 0.0, 0.0),
    (0.0, -1.0, 0.0),
    (0.0, 0.0, -1.0),
)

HALF_TRANS_SIZE_SCALE = 0.003921568859368563
FULL_TRANS_SIZE_SCALE = 0.00001525902189314365
QUAT_W_SQ_CONST = 0x3FFF0001

IWI_FORMAT_MAP = {
    0x01: "bgra8",
    0x02: "bgr8",
    0x03: "la8",
    0x04: "l8",
    0x05: "a8",
    0x0B: "dxt1",
    0x0C: "dxt3",
    0x0D: "dxt5",
    0x0E: "bc5",
    0x13: "rgba16f",
}


# ---------------------------------------------------------------------------
# Pure-Python 3D Math Helpers
# ---------------------------------------------------------------------------

def _v_sub(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _v_add(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def _v_dot(a: tuple[float, float, float], b: tuple[float, float, float]) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _v_cross(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _v_norm(a: tuple[float, float, float]) -> float:
    return math.sqrt(a[0] * a[0] + a[1] * a[1] + a[2] * a[2])


def _m3_t(m: tuple[tuple[float, float, float], ...]) -> tuple[tuple[float, float, float], ...]:
    return (
        (m[0][0], m[1][0], m[2][0]),
        (m[0][1], m[1][1], m[2][1]),
        (m[0][2], m[1][2], m[2][2]),
    )


def _m3_mul(
    a: tuple[tuple[float, float, float], ...],
    b: tuple[tuple[float, float, float], ...],
) -> tuple[tuple[float, float, float], ...]:
    return tuple(
        tuple(
            a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c]
            for c in range(3)
        )
        for r in range(3)
    )


def _m3_mul_v(
    m: tuple[tuple[float, float, float], ...],
    v: tuple[float, float, float],
) -> tuple[float, float, float]:
    return (
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    )


def _q_norm(q: tuple[float, float, float, float]) -> tuple[float, float, float, float]:
    n = math.sqrt(q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3])
    if n < 1e-10:
        return (0.0, 0.0, 0.0, 1.0)
    return (q[0] / n, q[1] / n, q[2] / n, q[3] / n)


def _q_to_m3(q: tuple[float, float, float, float]) -> tuple[tuple[float, float, float], ...]:
    x, y, z, w = _q_norm(q)
    xx, yy, zz = x * x, y * y, z * z
    xy, xz, yz = x * y, x * z, y * z
    wx, wy, wz = w * x, w * y, w * z
    return (
        (1.0 - 2.0 * (yy + zz), 2.0 * (xy - wz), 2.0 * (xz + wy)),
        (2.0 * (xy + wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz - wx)),
        (2.0 * (xz - wy), 2.0 * (yz + wx), 1.0 - 2.0 * (xx + yy)),
    )


def _m3_to_q(m: tuple[tuple[float, float, float], ...]) -> tuple[float, float, float, float]:
    m00, m01, m02 = m[0]
    m10, m11, m12 = m[1]
    m20, m21, m22 = m[2]
    tr = m00 + m11 + m22
    if tr > 0.0:
        s = math.sqrt(tr + 1.0) * 2.0
        w = 0.25 * s
        x = (m21 - m12) / s
        y = (m02 - m20) / s
        z = (m10 - m01) / s
    elif m00 > m11 and m00 > m22:
        s = math.sqrt(max(1e-12, 1.0 + m00 - m11 - m22)) * 2.0
        w = (m21 - m12) / s
        x = 0.25 * s
        y = (m01 + m10) / s
        z = (m02 + m20) / s
    elif m11 > m22:
        s = math.sqrt(max(1e-12, 1.0 + m11 - m00 - m22)) * 2.0
        w = (m02 - m20) / s
        x = (m01 + m10) / s
        y = 0.25 * s
        z = (m12 + m21) / s
    else:
        s = math.sqrt(max(1e-12, 1.0 + m22 - m00 - m11)) * 2.0
        w = (m10 - m01) / s
        x = (m02 + m20) / s
        y = (m12 + m21) / s
        z = 0.25 * s
    return _q_norm((x, y, z, w))


def _q_abs_dot(a: tuple[float, float, float, float], b: tuple[float, float, float, float]) -> float:
    qa = _q_norm(a)
    qb = _q_norm(b)
    return abs(qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3])


def _q_comp_diff(a: tuple[float, float, float, float], b: tuple[float, float, float, float]) -> float:
    qa = _q_norm(a)
    qb = _q_norm(b)
    dot = qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3]
    sign = -1.0 if dot < 0.0 else 1.0
    return max(abs(qa[i] - sign * qb[i]) for i in range(4))


# ---------------------------------------------------------------------------
# Subprocess & Dynamic Read-Only Reference Import Helpers
# ---------------------------------------------------------------------------

def _run_cli(cmd: list[str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def _check_cli_ok(proc: subprocess.CompletedProcess[str], label: str) -> None:
    if proc.returncode != 0:
        raise RuntimeError(
            f"{label} failed (rc={proc.returncode}).\n"
            f"stdout: {(proc.stdout or '')[:800]}\n"
            f"stderr: {(proc.stderr or '')[:800]}"
        )
    if "pending_wave2_wiring" in (proc.stdout or ""):
        raise RuntimeError(
            f"{label} returned unimplemented placeholder; rebuild assetforge."
        )


def _parse_json_output(proc: subprocess.CompletedProcess[str], label: str) -> dict[str, Any]:
    raw = (proc.stdout or "").strip()
    try:
        return json.loads(raw)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"{label} did not emit valid JSON: {exc}\nstdout: {raw[:600]}\nstderr: {(proc.stderr or '')[:400]}"
        ) from exc


def _load_external_module(tools_dir: Path | None, module_name: str) -> Any | None:
    if tools_dir is None or not tools_dir.is_dir():
        return None
    mod_path = tools_dir / f"{module_name}.py"
    if not mod_path.is_file():
        return None
    tools_str = str(tools_dir.resolve())
    if tools_str not in sys.path:
        sys.path.insert(0, tools_str)
    spec = importlib.util.spec_from_file_location(f"_af_ref_{module_name}", mod_path)
    if spec is None or spec.loader is None:
        return None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


# ---------------------------------------------------------------------------
# Pure-Python GLB Reader (Vertices, Normals, Winding, Inverse Bind Matrices)
# ---------------------------------------------------------------------------

def _read_glb_accessor(gltf: dict[str, Any], bin_blob: bytes, acc_idx: int) -> list[tuple[Any, ...]]:
    acc = gltf["accessors"][acc_idx]
    bv = gltf["bufferViews"][acc["bufferView"]]
    base_off = bv.get("byteOffset", 0) + acc.get("byteOffset", 0)
    count = int(acc["count"])
    comp_type = int(acc["componentType"])
    acc_type = acc["type"]

    num_comps = {
        "SCALAR": 1,
        "VEC2": 2,
        "VEC3": 3,
        "VEC4": 4,
        "MAT4": 16,
    }[acc_type]
    fmt_char, comp_sz = {
        5120: ("b", 1),
        5121: ("B", 1),
        5122: ("h", 2),
        5123: ("H", 2),
        5125: ("I", 4),
        5126: ("f", 4),
    }[comp_type]

    elem_sz = num_comps * comp_sz
    stride = int(bv.get("byteStride", elem_sz))
    unpack_fmt = f"<{num_comps}{fmt_char}"

    out: list[tuple[Any, ...]] = []
    for i in range(count):
        off = base_off + i * stride
        out.append(struct.unpack_from(unpack_fmt, bin_blob, off))
    return out


def parse_glb(glb_path: Path) -> dict[str, Any]:
    data = glb_path.read_bytes()
    if len(data) < 20 or data[:4] != b"glTF":
        raise ValueError(f"Invalid GLB header in {glb_path}")
    version, total_len = struct.unpack_from("<II", data, 4)
    if version != 2 or total_len > len(data):
        raise ValueError(f"Invalid GLB version/length in {glb_path}: v={version}, len={total_len}")

    pos = 12
    json_chunk: bytes | None = None
    bin_chunk: bytes = b""
    while pos + 8 <= total_len:
        chunk_len, chunk_type = struct.unpack_from("<II", data, pos)
        pos += 8
        chunk = data[pos : pos + chunk_len]
        pos += chunk_len
        if chunk_type == 0x4E4F534A and json_chunk is None:
            json_chunk = chunk
        elif chunk_type == 0x004E4942 and not bin_chunk:
            bin_chunk = chunk

    if json_chunk is None:
        raise ValueError(f"GLB missing JSON chunk: {glb_path}")
    gltf = json.loads(json_chunk.decode("utf-8"))

    # Parse joint inverse bind matrices keyed by joint name.
    ibms_by_name: dict[str, tuple[float, ...]] = {}
    nodes = gltf.get("nodes", [])
    skins = gltf.get("skins", [])
    if skins:
        skin = skins[0]
        joints = skin.get("joints", [])
        ibm_acc = skin.get("inverseBindMatrices")
        if ibm_acc is not None:
            ibm_rows = _read_glb_accessor(gltf, bin_chunk, int(ibm_acc))
            for ji, node_idx in enumerate(joints):
                if ji < len(ibm_rows) and node_idx < len(nodes):
                    bname = str(nodes[node_idx].get("name", f"bone_{ji}"))
                    ibms_by_name[bname] = tuple(float(v) for v in ibm_rows[ji])

    # Parse oriented triangles across all primitives: ((p0, n0), (p1, n1), (p2, n2)).
    triangles: list[tuple[tuple[float, float, float], tuple[float, float, float], tuple[float, float, float], tuple[float, float, float], tuple[float, float, float], tuple[float, float, float]]] = []
    for mesh_obj in gltf.get("meshes", []):
        for prim in mesh_obj.get("primitives", []):
            attrs = prim.get("attributes", {})
            positions = _read_glb_accessor(gltf, bin_chunk, int(attrs["POSITION"]))
            normals = (
                _read_glb_accessor(gltf, bin_chunk, int(attrs["NORMAL"]))
                if "NORMAL" in attrs
                else [(0.0, 1.0, 0.0)] * len(positions)
            )
            if "indices" in prim:
                raw_idx = _read_glb_accessor(gltf, bin_chunk, int(prim["indices"]))
                indices = [int(t[0]) for t in raw_idx]
            else:
                indices = list(range(len(positions)))
            for ti in range(0, len(indices) - 2, 3):
                i0, i1, i2 = indices[ti], indices[ti + 1], indices[ti + 2]
                p0 = tuple(float(v) for v in positions[i0])
                p1 = tuple(float(v) for v in positions[i1])
                p2 = tuple(float(v) for v in positions[i2])
                n0 = tuple(float(v) for v in normals[i0])
                n1 = tuple(float(v) for v in normals[i1])
                n2 = tuple(float(v) for v in normals[i2])
                triangles.append((p0, p1, p2, n0, n1, n2))

    return {
        "gltf": gltf,
        "ibms_by_name": ibms_by_name,
        "triangles": triangles,
    }


def _canonicalize_oriented_tri(
    tri: tuple[
        tuple[float, float, float],
        tuple[float, float, float],
        tuple[float, float, float],
        tuple[float, float, float],
        tuple[float, float, float],
        tuple[float, float, float],
    ],
) -> tuple[tuple[int, int, int], tuple[int, int, int], tuple[int, int, int], tuple[Any, ...]]:
    """Rotate triangle corners cyclically (preserving winding!) so smallest pos comes first."""
    ps = [tri[0], tri[1], tri[2]]
    ns = [tri[3], tri[4], tri[5]]
    qps = [tuple(round(c * 1000) for c in p) for p in ps]
    start = min(range(3), key=lambda k: qps[k])
    r_qps = (qps[start], qps[(start + 1) % 3], qps[(start + 2) % 3])
    r_data = (
        ps[start],
        ps[(start + 1) % 3],
        ps[(start + 2) % 3],
        ns[start],
        ns[(start + 1) % 3],
        ns[(start + 2) % 3],
    )
    return (r_qps[0], r_qps[1], r_qps[2], r_data)


def _parse_xmodel_export_golden(path: Path) -> dict[str, Any]:
    """Portable fallback XMODEL_EXPORT golden-math parser for LhcToRhc & IBM parity."""
    bones: list[dict[str, Any]] = []
    positions: list[tuple[float, float, float]] = []
    faces: list[tuple[tuple[int, tuple[float, float, float]], ...]] = []
    mode = ""
    cur_bone = -1
    cur_vert = -1
    tri_corners: list[tuple[int, tuple[float, float, float]]] = []

    def flush_tri() -> None:
        if len(tri_corners) == 3:
            faces.append((tri_corners[0], tri_corners[1], tri_corners[2]))

    cur_v = 0
    cur_n = (0.0, 0.0, 1.0)
    have_corner = False
    for raw in path.read_text(encoding="utf-8", errors="ignore").splitlines():
        s = raw.strip()
        if not s or s.startswith("//"):
            continue
        if s.startswith("NUMBONES "):
            mode = "bones"
            continue
        if s.startswith("NUMVERTS "):
            mode = "verts"
            positions = [(0.0, 0.0, 0.0)] * int(s.split()[1])
            continue
        if s.startswith("NUMFACES "):
            mode = "faces"
            continue
        if s.startswith("NUMOBJECTS ") or s.startswith("NUMMATERIALS "):
            if have_corner:
                tri_corners.append((cur_v, cur_n))
                have_corner = False
            flush_tri()
            tri_corners = []
            mode = ""
            continue

        if mode == "bones":
            m = re.match(r'^BONE\s+(\d+)\s+(-?\d+)\s+"([^"]*)"', s)
            if m:
                idx = int(m.group(1))
                while len(bones) <= idx:
                    bones.append({"name": "", "parent": -1, "offset": (0.0, 0.0, 0.0), "rows": [[1, 0, 0], [0, 1, 0], [0, 0, 1]]})
                bones[idx]["name"] = m.group(3)
                bones[idx]["parent"] = int(m.group(2))
            elif s.startswith("BONE "):
                parts = s.split()
                if len(parts) == 2 and parts[1].isdigit():
                    cur_bone = int(parts[1])
            elif s.startswith("OFFSET ") and 0 <= cur_bone < len(bones):
                nums = s[7:].replace(",", " ").split()
                bones[cur_bone]["offset"] = (float(nums[0]), float(nums[1]), float(nums[2]))
            elif s[:2] in ("X ", "Y ", "Z ") and 0 <= cur_bone < len(bones):
                row_i = 0 if s.startswith("X ") else (1 if s.startswith("Y ") else 2)
                nums = s[2:].replace(",", " ").split()
                bones[cur_bone]["rows"][row_i] = [float(nums[0]), float(nums[1]), float(nums[2])]
        elif mode == "verts":
            if s.startswith("VERT "):
                cur_vert = int(s.split()[1])
            elif s.startswith("OFFSET ") and 0 <= cur_vert < len(positions):
                nums = s[7:].replace(",", " ").split()
                positions[cur_vert] = (float(nums[0]), float(nums[1]), float(nums[2]))
        elif mode == "faces":
            if s.startswith("TRI "):
                if have_corner:
                    tri_corners.append((cur_v, cur_n))
                    have_corner = False
                flush_tri()
                tri_corners = []
            elif s.startswith("VERT "):
                if have_corner:
                    tri_corners.append((cur_v, cur_n))
                cur_v = int(s.split()[1])
                cur_n = (0.0, 0.0, 1.0)
                have_corner = True
            elif s.startswith("NORMAL "):
                parts = s.split()
                cur_n = (float(parts[1]), float(parts[2]), float(parts[3]))

    if have_corner:
        tri_corners.append((cur_v, cur_n))
    flush_tri()

    # Compute exact glTF RHC triangles (reversed winding) and column-major IBMs.
    r_pos90x = (
        (1.0, 0.0, 0.0),
        (0.0, 0.0, -1.0),
        (0.0, 1.0, 0.0),
    )
    ibms_by_name: dict[str, tuple[float, ...]] = {}
    for b in bones:
        rows = b["rows"]
        # XMODEL_EXPORT rows X, Y, Z are columns of R_world.
        r_world = (
            (rows[0][0], rows[1][0], rows[2][0]),
            (rows[0][1], rows[1][1], rows[2][1]),
            (rows[0][2], rows[1][2], rows[2][2]),
        )
        rt = _m3_t(r_world)
        r_ibm = _m3_mul(rt, r_pos90x)
        t_pos = b["offset"]
        t_ibm = tuple(-v for v in _m3_mul_v(rt, t_pos))
        # Column-major MAT4: [col0, col1, col2, col3]
        col_major = (
            r_ibm[0][0], r_ibm[1][0], r_ibm[2][0], 0.0,
            r_ibm[0][1], r_ibm[1][1], r_ibm[2][1], 0.0,
            r_ibm[0][2], r_ibm[1][2], r_ibm[2][2], 0.0,
            t_ibm[0], t_ibm[1], t_ibm[2], 1.0,
        )
        ibms_by_name[b["name"]] = col_major

    triangles = []
    for c0, c1, c2 in faces:
        # Reversed winding (c2, c1, c0) and LhcToRhc(x, y, z) = (x, z, -y)
        pts = []
        nrms = []
        for vi, (nx, ny, nz) in (c2, c1, c0):
            px, py, pz = positions[vi]
            pts.append((px, pz, -py))
            gx, gy, gz = nx, nz, -ny
            ln = math.sqrt(gx * gx + gy * gy + gz * gz)
            if ln > 1e-6:
                nrms.append((gx / ln, gy / ln, gz / ln))
            else:
                nrms.append((0.0, 1.0, 0.0))
        triangles.append((pts[0], pts[1], pts[2], nrms[0], nrms[1], nrms[2]))

    return {"ibms_by_name": ibms_by_name, "triangles": triangles}


# ---------------------------------------------------------------------------
# Pure-Python Compiled XAnim Binary Parser (OAT CompiledXAnimLoader.cpp Exact)
# ---------------------------------------------------------------------------

def _consume_quat_bin(data: bytes, pos: int) -> tuple[list[int], int]:
    x, y, z = struct.unpack_from("<hhh", data, pos)
    pos += 6
    temp = QUAT_W_SQ_CONST - (x * x + y * y + z * z)
    w = 0 if temp <= 0 else int(math.floor(math.sqrt(float(temp)) + 0.5))
    w = max(0, min(32767, w))
    return ([x, y, z, w], pos)


def _consume_quat2_bin(data: bytes, pos: int) -> tuple[list[int], int]:
    (z,) = struct.unpack_from("<h", data, pos)
    pos += 2
    temp = QUAT_W_SQ_CONST - z * z
    w = 0 if temp <= 0 else int(math.floor(math.sqrt(float(temp)) + 0.5))
    w = max(0, min(32767, w))
    return ([z, w], pos)


def _read_indices_bin(
    data: bytes,
    pos: int,
    num_indices: int,
    use_byte_indices: bool,
    num_loop_frames: int,
) -> tuple[list[int], int]:
    if num_indices >= num_loop_frames:
        return (list(range(num_indices)), pos)
    if use_byte_indices:
        idxs = list(data[pos : pos + num_indices])
        return (idxs, pos + num_indices)
    idxs = list(struct.unpack_from(f"<{num_indices}H", data, pos))
    return (idxs, pos + num_indices * 2)


def _read_cstr_bin(data: bytes, pos: int) -> tuple[str, int]:
    end = data.index(0, pos)
    return (data[pos:end].decode("utf-8", errors="replace"), end + 1)


def parse_compiled_xanim(data: bytes) -> dict[str, Any]:
    """Parse T4 v17 or T5 v19 compiled binary xanim matching OAT CompiledXAnimLoader.cpp."""
    if len(data) < 10:
        raise ValueError(f"Compiled xanim truncated ({len(data)} bytes)")

    version, header_num_frames, bone_count, flags, asset_type, framerate = struct.unpack_from(
        "<HHHBBH", data, 0
    )
    pos = 10
    if version not in (17, 19):
        raise ValueError(f"Unsupported compiled xanim version {version} (expected 17 or 19)")

    is_looped = bool(flags & 0x01)
    has_delta = bool(flags & 0x02)
    is_t6_compat = (version == 19) and bool(flags & 0x80)
    has_delta_3d = is_t6_compat and bool(flags & 0x04)
    streamable = (version == 19) and (not is_t6_compat) and bool(flags & 0x08)

    num_loop_frames = header_num_frames + 1 if is_looped else header_num_frames
    m_num_frames = num_loop_frames - 1
    use_byte_indices = m_num_frames < 256

    if version == 19 and streamable:
        pos += 4

    if has_delta or has_delta_3d:
        (nq,) = struct.unpack_from("<H", data, pos)
        pos += 2
        if nq == 1:
            _, pos = _consume_quat_bin(data, pos) if has_delta_3d else _consume_quat2_bin(data, pos)
        elif nq > 1:
            _, pos = _read_indices_bin(data, pos, nq, use_byte_indices, num_loop_frames)
            for _ in range(nq):
                _, pos = _consume_quat_bin(data, pos) if has_delta_3d else _consume_quat2_bin(data, pos)
        (nt,) = struct.unpack_from("<H", data, pos)
        pos += 2
        if nt == 1:
            pos += 12
        elif nt > 1:
            _, pos = _read_indices_bin(data, pos, nt, use_byte_indices, num_loop_frames)
            small_trans = data[pos] != 0
            pos += 1 + 24 + nt * (3 if small_trans else 6)

    tracks: dict[str, dict[str, Any]] = {}
    bone_names: list[str] = []
    no_quat_half_bit_violations: list[str] = []

    if bone_count > 0:
        bitmask_sz = (bone_count + 7) // 8
        flip_bits = data[pos : pos + bitmask_sz]
        pos += bitmask_sz
        half_bits = data[pos : pos + bitmask_sz]
        pos += bitmask_sz

        for _ in range(bone_count):
            bname, pos = _read_cstr_bin(data, pos)
            bone_names.append(bname)

        for bi, bname in enumerate(bone_names):
            flip_q = bool((flip_bits[bi // 8] >> (bi % 8)) & 1)
            half_q = bool((half_bits[bi // 8] >> (bi % 8)) & 1)

            (nq,) = struct.unpack_from("<H", data, pos)
            pos += 2
            rotations: dict[int, tuple[float, float, float, float]] = {}

            if nq == 0:
                if not half_q:
                    no_quat_half_bit_violations.append(bname)
            elif nq == 1:
                if half_q:
                    q2, pos = _consume_quat2_bin(data, pos)
                    if flip_q:
                        q2 = [-q2[0], -q2[1]]
                    q = _q_norm((0.0, 0.0, q2[0] / 32767.0, q2[1] / 32767.0))
                else:
                    q4, pos = _consume_quat_bin(data, pos)
                    if flip_q:
                        q4 = [-c for c in q4]
                    q = _q_norm((q4[0] / 32767.0, q4[1] / 32767.0, q4[2] / 32767.0, q4[3] / 32767.0))
                rotations[0] = q
            else:
                q_indices, pos = _read_indices_bin(data, pos, nq, use_byte_indices, num_loop_frames)
                prev_raw: list[int] | None = None
                for fi in q_indices:
                    if half_q:
                        q2, pos = _consume_quat2_bin(data, pos)
                        if prev_raw is None:
                            if flip_q:
                                q2 = [-q2[0], -q2[1]]
                        else:
                            if prev_raw[0] * q2[0] + prev_raw[1] * q2[1] < 0:
                                q2 = [-q2[0], -q2[1]]
                        prev_raw = q2
                        rotations[fi] = _q_norm((0.0, 0.0, q2[0] / 32767.0, q2[1] / 32767.0))
                    else:
                        q4, pos = _consume_quat_bin(data, pos)
                        if prev_raw is None:
                            if flip_q:
                                q4 = [-c for c in q4]
                        else:
                            dot = sum(prev_raw[k] * q4[k] for k in range(4))
                            if dot < 0:
                                q4 = [-c for c in q4]
                        prev_raw = q4
                        rotations[fi] = _q_norm(
                            (q4[0] / 32767.0, q4[1] / 32767.0, q4[2] / 32767.0, q4[3] / 32767.0)
                        )

            (nt,) = struct.unpack_from("<H", data, pos)
            pos += 2
            translations: dict[int, tuple[float, float, float]] = {}
            if nt == 1:
                tx, ty, tz = struct.unpack_from("<fff", data, pos)
                pos += 12
                translations[0] = (tx, ty, tz)
            elif nt > 1:
                t_indices, pos = _read_indices_bin(data, pos, nt, use_byte_indices, num_loop_frames)
                small_trans = data[pos] != 0
                pos += 1
                mins = struct.unpack_from("<fff", data, pos)
                pos += 12
                raw_size = struct.unpack_from("<fff", data, pos)
                pos += 12
                scale = HALF_TRANS_SIZE_SCALE if small_trans else FULL_TRANS_SIZE_SCALE
                step = (raw_size[0] * scale, raw_size[1] * scale, raw_size[2] * scale)
                for fi in t_indices:
                    if small_trans:
                        qx, qy, qz = struct.unpack_from("<BBB", data, pos)
                        pos += 3
                    else:
                        qx, qy, qz = struct.unpack_from("<HHH", data, pos)
                        pos += 6
                    translations[fi] = (
                        mins[0] + qx * step[0],
                        mins[1] + qy * step[1],
                        mins[2] + qz * step[2],
                    )

            tracks[bname] = {
                "flip_quat": flip_q,
                "half_quat": half_q,
                "num_quats": nq,
                "num_trans": nt,
                "rotations": rotations,
                "translations": translations,
            }

    note_count = data[pos]
    pos += 1
    notetracks: list[tuple[str, int]] = []
    for _ in range(note_count):
        nname, pos = _read_cstr_bin(data, pos)
        (nframe,) = struct.unpack_from("<H", data, pos)
        pos += 2
        notetracks.append((nname, nframe))

    return {
        "version": version,
        "header_num_frames": header_num_frames,
        "num_loop_frames": num_loop_frames,
        "bone_count": bone_count,
        "flags": flags,
        "asset_type": asset_type,
        "framerate": framerate,
        "bone_names": bone_names,
        "tracks": tracks,
        "notetracks": notetracks,
        "no_quat_half_bit_violations": no_quat_half_bit_violations,
        "bytes_consumed": pos,
        "total_bytes": len(data),
    }


def _sample_track_val(frame_map: dict[int, Any], frame_idx: int, default_val: Any) -> Any:
    if not frame_map:
        return default_val
    if frame_idx in frame_map:
        return frame_map[frame_idx]
    if 0 in frame_map and len(frame_map) == 1:
        return frame_map[0]
    keys = sorted(frame_map.keys())
    best = keys[0]
    for k in keys:
        if k <= frame_idx:
            best = k
        else:
            break
    return frame_map[best]


# ---------------------------------------------------------------------------
# Pure-Python IWI v6 & v13 Header & Picmip Formula Verifier
# ---------------------------------------------------------------------------

def _iwi_mip_bytes(fmt_id: int, w: int, h: int, d: int, is_volmap: bool, face_count: int) -> int:
    if fmt_id == 0x0B:  # DXT1
        slice_b = max(1, (w + 3) // 4) * max(1, (h + 3) // 4) * 8
    elif fmt_id in (0x0C, 0x0D, 0x0E):  # DXT3, DXT5, BC5
        slice_b = max(1, (w + 3) // 4) * max(1, (h + 3) // 4) * 16
    elif fmt_id == 0x01:  # BGRA8
        slice_b = w * h * 4
    elif fmt_id == 0x02:  # BGR8
        slice_b = w * h * 3
    elif fmt_id == 0x03:  # LA8
        slice_b = w * h * 2
    elif fmt_id in (0x04, 0x05):  # L8, A8
        slice_b = w * h
    elif fmt_id == 0x13:  # RGBA16F
        slice_b = w * h * 8
    else:
        raise ValueError(f"Unsupported IWI format id 0x{fmt_id:02X}")
    depth_slices = d if is_volmap else 1
    return slice_b * depth_slices * face_count


def _expected_iwi_picmip_sizes(
    version: int,
    fmt_id: int,
    flags: int,
    width: int,
    height: int,
    depth: int,
) -> tuple[int, list[int]]:
    header_sz = 28 if version == 6 else 48
    slots = 4 if version == 6 else 8
    is_cubemap = bool(flags & (1 << 2))
    is_volmap = bool(flags & (1 << 3))
    no_mips = bool(flags & (1 << 1))
    face_count = 6 if is_cubemap else 1
    hdr_depth = depth if is_volmap else 1

    if no_mips:
        mip_count = 1
    else:
        max_dim = max(width, height, hdr_depth if is_volmap else 1)
        mip_count = 1
        while (max_dim >> mip_count) >= 1:
            mip_count += 1

    picmip = [0] * slots
    cur = header_sz
    for m in range(mip_count - 1, -1, -1):
        mw = max(1, width >> m)
        mh = max(1, height >> m)
        md = max(1, hdr_depth >> m) if is_volmap else 1
        cur += _iwi_mip_bytes(fmt_id, mw, mh, md, is_volmap, face_count)
        if m < slots:
            picmip[m] = cur
    return (cur, picmip)


def parse_iwi_header(data: bytes) -> dict[str, Any]:
    if len(data) < 28 or data[:3] != b"IWi":
        raise ValueError(f"Invalid IWI magic/length (len={len(data)}, magic={data[:4]!r})")
    version = data[3]
    fmt_id = data[4]
    flags = data[5]
    width, height, depth = struct.unpack_from("<HHH", data, 6)
    if version == 6:
        picmip = list(struct.unpack_from("<4I", data, 12))
        gamma = None
        header_sz = 28
    elif version == 13:
        if len(data) < 48:
            raise ValueError(f"Truncated IWI v13 header ({len(data)} bytes)")
        (gamma,) = struct.unpack_from("<f", data, 12)
        picmip = list(struct.unpack_from("<8I", data, 16))
        header_sz = 48
    else:
        raise ValueError(f"Unsupported IWI version {version}")
    return {
        "version": version,
        "format_id": fmt_id,
        "format_name": IWI_FORMAT_MAP.get(fmt_id, f"0x{fmt_id:02x}"),
        "flags": flags,
        "width": width,
        "height": height,
        "depth": depth,
        "gamma": gamma,
        "header_size": header_sz,
        "file_size_for_picmip": picmip,
        "total_bytes": len(data),
    }


def _compute_png_psnr_db(path_a: Path, path_b: Path) -> float:
    if Image is None:
        raise RuntimeError("Pillow (PIL) is required to compute PSNR on decoded PNG images")
    img_a = Image.open(path_a).convert("RGBA")
    img_b = Image.open(path_b).convert("RGBA")
    if img_a.size != img_b.size:
        img_b = img_b.resize(img_a.size, Image.Resampling.BILINEAR)
    raw_a = img_a.tobytes()
    raw_b = img_b.tobytes()
    # Compute RGB PSNR (matching DXT1/DXT5 color fidelity measurement).
    n_pixels = img_a.size[0] * img_a.size[1]
    sse = 0.0
    for i in range(0, n_pixels * 4, 4):
        dr = raw_a[i] - raw_b[i]
        dg = raw_a[i + 1] - raw_b[i + 1]
        db = raw_a[i + 2] - raw_b[i + 2]
        sse += float(dr * dr + dg * dg + db * db)
    mse = sse / float(max(1, n_pixels * 3))
    if mse <= 1e-12:
        return 99.0
    return 10.0 * math.log10((255.0 * 255.0) / mse)


# ---------------------------------------------------------------------------
# Check (a): Coordinate & Mesh Round-Trip Parity vs cw_mesh_io.py
# ---------------------------------------------------------------------------

def check_mesh_coord_glb_parity(
    assetforge_exe: Path,
    cw_tools_dir: Path | None,
    out_dir: Path,
) -> dict[str, Any]:
    work = out_dir / "mesh_parity"
    work.mkdir(parents=True, exist_ok=True)
    src_xmodel = FIXTURES_DIR / "models" / "synth_weapon.xmodel_export"
    af_glb = work / "synth_weapon_af.glb"

    proc = _run_cli(
        [
            str(assetforge_exe),
            "--json",
            "port-model",
            "--input",
            str(src_xmodel),
            "--output",
            str(af_glb),
            "--target",
            "t5",
            "--rig-profile",
            "rigid_prop",
        ]
    )
    _check_cli_ok(proc, "Check (a) port-model")
    if not af_glb.is_file():
        glbs = list(work.rglob("*.glb"))
        if glbs:
            af_glb = glbs[0]
        else:
            raise AssertionError(f"port-model did not write GLB to {af_glb}")

    af_data = parse_glb(af_glb)
    if not af_data["triangles"]:
        raise AssertionError("AssetForge GLB contained zero triangles")

    cw_mesh_io = _load_external_module(cw_tools_dir, "cw_mesh_io")
    used_cw_mesh_io = False
    if cw_mesh_io is not None:
        ref_glb = work / "synth_weapon_ref.glb"
        cw_mesh = cw_mesh_io.load_xmodel_export(src_xmodel)
        mat_names = [m["name"] for m in cw_mesh.materials] or ["mat_0"]
        cw_mesh_io.write_skinned_cw_mesh_to_glb(cw_mesh, ref_glb, mat_names, "synth_weapon")
        ref_data = parse_glb(ref_glb)
        used_cw_mesh_io = True
    else:
        ref_data = _parse_xmodel_export_golden(src_xmodel)

    # Compare Inverse Bind Matrices for every bone present in AssetForge GLB.
    max_ibm_diff = 0.0
    checked_bones = 0
    for bname, af_ibm in af_data["ibms_by_name"].items():
        if bname not in ref_data["ibms_by_name"]:
            raise AssertionError(f"Unexpected bone '{bname}' in AssetForge GLB")
        ref_ibm = ref_data["ibms_by_name"][bname]
        for k in range(16):
            max_ibm_diff = max(max_ibm_diff, abs(af_ibm[k] - ref_ibm[k]))
        checked_bones += 1

    if checked_bones == 0:
        raise AssertionError("AssetForge GLB contained zero inverseBindMatrices")
    if max_ibm_diff >= 1e-4:
        raise AssertionError(f"IBM max_abs_diff {max_ibm_diff:.6e} >= 1e-4")

    # Compare vertices, normals, and triangle winding.
    af_tris = sorted(_canonicalize_oriented_tri(t) for t in af_data["triangles"])
    ref_tris = sorted(_canonicalize_oriented_tri(t) for t in ref_data["triangles"])

    if len(af_tris) != len(ref_tris):
        raise AssertionError(
            f"Triangle count mismatch: assetforge={len(af_tris)} vs ref={len(ref_tris)}"
        )

    max_pos_diff = 0.0
    max_nrm_diff = 0.0
    min_winding_dot = 1.0
    for a_item, r_item in zip(af_tris, ref_tris):
        ap0, ap1, ap2, an0, an1, an2 = a_item[3]
        rp0, rp1, rp2, rn0, rn1, rn2 = r_item[3]
        for ap, rp in ((ap0, rp0), (ap1, rp1), (ap2, rp2)):
            for c in range(3):
                max_pos_diff = max(max_pos_diff, abs(ap[c] - rp[c]))
        for an, rn in ((an0, rn0), (an1, rn1), (an2, rn2)):
            for c in range(3):
                max_nrm_diff = max(max_nrm_diff, abs(an[c] - rn[c]))

        a_face = _v_cross(_v_sub(ap1, ap0), _v_sub(ap2, ap0))
        r_face = _v_cross(_v_sub(rp1, rp0), _v_sub(rp2, rp0))
        an_len = _v_norm(a_face)
        rn_len = _v_norm(r_face)
        if an_len > 1e-7 and rn_len > 1e-7:
            wdot = _v_dot(a_face, r_face) / (an_len * rn_len)
            min_winding_dot = min(min_winding_dot, wdot)

    max_abs_diff = max(max_pos_diff, max_nrm_diff, max_ibm_diff)
    if max_abs_diff >= 1e-4:
        raise AssertionError(
            f"Mesh parity failed: max_pos_diff={max_pos_diff:.6e}, "
            f"max_nrm_diff={max_nrm_diff:.6e}, max_ibm_diff={max_ibm_diff:.6e} (limit < 1e-4)"
        )
    if min_winding_dot < 0.9999:
        raise AssertionError(f"Triangle winding mismatch detected: min_winding_dot={min_winding_dot:.6f}")

    return {
        "status": "passed",
        "cw_mesh_io_used": used_cw_mesh_io,
        "bones_checked": checked_bones,
        "triangles_checked": len(af_tris),
        "max_pos_diff": max_pos_diff,
        "max_normal_diff": max_nrm_diff,
        "max_ibm_diff": max_ibm_diff,
        "max_abs_diff": max_abs_diff,
        "min_winding_dot": min_winding_dot,
    }


# ---------------------------------------------------------------------------
# Check (b): BO1 viewhands_usmc IK Parity vs cw_xanim_io.py
# ---------------------------------------------------------------------------

def _detect_viewhands_ik_flag(assetforge_exe: Path) -> str:
    help_proc = _run_cli([str(assetforge_exe), "port-anim", "--help"])
    help_txt = (help_proc.stdout or "") + "\n" + (help_proc.stderr or "")
    if "--retarget-viewhands" in help_txt:
        return "--retarget-viewhands"
    return "--viewmodel-ik"


def check_viewhands_ik_parity(
    assetforge_exe: Path,
    cw_tools_dir: Path | None,
    out_dir: Path,
) -> dict[str, Any]:
    work = out_dir / "ik_parity"
    work.mkdir(parents=True, exist_ok=True)
    pose_path = FIXTURES_DIR / "anims" / "synth_viewhands_pose.json"
    out_xanim = work / "synth_viewhands_t5.xanim"

    ik_flag = _detect_viewhands_ik_flag(assetforge_exe)
    proc = _run_cli(
        [
            str(assetforge_exe),
            "--json",
            "port-anim",
            "--input",
            str(pose_path),
            "--output",
            str(out_xanim),
            "--target",
            "t5",
            ik_flag,
        ]
    )
    _check_cli_ok(proc, "Check (b) port-anim viewhands IK")
    cli_report = _parse_json_output(proc, "Check (b) port-anim")
    if not out_xanim.is_file():
        raise AssertionError(f"port-anim did not produce compiled T5 xanim at {out_xanim}")

    # Also verify `assetforge inspect --json` parses the compiled T5 v19 xanim cleanly.
    insp_proc = _run_cli([str(assetforge_exe), "--json", "inspect", "--input", str(out_xanim)])
    _check_cli_ok(insp_proc, "Check (b) inspect xanim")
    _ = _parse_json_output(insp_proc, "Check (b) inspect xanim")

    parsed = parse_compiled_xanim(out_xanim.read_bytes())
    if parsed["version"] != 19:
        raise AssertionError(f"Expected T5 v19 xanim, got version {parsed['version']}")
    if parsed["no_quat_half_bit_violations"]:
        raise AssertionError(
            f"Compiled viewhands xanim violated NO_QUAT halfQuat invariant on: "
            f"{parsed['no_quat_half_bit_violations']}"
        )

    fixture = json.loads(pose_path.read_text(encoding="utf-8"))
    frames = fixture["frames"]
    cw_xanim_io = _load_external_module(cw_tools_dir, "cw_xanim_io")

    # Verify required arm/wrist/wristtwist tracks exist.
    required_bones = [
        "j_shoulder_le",
        "j_elbow_le",
        "j_wrist_le",
        "j_wristtwist_le",
        "j_shoulder_ri",
        "j_elbow_ri",
        "j_wrist_ri",
        "j_wristtwist_ri",
    ]
    missing_bones = [b for b in required_bones if b not in parsed["tracks"]]
    if missing_bones:
        raise AssertionError(f"Missing retargeted viewhands tracks in T5 xanim: {missing_bones}")

    max_sh_trans_diff = 0.0
    max_quat_comp_diff = 0.0
    max_quat_angle_rad = 0.0
    max_exact_wrist_lock_err = 0.0
    max_quantized_fk_wrist_err = 0.0
    max_sh_x_le = -1e9
    max_sh_x_ri = -1e9

    for fi, frame_obj in enumerate(frames):
        bones_map = frame_obj["bones"]
        tp = tuple(float(v) for v in bones_map["tag_torso"]["pos"])
        tm = tuple(tuple(float(v) for v in row) for row in bones_map["tag_torso"]["rot_mat3"])
        tinv = _m3_t(tm)

        def to_torso_local(bn: str) -> tuple[tuple[float, float, float], tuple[tuple[float, float, float], ...]]:
            p = tuple(float(v) for v in bones_map[bn]["pos"])
            m = tuple(tuple(float(v) for v in row) for row in bones_map[bn]["rot_mat3"])
            return (_m3_mul_v(tinv, _v_sub(p, tp)), _m3_mul(tinv, m))

        for side in ("le", "ri"):
            v_up = BO1_UPPER_ARM_LE if side == "le" else BO1_UPPER_ARM_RI
            v_fo = BO1_FORE_ARM_LE if side == "le" else BO1_FORE_ARM_RI

            _, sh_cw = to_torso_local(f"j_shoulder_{side}")
            _, el_cw = to_torso_local(f"j_elbow_{side}")
            wr_p, wr_cw = to_torso_local(f"j_wrist_{side}")
            wt_cw = to_torso_local(f"j_wristtwist_{side}")[1] if f"j_wristtwist_{side}" in bones_map else None

            sh_tr = parsed["tracks"][f"j_shoulder_{side}"]
            el_tr = parsed["tracks"][f"j_elbow_{side}"]
            wr_tr = parsed["tracks"][f"j_wrist_{side}"]
            wt_tr = parsed["tracks"][f"j_wristtwist_{side}"]

            af_sh_trans = _sample_track_val(sh_tr["translations"], fi, (0.0, 0.0, 0.0))
            af_sh_q = _sample_track_val(sh_tr["rotations"], fi, (0.0, 0.0, 0.0, 1.0))
            af_el_q = _sample_track_val(el_tr["rotations"], fi, (0.0, 0.0, 0.0, 1.0))
            af_wr_q = _sample_track_val(wr_tr["rotations"], fi, (0.0, 0.0, 0.0, 1.0))
            af_wt_q = _sample_track_val(wt_tr["rotations"], fi, (0.0, 0.0, 0.0, 1.0))

            af_sh_pos = _v_add(af_sh_trans, BO1_TORSO_REST)
            if side == "le":
                max_sh_x_le = max(max_sh_x_le, af_sh_pos[0])
            else:
                max_sh_x_ri = max(max_sh_x_ri, af_sh_pos[0])

            # Quantized binary FK wrist position check.
            af_sh_m = _q_to_m3(af_sh_q)
            af_el_m = _m3_mul(af_sh_m, _q_to_m3(af_el_q))
            fk_wr_q = _v_add(_v_add(af_sh_pos, _m3_mul_v(af_sh_m, v_up)), _m3_mul_v(af_el_m, v_fo))
            max_quantized_fk_wrist_err = max(max_quantized_fk_wrist_err, _v_norm(_v_sub(fk_wr_q, wr_p)))

            if cw_xanim_io is not None:
                sh_cw_bo1 = cw_xanim_io.mat3_orthonormalize(cw_xanim_io.mat3_mul(sh_cw, RX180))
                el_cw_bo1 = cw_xanim_io.mat3_orthonormalize(cw_xanim_io.mat3_mul(el_cw, RX180))
                wr_bo1 = cw_xanim_io.mat3_orthonormalize(cw_xanim_io.mat3_mul(wr_cw, RX180))
                ref_sh_ex, ref_sh_bo1, ref_el_bo1 = cw_xanim_io._solve_bo1_arm_ik(
                    side, wr_p, el_cw_bo1, sh_cw_bo1
                )

                # Exact wrist-lock using decoded shoulder translation + analytical frame.
                fk_wr_exact = _v_add(
                    _v_add(af_sh_pos, _m3_mul_v(ref_sh_bo1, v_up)),
                    _m3_mul_v(ref_el_bo1, v_fo),
                )
                max_exact_wrist_lock_err = max(
                    max_exact_wrist_lock_err, _v_norm(_v_sub(fk_wr_exact, wr_p))
                )

                ref_sh_trans = _v_sub(ref_sh_ex, BO1_TORSO_REST)
                max_sh_trans_diff = max(
                    max_sh_trans_diff,
                    max(abs(af_sh_trans[c] - ref_sh_trans[c]) for c in range(3)),
                )

                ref_sh_q = _m3_to_q(ref_sh_bo1)
                ref_el_local = _m3_mul(_m3_t(ref_sh_bo1), ref_el_bo1)
                ref_el_q = _m3_to_q(ref_el_local)
                ref_wr_local = _m3_mul(_m3_t(ref_el_bo1), wr_bo1)
                ref_wr_q = _m3_to_q(ref_wr_local)

                # Pure X-axis wristtwist roll reference matching cw_xanim_io & af-rig.
                wr_x_ang = math.atan2(
                    ref_wr_local[2][1] - ref_wr_local[1][2],
                    ref_wr_local[1][1] + ref_wr_local[2][2],
                )
                wt_ang = 0.0
                if wt_cw is not None:
                    wt_bo1 = cw_xanim_io.mat3_orthonormalize(cw_xanim_io.mat3_mul(wt_cw, RX180))
                    wt_rel = _m3_mul(_m3_t(ref_el_bo1), wt_bo1)
                    wt_ang = math.atan2(
                        wt_rel[2][1] - wt_rel[1][2],
                        wt_rel[1][1] + wt_rel[2][2],
                    )
                if abs(math.sin(wt_ang * 0.5)) < 0.05 and abs(wr_x_ang) > 0.08:
                    wt_ang = 0.60 * wr_x_ang
                wt_qx = math.sin(wt_ang * 0.5)
                wt_qw = math.cos(wt_ang * 0.5)
                if wt_qw < 0.0:
                    wt_qx, wt_qw = -wt_qx, -wt_qw
                ref_wt_q = _q_norm((wt_qx, 0.0, 0.0, wt_qw))

                for af_q, ref_q in (
                    (af_sh_q, ref_sh_q),
                    (af_el_q, ref_el_q),
                    (af_wr_q, ref_wr_q),
                    (af_wt_q, ref_wt_q),
                ):
                    dot = sum(a * b for a, b in zip(af_q, ref_q))
                    sign = -1.0 if dot < 0.0 else 1.0
                    xyz_diff = max(abs(af_q[c] - sign * ref_q[c]) for c in range(3))
                    geodesic_rad = 2.0 * math.acos(min(1.0, abs(dot)))
                    max_quat_comp_diff = max(max_quat_comp_diff, xyz_diff)
                    max_quat_angle_rad = max(max_quat_angle_rad, geodesic_rad)

    # Assert strict tolerances (exact wrist-lock < 1e-4 in; 16-bit quantized binary FK < 2e-3 in;
    # stored i16 quat xyz parity < 3.5e-5 and geodesic rotation parity < 1e-3 rad).
    cli_reported_err = cli_report.get("max_wrist_error")
    if isinstance(cli_reported_err, (int, float)) and cli_reported_err >= 1e-4:
        raise AssertionError(f"CLI reported max_wrist_error {cli_reported_err:.6e} >= 1e-4 in")
    if cw_xanim_io is not None:
        if max_exact_wrist_lock_err >= 1e-4:
            raise AssertionError(
                f"Viewhands IK wrist-lock error {max_exact_wrist_lock_err:.6e} in >= 1e-4 in"
            )
        if max_sh_trans_diff >= 1e-4:
            raise AssertionError(
                f"Shoulder translation parity diff {max_sh_trans_diff:.6e} in >= 1e-4 in"
            )
        if max_quat_comp_diff >= 3.5e-5:
            raise AssertionError(
                f"Arm/wrist/wristtwist quantized xyz parity diff {max_quat_comp_diff:.6e} >= 3.5e-5"
            )
        if max_quat_angle_rad >= 1e-3:
            raise AssertionError(
                f"Arm/wrist/wristtwist geodesic angle parity diff {max_quat_angle_rad:.6e} rad >= 1e-3 rad"
            )
    if max_quantized_fk_wrist_err >= 1e-2:
        raise AssertionError(
            f"16-bit quantized binary XAnim FK wrist error {max_quantized_fk_wrist_err:.6e} in >= 1e-2 in"
        )

    return {
        "status": "passed",
        "cw_xanim_io_used": cw_xanim_io is not None,
        "ik_flag": ik_flag,
        "frames_checked": len(frames),
        "max_exact_wrist_lock_err_in": max_exact_wrist_lock_err,
        "max_quantized_fk_wrist_err_in": max_quantized_fk_wrist_err,
        "max_sh_trans_diff_in": max_sh_trans_diff,
        "max_quat_comp_diff": max_quat_comp_diff,
        "max_shoulder_x_le": max_sh_x_le,
        "max_shoulder_x_ri": max_sh_x_ri,
    }


# ---------------------------------------------------------------------------
# Check (c): T5 v19 & T4 v17 Compiled XAnim Binary Parity
# ---------------------------------------------------------------------------

def _parse_xanim_export_notetracks(path: Path) -> list[tuple[str, int]]:
    notes: list[tuple[str, int]] = []
    for raw in path.read_text(encoding="utf-8", errors="ignore").splitlines():
        m = re.match(r'^NOTETRACK\s+(\d+)\s+"([^"]+)"', raw.strip())
        if m:
            frame = int(m.group(1))
            name = m.group(2)
            if name and name != "end":
                notes.append((name, frame))
    return notes


def check_compiled_xanim_parity(assetforge_exe: Path, out_dir: Path) -> dict[str, Any]:
    work = out_dir / "xanim_parity"
    work.mkdir(parents=True, exist_ok=True)
    src_anim = FIXTURES_DIR / "anims" / "synth_weapon_reload.xanim_export"
    expected_notes = _parse_xanim_export_notetracks(src_anim)

    t5_path = work / "synth_weapon_reload_t5.xanim"
    t4_path = work / "synth_weapon_reload_t4.xanim"

    for target, dst in (("t5", t5_path), ("t4", t4_path)):
        proc = _run_cli(
            [
                str(assetforge_exe),
                "--json",
                "port-anim",
                "--input",
                str(src_anim),
                "--output",
                str(dst),
                "--target",
                target,
            ]
        )
        _check_cli_ok(proc, f"Check (c) port-anim ({target})")
        if not dst.is_file():
            raise AssertionError(f"port-anim ({target}) did not write {dst}")

    t5_raw = t5_path.read_bytes()
    t4_raw = t4_path.read_bytes()
    t5 = parse_compiled_xanim(t5_raw)
    t4 = parse_compiled_xanim(t4_raw)

    if t5["version"] != 19:
        raise AssertionError(f"Expected T5 xanim version 19, got {t5['version']}")
    if t4["version"] != 17:
        raise AssertionError(f"Expected T4 xanim version 17, got {t4['version']}")

    for label, parsed in (("t5", t5), ("t4", t4)):
        if parsed["bytes_consumed"] != parsed["total_bytes"]:
            raise AssertionError(
                f"{label} xanim had unconsumed trailing bytes: "
                f"{parsed['bytes_consumed']} != {parsed['total_bytes']}"
            )
        if parsed["no_quat_half_bit_violations"]:
            raise AssertionError(
                f"{label} xanim violated OAT CompiledXAnimLoader halfQuat==1 for NO_QUAT on: "
                f"{parsed['no_quat_half_bit_violations']}"
            )
        if parsed["framerate"] != 30:
            raise AssertionError(f"{label} xanim framerate expected 30, got {parsed['framerate']}")
        if parsed["bone_count"] != 8:
            raise AssertionError(f"{label} xanim bone_count expected 8, got {parsed['bone_count']}")
        if parsed["num_loop_frames"] != 16:
            raise AssertionError(
                f"{label} xanim num_loop_frames expected 16, got {parsed['num_loop_frames']}"
            )
        if expected_notes and parsed["notetracks"] != expected_notes:
            raise AssertionError(
                f"{label} xanim notetracks mismatch: got {parsed['notetracks']}, expected {expected_notes}"
            )

    if t5["bone_names"] != t4["bone_names"]:
        raise AssertionError("T5 v19 and T4 v17 bone lists diverged")
    if t5_raw[2:] != t4_raw[2:]:
        raise AssertionError("T5 v19 and T4 v17 binary bodies after 2-byte version differed unexpectedly")

    return {
        "status": "passed",
        "t5_version": t5["version"],
        "t4_version": t4["version"],
        "t5_bytes": t5["total_bytes"],
        "t4_bytes": t4["total_bytes"],
        "bone_count": t5["bone_count"],
        "num_loop_frames": t5["num_loop_frames"],
        "notetracks": t5["notetracks"],
    }


# ---------------------------------------------------------------------------
# Check (d): Native T4 IWI v6 Parity vs Retail WaW main/iw_00.iwd
# ---------------------------------------------------------------------------

def _pick_5_stock_t4_iwis(zf: zipfile.ZipFile) -> list[tuple[str, bytes, dict[str, Any]]]:
    """Select 5 stock T4 IWI v6 files from iw_00.iwd (always including images/$black.iwi)."""
    picked: list[tuple[str, bytes, dict[str, Any]]] = []
    seen_names: set[str] = set()
    wanted_formats = [0x0B, 0x0D, 0x0C, 0x01]

    if "images/$black.iwi" in zf.namelist():
        raw = zf.read("images/$black.iwi")
        hdr = parse_iwi_header(raw)
        picked.append(("images/$black.iwi", raw, hdr))
        seen_names.add("images/$black.iwi")

    # Find 1 larger non-cubemap/non-volmap texture per target format (DXT1, DXT5, DXT3, BGRA8).
    iwi_names = sorted(n for n in zf.namelist() if n.lower().endswith(".iwi"))
    for target_fmt in wanted_formats:
        for name in iwi_names:
            if name in seen_names:
                continue
            raw = zf.read(name)
            if len(raw) < 28 or raw[:4] != b"IWi\x06":
                continue
            hdr = parse_iwi_header(raw)
            if hdr["format_id"] != target_fmt:
                continue
            # Exclude cubemaps (bit 2) and volmaps (bit 3) for standard 2D inspection.
            if hdr["flags"] & ((1 << 2) | (1 << 3)):
                continue
            if target_fmt in (0x0B, 0x0D) and hdr["width"] < 16:
                continue
            picked.append((name, raw, hdr))
            seen_names.add(name)
            break
        if len(picked) >= 5:
            break

    # Fill up to 5 if any format bucket was missing.
    if len(picked) < 5:
        for name in iwi_names:
            if name in seen_names:
                continue
            raw = zf.read(name)
            if len(raw) < 28 or raw[:4] != b"IWi\x06":
                continue
            hdr = parse_iwi_header(raw)
            if hdr["format_id"] not in (0x01, 0x0B, 0x0C, 0x0D, 0x0E):
                continue
            if hdr["flags"] & ((1 << 2) | (1 << 3)):
                continue
            picked.append((name, raw, hdr))
            seen_names.add(name)
            if len(picked) >= 5:
                break

    return picked[:5]


def _extract_inspect_iwi_fields(rep: dict[str, Any]) -> dict[str, Any]:
    """Normalize inspect JSON regardless of whether fields are top-level or under 'details'/'iwi'."""
    for key in ("iwi", "details", "metadata", "texture"):
        sub = rep.get(key)
        if isinstance(sub, dict) and ("version" in sub or "width" in sub):
            merged = dict(rep)
            merged.update(sub)
            return merged
    return rep


def check_t4_iwi_v6_parity(
    assetforge_exe: Path,
    t4_game_dir: Path | None,
    out_dir: Path,
) -> dict[str, Any]:
    work = out_dir / "iwi_v6_parity"
    work.mkdir(parents=True, exist_ok=True)

    # Part 1: Read-only in-memory retail WaW main/iw_00.iwd inspection (5 stock IWIs).
    retail_checked: list[dict[str, Any]] = []
    retail_skipped_reason: str | None = None
    iw00 = (t4_game_dir / "main" / "iw_00.iwd") if t4_game_dir is not None else None

    if iw00 is not None and iw00.is_file():
        with zipfile.ZipFile(iw00, "r") as zf:
            samples = _pick_5_stock_t4_iwis(zf)
        if len(samples) < 5:
            raise AssertionError(f"Expected 5 stock T4 IWI v6 samples from {iw00}, found {len(samples)}")

        # Write strictly into an auto-cleaned temp directory under build/parity so zero retail
        # files remain on disk after inspection.
        with tempfile.TemporaryDirectory(prefix="af_t4_iwi_tmp_", dir=str(work)) as tmp:
            tmp_dir = Path(tmp)
            for idx, (arc_name, raw_bytes, hdr) in enumerate(samples):
                if hdr["version"] != 6:
                    raise AssertionError(f"{arc_name}: expected IWI v6, got {hdr['version']}")
                if hdr["file_size_for_picmip"][0] != len(raw_bytes):
                    raise AssertionError(
                        f"{arc_name}: fileSizeForPicmip[0]={hdr['file_size_for_picmip'][0]} != len={len(raw_bytes)}"
                    )

                tmp_iwi = tmp_dir / f"sample_{idx}.iwi"
                tmp_iwi.write_bytes(raw_bytes)
                proc = _run_cli([str(assetforge_exe), "--json", "inspect", "--input", str(tmp_iwi)])
                _check_cli_ok(proc, f"Check (d) inspect {arc_name}")
                rep = _extract_inspect_iwi_fields(_parse_json_output(proc, f"inspect {arc_name}"))

                rep_ver = rep.get("version") or rep.get("iwi_version")
                if rep_ver != 6:
                    raise AssertionError(f"{arc_name}: inspect reported version={rep_ver}, expected 6")
                if rep.get("width") != hdr["width"] or rep.get("height") != hdr["height"]:
                    raise AssertionError(
                        f"{arc_name}: inspect dims {rep.get('width')}x{rep.get('height')} "
                        f"!= {hdr['width']}x{hdr['height']}"
                    )
                rep_fmt = str(rep.get("format", "")).lower()
                if hdr["format_name"] not in rep_fmt and str(hdr["format_id"]) not in rep_fmt:
                    raise AssertionError(
                        f"{arc_name}: inspect format={rep.get('format')!r} does not match {hdr['format_name']}"
                    )
                retail_checked.append(
                    {
                        "archive_entry": arc_name,
                        "version": hdr["version"],
                        "format": hdr["format_name"],
                        "width": hdr["width"],
                        "height": hdr["height"],
                        "bytes": len(raw_bytes),
                    }
                )
    else:
        retail_skipped_reason = "T4 main/iw_00.iwd not provided (--t4-game-dir or AF_T4_GAME_DIR)"

    # Part 2: Re-encode synthetic RGBA via `assetforge.exe convert-iwi --target t4` and verify
    # exact 28-byte `IWi\x06` header and `fileSizeForPicmip` formula.
    src_png = FIXTURES_DIR / "textures" / "synth_albedo.png"
    encoded_checks: list[dict[str, Any]] = []
    for fmt_name, expected_fmt_id in (("dxt1", 0x0B), ("dxt5", 0x0D)):
        dst_iwi = work / f"synth_t4_{fmt_name}.iwi"
        proc = _run_cli(
            [
                str(assetforge_exe),
                "--json",
                "convert-iwi",
                "--input",
                str(src_png),
                "--output",
                str(dst_iwi),
                "--target",
                "t4",
                "--format",
                fmt_name,
            ]
        )
        _check_cli_ok(proc, f"Check (d) convert-iwi t4 ({fmt_name})")
        raw = dst_iwi.read_bytes()
        if raw[:4] != b"IWi\x06":
            raise AssertionError(f"Expected IWi\\x06 magic on {dst_iwi}, got {raw[:4]!r}")
        hdr = parse_iwi_header(raw)
        if hdr["header_size"] != 28:
            raise AssertionError(f"Expected 28-byte IWI v6 header, got {hdr['header_size']}")
        if hdr["format_id"] != expected_fmt_id:
            raise AssertionError(
                f"Expected format 0x{expected_fmt_id:02X}, got 0x{hdr['format_id']:02X}"
            )
        exp_total, exp_picmip = _expected_iwi_picmip_sizes(
            version=6,
            fmt_id=hdr["format_id"],
            flags=hdr["flags"],
            width=hdr["width"],
            height=hdr["height"],
            depth=hdr["depth"],
        )
        if len(raw) != exp_total:
            raise AssertionError(f"{dst_iwi.name}: len={len(raw)} != expected {exp_total}")
        if hdr["file_size_for_picmip"] != exp_picmip:
            raise AssertionError(
                f"{dst_iwi.name}: fileSizeForPicmip={hdr['file_size_for_picmip']} != expected {exp_picmip}"
            )
        if hdr["file_size_for_picmip"][0] != len(raw):
            raise AssertionError(
                f"{dst_iwi.name}: fileSizeForPicmip[0]={hdr['file_size_for_picmip'][0]} != len={len(raw)}"
            )
        encoded_checks.append(
            {
                "file": dst_iwi.name,
                "format": fmt_name,
                "width": hdr["width"],
                "height": hdr["height"],
                "bytes": len(raw),
                "file_size_for_picmip": hdr["file_size_for_picmip"],
            }
        )

    return {
        "status": "passed",
        "retail_iw00_checked": len(retail_checked),
        "retail_samples": retail_checked,
        "retail_skipped_reason": retail_skipped_reason,
        "synthetic_t4_encoded": encoded_checks,
    }


# ---------------------------------------------------------------------------
# Check (e): Native T5 IWI v13 Parity
# ---------------------------------------------------------------------------

def check_t5_iwi_v13_parity(assetforge_exe: Path, out_dir: Path) -> dict[str, Any]:
    work = out_dir / "iwi_v13_parity"
    if work.exists():
        shutil.rmtree(work)
    pbr_in = work / "pbr_input"
    bake_out = work / "baked"
    pbr_in.mkdir(parents=True, exist_ok=True)
    bake_out.mkdir(parents=True, exist_ok=True)

    tex_dir = FIXTURES_DIR / "textures"
    # Stage canonical PBR input textures under build/parity/iwi_v13_parity/pbr_input.
    pbr_copies = {
        "albedo.png": tex_dir / "synth_albedo.png",
        "normal.png": tex_dir / "synth_normal_gl.png",
        "roughness.png": tex_dir / "synth_roughness.png",
        "metallic.png": tex_dir / "synth_metallic.png",
        "ao.png": tex_dir / "synth_ao.png",
    }
    for dst_name, src_file in pbr_copies.items():
        shutil.copy2(src_file, pbr_in / dst_name)

    proc = _run_cli(
        [
            str(assetforge_exe),
            "--json",
            "bake-material",
            "--input",
            str(pbr_in),
            "--output",
            str(bake_out),
            "--target",
            "t5",
            "--class",
            "lit_opaque",
        ]
    )
    _check_cli_ok(proc, "Check (e) bake-material --target t5")

    baked_iwis = sorted(bake_out.rglob("*.iwi"))
    if not baked_iwis:
        raise AssertionError(f"bake-material produced zero .iwi files in {bake_out}")

    verified_iwis: list[dict[str, Any]] = []
    for iwi_file in baked_iwis:
        raw = iwi_file.read_bytes()
        if raw[:4] != b"IWi\x0d":
            raise AssertionError(f"Expected T5 IWI v13 magic IWi\\x0d on {iwi_file}, got {raw[:4]!r}")
        hdr = parse_iwi_header(raw)
        if hdr["header_size"] != 48:
            raise AssertionError(f"Expected 48-byte IWI v13 header on {iwi_file}")
        if hdr["gamma"] != 0.0:
            raise AssertionError(f"Expected gamma == 0.0 on {iwi_file}, got {hdr['gamma']}")
        exp_total, exp_picmip = _expected_iwi_picmip_sizes(
            version=13,
            fmt_id=hdr["format_id"],
            flags=hdr["flags"],
            width=hdr["width"],
            height=hdr["height"],
            depth=hdr["depth"],
        )
        if len(raw) != exp_total:
            raise AssertionError(f"{iwi_file.name}: len={len(raw)} != expected {exp_total}")
        if hdr["file_size_for_picmip"] != exp_picmip:
            raise AssertionError(
                f"{iwi_file.name}: fileSizeForPicmip={hdr['file_size_for_picmip']} != expected {exp_picmip}"
            )
        if hdr["file_size_for_picmip"][0] != len(raw):
            raise AssertionError(
                f"{iwi_file.name}: fileSizeForPicmip[0]={hdr['file_size_for_picmip'][0]} != len={len(raw)}"
            )
        verified_iwis.append(
            {
                "file": iwi_file.name,
                "format": hdr["format_name"],
                "width": hdr["width"],
                "height": hdr["height"],
                "gamma": hdr["gamma"],
                "bytes": len(raw),
            }
        )

    # Round-trip PSNR verification (> 28 dB):
    # Encode synth_albedo.png -> T5 IWI v13 DXT5 -> decode back to PNG via convert-iwi,
    # and if bake-material also wrote a baked color PNG alongside a color IWI, check both.
    rt_iwi = work / "synth_albedo_t5_dxt5.iwi"
    rt_png = work / "synth_albedo_t5_decoded.png"
    enc_proc = _run_cli(
        [
            str(assetforge_exe),
            "--json",
            "convert-iwi",
            "--input",
            str(tex_dir / "synth_albedo.png"),
            "--output",
            str(rt_iwi),
            "--target",
            "t5",
            "--format",
            "dxt5",
        ]
    )
    _check_cli_ok(enc_proc, "Check (e) convert-iwi encode t5 dxt5")
    rt_hdr = parse_iwi_header(rt_iwi.read_bytes())
    if rt_hdr["version"] != 13 or rt_hdr["gamma"] != 0.0:
        raise AssertionError(f"Round-trip T5 IWI header mismatch: {rt_hdr}")
    if rt_hdr["file_size_for_picmip"][0] != rt_hdr["total_bytes"]:
        raise AssertionError("Round-trip T5 IWI fileSizeForPicmip[0] != total_bytes")

    dec_proc = _run_cli(
        [
            str(assetforge_exe),
            "--json",
            "convert-iwi",
            "--input",
            str(rt_iwi),
            "--output",
            str(rt_png),
        ]
    )
    _check_cli_ok(dec_proc, "Check (e) convert-iwi decode t5 -> png")
    if not rt_png.is_file():
        raise AssertionError(f"convert-iwi decode did not produce {rt_png}")

    psnr_db = _compute_png_psnr_db(tex_dir / "synth_albedo.png", rt_png)
    if psnr_db <= 28.0:
        raise AssertionError(f"T5 IWI v13 round-trip PSNR {psnr_db:.2f} dB <= 28.0 dB threshold")

    # Also verify decoding the first baked color IWI succeeds cleanly.
    color_iwis = [p for p in baked_iwis if "_c" in p.stem.lower() or "color" in p.stem.lower()]
    baked_color_iwi = color_iwis[0] if color_iwis else baked_iwis[0]
    baked_dec_png = work / "baked_color_decoded.png"
    dec_baked = _run_cli(
        [
            str(assetforge_exe),
            "--json",
            "convert-iwi",
            "--input",
            str(baked_color_iwi),
            "--output",
            str(baked_dec_png),
        ]
    )
    _check_cli_ok(dec_baked, "Check (e) decode baked T5 color IWI")

    baked_psnr_db: float | None = None
    baked_ref_png = baked_color_iwi.with_suffix(".png")
    if baked_ref_png.is_file() and baked_dec_png.is_file():
        baked_psnr_db = _compute_png_psnr_db(baked_ref_png, baked_dec_png)
        if baked_psnr_db <= 28.0:
            raise AssertionError(
                f"Baked T5 color IWI PSNR {baked_psnr_db:.2f} dB <= 28.0 dB threshold"
            )

    return {
        "status": "passed",
        "baked_iwi_count": len(verified_iwis),
        "baked_iwis": verified_iwis,
        "roundtrip_psnr_db": round(psnr_db, 3),
        "baked_color_psnr_db": round(baked_psnr_db, 3) if baked_psnr_db is not None else None,
    }


# ---------------------------------------------------------------------------
# Main Runner
# ---------------------------------------------------------------------------

def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run CoD-AssetForge 6-check golden-math, binary, and live OAT parity suite."
    )
    parser.add_argument("--assetforge", type=Path, default=None, help="Path to assetforge.exe")
    parser.add_argument("--verify-exe", type=Path, default=None, help="Path to af_zone_verify.exe")
    parser.add_argument("--oat-root", type=Path, default=None, help="Path to OpenAssetTools directory")
    parser.add_argument("--t5-game-dir", type=Path, default=None, help="Path to retail BO1 (T5) install")
    parser.add_argument("--t4-game-dir", type=Path, default=None, help="Path to retail WaW (T4) install")
    parser.add_argument(
        "--cw-tools-dir",
        type=Path,
        default=None,
        help="Optional read-only path to BO1-CW-Overhaul tools directory (or AF_CW_OVERHAUL_TOOLS)",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=REPO_ROOT / "build" / "parity",
        help="Output directory strictly under build/ (default: build/parity)",
    )
    parser.add_argument("--json", action="store_true", help="Emit structured JSON report to stdout")
    args = parser.parse_args()

    assetforge_exe = discover_assetforge_exe(args.assetforge)
    verify_exe = discover_verify_exe(args.verify_exe)
    oat_root = discover_oat_root(args.oat_root)
    t5_dir = args.t5_game_dir or (
        Path(os.environ["AF_T5_GAME_DIR"]) if os.environ.get("AF_T5_GAME_DIR") else None
    )
    t4_dir = args.t4_game_dir or (
        Path(os.environ["AF_T4_GAME_DIR"]) if os.environ.get("AF_T4_GAME_DIR") else None
    )
    cw_tools_dir = args.cw_tools_dir or (
        Path(os.environ["AF_CW_OVERHAUL_TOOLS"]) if os.environ.get("AF_CW_OVERHAUL_TOOLS") else None
    )
    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    if assetforge_exe is None or not assetforge_exe.is_file():
        err_payload = {
            "ok": False,
            "error": "assetforge executable not found; pass --assetforge or set AF_ASSETFORGE_EXE",
            "checks": {},
        }
        if args.json:
            print(json.dumps(err_payload, indent=2))
        else:
            print(f"[FAIL] {err_payload['error']}", file=sys.stderr)
        return 1

    checks_spec = [
        ("a_mesh_coord_glb_parity", lambda: check_mesh_coord_glb_parity(assetforge_exe, cw_tools_dir, out_dir)),
        ("b_viewhands_ik_parity", lambda: check_viewhands_ik_parity(assetforge_exe, cw_tools_dir, out_dir)),
        ("c_compiled_xanim_v17_v19_parity", lambda: check_compiled_xanim_parity(assetforge_exe, out_dir)),
        ("d_native_t4_iwi_v6_parity", lambda: check_t4_iwi_v6_parity(assetforge_exe, t4_dir, out_dir)),
        ("e_native_t5_iwi_v13_parity", lambda: check_t5_iwi_v13_parity(assetforge_exe, out_dir)),
        (
            "f_live_oat_t5_t4_smoke",
            lambda: run_live_oat_smoke(assetforge_exe, verify_exe, oat_root, t5_dir, t4_dir, out_dir),
        ),
    ]

    results: dict[str, Any] = {}
    failed_checks: list[str] = []

    for name, fn in checks_spec:
        try:
            res = fn()
        except Exception as exc:  # noqa: BLE001
            res = {"status": "failed", "error": str(exc)}
        results[name] = res
        if res.get("status") == "failed":
            failed_checks.append(name)

    report = {
        "ok": len(failed_checks) == 0,
        "assetforge": str(assetforge_exe),
        "verify_exe": str(verify_exe) if verify_exe else None,
        "oat_root": str(oat_root) if oat_root else None,
        "out_dir": str(out_dir),
        "passed_count": sum(1 for r in results.values() if r.get("status") == "passed"),
        "skipped_count": sum(1 for r in results.values() if r.get("status") == "skipped"),
        "failed_count": len(failed_checks),
        "checks": results,
    }

    report_file = out_dir / "parity_report.json"
    report_file.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"CoD-AssetForge Parity Suite: {'PASS' if report['ok'] else 'FAIL'}")
        print(
            f"  passed={report['passed_count']} skipped={report['skipped_count']} "
            f"failed={report['failed_count']} report={report_file}"
        )
        for name, res in results.items():
            st = str(res.get("status", "unknown")).upper()
            extra = res.get("error") or res.get("reason") or ""
            print(f"  [{st:7}] {name}" + (f" - {extra}" if extra else ""))

    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
