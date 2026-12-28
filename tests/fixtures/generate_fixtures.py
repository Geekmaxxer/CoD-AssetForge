#!/usr/bin/env python3
"""Deterministic synthetic fixture generator for CoD-AssetForge.

Generates 100% procedural, zero-copyright test fixtures under `tests/fixtures/`:
  - models/: articulated weapon, 160-bone humanoid, 40-bone quadruped, multi-material OBJ+MTL
  - anims/: 16-frame weapon reload xanim_export, synthetic viewhands IK pose JSON
  - textures/: 256x256 asymmetric PBR set (DX & GL normals), 3 atlas textures, 4 animated camo frames
  - gdt/: synthetic image/material/bulletweapon GDT
  - audio/: 44.1 kHz gunshot burst WAV, 48 kHz harmonic ambience WAV
  - manifest.json: SHA-256 integrity manifest of all generated fixtures
"""
from __future__ import annotations

import hashlib
import json
import math
from pathlib import Path
import struct
import wave
from typing import Any

import numpy as np
from PIL import Image, ImageDraw

GENERATOR_VERSION = "1.0.0"
FIXTURES_DIR = Path(__file__).resolve().parent

IDENT_MAT3: tuple[tuple[float, float, float], ...] = (
    (1.0, 0.0, 0.0),
    (0.0, 1.0, 0.0),
    (0.0, 0.0, 1.0),
)


# ---------------------------------------------------------------------------
# 3D Math Helpers (CoD Z-up LHC inches; quaternions as (x, y, z, w))
# ---------------------------------------------------------------------------

def vec_add(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] + b[0], a[1] + b[1], a[2] + b[2])


def vec_sub(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def vec_len(v: tuple[float, float, float]) -> float:
    return math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])


def vec_norm(v: tuple[float, float, float]) -> tuple[float, float, float]:
    n = vec_len(v)
    if n < 1e-9:
        return (1.0, 0.0, 0.0)
    return (v[0] / n, v[1] / n, v[2] / n)


def vec_cross(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def mat3_from_euler_xyz(rx_deg: float, ry_deg: float, rz_deg: float) -> tuple[tuple[float, float, float], ...]:
    rx = math.radians(rx_deg)
    ry = math.radians(ry_deg)
    rz = math.radians(rz_deg)
    cx, sx = math.cos(rx), math.sin(rx)
    cy, sy = math.cos(ry), math.sin(ry)
    cz, sz = math.cos(rz), math.sin(rz)

    mx = ((1.0, 0.0, 0.0), (0.0, cx, -sx), (0.0, sx, cx))
    my = ((cy, 0.0, sy), (0.0, 1.0, 0.0), (-sy, 0.0, cy))
    mz = ((cz, -sz, 0.0), (sz, cz, 0.0), (0.0, 0.0, 1.0))
    return mat3_mul(mz, mat3_mul(my, mx))


def mat3_mul(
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


def mat3_mul_vec(
    m: tuple[tuple[float, float, float], ...],
    v: tuple[float, float, float],
) -> tuple[float, float, float]:
    return (
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    )


def mat3_to_quat(m: tuple[tuple[float, float, float], ...]) -> tuple[float, float, float, float]:
    tr = m[0][0] + m[1][1] + m[2][2]
    if tr > 0.0:
        s = math.sqrt(tr + 1.0) * 2.0
        w = 0.25 * s
        x = (m[2][1] - m[1][2]) / s
        y = (m[0][2] - m[2][0]) / s
        z = (m[1][0] - m[0][1]) / s
    elif m[0][0] > m[1][1] and m[0][0] > m[2][2]:
        s = math.sqrt(1.0 + m[0][0] - m[1][1] - m[2][2]) * 2.0
        w = (m[2][1] - m[1][2]) / s
        x = 0.25 * s
        y = (m[0][1] + m[1][0]) / s
        z = (m[0][2] + m[2][0]) / s
    elif m[1][1] > m[2][2]:
        s = math.sqrt(1.0 + m[1][1] - m[0][0] - m[2][2]) * 2.0
        w = (m[0][2] - m[2][0]) / s
        x = (m[0][1] + m[1][0]) / s
        y = 0.25 * s
        z = (m[1][2] + m[2][1]) / s
    else:
        s = math.sqrt(1.0 + m[2][2] - m[0][0] - m[1][1]) * 2.0
        w = (m[1][0] - m[0][1]) / s
        x = (m[0][2] + m[2][0]) / s
        y = (m[1][2] + m[2][1]) / s
        z = 0.25 * s
    n = math.sqrt(x * x + y * y + z * z + w * w)
    if n < 1e-12:
        return (0.0, 0.0, 0.0, 1.0)
    if w < 0.0:
        x, y, z, w = -x, -y, -z, -w
    return (x / n, y / n, z / n, w / n)


def basis_from_x_hint(
    x_dir: tuple[float, float, float],
    up_hint: tuple[float, float, float] = (0.0, 0.0, 1.0),
) -> tuple[tuple[float, float, float], ...]:
    ax = vec_norm(x_dir)
    if abs(ax[0] * up_hint[0] + ax[1] * up_hint[1] + ax[2] * up_hint[2]) > 0.98:
        up_hint = (0.0, 1.0, 0.0)
    ay = vec_norm(vec_cross(up_hint, ax))
    az = vec_norm(vec_cross(ax, ay))
    return (
        (ax[0], ay[0], az[0]),
        (ax[1], ay[1], az[1]),
        (ax[2], ay[2], az[2]),
    )


# ---------------------------------------------------------------------------
# Procedural XMODEL_EXPORT Builder (OAT Version 6 compliant)
# ---------------------------------------------------------------------------

class SynthXModelBuilder:
    def __init__(self, model_name: str) -> None:
        self.model_name = model_name
        self.bones: list[dict[str, Any]] = []
        self.bone_name_to_idx: dict[str, int] = {}
        self.verts: list[tuple[tuple[float, float, float], list[tuple[int, float]]]] = []
        # Each face: (obj_idx, mat_idx, [(v_idx, normal, uv), ... x3])
        self.faces: list[tuple[int, int, list[tuple[int, tuple[float, float, float], tuple[float, float]]]]] = []
        self.objects: list[str] = []
        self.materials: list[dict[str, str]] = []

    def add_bone(
        self,
        name: str,
        parent_name: str | None,
        offset: tuple[float, float, float],
        matrix: tuple[tuple[float, float, float], ...] = IDENT_MAT3,
    ) -> int:
        idx = len(self.bones)
        parent_idx = -1 if parent_name is None else self.bone_name_to_idx[parent_name]
        self.bones.append({
            "index": idx,
            "parent": parent_idx,
            "name": name,
            "offset": offset,
            "matrix": matrix,
        })
        self.bone_name_to_idx[name] = idx
        return idx

    def add_object(self, name: str) -> int:
        idx = len(self.objects)
        self.objects.append(name)
        return idx

    def add_material(self, name: str, color_map: str, mat_type: str = "Lambert") -> int:
        idx = len(self.materials)
        self.materials.append({
            "name": name,
            "mat_type": mat_type,
            "color_map": color_map,
        })
        return idx

    def add_box(
        self,
        center: tuple[float, float, float],
        size: tuple[float, float, float],
        obj_idx: int,
        mat_idx: int,
        weights: list[tuple[int, float]],
        uv_min: float = 0.05,
        uv_max: float = 0.95,
    ) -> None:
        # Renormalize weights cleanly to sum to 1.0 and cap at 4 influences.
        w_sorted = sorted(weights, key=lambda kv: -kv[1])[:4]
        w_sum = sum(w for _, w in w_sorted)
        norm_weights = [(bi, w / w_sum) for bi, w in w_sorted] if w_sum > 0.0 else [(0, 1.0)]

        cx, cy, cz = center
        hx, hy, hz = size[0] * 0.5, size[1] * 0.5, size[2] * 0.5

        base_v = len(self.verts)
        corners = [
            (cx - hx, cy - hy, cz - hz),  # 0: ---
            (cx + hx, cy - hy, cz - hz),  # 1: +--
            (cx + hx, cy + hy, cz - hz),  # 2: ++-
            (cx - hx, cy + hy, cz - hz),  # 3: -+-
            (cx - hx, cy - hy, cz + hz),  # 4: --+
            (cx + hx, cy - hy, cz + hz),  # 5: +-+
            (cx + hx, cy + hy, cz + hz),  # 6: +++
            (cx - hx, cy + hy, cz + hz),  # 7: -++
        ]
        for pos in corners:
            self.verts.append((pos, list(norm_weights)))

        u0, u1 = uv_min, uv_max
        # Outward CCW faces in right/left-handed Z-up box coordinates
        quads = [
            ((4, 5, 6, 7), (0.0, 0.0, 1.0)),   # +Z top
            ((0, 3, 2, 1), (0.0, 0.0, -1.0)),  # -Z bottom
            ((1, 2, 6, 5), (1.0, 0.0, 0.0)),   # +X front
            ((3, 0, 4, 7), (-1.0, 0.0, 0.0)),  # -X back
            ((2, 3, 7, 6), (0.0, 1.0, 0.0)),   # +Y left
            ((0, 1, 5, 4), (0.0, -1.0, 0.0)),  # -Y right
        ]
        uvs = [(u0, u0), (u1, u0), (u1, u1), (u0, u1)]
        for (i0, i1, i2, i3), nrm in quads:
            self.faces.append((
                obj_idx,
                mat_idx,
                [
                    (base_v + i0, nrm, uvs[0]),
                    (base_v + i1, nrm, uvs[1]),
                    (base_v + i2, nrm, uvs[2]),
                ],
            ))
            self.faces.append((
                obj_idx,
                mat_idx,
                [
                    (base_v + i0, nrm, uvs[0]),
                    (base_v + i2, nrm, uvs[2]),
                    (base_v + i3, nrm, uvs[3]),
                ],
            ))

    def write_xmodel_export(self, path: Path) -> None:
        lines: list[str] = [
            "// CoD-AssetForge Synthetic XMODEL_EXPORT Fixture",
            f"// Asset: {self.model_name}",
            "MODEL",
            "VERSION 6",
            "",
            f"NUMBONES {len(self.bones)}",
        ]
        for b in self.bones:
            lines.append(f'BONE {b["index"]} {b["parent"]} "{b["name"]}"')
        lines.append("")

        for b in self.bones:
            ox, oy, oz = b["offset"]
            m = b["matrix"]
            # XModelExportWriter writes columns of rotation matrix as X, Y, Z rows
            lines.append(f'BONE {b["index"]}')
            lines.append(f"OFFSET {ox:.6f}, {oy:.6f}, {oz:.6f}")
            lines.append("SCALE 1.000000, 1.000000, 1.000000")
            lines.append(f"X {m[0][0]:.6f}, {m[1][0]:.6f}, {m[2][0]:.6f}")
            lines.append(f"Y {m[0][1]:.6f}, {m[1][1]:.6f}, {m[2][1]:.6f}")
            lines.append(f"Z {m[0][2]:.6f}, {m[1][2]:.6f}, {m[2][2]:.6f}")
            lines.append("")

        lines.append(f"NUMVERTS {len(self.verts)}")
        for vi, (pos, weights) in enumerate(self.verts):
            lines.append(f"VERT {vi}")
            lines.append(f"OFFSET {pos[0]:.6f}, {pos[1]:.6f}, {pos[2]:.6f}")
            lines.append(f"BONES {len(weights)}")
            for bi, w in weights:
                lines.append(f"BONE {bi} {w:.6f}")
            lines.append("")

        lines.append(f"NUMFACES {len(self.faces)}")
        for obj_idx, mat_idx, corners in self.faces:
            lines.append(f"TRI {obj_idx} {mat_idx} 0 0")
            for vi, nrm, uv in corners:
                lines.append(f"VERT {vi}")
                lines.append(f"NORMAL {nrm[0]:.6f} {nrm[1]:.6f} {nrm[2]:.6f}")
                lines.append("COLOR 1.000000 1.000000 1.000000 1.000000")
                lines.append(f"UV 1 {uv[0]:.6f} {uv[1]:.6f}")
            lines.append("")

        lines.append(f"NUMOBJECTS {len(self.objects)}")
        for oi, oname in enumerate(self.objects):
            lines.append(f'OBJECT {oi} "{oname}"')
        lines.append("")

        lines.append(f"NUMMATERIALS {len(self.materials)}")
        for mi, mat in enumerate(self.materials):
            lines.append(
                f'MATERIAL {mi} "{mat["name"]}" "{mat["mat_type"]}" "{mat["color_map"]}"'
            )
            lines.append("COLOR 1.000000 1.000000 1.000000 1.000000")
            lines.append("TRANSPARENCY 0.000000 0.000000 0.000000 1.000000")
            lines.append("AMBIENTCOLOR 0.000000 0.000000 0.000000 1.000000")
            lines.append("INCANDESCENCE 0.000000 0.000000 0.000000 1.000000")
            lines.append("COEFFS 0.800000 0.000000")
            lines.append("GLOW 0.000000 0")
            lines.append("REFRACTIVE 6 1.000000")
            lines.append("SPECULARCOLOR 0.500000 0.500000 0.500000 1.000000")
            lines.append("REFLECTIVECOLOR 0.000000 0.000000 0.000000 1.000000")
            lines.append("REFLECTIVE 1 0.500000")
            lines.append("BLINN -1.000000 -1.000000")
            lines.append("PHONG -1.000000")
            lines.append("")

        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("\n".join(lines), encoding="utf-8", newline="\n")


# ---------------------------------------------------------------------------
# 1. Models
# ---------------------------------------------------------------------------

def build_synth_weapon(models_dir: Path) -> None:
    mb = SynthXModelBuilder("synth_weapon")
    b_gun = mb.add_bone("j_gun", None, (0.0, 0.0, 0.0))
    b_clip = mb.add_bone("tag_clip", "j_gun", (4.0, 0.0, -3.5))
    b_bolt = mb.add_bone("tag_bolt_animate", "j_gun", (2.5, -0.8, 1.2))
    b_sights_on = mb.add_bone("tag_sights_on", "j_gun", (1.5, 0.0, 2.4))
    mb.add_bone("tag_flash", "j_gun", (18.5, 0.0, 1.0))
    mb.add_bone("tag_brass", "j_gun", (3.0, -1.1, 1.0))
    b_clip1 = mb.add_bone("tag_clip1", "j_gun", (-22.0, 0.0, -3.5))
    b_sights_off = mb.add_bone("tag_sights_off", "j_gun", (1.5, 0.0, 1.8))

    obj_body = mb.add_object("synth_weapon_body")
    obj_optic = mb.add_object("synth_weapon_optic")
    mat_body = mb.add_material("mtl_synth_body", "../textures/synth_albedo.png")
    mat_optic = mb.add_material("mtl_synth_optic", "../textures/synth_emissive.png")

    # Receiver, barrel, handguard, stock, pistol grip
    mb.add_box((2.0, 0.0, 0.6), (10.0, 1.8, 2.4), obj_body, mat_body, [(b_gun, 1.0)])
    mb.add_box((12.5, 0.0, 1.0), (11.0, 0.8, 0.8), obj_body, mat_body, [(b_gun, 1.0)])
    mb.add_box((9.5, 0.0, 0.7), (5.5, 1.6, 1.8), obj_body, mat_body, [(b_gun, 1.0)])
    mb.add_box((-5.5, 0.0, 0.1), (6.0, 1.5, 2.6), obj_body, mat_body, [(b_gun, 1.0)])
    mb.add_box((-0.8, 0.0, -2.2), (1.8, 1.3, 3.6), obj_body, mat_body, [(b_gun, 1.0)])

    # Articulated magazine, bolt handle, and active optic
    mb.add_box((4.0, 0.0, -3.8), (2.2, 1.1, 5.2), obj_body, mat_body, [(b_clip, 1.0)])
    mb.add_box((2.5, -1.0, 1.2), (1.8, 0.6, 0.6), obj_body, mat_body, [(b_bolt, 1.0)])
    mb.add_box((1.5, 0.0, 2.6), (3.4, 1.4, 1.5), obj_optic, mat_optic, [(b_sights_on, 1.0)])

    # Off-camera swap geometry for BO3/CW swap-stripper tests (X < -18 and tag_sights_off)
    mb.add_box((-22.0, 0.0, -3.8), (2.2, 1.1, 5.2), obj_body, mat_body, [(b_clip1, 1.0)])
    mb.add_box((1.5, 0.0, 1.9), (2.0, 0.9, 0.7), obj_body, mat_body, [(b_sights_off, 1.0)])

    mb.write_xmodel_export(models_dir / "synth_weapon.xmodel_export")


def build_synth_humanoid_160bones(models_dir: Path) -> None:
    mb = SynthXModelBuilder("synth_humanoid_160bones")

    # Slight forward spine lean in T9 rest pose so FK LBS alignment is exercised
    lean_lower = mat3_from_euler_xyz(0.0, 8.0, 0.0)
    lean_upper = mat3_from_euler_xyz(0.0, 14.0, 0.0)
    lean_neck = mat3_from_euler_xyz(0.0, 6.0, 0.0)

    # Core hierarchy: 70 bones
    mb.add_bone("tag_origin", None, (0.0, 0.0, 0.0))
    mb.add_bone("j_mainroot", "tag_origin", (0.0, 0.0, 36.0))
    mb.add_bone("j_pelvis", "j_mainroot", (0.0, 0.0, 36.0))
    mb.add_bone("j_spinelower", "j_mainroot", (0.4, 0.0, 41.0), lean_lower)
    mb.add_bone("j_spineupper", "j_spinelower", (1.4, 0.0, 48.0), lean_upper)
    mb.add_bone("j_spine4", "j_spineupper", (2.6, 0.0, 55.0), lean_upper)
    mb.add_bone("j_neck", "j_spine4", (3.2, 0.0, 60.0), lean_neck)
    mb.add_bone("j_head", "j_neck", (3.5, 0.0, 64.0))
    mb.add_bone("j_jaw", "j_head", (5.2, 0.0, 62.5))
    mb.add_bone("j_eyeball_le", "j_head", (6.5, 1.3, 66.0))
    mb.add_bone("j_eyeball_ri", "j_head", (6.5, -1.3, 66.0))
    mb.add_bone("j_helmet", "j_head", (3.5, 0.0, 68.5))
    mb.add_bone("tag_eye", "j_head", (6.8, 0.0, 66.0))
    mb.add_bone("tag_flash", "j_head", (8.0, 0.0, 65.0))
    mb.add_bone("tag_sync", "tag_origin", (0.0, 0.0, 0.0))
    mb.add_bone("tag_stowed_back", "j_spine4", (-2.0, 0.0, 53.0))
    mb.add_bone("j_proc_spine_01", "j_spinelower", (0.8, 0.0, 44.5), lean_lower)
    mb.add_bone("j_proc_spine_02", "j_spineupper", (2.0, 0.0, 51.5), lean_upper)

    # Arms + fingers (le & ri): 2 * 21 = 42 bones + 2 weapon tags = 44 bones
    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        mb.add_bone(f"j_clavicle_{side}", "j_spine4", (2.5, sgn * 3.0, 57.0))
        mb.add_bone(f"j_shoulder_{side}", f"j_clavicle_{side}", (2.2, sgn * 7.5, 56.5))
        mb.add_bone(f"j_elbow_{side}", f"j_shoulder_{side}", (2.2, sgn * 18.5, 56.0))
        mb.add_bone(f"j_wrist_{side}", f"j_elbow_{side}", (2.2, sgn * 28.5, 55.5))
        for finger_idx, finger in enumerate(("thumb", "index", "mid")):
            y_off = 29.8 + finger_idx * 0.2
            z_off = 55.5 + (1.0 - finger_idx) * 0.6
            prev = f"j_wrist_{side}"
            for seg in (1, 2, 3):
                bname = f"j_{finger}_{side}_{seg}"
                mb.add_bone(bname, prev, (2.2 + seg * 0.3, sgn * (y_off + seg * 1.0), z_off))
                prev = bname
        for finger_idx, finger in enumerate(("ring", "pinky")):
            base_name = f"j_{finger}base_{side}"
            z_off = 54.4 - finger_idx * 0.7
            mb.add_bone(base_name, f"j_wrist_{side}", (2.2, sgn * 29.5, z_off))
            prev = base_name
            for seg in (1, 2, 3):
                bname = f"j_{finger}_{side}_{seg}"
                mb.add_bone(bname, prev, (2.2 + seg * 0.2, sgn * (30.2 + seg * 0.9), z_off))
                prev = bname
    mb.add_bone("tag_weapon_left", "j_wrist_le", (2.5, 30.0, 55.0))
    mb.add_bone("tag_weapon_right", "j_wrist_ri", (2.5, -30.0, 55.0))

    # Legs (le & ri): 8 bones -> total core = 18 + 44 + 8 = 70 bones
    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        mb.add_bone(f"j_hip_{side}", "j_pelvis", (0.0, sgn * 4.5, 35.0))
        mb.add_bone(f"j_knee_{side}", f"j_hip_{side}", (0.5, sgn * 4.5, 19.0))
        mb.add_bone(f"j_ankle_{side}", f"j_knee_{side}", (0.0, sgn * 4.5, 3.5))
        mb.add_bone(f"j_ball_{side}", f"j_ankle_{side}", (5.0, sgn * 4.5, 1.0))

    # 38 twist bones (leaf children of limb bones)
    twist_bones: list[tuple[int, tuple[float, float, float]]] = []
    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        for i in range(1, 6):
            pos = (2.2, sgn * (8.5 + i * 1.8), 56.3)
            bi = mb.add_bone(f"j_shouldertwist_{side}_{i}", f"j_shoulder_{side}", pos)
            twist_bones.append((bi, pos))
        for i in range(1, 7):
            pos = (2.2, sgn * (19.5 + i * 1.4), 55.8)
            bi = mb.add_bone(f"j_wristtwist_{side}_{i}", f"j_elbow_{side}", pos)
            twist_bones.append((bi, pos))
        for i in range(1, 5):
            pos = (0.2, sgn * 4.5, 32.0 - i * 3.0)
            bi = mb.add_bone(f"j_hiptwist_{side}_{i}", f"j_hip_{side}", pos)
            twist_bones.append((bi, pos))
        for i in range(1, 5):
            pos = (0.3, sgn * 4.5, 16.5 - i * 3.0)
            bi = mb.add_bone(f"j_kneetwist_{side}_{i}", f"j_knee_{side}", pos)
            twist_bones.append((bi, pos))

    # 52 cloth/gear/helper leaf & 2-deep chain bones -> 70 + 38 + 52 = 160 bones exact!
    cloth_bones: list[tuple[int, tuple[float, float, float]]] = []
    for i in range(1, 11):
        ang = (i - 1) * (2.0 * math.pi / 10.0)
        p1 = (math.cos(ang) * 6.5, math.sin(ang) * 6.5, 34.0)
        p2 = (math.cos(ang) * 7.5, math.sin(ang) * 7.5, 24.0)
        b1_name = f"j_cloth_coat_{i:02d}_a"
        b2_name = f"j_cloth_coat_{i:02d}_b"
        b1 = mb.add_bone(b1_name, "j_pelvis", p1)
        b2 = mb.add_bone(b2_name, b1_name, p2)
        cloth_bones.append((b1, p1))
        cloth_bones.append((b2, p2))

    for i in range(1, 17):
        ang = (i - 1) * (2.0 * math.pi / 16.0)
        p = (1.5 + math.cos(ang) * 5.8, math.sin(ang) * 5.8, 46.0 + (i % 3) * 2.0)
        parent = "j_spineupper" if i <= 8 else "j_spine4"
        bi = mb.add_bone(f"j_gear_pouch_{i:02d}", parent, p)
        cloth_bones.append((bi, p))

    for i in range(1, 17):
        sgn = 1.0 if i % 2 == 1 else -1.0
        p = (1.0, sgn * (4.0 + (i % 5) * 2.5), 38.0 + (i % 4) * 5.0)
        parent = f"j_shoulder_{'le' if sgn > 0 else 'ri'}" if i <= 8 else "j_spinelower"
        bi = mb.add_bone(f"j_helper_pad_{i:02d}", parent, p)
        cloth_bones.append((bi, p))

    assert len(mb.bones) == 160, f"Expected 160 bones, got {len(mb.bones)}"

    obj_body = mb.add_object("synth_humanoid_body")
    mat_body = mb.add_material("mtl_synth_humanoid", "../textures/synth_albedo.png")

    b_idx = mb.bone_name_to_idx
    # Torso, head, arms, legs with blended weights across core + twist/cloth leaves
    mb.add_box((0.0, 0.0, 36.5), (9.0, 12.0, 7.0), obj_body, mat_body, [
        (b_idx["j_pelvis"], 0.7), (b_idx["j_spinelower"], 0.3),
    ])
    mb.add_box((1.4, 0.0, 47.0), (10.0, 13.5, 13.0), obj_body, mat_body, [
        (b_idx["j_spinelower"], 0.35), (b_idx["j_spineupper"], 0.45), (b_idx["j_spine4"], 0.20),
    ])
    mb.add_box((3.5, 0.0, 65.5), (7.5, 6.8, 9.0), obj_body, mat_body, [
        (b_idx["j_head"], 0.85), (b_idx["j_neck"], 0.15),
    ])

    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        mb.add_box((2.2, sgn * 13.0, 56.2), (4.2, 11.0, 4.2), obj_body, mat_body, [
            (b_idx[f"j_shoulder_{side}"], 0.5),
            (b_idx[f"j_shouldertwist_{side}_3"], 0.35),
            (b_idx[f"j_elbow_{side}"], 0.15),
        ])
        mb.add_box((2.2, sgn * 23.5, 55.7), (3.6, 10.0, 3.6), obj_body, mat_body, [
            (b_idx[f"j_elbow_{side}"], 0.45),
            (b_idx[f"j_wristtwist_{side}_4"], 0.35),
            (b_idx[f"j_wrist_{side}"], 0.20),
        ])
        mb.add_box((2.4, sgn * 31.0, 55.3), (3.0, 4.5, 2.2), obj_body, mat_body, [
            (b_idx[f"j_wrist_{side}"], 0.6),
            (b_idx[f"j_index_{side}_2"], 0.2),
            (b_idx[f"j_mid_{side}_2"], 0.2),
        ])
        mb.add_box((0.2, sgn * 4.5, 27.0), (5.5, 5.2, 15.0), obj_body, mat_body, [
            (b_idx[f"j_hip_{side}"], 0.55),
            (b_idx[f"j_hiptwist_{side}_2"], 0.30),
            (b_idx[f"j_knee_{side}"], 0.15),
        ])
        mb.add_box((0.2, sgn * 4.5, 11.0), (4.8, 4.5, 14.5), obj_body, mat_body, [
            (b_idx[f"j_knee_{side}"], 0.55),
            (b_idx[f"j_kneetwist_{side}_2"], 0.30),
            (b_idx[f"j_ankle_{side}"], 0.15),
        ])
        mb.add_box((2.2, sgn * 4.5, 1.8), (8.5, 4.2, 3.2), obj_body, mat_body, [
            (b_idx[f"j_ankle_{side}"], 0.65),
            (b_idx[f"j_ball_{side}"], 0.35),
        ])

    # Add small skin-weighted cloth/pouch/twist patches directly on excess leaf bones
    for idx_i, (bi, pos) in enumerate(cloth_bones[::2]):
        parent_bi = mb.bones[bi]["parent"]
        mb.add_box(pos, (1.8, 1.8, 2.4), obj_body, mat_body, [
            (bi, 0.75),
            (parent_bi, 0.25),
        ])
    for bi, pos in twist_bones[::4]:
        parent_bi = mb.bones[bi]["parent"]
        mb.add_box(pos, (1.4, 1.4, 1.4), obj_body, mat_body, [
            (bi, 0.8),
            (parent_bi, 0.2),
        ])

    mb.write_xmodel_export(models_dir / "synth_humanoid_160bones.xmodel_export")


def build_synth_quadruped(models_dir: Path) -> None:
    mb = SynthXModelBuilder("synth_quadruped")

    # Core spine + head: 9 bones
    mb.add_bone("j_mainroot", None, (0.0, 0.0, 22.0))
    mb.add_bone("j_spine1", "j_mainroot", (5.0, 0.0, 22.5))
    mb.add_bone("j_spine2", "j_spine1", (11.0, 0.0, 23.0))
    mb.add_bone("j_spine3", "j_spine2", (17.0, 0.0, 23.5))
    mb.add_bone("j_neck", "j_spine3", (22.0, 0.0, 26.5))
    mb.add_bone("j_head", "j_neck", (26.5, 0.0, 29.0))
    mb.add_bone("j_jaw", "j_head", (30.5, 0.0, 27.2))
    mb.add_bone("j_ear_le", "j_head", (25.5, 2.6, 33.0))
    mb.add_bone("j_ear_ri", "j_head", (25.5, -2.6, 33.0))

    # Front legs (le & ri): 2 * 6 = 12 bones
    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        mb.add_bone(f"j_scapula_{side}", "j_spine3", (16.5, sgn * 4.0, 24.0))
        mb.add_bone(f"j_shoulder_{side}", f"j_scapula_{side}", (17.5, sgn * 5.2, 20.5))
        mb.add_bone(f"j_elbow_{side}", f"j_shoulder_{side}", (16.0, sgn * 5.2, 13.0))
        mb.add_bone(f"j_wrist_{side}", f"j_elbow_{side}", (17.2, sgn * 5.2, 5.5))
        mb.add_bone(f"j_paw_front_{side}", f"j_wrist_{side}", (18.8, sgn * 5.2, 1.5))
        mb.add_bone(f"j_toe_front_{side}", f"j_paw_front_{side}", (20.8, sgn * 5.2, 0.6))

    # Back legs (le & ri): 2 * 6 = 12 bones
    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        mb.add_bone(f"j_pelvis_{side}", "j_mainroot", (-2.0, sgn * 3.8, 22.0))
        mb.add_bone(f"j_hip_{side}", f"j_pelvis_{side}", (-3.5, sgn * 5.0, 20.0))
        mb.add_bone(f"j_knee_{side}", f"j_hip_{side}", (-1.0, sgn * 5.0, 12.5))
        mb.add_bone(f"j_ankle_{side}", f"j_knee_{side}", (-4.0, sgn * 5.0, 6.0))
        mb.add_bone(f"j_paw_back_{side}", f"j_ankle_{side}", (-2.2, sgn * 5.0, 1.5))
        mb.add_bone(f"j_toe_back_{side}", f"j_paw_back_{side}", (-0.2, sgn * 5.0, 0.6))

    # Tail: j_tail_0..5 + j_tail_tip = 7 bones -> total 9 + 12 + 12 + 7 = 40 bones exact!
    prev = "j_mainroot"
    for ti in range(6):
        bname = f"j_tail_{ti}"
        mb.add_bone(bname, prev, (-4.5 - ti * 3.0, 0.0, 22.0 + ti * 0.4))
        prev = bname
    mb.add_bone("j_tail_tip", prev, (-22.5, 0.0, 24.5))

    assert len(mb.bones) == 40, f"Expected 40 quadruped bones, got {len(mb.bones)}"

    obj_body = mb.add_object("synth_quadruped_body")
    mat_body = mb.add_material("mtl_synth_quadruped", "../textures/synth_albedo.png")
    b = mb.bone_name_to_idx

    mb.add_box((8.0, 0.0, 22.8), (22.0, 10.0, 9.5), obj_body, mat_body, [
        (b["j_mainroot"], 0.25), (b["j_spine1"], 0.25), (b["j_spine2"], 0.25), (b["j_spine3"], 0.25),
    ])
    mb.add_box((22.0, 0.0, 26.5), (6.0, 5.5, 5.5), obj_body, mat_body, [
        (b["j_neck"], 0.7), (b["j_spine3"], 0.3),
    ])
    mb.add_box((28.0, 0.0, 29.0), (8.5, 6.2, 6.0), obj_body, mat_body, [
        (b["j_head"], 0.8), (b["j_jaw"], 0.2),
    ])
    for side, sgn in (("le", 1.0), ("ri", -1.0)):
        mb.add_box((16.8, sgn * 5.2, 16.5), (3.5, 3.2, 8.0), obj_body, mat_body, [
            (b[f"j_shoulder_{side}"], 0.6), (b[f"j_elbow_{side}"], 0.4),
        ])
        mb.add_box((17.0, sgn * 5.2, 8.5), (3.0, 2.8, 8.0), obj_body, mat_body, [
            (b[f"j_elbow_{side}"], 0.5), (b[f"j_wrist_{side}"], 0.5),
        ])
        mb.add_box((19.5, sgn * 5.2, 1.5), (4.5, 3.0, 2.2), obj_body, mat_body, [
            (b[f"j_paw_front_{side}"], 0.7), (b[f"j_toe_front_{side}"], 0.3),
        ])
        mb.add_box((-2.5, sgn * 5.0, 16.0), (4.2, 3.6, 8.0), obj_body, mat_body, [
            (b[f"j_hip_{side}"], 0.6), (b[f"j_knee_{side}"], 0.4),
        ])
        mb.add_box((-2.8, sgn * 5.0, 8.5), (3.2, 3.0, 8.0), obj_body, mat_body, [
            (b[f"j_knee_{side}"], 0.5), (b[f"j_ankle_{side}"], 0.5),
        ])
        mb.add_box((-1.5, sgn * 5.0, 1.5), (4.5, 3.0, 2.2), obj_body, mat_body, [
            (b[f"j_paw_back_{side}"], 0.7), (b[f"j_toe_back_{side}"], 0.3),
        ])

    for ti in range(6):
        mb.add_box((-5.5 - ti * 3.0, 0.0, 22.0 + ti * 0.4), (3.2, 1.8, 1.8), obj_body, mat_body, [
            (b[f"j_tail_{ti}"], 1.0),
        ])

    mb.write_xmodel_export(models_dir / "synth_quadruped.xmodel_export")


def build_synth_prop_obj(models_dir: Path) -> None:
    mtl_lines = [
        "# CoD-AssetForge Synthetic Multi-Material Prop MTL",
        "",
        "newmtl atlas_mat_a",
        "Ka 0.100000 0.100000 0.100000",
        "Kd 1.000000 1.000000 1.000000",
        "Ks 0.250000 0.250000 0.250000",
        "Ns 64.000000",
        "d 1.000000",
        "map_Kd ../textures/atlas_mat_a.png",
        "",
        "newmtl atlas_mat_b",
        "Ka 0.100000 0.100000 0.100000",
        "Kd 1.000000 1.000000 1.000000",
        "Ks 0.500000 0.500000 0.500000",
        "Ns 128.000000",
        "d 1.000000",
        "map_Kd ../textures/atlas_mat_b.png",
        "",
        "newmtl atlas_mat_c",
        "Ka 0.100000 0.100000 0.100000",
        "Kd 1.000000 1.000000 1.000000",
        "Ks 0.350000 0.350000 0.350000",
        "Ns 96.000000",
        "d 1.000000",
        "map_Kd ../textures/atlas_mat_c.png",
        "",
    ]
    (models_dir / "synth_prop.mtl").write_text("\n".join(mtl_lines), encoding="utf-8", newline="\n")

    obj_lines = [
        "# CoD-AssetForge Synthetic Multi-Material Prop OBJ",
        "mtllib synth_prop.mtl",
        "o synth_prop",
    ]
    v_offset = 1
    vt_offset = 1
    vn_offset = 1

    parts = [
        ("part_crate_a", "atlas_mat_a", (0.0, 0.0, 12.0), (24.0, 24.0, 24.0)),
        ("part_console_b", "atlas_mat_b", (0.0, 0.0, 28.0), (16.0, 12.0, 8.0)),
        ("part_beacon_c", "atlas_mat_c", (4.0, 0.0, 36.0), (4.0, 4.0, 8.0)),
    ]
    quads = [
        ((4, 5, 6, 7), (0.0, 0.0, 1.0)),
        ((0, 3, 2, 1), (0.0, 0.0, -1.0)),
        ((1, 2, 6, 5), (1.0, 0.0, 0.0)),
        ((3, 0, 4, 7), (-1.0, 0.0, 0.0)),
        ((2, 3, 7, 6), (0.0, 1.0, 0.0)),
        ((0, 1, 5, 4), (0.0, -1.0, 0.0)),
    ]
    uvs = [(0.05, 0.05), (0.95, 0.05), (0.95, 0.95), (0.05, 0.95)]

    for part_name, mat_name, center, size in parts:
        cx, cy, cz = center
        hx, hy, hz = size[0] * 0.5, size[1] * 0.5, size[2] * 0.5
        corners = [
            (cx - hx, cy - hy, cz - hz),
            (cx + hx, cy - hy, cz - hz),
            (cx + hx, cy + hy, cz - hz),
            (cx - hx, cy + hy, cz - hz),
            (cx - hx, cy - hy, cz + hz),
            (cx + hx, cy - hy, cz + hz),
            (cx + hx, cy + hy, cz + hz),
            (cx - hx, cy + hy, cz + hz),
        ]
        obj_lines.append(f"g {part_name}")
        obj_lines.append(f"usemtl {mat_name}")
        for x, y, z in corners:
            obj_lines.append(f"v {x:.6f} {y:.6f} {z:.6f}")
        for u, v in uvs:
            obj_lines.append(f"vt {u:.6f} {v:.6f}")
        for _, nrm in quads:
            obj_lines.append(f"vn {nrm[0]:.6f} {nrm[1]:.6f} {nrm[2]:.6f}")

        for qi, ((i0, i1, i2, i3), _) in enumerate(quads):
            ni = vn_offset + qi
            v0, v1, v2, v3 = v_offset + i0, v_offset + i1, v_offset + i2, v_offset + i3
            t0, t1, t2, t3 = vt_offset, vt_offset + 1, vt_offset + 2, vt_offset + 3
            obj_lines.append(f"f {v0}/{t0}/{ni} {v1}/{t1}/{ni} {v2}/{t2}/{ni}")
            obj_lines.append(f"f {v0}/{t0}/{ni} {v2}/{t2}/{ni} {v3}/{t3}/{ni}")

        v_offset += len(corners)
        vt_offset += len(uvs)
        vn_offset += len(quads)

    obj_lines.append("")
    (models_dir / "synth_prop.obj").write_text("\n".join(obj_lines), encoding="utf-8", newline="\n")


# ---------------------------------------------------------------------------
# 2. Animations
# ---------------------------------------------------------------------------

def build_synth_weapon_reload_xanim(anims_dir: Path) -> None:
    anims_dir.mkdir(parents=True, exist_ok=True)
    bones = [
        ("j_gun", (0.0, 0.0, 0.0)),
        ("tag_clip", (4.0, 0.0, -3.5)),
        ("tag_bolt_animate", (2.5, -0.8, 1.2)),
        ("tag_sights_on", (1.5, 0.0, 2.4)),
        ("tag_flash", (18.5, 0.0, 1.0)),
        ("tag_brass", (3.0, -1.1, 1.0)),
        ("tag_clip1", (-22.0, 0.0, -3.5)),
        ("tag_sights_off", (1.5, 0.0, 1.8)),
    ]
    num_frames = 16
    fps = 30

    lines: list[str] = [
        "// CoD-AssetForge Synthetic XANIM_EXPORT Fixture",
        "ANIMATION",
        "VERSION 3",
        "",
        f"NUMPARTS {len(bones)}",
    ]
    for bi, (bname, _) in enumerate(bones):
        lines.append(f'PART {bi} "{bname}"')
    lines.append("")
    lines.append(f"FRAMERATE {fps}")
    lines.append(f"NUMFRAMES {num_frames}")
    lines.append("")

    for f in range(num_frames):
        lines.append(f"FRAME {f}")
        t = f / float(num_frames - 1)
        # Smooth weapon roll during magazine swap
        gun_roll = math.sin(t * math.pi) * 18.0
        gun_pitch = math.sin(t * math.pi) * -6.0
        gun_mat = mat3_from_euler_xyz(gun_roll, gun_pitch, 0.0)
        gun_pos = (0.0, math.sin(t * math.pi) * 0.4, math.sin(t * math.pi) * 0.8)

        # Clip ejects downward around frames 3..7, reinserts frames 8..12
        if 3 <= f <= 7:
            clip_drop = -6.5 * ((f - 2) / 5.0)
        elif 8 <= f <= 11:
            clip_drop = -6.5 * ((12 - f) / 4.0)
        else:
            clip_drop = 0.0

        # Bolt pulls back on frames 12..14, returns frame 15
        if f == 12:
            bolt_pull = -1.2
        elif f == 13:
            bolt_pull = -2.4
        elif f == 14:
            bolt_pull = -1.6
        else:
            bolt_pull = 0.0

        for bi, (bname, rest_off) in enumerate(bones):
            if bname == "j_gun":
                pos = gun_pos
                mat = gun_mat
            elif bname == "tag_clip":
                local_off = (rest_off[0], rest_off[1], rest_off[2] + clip_drop)
                pos = vec_add(gun_pos, mat3_mul_vec(gun_mat, local_off))
                mat = gun_mat
            elif bname == "tag_bolt_animate":
                local_off = (rest_off[0] + bolt_pull, rest_off[1], rest_off[2])
                pos = vec_add(gun_pos, mat3_mul_vec(gun_mat, local_off))
                mat = gun_mat
            else:
                pos = vec_add(gun_pos, mat3_mul_vec(gun_mat, rest_off))
                mat = gun_mat

            lines.append(f"PART {bi}")
            lines.append(f"OFFSET {pos[0]:.6f}, {pos[1]:.6f}, {pos[2]:.6f}")
            lines.append("SCALE 1.000000, 1.000000, 1.000000")
            lines.append(f"X {mat[0][0]:.6f}, {mat[1][0]:.6f}, {mat[2][0]:.6f}")
            lines.append(f"Y {mat[0][1]:.6f}, {mat[1][1]:.6f}, {mat[2][1]:.6f}")
            lines.append(f"Z {mat[0][2]:.6f}, {mat[1][2]:.6f}, {mat[2][2]:.6f}")
            lines.append("")

    lines.extend([
        "NOTETRACKS",
        "",
        "PART 0",
        "NUMTRACKS 1",
        "NOTETRACK 0",
        "NUMKEYS 2",
        'FRAME 4 "clip_out"',
        'FRAME 11 "clip_in"',
        "",
    ])

    (anims_dir / "synth_weapon_reload.xanim_export").write_text(
        "\n".join(lines), encoding="utf-8", newline="\n"
    )


def build_synth_viewhands_pose(anims_dir: Path) -> None:
    anims_dir.mkdir(parents=True, exist_ok=True)
    num_frames = 8
    frames_out: list[dict[str, Any]] = []

    def pose_entry(pos: tuple[float, float, float], m: tuple[tuple[float, float, float], ...]) -> dict[str, Any]:
        q = mat3_to_quat(m)
        return {
            "pos": [round(pos[0], 6), round(pos[1], 6), round(pos[2], 6)],
            "rot_mat3": [
                [round(m[r][c], 6) for c in range(3)]
                for r in range(3)
            ],
            "quat_xyzw": [round(q[0], 6), round(q[1], 6), round(q[2], 6), round(q[3], 6)],
        }

    for f in range(num_frames):
        phase = (f / float(num_frames)) * 2.0 * math.pi
        sway_y = math.sin(phase) * 0.35
        sway_z = math.cos(phase) * 0.25
        recoil_x = -0.6 if f == 2 else (-0.3 if f == 3 else 0.0)

        torso_pos = (-4.6318, 0.0, -1.3770)
        torso_mat = IDENT_MAT3

        # Weapon positioned naturally in front of view camera
        wpn_pos = (6.2 + recoil_x, -2.6 + sway_y, -4.8 + sway_z)
        wpn_mat = mat3_from_euler_xyz(2.0 * math.sin(phase), -1.5 if f == 2 else 0.0, 0.0)
        gun_pos = wpn_pos
        gun_mat = wpn_mat

        # CW source shoulders (behind camera), elbows, and reachable wrists gripping handguard & pistol grip
        sh_le_pos = (-4.0, 8.4, -2.5)
        sh_ri_pos = (-11.0, -7.2, -5.2)

        wr_le_pos = vec_add(wpn_pos, mat3_mul_vec(wpn_mat, (4.2, 1.4, -1.0)))
        wr_ri_pos = vec_add(wpn_pos, mat3_mul_vec(wpn_mat, (-1.8, -0.6, -2.0)))

        # Compute realistic mid-elbow positions using pole bias
        el_le_pos = (
            (sh_le_pos[0] + wr_le_pos[0]) * 0.5 + 0.4,
            (sh_le_pos[1] + wr_le_pos[1]) * 0.5 + 2.8,
            (sh_le_pos[2] + wr_le_pos[2]) * 0.5 - 4.2,
        )
        el_ri_pos = (
            (sh_ri_pos[0] + wr_ri_pos[0]) * 0.5 + 0.4,
            (sh_ri_pos[1] + wr_ri_pos[1]) * 0.5 - 2.8,
            (sh_ri_pos[2] + wr_ri_pos[2]) * 0.5 - 4.2,
        )

        sh_le_mat = basis_from_x_hint(vec_sub(el_le_pos, sh_le_pos))
        el_le_mat = basis_from_x_hint(vec_sub(wr_le_pos, el_le_pos))
        wr_le_mat = mat3_mul(wpn_mat, mat3_from_euler_xyz(15.0, -8.0, -25.0))
        wt_le_mat = el_le_mat
        wt_le_pos = (
            el_le_pos[0] * 0.5 + wr_le_pos[0] * 0.5,
            el_le_pos[1] * 0.5 + wr_le_pos[1] * 0.5,
            el_le_pos[2] * 0.5 + wr_le_pos[2] * 0.5,
        )

        sh_ri_mat = basis_from_x_hint(vec_sub(sh_ri_pos, el_ri_pos))
        el_ri_mat = basis_from_x_hint(vec_sub(el_ri_pos, wr_ri_pos))
        wr_ri_mat = mat3_mul(wpn_mat, mat3_from_euler_xyz(-15.0, 6.0, 20.0))
        wt_ri_mat = el_ri_mat
        wt_ri_pos = (
            el_ri_pos[0] * 0.5 + wr_ri_pos[0] * 0.5,
            el_ri_pos[1] * 0.5 + wr_ri_pos[1] * 0.5,
            el_ri_pos[2] * 0.5 + wr_ri_pos[2] * 0.5,
        )

        bones_map: dict[str, Any] = {
            "tag_torso": pose_entry(torso_pos, torso_mat),
            "tag_weapon": pose_entry(wpn_pos, wpn_mat),
            "j_gun": pose_entry(gun_pos, gun_mat),
            "j_shoulder_le": pose_entry(sh_le_pos, sh_le_mat),
            "j_shoulder_ri": pose_entry(sh_ri_pos, sh_ri_mat),
            "j_elbow_le": pose_entry(el_le_pos, el_le_mat),
            "j_elbow_ri": pose_entry(el_ri_pos, el_ri_mat),
            "j_wrist_le": pose_entry(wr_le_pos, wr_le_mat),
            "j_wrist_ri": pose_entry(wr_ri_pos, wr_ri_mat),
            "j_wristtwist_le": pose_entry(wt_le_pos, wt_le_mat),
            "j_wristtwist_ri": pose_entry(wt_ri_pos, wt_ri_mat),
        }

        # Synthetic curled finger chains for both hands
        for side, sgn, w_pos, w_mat in (
            ("le", 1.0, wr_le_pos, wr_le_mat),
            ("ri", -1.0, wr_ri_pos, wr_ri_mat),
        ):
            for fi, finger in enumerate(("thumb", "index", "mid")):
                for seg in (1, 2, 3):
                    loc = (1.2 + seg * 0.85, sgn * (0.6 - fi * 0.45), 0.5 - fi * 0.25 - seg * 0.2)
                    f_pos = vec_add(w_pos, mat3_mul_vec(w_mat, loc))
                    f_mat = mat3_mul(w_mat, mat3_from_euler_xyz(0.0, seg * 18.0, 0.0))
                    bones_map[f"j_{finger}_{side}_{seg}"] = pose_entry(f_pos, f_mat)

            for fi, finger in enumerate(("ring", "pinky")):
                base_loc = (1.0, sgn * (-0.75 - fi * 0.4), -0.35 - fi * 0.2)
                b_pos = vec_add(w_pos, mat3_mul_vec(w_mat, base_loc))
                bones_map[f"j_{finger}base_{side}"] = pose_entry(b_pos, w_mat)
                for seg in (1, 2, 3):
                    loc = (1.3 + seg * 0.75, sgn * (-0.75 - fi * 0.4), -0.35 - fi * 0.2 - seg * 0.25)
                    f_pos = vec_add(w_pos, mat3_mul_vec(w_mat, loc))
                    f_mat = mat3_mul(w_mat, mat3_from_euler_xyz(0.0, seg * 22.0, 0.0))
                    bones_map[f"j_{finger}_{side}_{seg}"] = pose_entry(f_pos, f_mat)

        frames_out.append({"frame": f, "bones": bones_map})

    payload = {
        "name": "synth_viewhands_pose",
        "fps": 30,
        "num_frames": num_frames,
        "coord_space": "cod_lhc_z_up_inches",
        "source_rig": "t9_cw_viewhands",
        "target_rig": "t5_bo1_viewhands_usmc",
        "bo1_reference_constants": {
            "torso_rest": [-4.6318, 0.0, -1.3770],
            "upper_arm_len": 12.0939,
            "fore_arm_len": 11.5711,
            "sh_anchor_le": [-4.0, 8.4, -2.5],
            "sh_anchor_ri": [-11.0, -7.2, -5.2],
            "elbow_pole_le": [0.15, 0.55, -0.82],
            "elbow_pole_ri": [0.15, -0.55, -0.82],
        },
        "frames": frames_out,
    }
    (anims_dir / "synth_viewhands_pose.json").write_text(
        json.dumps(payload, indent=2) + "\n", encoding="utf-8", newline="\n"
    )


# ---------------------------------------------------------------------------
# 3. Procedural PBR, Atlas, and Animated Camo Textures
# ---------------------------------------------------------------------------

def save_png_deterministic(img: Image.Image, path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, format="PNG", compress_level=9, optimize=True)


def build_pbr_textures(tex_dir: Path) -> None:
    tex_dir.mkdir(parents=True, exist_ok=True)
    size = 256
    yy, xx = np.mgrid[0:size, 0:size].astype(np.float32)

    # Brushed metal deterministic micro-grain
    rng = np.random.default_rng(20261226)
    row_streaks = rng.normal(0.0, 0.04, size=(size, 1)).astype(np.float32)
    fine_noise = rng.normal(0.0, 0.015, size=(size, size)).astype(np.float32)
    brush = np.clip(row_streaks + fine_noise, -0.08, 0.08)

    # Analytical heightfield for beveled panels, asymmetric arrow, and 4 corner rivets
    height = np.zeros((size, size), dtype=np.float32)

    # 4 beveled quadrant panels
    for qy in (0, 128):
        for qx in (0, 128):
            lx = xx - (qx + 64.0)
            ly = yy - (qy + 64.0)
            dist_edge = 54.0 - np.maximum(np.abs(lx), np.abs(ly))
            panel = np.clip(dist_edge / 10.0, 0.0, 1.0)
            height = np.maximum(height, panel * 0.45)

    # Raised hemispheres / rivets (asymmetric radii & positions so orientation is unambiguous)
    rivets = [
        (36.0, 36.0, 14.0, 0.55),
        (220.0, 36.0, 11.0, 0.50),
        (36.0, 220.0, 11.0, 0.50),
        (196.0, 196.0, 16.0, 0.60),
    ]
    for rx, ry, rad, amp in rivets:
        r2 = ((xx - rx) / rad) ** 2 + ((yy - ry) / rad) ** 2
        dome = np.where(r2 < 1.0, np.sqrt(np.maximum(0.0, 1.0 - r2)) * amp, 0.0)
        height += dome

    # Asymmetric raised L-chevron in top-left quadrant pointing (+X, -Y_img / up)
    bar_v = np.clip((10.0 - np.abs(xx - 64.0)) / 4.0, 0.0, 1.0) * np.clip(
        (28.0 - np.abs(yy - 68.0)) / 4.0, 0.0, 1.0
    )
    bar_h = np.clip((26.0 - np.abs(xx - 80.0)) / 4.0, 0.0, 1.0) * np.clip(
        (10.0 - np.abs(yy - 46.0)) / 4.0, 0.0, 1.0
    )
    height += np.maximum(bar_v, bar_h) * 0.35

    # Exact central-difference gradients (scale slope for crisp normal relief)
    grad_y, grad_x = np.gradient(height * 18.0)
    # Surface tangent-space normal:
    # Image +x is right (+U), image +y is down (-V_gl, +V_dx).
    # For a raised bump, on right side dh/dx < 0 -> nx = -dh/dx > 0.
    # On top side (smaller y_img) dh/dy_img > 0 -> OpenGL +Y normal points UP (+dh/dy_img > 0).
    # DirectX -Y normal flips green channel -> ny_dx = -dh/dy_img < 0 on top side.
    nx = -grad_x
    ny_gl = grad_y
    ny_dx = -grad_y
    nz = np.ones_like(nx)
    inv_len = 1.0 / np.sqrt(nx * nx + ny_gl * ny_gl + nz * nz)
    nx_n = nx * inv_len
    ny_gl_n = ny_gl * inv_len
    ny_dx_n = ny_dx * inv_len
    nz_n = nz * inv_len

    def pack_normal(nx_arr: np.ndarray, ny_arr: np.ndarray, nz_arr: np.ndarray) -> Image.Image:
        rgb = np.stack([
            np.clip(np.round((nx_arr * 0.5 + 0.5) * 255.0), 0, 255),
            np.clip(np.round((ny_arr * 0.5 + 0.5) * 255.0), 0, 255),
            np.clip(np.round((nz_arr * 0.5 + 0.5) * 255.0), 0, 255),
        ], axis=-1).astype(np.uint8)
        return Image.fromarray(rgb, mode="RGB")

    save_png_deterministic(pack_normal(nx_n, ny_dx_n, nz_n), tex_dir / "synth_normal_dx.png")
    save_png_deterministic(pack_normal(nx_n, ny_gl_n, nz_n), tex_dir / "synth_normal_gl.png")

    # Albedo (RGBA): 4 distinct quadrants + subtle checker + brushed streaks + BR alpha cutout corner
    albedo = np.zeros((size, size, 4), dtype=np.float32)
    checker = (((xx.astype(np.int32) // 16) + (yy.astype(np.int32) // 16)) % 2).astype(np.float32)
    chk_mod = (checker - 0.5) * 0.08

    # TL: steel blue-grey, TR: warm brass, BL: olive drab, BR: crimson
    tl = (xx < 128) & (yy < 128)
    tr = (xx >= 128) & (yy < 128)
    bl = (xx < 128) & (yy >= 128)
    br = (xx >= 128) & (yy >= 128)

    albedo[tl, :3] = np.array([0.46, 0.54, 0.64], dtype=np.float32)
    albedo[tr, :3] = np.array([0.78, 0.63, 0.34], dtype=np.float32)
    albedo[bl, :3] = np.array([0.34, 0.44, 0.28], dtype=np.float32)
    albedo[br, :3] = np.array([0.66, 0.22, 0.24], dtype=np.float32)

    for ch in range(3):
        albedo[:, :, ch] = np.clip(albedo[:, :, ch] + chk_mod + brush, 0.0, 1.0)

    # Highlight L-chevron in crisp ivory so orientation is visible in albedo too
    chevron_mask = np.maximum(bar_v, bar_h) > 0.5
    albedo[chevron_mask, :3] = np.array([0.92, 0.92, 0.88], dtype=np.float32)

    # Alpha = 1.0 everywhere except bottom-right cutout test circle (alpha = 0.0)
    albedo[:, :, 3] = 1.0
    cutout = ((xx - 232.0) ** 2 + (yy - 232.0) ** 2) <= (16.0 ** 2)
    albedo[cutout, 3] = 0.0

    albedo_u8 = np.clip(np.round(albedo * 255.0), 0, 255).astype(np.uint8)
    save_png_deterministic(Image.fromarray(albedo_u8, mode="RGBA"), tex_dir / "synth_albedo.png")

    # Roughness: smooth left half (~0.18), rough matte right half (~0.82)
    rough = np.where(xx < 128, 0.18, 0.82).astype(np.float32) + brush * 0.5
    rough_u8 = np.clip(np.round(np.clip(rough, 0.04, 0.98) * 255.0), 0, 255).astype(np.uint8)
    save_png_deterministic(Image.fromarray(rough_u8, mode="L"), tex_dir / "synth_roughness.png")

    # Metallic: metallic top half (~0.95), dielectric bottom half (~0.05)
    metal = np.where(yy < 128, 0.95, 0.05).astype(np.float32)
    metal_u8 = np.clip(np.round(metal * 255.0), 0, 255).astype(np.uint8)
    save_png_deterministic(Image.fromarray(metal_u8, mode="L"), tex_dir / "synth_metallic.png")

    # AO: crevices along panel seams & rivet collars darkened to ~0.35
    ao = np.ones((size, size), dtype=np.float32)
    seam_dist = np.minimum(np.abs(xx - 128.0), np.abs(yy - 128.0))
    border_dist = np.minimum(np.minimum(xx, size - 1 - xx), np.minimum(yy, size - 1 - yy))
    crevice = np.minimum(seam_dist, border_dist)
    ao *= np.clip(0.35 + 0.65 * (crevice / 12.0), 0.35, 1.0)
    for rx, ry, rad, _ in rivets:
        d = np.sqrt((xx - rx) ** 2 + (yy - ry) ** 2)
        ring = np.exp(-((d - rad) / 3.5) ** 2)
        ao *= 1.0 - 0.55 * ring
    ao_u8 = np.clip(np.round(np.clip(ao, 0.1, 1.0) * 255.0), 0, 255).astype(np.uint8)
    save_png_deterministic(Image.fromarray(ao_u8, mode="L"), tex_dir / "synth_ao.png")

    # Emissive: glowing cyan optic reticle + green/amber tritium sight pips
    em = np.zeros((size, size, 3), dtype=np.float32)
    cx, cy = 128.0, 128.0
    rad_c = np.sqrt((xx - cx) ** 2 + (yy - cy) ** 2)
    ring_glow = np.exp(-((rad_c - 42.0) / 2.6) ** 2)
    center_dot = np.exp(-(rad_c / 4.0) ** 2)
    cross_h = np.exp(-((yy - cy) / 1.8) ** 2) * ((rad_c > 12.0) & (rad_c < 62.0))
    cross_v = np.exp(-((xx - cx) / 1.8) ** 2) * ((rad_c > 12.0) & (rad_c < 62.0))
    reticle = np.clip(ring_glow + cross_h + cross_v, 0.0, 1.0)
    em[:, :, 0] += center_dot * 1.0 + reticle * 0.12
    em[:, :, 1] += center_dot * 0.35 + reticle * 0.92
    em[:, :, 2] += center_dot * 0.15 + reticle * 1.0

    # Tritium pips at bottom edge
    for px, py, col in (
        (84.0, 212.0, (0.15, 1.0, 0.30)),
        (128.0, 212.0, (1.0, 0.72, 0.10)),
        (172.0, 212.0, (0.15, 1.0, 0.30)),
    ):
        pip = np.exp(-(((xx - px) ** 2 + (yy - py) ** 2) / 36.0))
        for c in range(3):
            em[:, :, c] = np.maximum(em[:, :, c], pip * col[c])

    em_u8 = np.clip(np.round(np.clip(em, 0.0, 1.0) * 255.0), 0, 255).astype(np.uint8)
    save_png_deterministic(Image.fromarray(em_u8, mode="RGB"), tex_dir / "synth_emissive.png")


def build_atlas_and_camo_textures(tex_dir: Path) -> None:
    tex_dir.mkdir(parents=True, exist_ok=True)

    # 3 distinct 128x128 non-tiling material textures
    # atlas_mat_a: industrial hazard yellow/black stripes + cyan border
    img_a = Image.new("RGBA", (128, 128), (38, 42, 48, 255))
    draw_a = ImageDraw.Draw(img_a)
    for k in range(-128, 256, 24):
        draw_a.polygon([(k, 0), (k + 12, 0), (k + 140, 128), (k + 128, 128)], fill=(224, 174, 24, 255))
    draw_a.rectangle([8, 8, 119, 119], outline=(42, 180, 210, 255), width=4)
    draw_a.rectangle([38, 38, 90, 90], fill=(30, 34, 40, 255), outline=(240, 240, 240, 255), width=2)
    draw_a.line([(50, 80), (64, 46), (78, 80)], fill=(255, 220, 40, 255), width=4)
    draw_a.line([(55, 68), (73, 68)], fill=(255, 220, 40, 255), width=4)
    save_png_deterministic(img_a, tex_dir / "atlas_mat_a.png")

    # atlas_mat_b: brushed titanium + blue circuit traces + badge
    img_b = Image.new("RGBA", (128, 128), (112, 124, 138, 255))
    draw_b = ImageDraw.Draw(img_b)
    for y in range(0, 128, 4):
        shade = 104 + (y % 12) * 2
        draw_b.line([(0, y), (127, y)], fill=(shade, shade + 10, shade + 22, 255), width=2)
    draw_b.rectangle([6, 6, 121, 121], outline=(36, 48, 64, 255), width=5)
    draw_b.line([(16, 28), (54, 28), (74, 48), (110, 48)], fill=(45, 210, 255, 255), width=3)
    draw_b.line([(16, 98), (48, 98), (68, 78), (110, 78)], fill=(45, 210, 255, 255), width=3)
    draw_b.ellipse([44, 44, 84, 84], fill=(28, 52, 82, 255), outline=(120, 230, 255, 255), width=3)
    save_png_deterministic(img_b, tex_dir / "atlas_mat_b.png")

    # atlas_mat_c: dark carbon weave + glowing crimson/amber telemetry bars
    arr_c = np.zeros((128, 128, 4), dtype=np.uint8)
    yy, xx = np.mgrid[0:128, 0:128]
    weave = (((xx // 4) + (yy // 4)) % 2) * 18 + 28
    arr_c[:, :, 0] = weave
    arr_c[:, :, 1] = weave + 2
    arr_c[:, :, 2] = weave + 6
    arr_c[:, :, 3] = 255
    img_c = Image.fromarray(arr_c, mode="RGBA")
    draw_c = ImageDraw.Draw(img_c)
    draw_c.rectangle([6, 6, 121, 121], outline=(210, 62, 54, 255), width=4)
    for bi, h in enumerate((26, 48, 72, 58, 84)):
        x0 = 20 + bi * 19
        draw_c.rectangle([x0, 110 - h, x0 + 11, 110], fill=(240, 110 + bi * 22, 36, 255))
    save_png_deterministic(img_c, tex_dir / "atlas_mat_c.png")

    # 4 frames of synthetic seamless animated camo (128x128 RGBA)
    u = np.linspace(0.0, 2.0 * math.pi, 128, endpoint=False, dtype=np.float32)
    vv, uu = np.meshgrid(u, u, indexing="ij")
    for fi in range(4):
        phase = fi * (0.5 * math.pi)
        w1 = np.sin(uu * 2.0 + phase)
        w2 = np.cos(vv * 3.0 - phase)
        w3 = np.sin((uu + vv) * 2.0 + phase)
        energy = 0.5 + 0.5 * ((w1 + w2 + w3) / 3.0)
        pulse = np.clip((energy - 0.55) * 2.4, 0.0, 1.0)

        r = np.clip(22.0 + energy * 95.0 + pulse * 138.0, 0, 255)
        g = np.clip(14.0 + energy * 45.0 + pulse * 190.0, 0, 255)
        b = np.clip(48.0 + energy * 165.0 + pulse * 42.0, 0, 255)
        a = np.full_like(r, 255.0)

        camo_rgba = np.stack([r, g, b, a], axis=-1).astype(np.uint8)
        save_png_deterministic(
            Image.fromarray(camo_rgba, mode="RGBA"),
            tex_dir / f"camo_frame_{fi}.png",
        )


# ---------------------------------------------------------------------------
# 4. Synthetic GDT
# ---------------------------------------------------------------------------

def build_synth_gdt(gdt_dir: Path) -> None:
    gdt_dir.mkdir(parents=True, exist_ok=True)
    gdt_text = """{
\t"version" ( "version.gdf" )
\t{
\t\t"game" "T5"
\t\t"version" "1"
\t}
\t"synth_albedo" ( "image.gdf" )
\t{
\t\t"baseImage" "../textures/synth_albedo.png"
\t\t"compressionMethod" "compressed high color"
\t\t"semantic" "diffuseMap"
\t\t"type" "image"
\t}
\t"synth_normal" ( "image.gdf" )
\t{
\t\t"baseImage" "../textures/synth_normal_dx.png"
\t\t"compressionMethod" "compressed"
\t\t"semantic" "normalMap"
\t\t"type" "image"
\t}
\t"synth_spec" ( "image.gdf" )
\t{
\t\t"baseImage" "../textures/synth_roughness.png"
\t\t"compressionMethod" "compressed high color"
\t\t"semantic" "specularMap"
\t\t"type" "image"
\t}
\t"synth_emissive" ( "image.gdf" )
\t{
\t\t"baseImage" "../textures/synth_emissive.png"
\t\t"compressionMethod" "compressed high color"
\t\t"semantic" "diffuseMap"
\t\t"type" "image"
\t}
\t"mtl_synth_body" ( "material.gdf" )
\t{
\t\t"colorMap" "synth_albedo"
\t\t"materialType" "model phong"
\t\t"normalMap" "synth_normal"
\t\t"specColorMap" "synth_spec"
\t\t"surfaceType" "metal"
\t\t"template" "material.template"
\t}
\t"mtl_synth_optic" ( "material.gdf" )
\t{
\t\t"colorMap" "$white"
\t\t"detailMap" "synth_emissive"
\t\t"materialType" "model unlit"
\t\t"surfaceType" "glass"
\t\t"template" "material.template"
\t}
\t"synth_rifle_zm" ( "bulletweapon.gdf" )
\t{
\t\t"adsFireAnim" "synth_weapon_reload"
\t\t"clipSize" "30"
\t\t"damage" "125"
\t\t"displayName" "WEAPON_SYNTH_RIFLE"
\t\t"fireAnim" "synth_weapon_reload"
\t\t"fireSound" "wpn_synth_rifle_fire_plr"
\t\t"fireTime" "0.095"
\t\t"gunModel" "synth_weapon"
\t\t"handModel" "viewhands_usmc"
\t\t"hideTags" "tag_clip1\\r\\ntag_sights_off"
\t\t"idleAnim" "synth_weapon_reload"
\t\t"maxAmmo" "240"
\t\t"reloadAnim" "synth_weapon_reload"
\t\t"reloadTime" "1.8"
\t\t"startAmmo" "150"
\t\t"worldModel" "synth_weapon"
\t}
}
"""
    (gdt_dir / "synth_weapon.gdt").write_text(gdt_text, encoding="utf-8", newline="\n")


# ---------------------------------------------------------------------------
# 5. Procedural Audio (WAV 16-bit PCM Stereo)
# ---------------------------------------------------------------------------

def write_stereo_wav_pcm16(path: Path, sample_rate: int, left: np.ndarray, right: np.ndarray) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    peak = max(float(np.max(np.abs(left))), float(np.max(np.abs(right))), 1e-6)
    scale = (0.84 * 32767.0) / peak  # approx -1.5 dBFS headroom, zero clipping
    l_i16 = np.clip(np.round(left * scale), -32768, 32767).astype("<i2")
    r_i16 = np.clip(np.round(right * scale), -32768, 32767).astype("<i2")
    interleaved = np.empty(l_i16.size * 2, dtype="<i2")
    interleaved[0::2] = l_i16
    interleaved[1::2] = r_i16

    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(interleaved.tobytes())


def build_synth_audio(audio_dir: Path) -> None:
    audio_dir.mkdir(parents=True, exist_ok=True)

    # 1) synth_fire.wav: 44100 Hz stereo 16-bit PCM, 0.4s procedural gunshot burst
    sr_fire = 44100
    n_fire = int(sr_fire * 0.4)
    t = np.arange(n_fire, dtype=np.float64) / sr_fire
    rng = np.random.default_rng(44100)

    # Pitch-dropping thump transient + exponential decay broadband crack + stereo tail
    freq_sweep = 48.0 + 110.0 * np.exp(-t * 38.0)
    phase = 2.0 * math.pi * np.cumsum(freq_sweep) / sr_fire
    thump = np.sin(phase) * np.exp(-t * 24.0) * 0.75

    env_attack = np.clip(t / 0.0025, 0.0, 1.0)
    env_decay = np.exp(-t * 14.0)
    env_tail = np.exp(-t * 6.5) * 0.18
    noise_l = rng.normal(0.0, 1.0, size=n_fire)
    noise_r = rng.normal(0.0, 1.0, size=n_fire)
    # Mild 3-tap lowpass on tail for natural acoustic rolloff
    tail_l = np.convolve(noise_l, np.array([0.25, 0.5, 0.25]), mode="same")
    tail_r = np.convolve(noise_r, np.array([0.25, 0.5, 0.25]), mode="same")

    fade_out = np.clip((0.4 - t) / 0.025, 0.0, 1.0)
    fire_l = (thump + noise_l * env_decay * 0.65 + tail_l * env_tail) * env_attack * fade_out
    fire_r = (thump + noise_r * env_decay * 0.65 + tail_r * env_tail) * env_attack * fade_out
    write_stereo_wav_pcm16(audio_dir / "synth_fire.wav", sr_fire, fire_l, fire_r)

    # 2) synth_ambience.wav: 48000 Hz stereo 16-bit PCM, 0.5s harmonic pad
    sr_amb = 48000
    n_amb = int(sr_amb * 0.5)
    ta = np.arange(n_amb, dtype=np.float64) / sr_amb
    fade_in = np.clip(ta / 0.06, 0.0, 1.0)
    fade_out_a = np.clip((0.5 - ta) / 0.06, 0.0, 1.0)
    env = fade_in * fade_out_a

    # A2 (110 Hz), E3 (165 Hz), A3 (220 Hz), C#4 (277.18 Hz) with gentle stereo detune
    freqs_l = [(110.0, 0.45), (164.81, 0.28), (220.0, 0.18), (277.18, 0.12)]
    freqs_r = [(110.35, 0.45), (165.15, 0.28), (219.65, 0.18), (277.60, 0.12)]
    amb_l = np.zeros(n_amb, dtype=np.float64)
    amb_r = np.zeros(n_amb, dtype=np.float64)
    for freq, amp in freqs_l:
        amb_l += np.sin(2.0 * math.pi * freq * ta) * amp
    for freq, amp in freqs_r:
        amb_r += np.sin(2.0 * math.pi * freq * ta + 0.35) * amp
    amb_l *= env
    amb_r *= env
    write_stereo_wav_pcm16(audio_dir / "synth_ambience.wav", sr_amb, amb_l, amb_r)


# ---------------------------------------------------------------------------
# 6. SHA-256 Integrity Manifest
# ---------------------------------------------------------------------------

def build_manifest(root: Path) -> dict[str, Any]:
    entries: list[dict[str, Any]] = []
    total_bytes = 0
    for p in sorted(root.rglob("*")):
        if not p.is_file():
            continue
        rel = p.relative_to(root).as_posix()
        if rel in ("generate_fixtures.py", "manifest.json") or rel.startswith("__pycache__/"):
            continue
        data = p.read_bytes()
        sha = hashlib.sha256(data).hexdigest()
        total_bytes += len(data)
        entries.append({
            "path": rel,
            "bytes": len(data),
            "sha256": sha,
        })

    manifest = {
        "generator": "generate_fixtures.py",
        "version": GENERATOR_VERSION,
        "file_count": len(entries),
        "total_bytes": total_bytes,
        "files": entries,
    }
    (root / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n"
    )
    return manifest


def main() -> None:
    models_dir = FIXTURES_DIR / "models"
    anims_dir = FIXTURES_DIR / "anims"
    tex_dir = FIXTURES_DIR / "textures"
    gdt_dir = FIXTURES_DIR / "gdt"
    audio_dir = FIXTURES_DIR / "audio"

    models_dir.mkdir(parents=True, exist_ok=True)
    build_synth_weapon(models_dir)
    build_synth_humanoid_160bones(models_dir)
    build_synth_quadruped(models_dir)
    build_synth_prop_obj(models_dir)

    build_synth_weapon_reload_xanim(anims_dir)
    build_synth_viewhands_pose(anims_dir)

    build_pbr_textures(tex_dir)
    build_atlas_and_camo_textures(tex_dir)

    build_synth_gdt(gdt_dir)
    build_synth_audio(audio_dir)

    manifest = build_manifest(FIXTURES_DIR)
    print(
        f"Generated {manifest['file_count']} synthetic fixtures "
        f"({manifest['total_bytes']:,} bytes) in {FIXTURES_DIR.name}/"
    )


if __name__ == "__main__":
    main()
