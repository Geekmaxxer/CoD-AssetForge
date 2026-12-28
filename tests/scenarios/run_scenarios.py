#!/usr/bin/env python3
"""Real-World End-to-End Porting Scenarios Runner for CoD-AssetForge.

100% portable and strictly read-only on all external corpora:
- Accepts all external paths via CLI flags or environment variables
  (`AF_ASSETFORGE_EXE`, `AF_ZONE_VERIFY_EXE`, `AF_OAT_ROOT`, `AF_T5_GAME_DIR`,
   `AF_T4_GAME_DIR`, `AF_CW_ASSETS_DIR`, `AF_BLENDER_EXE`).
- Writes ALL build outputs strictly under `--out-dir` (default: `build/scenarios`)
  and QA texture contact sheets strictly under `--qa-visuals-dir`
  (default: `build/qa_visuals`).

Scenarios:
  1. s1_cw_weapon_t5   - Cold War firearm (AK-47) + articulated XAnims + PBR + audio -> T5 pack
  2. s2_boss_enemy_t5  - High-bone boss enemy (Mangler, 196 > 128 bones) + Blender decimation -> T5 pack
  3. s3_quadruped_t5   - Quadruped enemy (Plaguehound) -> T5 pack
  4. s4_modern_t4_waw  - Modern CW firearm (1911) + PBR + IWI v6 + audio + WeaponDef -> T4 WaW pack
  5. s5_atlas_camo_t5  - Multi-material texture atlas + material dedup + animated camo -> T5 pack
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import time
from typing import Any

import numpy as np
from PIL import Image, ImageDraw, ImageEnhance


REPO_ROOT = Path(__file__).resolve().parents[2]
PRESETS_DIR = REPO_ROOT / "presets"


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
    which_val = shutil.which("assetforge") or shutil.which("assetforge.exe")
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


def discover_verify_exe(explicit: Path | None = None) -> Path | None:
    env_val = os.environ.get("AF_ZONE_VERIFY_EXE")
    which_val = shutil.which("af_zone_verify") or shutil.which("af_zone_verify.exe")
    return _resolve_existing_file(
        [
            explicit,
            Path(env_val) if env_val else None,
            REPO_ROOT / "build" / "bin" / "af_zone_verify.exe",
            REPO_ROOT / "build" / "native" / "af_zone_verify" / "af_zone_verify.exe",
            REPO_ROOT / "build" / "native" / "af_zone_verify" / "Release" / "af_zone_verify.exe",
            Path(which_val) if which_val else None,
        ]
    )


def discover_oat_root(explicit: Path | None = None) -> Path | None:
    env_val = os.environ.get("AF_OAT_ROOT")
    linker_which = shutil.which("Linker.exe") or shutil.which("Linker")
    return _resolve_existing_dir(
        [
            explicit,
            Path(env_val) if env_val else None,
            Path(linker_which).parent if linker_which else None,
        ]
    )


def discover_blender_exe(explicit: Path | None = None) -> Path | None:
    env_val = os.environ.get("AF_BLENDER_EXE")
    which_val = shutil.which("blender") or shutil.which("blender.exe")
    return _resolve_existing_file(
        [
            explicit,
            Path(env_val) if env_val else None,
            Path(which_val) if which_val else None,
        ]
    )


def _find_zone_ff(game_dir: Path, filename: str, subdirs: tuple[str, ...]) -> Path | None:
    for sub in subdirs:
        cand = game_dir / "zone" / sub / filename
        if cand.is_file():
            return cand
    zone_root = game_dir / "zone"
    if zone_root.is_dir():
        target_lower = filename.lower()
        for entry in zone_root.rglob("*.ff"):
            if entry.name.lower() == target_lower:
                return entry
    return None


def _run_cmd(
    cmd: list[str],
    cwd: Path | None = None,
    extra_env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def _ensure_ok(proc: subprocess.CompletedProcess[str], label: str) -> None:
    if proc.returncode != 0:
        raise RuntimeError(
            f"{label} failed (rc={proc.returncode}).\n"
            f"stdout: {(proc.stdout or '')[:1000]}\n"
            f"stderr: {(proc.stderr or '')[:1000]}"
        )


def _parse_json(proc: subprocess.CompletedProcess[str], label: str) -> dict[str, Any]:
    text = (proc.stdout or "").strip()
    if not text:
        raise RuntimeError(
            f"{label} produced empty stdout (rc={proc.returncode}). "
            f"stderr: {(proc.stderr or '')[:600]}"
        )
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"{label} returned invalid JSON (rc={proc.returncode}): {exc}\n"
            f"stdout: {text[:800]}\nstderr: {(proc.stderr or '')[:400]}"
        ) from exc


def _run_af_json(
    assetforge_exe: Path,
    args: list[str],
    label: str,
    extra_env: dict[str, str] | None = None,
) -> dict[str, Any]:
    proc = _run_cmd([str(assetforge_exe), "--json", *args], extra_env=extra_env)
    _ensure_ok(proc, label)
    data = _parse_json(proc, label)
    if data.get("ok") is False:
        raise RuntimeError(f"{label} returned ok=false: {json.dumps(data)[:800]}")
    return data


def _extract_glb_material_names(glb_path: Path) -> list[str]:
    raw = glb_path.read_bytes()
    if len(raw) < 20 or raw[:4] != b"glTF":
        raise ValueError(f"{glb_path} is not a valid GLB file")
    chunk_len, chunk_type = struct.unpack_from("<II", raw, 12)
    if chunk_type != 0x4E4F534A or 20 + chunk_len > len(raw):
        raise ValueError(f"{glb_path} has corrupt GLB JSON chunk")
    doc = json.loads(raw[20 : 20 + chunk_len].decode("utf-8"))
    names: list[str] = []
    for mat in doc.get("materials", []):
        name = str(mat.get("name", "")).strip()
        if name and name not in names:
            names.append(name)
    return names


def _consolidate_glb_materials(
    src_glb: Path,
    dst_glb: Path,
    hero_material_name: str,
    atlas_material_name: str,
) -> tuple[int, int]:
    """Rewrite GLB material table and primitive references into 2 deduplicated/atlased materials.

    Surface/primitive 0 (hero receiver) maps to `hero_material_name` (index 0);
    all remaining surfaces map to `atlas_material_name` (index 1).
    Returns `(original_material_count, final_material_count)`.
    """
    raw = src_glb.read_bytes()
    if len(raw) < 20 or raw[:4] != b"glTF":
        raise ValueError(f"{src_glb} is not a valid GLB file")
    magic, version, _total_len = struct.unpack_from("<4sII", raw, 0)
    json_len, json_type = struct.unpack_from("<II", raw, 12)
    if json_type != 0x4E4F534A:
        raise ValueError(f"{src_glb} missing JSON chunk")
    json_end = 20 + json_len
    doc = json.loads(raw[20:json_end].decode("utf-8"))
    trailing_chunks = raw[json_end:]

    orig_mats = doc.get("materials", [])
    orig_count = len(orig_mats)
    doc["materials"] = [
        {"name": hero_material_name, "pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.8}},
        {"name": atlas_material_name, "pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.8}},
    ]

    prim_idx = 0
    for mesh in doc.get("meshes", []):
        for prim in mesh.get("primitives", []):
            prim["material"] = 0 if prim_idx == 0 else 1
            prim_idx += 1

    new_json_bytes = json.dumps(doc, separators=(",", ":")).encode("utf-8")
    pad = (-len(new_json_bytes)) % 4
    if pad:
        new_json_bytes += b" " * pad

    new_total_len = 12 + 8 + len(new_json_bytes) + len(trailing_chunks)
    header = struct.pack("<4sII", magic, version, new_total_len)
    json_hdr = struct.pack("<II", len(new_json_bytes), 0x4E4F534A)
    dst_glb.parent.mkdir(parents=True, exist_ok=True)
    dst_glb.write_bytes(header + json_hdr + new_json_bytes + trailing_chunks)
    return orig_count, 2


def _build_material_json_from_preset(
    target: str,
    preset_key: str,
    mat_name: str,
    color_map: str,
    normal_map: str,
    spec_map: str,
    techset_override: str | None = None,
    detail_map: str = "weapon_camo_neutral",
    reflection_ao_map: str = "$white",
    uv_scroll: list[float] | None = None,
    texture_atlas: dict[str, int] | None = None,
) -> dict[str, Any]:
    preset_file = PRESETS_DIR / "techsets" / f"{target}_techsets.json"
    bundle = json.loads(preset_file.read_text(encoding="utf-8"))
    preset = bundle["presets"][preset_key]

    textures: list[dict[str, Any]] = []
    for tex in preset.get("textures", []):
        entry = dict(tex)
        img = str(entry.get("image", ""))
        if img in ("<color_map>", "<camo_scroll_map>", "<flipbook_atlas_map>", "<reticle_color_map>"):
            entry["image"] = color_map
        elif img == "<normal_map>":
            entry["image"] = normal_map
        elif img == "<specular_map>":
            entry["image"] = spec_map
        elif img == "<reflection_ao_map>":
            entry["image"] = reflection_ao_map
        elif img in ("<camo_detail_map>", "<reticle_detail_map>"):
            entry["image"] = detail_map
        elif img.startswith("<") and img.endswith(">"):
            entry["image"] = color_map
        textures.append(entry)

    constants = [dict(c) for c in preset.get("constants", [])]
    if uv_scroll is not None:
        updated = False
        for c in constants:
            if c.get("name") == "uvScroll":
                c["literal"] = uv_scroll
                updated = True
                break
        if not updated:
            constants.append({"name": "uvScroll", "literal": uv_scroll})

    out: dict[str, Any] = {
        "$schema": bundle.get(
            "oat_material_schema", "http://openassettools.dev/schema/material.v1.json"
        ),
        "_type": "material",
        "_version": 1,
        "_game": target,
        "name": mat_name,
        "techniqueSet": techset_override or preset["techniqueSet"],
        "cameraRegion": preset.get("cameraRegion", "lit"),
        "sortKey": preset.get("sortKey", 4),
        "stateFlags": preset.get("stateFlags", 121),
        "surfaceTypeBits": preset.get("surfaceTypeBits", 0),
        "gameFlags": preset.get("gameFlags", ["10", "CASTS_SHADOW"]),
        "textureAtlas": texture_atlas or preset.get("textureAtlas", {"rows": 1, "columns": 1}),
        "constants": constants,
        "stateBits": preset.get("stateBits", []),
        "stateBitsEntry": preset["stateBitsEntry"],
        "textures": textures,
    }
    if target == "t5":
        out["layeredSurfaceTypes"] = preset.get("layeredSurfaceTypes", 536870912)
    return out


def _build_weaponfile_from_template(
    target: str,
    template_key: str,
    overrides: dict[str, str],
) -> str:
    tpl_file = PRESETS_DIR / "weapons" / f"{target}_weapon_templates.json"
    bundle = json.loads(tpl_file.read_text(encoding="utf-8"))
    merged: dict[str, str] = {}
    merged.update(bundle.get("common_defaults", {}))
    merged.update(bundle["templates"][template_key])
    merged.update(overrides)

    parts = ["WEAPONFILE"]
    for key in sorted(merged.keys()):
        val = str(merged[key])
        if "\\" in key or "\\" in val:
            raise ValueError(f"WEAPONFILE key/value contains backslash: {key}={val}")
        parts.append(key)
        parts.append(val)
    return "\\".join(parts)


def _write_pbr_input_json(
    dst_json: Path,
    name: str,
    mat_class: str,
    albedo: Path | None = None,
    normal: Path | None = None,
    roughness: Path | None = None,
    metallic: Path | None = None,
    ao: Path | None = None,
    emissive: Path | None = None,
) -> Path:
    payload: dict[str, Any] = {"name": name, "class": mat_class}
    if albedo and albedo.is_file():
        payload["albedo"] = str(albedo.resolve())
    if normal and normal.is_file():
        payload["normal"] = str(normal.resolve())
    if roughness and roughness.is_file():
        payload["roughness"] = str(roughness.resolve())
    if metallic and metallic.is_file():
        payload["metallic"] = str(metallic.resolve())
    if ao and ao.is_file():
        payload["ao"] = str(ao.resolve())
    if emissive and emissive.is_file():
        payload["emissive"] = str(emissive.resolve())
    dst_json.parent.mkdir(parents=True, exist_ok=True)
    dst_json.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    return dst_json


def _decode_and_check_iwi(
    assetforge_exe: Path,
    iwi_path: Path,
    scratch_dir: Path,
    expected_version: int,
    expected_min_header: int,
) -> dict[str, Any]:
    """Validate IWI header bytes and decode mip0 via assetforge.exe to verify non-black pixels."""
    raw = iwi_path.read_bytes()
    expected_magic = b"IWi" + bytes([expected_version])
    if len(raw) < expected_min_header or raw[:4] != expected_magic:
        raise AssertionError(
            f"IWI header check failed for {iwi_path}: len={len(raw)}, magic={raw[:4]!r}, "
            f"expected={expected_magic!r} (min_header={expected_min_header})"
        )
    iwi_fmt = raw[4]
    width, height, depth = struct.unpack_from("<HHH", raw, 6)
    if width == 0 or height == 0 or depth == 0:
        raise AssertionError(f"IWI {iwi_path} has zero dimensions: {width}x{height}x{depth}")

    scratch_dir.mkdir(parents=True, exist_ok=True)
    decoded_png = scratch_dir / f"{iwi_path.stem}_decoded.png"
    _run_af_json(
        assetforge_exe,
        [
            "convert-iwi",
            "--input",
            str(iwi_path),
            "--output",
            str(decoded_png),
        ],
        f"decode IWI {iwi_path.name}",
    )
    if not decoded_png.is_file():
        raise AssertionError(f"Failed to decode IWI {iwi_path} to PNG")

    with Image.open(decoded_png) as img:
        arr_rgba = np.asarray(img.convert("RGBA"), dtype=np.float32)
        dec_w, dec_h = img.size

    rgb_std = float(arr_rgba[..., :3].std())
    alpha_std = float(arr_rgba[..., 3].std())
    std_val = max(rgb_std, alpha_std)
    mean_val = float(arr_rgba[..., :3].mean())
    max_val = float(arr_rgba.max())
    if std_val <= 1.0 or max_val <= 5.0:
        raise AssertionError(
            f"Decoded IWI {iwi_path.name} failed pixel variance check: "
            f"rgb_std={rgb_std:.3f}, alpha_std={alpha_std:.3f}, mean={mean_val:.3f}, max={max_val:.1f} "
            "(expected max(rgb_std, alpha_std) > 1.0, non-black)"
        )
    return {
        "file": iwi_path.name,
        "iwi_version": expected_version,
        "format_id": f"0x{iwi_fmt:02x}",
        "dimensions": [width, height, depth],
        "decoded_size": [dec_w, dec_h],
        "bytes": len(raw),
        "pixel_mean": round(mean_val, 3),
        "pixel_std": round(std_val, 3),
        "pixel_max": round(max_val, 1),
        "decoded_png": str(decoded_png),
    }


def _verify_zone_independently(
    unlinker_exe: Path,
    verify_exe: Path,
    ff_path: Path,
    iwd_path: Path | None,
    load_zones: list[Path],
    expected_game: str,
    scratch_dir: Path,
) -> dict[str, Any]:
    """Run both OAT Unlinker.exe --skip-obj and native af_zone_verify.exe --json independently."""
    unlink_out = scratch_dir / f"unlink_{ff_path.stem}"
    unlink_out.mkdir(parents=True, exist_ok=True)
    unlink_cmd = [str(unlinker_exe), "--skip-obj"]
    for lz in load_zones:
        unlink_cmd.extend(["-l", str(lz)])
    unlink_cmd.extend(["-o", str(unlink_out), str(ff_path)])

    unlink_proc = _run_cmd(unlink_cmd)
    unlink_text = (unlink_proc.stdout or "") + "\n" + (unlink_proc.stderr or "")
    if unlink_proc.returncode != 0:
        raise AssertionError(
            f"Unlinker.exe --skip-obj failed on {ff_path} (rc={unlink_proc.returncode}): "
            f"{unlink_text[:800]}"
        )
    expected_tag = f"({expected_game})"
    if expected_tag not in unlink_text:
        raise AssertionError(
            f"Unlinker.exe output on {ff_path} did not contain {expected_tag}: {unlink_text[:400]}"
        )

    verify_cmd = [str(verify_exe), str(ff_path), "--json"]
    if iwd_path is not None:
        verify_cmd.extend(["--iwd", str(iwd_path)])
    verify_proc = _run_cmd(verify_cmd)
    report = _parse_json(verify_proc, f"af_zone_verify ({ff_path.name})")
    if verify_proc.returncode != 0 or report.get("ok") is not True:
        raise AssertionError(
            f"af_zone_verify failed on {ff_path.name} (rc={verify_proc.returncode}): "
            f"errors={report.get('errors', [])}"
        )
    if report.get("game") != expected_game:
        raise AssertionError(
            f"af_zone_verify game mismatch on {ff_path.name}: got {report.get('game')!r}, expected {expected_game!r}"
        )
    if len(report.get("errors", [])) != 0:
        raise AssertionError(
            f"af_zone_verify reported non-zero errors on {ff_path.name}: {report['errors']}"
        )
    return report


def _stage_baked_images_to_raw(
    baked_receipt: dict[str, Any],
    raw_images_dir: Path,
    image_patch_entries: list[dict[str, Any]],
    iwd_entries: list[dict[str, Any]],
    seen_images: set[str],
) -> dict[str, str]:
    """Copy baked IWI files into raw/images/ and register image patches + IWD archive entries.

    Returns a dict mapping semantic ('color', 'normal', 'specular') -> image asset name.
    """
    raw_images_dir.mkdir(parents=True, exist_ok=True)
    by_sem: dict[str, str] = {}
    for img in baked_receipt.get("images", []):
        name = str(img["name"])
        sem = str(img["semantic"]).lower()
        src_iwi = Path(img["iwi_path"])
        dst_iwi = raw_images_dir / f"{name}.iwi"
        shutil.copy2(src_iwi, dst_iwi)
        if name not in seen_images:
            seen_images.add(name)
            image_patch_entries.append(
                {
                    "name": name,
                    "iwi_path": str(dst_iwi),
                    "semantic": sem,
                }
            )
            iwd_entries.append(
                {
                    "archive_path": f"images/{name}.iwi",
                    "source_path": str(dst_iwi),
                }
            )
        if sem not in by_sem:
            by_sem[sem] = name
    return by_sem


def _select_t4_stock_techset(unlinker_exe: Path, common_ff: Path, code_post_gfx_ff: Path) -> str:
    preferred = ("mc_l_sm_r0c0n0s0", "mc_l_sm_r0c0", "unlit")
    found: set[str] = set()
    for ff_path in (common_ff, code_post_gfx_ff):
        proc = _run_cmd([str(unlinker_exe), "--list", str(ff_path)])
        for line in (proc.stdout or "").splitlines():
            stripped = line.strip()
            if stripped.startswith("techniqueset,"):
                ts = stripped.split(",", 1)[1].strip()
                if ts:
                    found.add(ts)
    for cand in preferred:
        if cand in found:
            return cand
    return sorted(found)[0] if found else "mc_l_sm_r0c0n0s0"


def _build_4x4_camo_spritesheet(src_paths: list[Path], out_png: Path, cell_size: int = 256) -> Path:
    """Compose a 1024x1024 4x4 animated camo spritesheet from real Cold War camo PNGs."""
    loaded = [Image.open(p).convert("RGBA").resize((cell_size, cell_size), Image.Resampling.LANCZOS) for p in src_paths]
    if not loaded:
        raise ValueError("No camo textures provided for spritesheet generation")
    sheet_dim = cell_size * 4
    sheet = Image.new("RGBA", (sheet_dim, sheet_dim), (0, 0, 0, 255))
    for idx in range(16):
        row = idx // 4
        col = idx % 4
        base = loaded[idx % len(loaded)].copy()
        nxt = loaded[(idx + 1) % len(loaded)]
        blend_alpha = (idx % 4) * 0.18
        frame = Image.blend(base, nxt, blend_alpha)
        # Subtle cyclic UV roll and luminance pulse per frame so all 16 cells visibly animate.
        shift_x = (idx * (cell_size // 8)) % cell_size
        shift_y = (idx * (cell_size // 16)) % cell_size
        arr = np.roll(np.asarray(frame), shift=(shift_y, shift_x), axis=(0, 1))
        rolled = Image.fromarray(arr, mode="RGBA")
        bright = 0.88 + 0.24 * (0.5 + 0.5 * float(np.sin(idx * np.pi / 4.0)))
        rgb = ImageEnhance.Brightness(rolled.convert("RGB")).enhance(bright)
        rolled.paste(rgb)
        sheet.paste(rolled, (col * cell_size, row * cell_size))
    out_png.parent.mkdir(parents=True, exist_ok=True)
    sheet.save(out_png)
    return out_png


def _compose_labeled_contact_sheet(
    title: str,
    panels: list[tuple[str, Path]],
    out_png: Path,
    tile_size: int = 384,
) -> Path:
    """Compose a clean multi-panel PNG contact sheet with dark header banners for visual QA."""
    pad = 16
    header_h = 44
    label_h = 26
    cols = len(panels)
    width = pad + cols * (tile_size + pad)
    height = header_h + pad + label_h + tile_size + pad
    canvas = Image.new("RGB", (width, height), (20, 24, 31))
    draw = ImageDraw.Draw(canvas)
    draw.rectangle([0, 0, width, header_h], fill=(30, 38, 52))
    draw.text((pad, 14), title, fill=(235, 242, 255))

    for idx, (label, img_path) in enumerate(panels):
        x0 = pad + idx * (tile_size + pad)
        y_label = header_h + pad
        y_img = y_label + label_h
        draw.rectangle([x0, y_label, x0 + tile_size, y_img - 2], fill=(40, 49, 64))
        draw.text((x0 + 8, y_label + 6), label, fill=(210, 224, 245))
        with Image.open(img_path) as im:
            resized = im.convert("RGB").resize((tile_size, tile_size), Image.Resampling.LANCZOS)
            canvas.paste(resized, (x0, y_img))
        draw.rectangle([x0, y_img, x0 + tile_size - 1, y_img + tile_size - 1], outline=(76, 94, 122))

    out_png.parent.mkdir(parents=True, exist_ok=True)
    canvas.save(out_png)
    return out_png


# ============================================================================
# Scenario 1: Cold War Firearm (AK-47) + Articulated XAnims + Full PBR + Audio -> T5
# ============================================================================

def run_scenario_1(ctx: dict[str, Any]) -> dict[str, Any]:
    t0 = time.perf_counter()
    af: Path = ctx["assetforge"]
    verify_exe: Path = ctx["verify_exe"]
    linker_exe: Path = ctx["linker_exe"]
    unlinker_exe: Path = ctx["unlinker_exe"]
    cw_dir: Path = ctx["cw_assets_dir"]
    t5_code_post_gfx: Path = ctx["t5_code_post_gfx"]
    t5_common_zombie: Path = ctx["t5_common_zombie"]
    qa_dir: Path = ctx["qa_visuals_dir"]

    job_dir: Path = ctx["out_dir"] / "s1_cw_weapon_t5"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "model_export").mkdir(parents=True, exist_ok=True)
    (raw_dir / "xanim").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)
    (raw_dir / "weapons").mkdir(parents=True, exist_ok=True)
    (raw_dir / "soundaliases").mkdir(parents=True, exist_ok=True)

    wpn_root = cw_dir / "weapons" / "pmr360_bocw_weapons"
    ak_model_dir = wpn_root / "model_export" / "t9_wpn_ports" / "t9_ak47"
    ak_anim_dir = wpn_root / "xanim_export" / "t9_wpn_ports" / "t9_ak47"
    ak_img_dir = ak_model_dir / "images"
    ak_gdt = wpn_root / "source_data" / "t9_weapons" / "wpn_t9_ar_ak47.gdt"
    ak_audio_dir = wpn_root / "sound_assets" / "t9_weapons" / "t9_ak47"

    vm_src = ak_model_dir / "wpn_t9_ak47_view.xmodel_bin"
    wm_src = ak_model_dir / "wpn_t9_ak47_world.xmodel_bin"
    for req in (vm_src, wm_src, ak_gdt):
        if not req.is_file():
            raise FileNotFoundError(f"Scenario 1 missing real-world input: {req}")

    # 1. Inspect real CW GDT and viewmodel read-only.
    gdt_info = _run_af_json(af, ["inspect", str(ak_gdt)], "S1 inspect GDT")
    vm_inspect = _run_af_json(af, ["inspect", str(vm_src)], "S1 inspect viewmodel")

    # 2. Port articulated viewmodel and worldmodel (preserving articulated bones, stripping off-camera swaps).
    vm_glb = raw_dir / "model_export" / "af_s1_ak47_vm_lod0.glb"
    wm_glb = raw_dir / "model_export" / "af_s1_ak47_wm_lod0.glb"
    vm_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(vm_src),
            "--output", str(vm_glb),
            "--target", "t5",
            "--rig-profile", "articulated-weapon",
            "--name", "af_s1_ak47_vm",
        ],
        "S1 port-model viewmodel",
    )
    wm_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(wm_src),
            "--output", str(wm_glb),
            "--target", "t5",
            "--rig-profile", "articulated-weapon",
            "--name", "af_s1_ak47_wm",
        ],
        "S1 port-model worldmodel",
    )
    if vm_rec["final_bones"] < 5 or vm_rec["final_bones"] > 128:
        raise AssertionError(f"S1 viewmodel bone count out of articulated range: {vm_rec['final_bones']}")
    if vm_rec["final_verts"] >= vm_rec["original_verts"]:
        raise AssertionError(
            f"S1 expected off-camera swap stripping to reduce verts "
            f"(orig={vm_rec['original_verts']}, final={vm_rec['final_verts']})"
        )

    # 3. Port real CW XAnims to T5 v19 compiled binary xanim.
    anim_specs = [
        ("af_s1_ak47_idle", ak_anim_dir / "vm_t9_ak47_idle.xanim_bin", True),
        ("af_s1_ak47_fire", ak_anim_dir / "vm_t9_ak47_fire.xanim_bin", False),
        ("af_s1_ak47_reload", ak_anim_dir / "vm_t9_ak47_reload.xanim_bin", False),
    ]
    ported_anims: list[dict[str, Any]] = []
    for anim_name, anim_src, looped in anim_specs:
        anim_dst = raw_dir / "xanim" / anim_name
        cmd = [
            "port-anim",
            "--input", str(anim_src),
            "--output", str(anim_dst),
            "--target", "t5",
            "--format", "compiled",
            "--name", anim_name,
            "--viewmodel-ik",
            "--skeleton", str(vm_src),
        ]
        if looped:
            cmd.append("--looped")
        rec = _run_af_json(af, cmd, f"S1 port-anim {anim_name}")
        if rec.get("compiled_version") != 19:
            raise AssertionError(f"S1 expected T5 v19 xanim for {anim_name}, got {rec.get('compiled_version')}")
        ported_anims.append(rec)

    # 4. Bake real Cold War PBR texture sets -> native T5 IWI v13 + QA contact sheet PNG.
    bake_work = job_dir / "baked_pbr"
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    seen_images: set[str] = set()

    receiver_json = _write_pbr_input_json(
        bake_work / "s1_ak47_receiver_input.json",
        name="s1_ak47_receiver",
        mat_class="weapon_hero",
        albedo=ak_img_dir / "i_wpn_t9_ar_damage_receiver_v2_c.png",
        normal=ak_img_dir / "i_wpn_t9_ar_damage_receiver_v2_n.png",
        roughness=ak_img_dir / "i_wpn_t9_ar_damage_receiver_v2_s.png",
        metallic=ak_img_dir / "i_wpn_t9_ar_damage_receiver_v2_m.png",
        ao=ak_img_dir / "i_wpn_t9_ar_damage_receiver_v2_o.png",
    )
    receiver_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(receiver_json),
            "--output", str(bake_work / "receiver"),
            "--target", "t5",
            "--class", "weapon_hero",
            "--name", "s1_ak47_receiver",
            "--max-size", "1024",
        ],
        "S1 bake-material receiver",
    )
    receiver_maps = _stage_baked_images_to_raw(
        receiver_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )
    s1_qa_sheet = qa_dir / "s1_pbr_contact_sheet.png"
    qa_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path(receiver_bake["contact_sheet_path"]), s1_qa_sheet)

    handguard_json = _write_pbr_input_json(
        bake_work / "s1_ak47_handguard_input.json",
        name="s1_ak47_handguard",
        mat_class="lit_opaque",
        albedo=ak_img_dir / "i_wpn_t9_ar_damage_handguard_c.png",
        normal=ak_img_dir / "i_wpn_t9_ar_damage_handguard_n.png",
        roughness=ak_img_dir / "i_wpn_t9_ar_damage_handguard_g.png",
        metallic=ak_img_dir / "i_wpn_t9_ar_damage_handguard_m.png",
        ao=ak_img_dir / "i_wpn_t9_ar_damage_handguard_o.png",
    )
    handguard_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(handguard_json),
            "--output", str(bake_work / "handguard"),
            "--target", "t5",
            "--class", "lit_opaque",
            "--name", "s1_ak47_handguard",
            "--max-size", "1024",
            "--no-contact-sheet",
        ],
        "S1 bake-material handguard",
    )
    handguard_maps = _stage_baked_images_to_raw(
        handguard_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )

    # 5. Emit T5 OAT material JSONs matching every surface material on the ported AK-47 GLBs.
    all_mats: list[str] = []
    for glb in (vm_glb, wm_glb):
        for m in _extract_glb_material_names(glb):
            if m not in all_mats:
                all_mats.append(m)
    for idx, mat_name in enumerate(all_mats):
        use_hero = idx == 0 or "receiver" in mat_name.lower()
        maps = receiver_maps if use_hero else handguard_maps
        preset_key = "weapon_hero" if use_hero else "lit_opaque"
        mat_obj = _build_material_json_from_preset(
            target="t5",
            preset_key=preset_key,
            mat_name=mat_name,
            color_map=maps["color"],
            normal_map=maps["normal"],
            spec_map=maps["specular"],
            reflection_ao_map="~$white-rgbl",
            detail_map="weapon_camo_neutral",
        )
        mat_path = raw_dir / "materials" / f"{mat_name}.json"
        mat_path.parent.mkdir(parents=True, exist_ok=True)
        mat_path.write_text(json.dumps(mat_obj, indent=2) + "\n", encoding="utf-8")

    # 6. Transcode real AK-47 audio via port-audio (FFmpeg -> 16-bit PCM WAV + T5 SoundAlias CSV).
    audio_stage = job_dir / "audio_in"
    audio_stage.mkdir(parents=True, exist_ok=True)
    for wav_name in ("wpn_ar_damage_start.wav", "wpn_ar_damage_loop.wav", "wpn_ar_damage_stop.wav"):
        src_wav = ak_audio_dir / wav_name
        if src_wav.is_file():
            shutil.copy2(src_wav, audio_stage / wav_name)
    audio_out = job_dir / "audio_out"
    audio_rec = _run_af_json(
        af,
        [
            "port-audio",
            "--input", str(audio_stage),
            "--output", str(audio_out),
            "--target", "t5",
            "--format", "wav",
            "--prefix", "wpn_s1_ak47",
        ],
        "S1 port-audio",
    )
    sa_src = Path(audio_rec["soundalias_csv_path"])
    sa_rel = "soundaliases/s1_ak47_t5.csv"
    shutil.copy2(sa_src, raw_dir / sa_rel)
    for tr in audio_rec.get("receipts", []):
        wav_out = Path(tr["output_path"])
        iwd_entries.append(
            {
                "archive_path": f"sound/weapons/s1_ak47/{wav_out.name}",
                "source_path": str(wav_out),
            }
        )

    # 7. Emit T5 WeaponDef referencing our ported viewmodel, worldmodel, and T5 v19 XAnims.
    wpn_name = "af_s1_ak47_zm"
    wpn_text = _build_weaponfile_from_template(
        target="t5",
        template_key="assault_rifle",
        overrides={
            "displayName": "CW AK-47 (ASSETFORGE S1)",
            "gunModel": "af_s1_ak47_vm",
            "worldModel": "af_s1_ak47_wm",
            "handModel": "viewhands_usmc",
            "idleAnim": "af_s1_ak47_idle",
            "fireAnim": "af_s1_ak47_fire",
            "lastShotAnim": "af_s1_ak47_fire",
            "adsFireAnim": "af_s1_ak47_fire",
            "adsLastShotAnim": "af_s1_ak47_fire",
            "reloadAnim": "af_s1_ak47_reload",
            "reloadEmptyAnim": "af_s1_ak47_reload",
        },
    )
    (raw_dir / "weapons" / wpn_name).write_text(wpn_text, encoding="utf-8")

    # 8. Build mod_s1.ff + mod_s1_weapons.ff + iw_s1.iwd + lmse.json via `assetforge.exe build-pack`.
    zone_name = "mod_s1"
    iwd_path = job_dir / "iw_s1.iwd"
    lmse_path = job_dir / "lmse.json"
    spec = {
        "stage": {
            "zone_name": zone_name,
            "target": "t5",
            "use_default_stock_ignore": True,
            "stock_ignore_entries": [
                {"kind": "xmodel", "name": "viewhands_usmc"},
                {"kind": "image", "name": "$white"},
            ],
            "rawfiles": [sa_rel],
            "materials": all_mats,
            "images": list(seen_images),
            "xanims": [a[0] for a in anim_specs],
            "weapons": [wpn_name],
            "xmodels": [
                {
                    "name": "af_s1_ak47_vm",
                    "lods": [{"distance": 4000.0, "file": "model_export/af_s1_ak47_vm_lod0.glb"}],
                    "model_type": "animated",
                    "root_bone_name": "j_gun",
                    "flags": 0,
                },
                {
                    "name": "af_s1_ak47_wm",
                    "lods": [{"distance": 4000.0, "file": "model_export/af_s1_ak47_wm_lod0.glb"}],
                    "model_type": "animated",
                    "root_bone_name": "j_gun",
                    "flags": 0,
                },
            ],
        },
        "image_patches": image_patch_entries,
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": iwd_path.name,
        "lmse": {
            "name": "af_s1_cw_ak47",
            "version": "1.0.0",
            "min_lmse_version": "2.0.0",
            "pool_requests": {"xmodel": 4096, "material": 4096, "xanim": 8192},
            "autoload_scripts": [],
            "plugins": [],
        },
        "max_model_bones": max(vm_rec["final_bones"], wm_rec["final_bones"]),
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    build_rec = _run_af_json(
        af,
        [
            "build-pack",
            "--spec", str(spec_path),
            "--out-dir", str(job_dir),
            "--load-zone", str(t5_code_post_gfx),
            "--load-zone", str(t5_common_zombie),
            "--linker", str(linker_exe),
            "--unlinker", str(unlinker_exe),
            "--zone-verify", str(verify_exe),
            "--iwd-out", str(iwd_path),
            "--lmse-manifest", str(lmse_path),
        ],
        "S1 build-pack",
    )

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    wpn_ff_path = job_dir / "zone_out" / f"{zone_name}_weapons" / f"{zone_name}_weapons.ff"
    for p in (ff_path, wpn_ff_path, iwd_path, lmse_path):
        if not p.is_file():
            raise AssertionError(f"S1 missing expected output artifact: {p}")

    # 9. Independent Unlinker.exe + af_zone_verify.exe verification on BOTH FastFiles.
    main_verify = _verify_zone_independently(
        unlinker_exe,
        verify_exe,
        ff_path,
        iwd_path,
        [t5_code_post_gfx, t5_common_zombie],
        "T5",
        job_dir / "independent_verify",
    )
    wpn_verify = _verify_zone_independently(
        unlinker_exe,
        verify_exe,
        wpn_ff_path,
        None,
        [t5_code_post_gfx, t5_common_zombie, ff_path],
        "T5",
        job_dir / "independent_verify_weapons",
    )

    xmodels_by_name = {m["name"]: m for m in main_verify.get("xmodels", [])}
    for xm_name in ("af_s1_ak47_vm", "af_s1_ak47_wm"):
        xm = xmodels_by_name.get(xm_name)
        if not xm or xm.get("has_highmip_bounds") is not True:
            raise AssertionError(f"S1 XModel {xm_name} missing non-NULL highMipBounds: {xm}")
        if int(xm.get("num_bones", 999)) > 128:
            raise AssertionError(f"S1 XModel {xm_name} exceeds 128 bones: {xm}")
    if int(wpn_verify.get("asset_counts", {}).get("weapons", 0)) < 1:
        raise AssertionError(f"S1 companion weapon zone has 0 weapons: {wpn_verify.get('asset_counts')}")

    # 10. Decoded IWI v13 pixel checks (std > 1.0, non-black).
    pixel_checks = [
        _decode_and_check_iwi(af, raw_dir / "images" / f"{receiver_maps[k]}.iwi", job_dir / "iwi_decode", 13, 48)
        for k in ("color", "normal", "specular")
    ]

    return {
        "scenario": "s1_cw_weapon_t5",
        "status": "passed",
        "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        "source_gdt_entries": gdt_info.get("entry_count"),
        "source_viewmodel_bones": vm_inspect.get("bone_count"),
        "viewmodel_bones": [vm_rec["original_bones"], vm_rec["final_bones"]],
        "viewmodel_verts": [vm_rec["original_verts"], vm_rec["final_verts"]],
        "xanims_compiled_v19": len(ported_anims),
        "audio_transcoded": audio_rec.get("transcoded_count"),
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "weapons_ff_path": str(wpn_ff_path),
        "weapons_ff_bytes": wpn_ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "lmse_path": str(lmse_path),
        "qa_visual": str(s1_qa_sheet),
        "main_asset_counts": main_verify.get("asset_counts", {}),
        "weapon_asset_counts": wpn_verify.get("asset_counts", {}),
        "highmip_patched": build_rec.get("highmip_patch", {}).get("patched_count"),
        "gfx_images_patched": build_rec.get("gfx_image_patch", {}).get("patched_count"),
        "iwi_pixel_checks": pixel_checks,
    }


# ============================================================================
# Scenario 2: High-Bone Boss Enemy (>128 Bones) + Blender Decimation -> T5
# ============================================================================

def run_scenario_2(ctx: dict[str, Any]) -> dict[str, Any]:
    t0 = time.perf_counter()
    af: Path = ctx["assetforge"]
    verify_exe: Path = ctx["verify_exe"]
    linker_exe: Path = ctx["linker_exe"]
    unlinker_exe: Path = ctx["unlinker_exe"]
    cw_dir: Path = ctx["cw_assets_dir"]
    t5_code_post_gfx: Path = ctx["t5_code_post_gfx"]
    t5_common_zombie: Path = ctx["t5_common_zombie"]
    blender_exe: Path | None = ctx["blender_exe"]
    qa_dir: Path = ctx["qa_visuals_dir"]

    if blender_exe is None or not blender_exe.is_file():
        raise RuntimeError("Scenario 2 requires Blender (--blender or AF_BLENDER_EXE)")

    job_dir: Path = ctx["out_dir"] / "s2_boss_enemy_t5"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "model_export").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)

    mangler_dir = cw_dir / "enemies" / "cw_specials_elites" / "mangler" / "c_t9_zmb_raz_mangler_main_fb"
    src_model = mangler_dir / "c_t9_zmb_raz_mangler_main_fb_LOD0.semodel"
    if not src_model.is_file():
        raise FileNotFoundError(f"Scenario 2 missing Mangler model: {src_model}")

    # 1. Inspect source boss enemy and assert src_bones > 128.
    insp = _run_af_json(af, ["inspect", str(src_model)], "S2 inspect mangler")
    src_bones = int(insp["bone_count"])
    if src_bones <= 128:
        raise AssertionError(f"S2 requires source enemy with >128 bones, got {src_bones}")

    # 2. Port via FK LBS + <=128-bone collapse + exact T5 bind-pose rebinding + headless Blender COLLAPSE decimation.
    mangler_glb = raw_dir / "model_export" / "af_s2_mangler_lod0.glb"
    port_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(src_model),
            "--output", str(mangler_glb),
            "--target", "t5",
            "--rig-profile", "humanoid",
            "--bonemap-preset", "t9_to_t5_humanoid",
            "--blender-decimate",
            "--decimate-target", "9200",
            "--name", "af_s2_mangler",
        ],
        "S2 port-model mangler (Blender decimate)",
        extra_env={"AF_BLENDER_EXE": str(blender_exe)},
    )
    if port_rec["final_bones"] > 128:
        raise AssertionError(f"S2 Mangler bone count still > 128: {port_rec['final_bones']}")
    if port_rec.get("decimated") is not True or port_rec["final_tris"] >= port_rec["original_tris"]:
        raise AssertionError(
            f"S2 Blender decimation failed to reduce triangles "
            f"(orig={port_rec['original_tris']}, final={port_rec['final_tris']}, decimated={port_rec.get('decimated')})"
        )

    # 3. Bake real Mangler PBR texture sets -> native T5 IWI v13.
    bake_work = job_dir / "baked_pbr"
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    seen_images: set[str] = set()

    img_root = mangler_dir / "_images"
    armor_dir = img_root / "mtl_c_t9_zmb_raz_mangler_backpack"
    flesh_dir = img_root / "mtl_c_t9_zmb_raz_mangler_flesh"

    armor_json = _write_pbr_input_json(
        bake_work / "s2_mangler_armor_input.json",
        name="s2_mangler_armor",
        mat_class="lit_opaque",
        albedo=armor_dir / "i_c_t9_zmb_raz_mangler_backpack_c.png",
        normal=armor_dir / "i_c_t9_zmb_raz_mangler_backpack_n.png",
        roughness=armor_dir / "i_c_t9_zmb_raz_mangler_backpack_g.png",
        ao=armor_dir / "i_c_t9_zmb_raz_mangler_backpack_o.png",
    )
    armor_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(armor_json),
            "--output", str(bake_work / "armor"),
            "--target", "t5",
            "--class", "lit_opaque",
            "--name", "s2_mangler_armor",
            "--max-size", "1024",
        ],
        "S2 bake-material armor",
    )
    armor_maps = _stage_baked_images_to_raw(
        armor_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )
    s2_qa_sheet = qa_dir / "s2_mangler_pbr_contact_sheet.png"
    qa_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path(armor_bake["contact_sheet_path"]), s2_qa_sheet)

    flesh_json = _write_pbr_input_json(
        bake_work / "s2_mangler_flesh_input.json",
        name="s2_mangler_flesh",
        mat_class="lit_opaque",
        albedo=flesh_dir / "i_c_t9_zmb_raz_mangler_flesh_c.png",
        normal=flesh_dir / "i_c_t9_zmb_raz_mangler_flesh_n.png",
        roughness=flesh_dir / "i_c_t9_zmb_raz_mangler_flesh_g.png",
        ao=flesh_dir / "i_c_t9_zmb_raz_mangler_flesh_o.png",
    )
    flesh_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(flesh_json),
            "--output", str(bake_work / "flesh"),
            "--target", "t5",
            "--class", "lit_opaque",
            "--name", "s2_mangler_flesh",
            "--max-size", "1024",
            "--no-contact-sheet",
        ],
        "S2 bake-material flesh",
    )
    flesh_maps = _stage_baked_images_to_raw(
        flesh_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )

    # 4. Emit T5 OAT material JSONs matching every material in the decimated Mangler GLB.
    glb_mats = _extract_glb_material_names(mangler_glb)
    for mat_name in glb_mats:
        lower = mat_name.lower()
        maps = flesh_maps if ("flesh" in lower or "head" in lower or "mouth" in lower) else armor_maps
        mat_obj = _build_material_json_from_preset(
            target="t5",
            preset_key="lit_opaque",
            mat_name=mat_name,
            color_map=maps["color"],
            normal_map=maps["normal"],
            spec_map=maps["specular"],
        )
        mat_path = raw_dir / "materials" / f"{mat_name}.json"
        mat_path.parent.mkdir(parents=True, exist_ok=True)
        mat_path.write_text(json.dumps(mat_obj, indent=2) + "\n", encoding="utf-8")

    # 5. Build mod_s2.ff + iw_s2.iwd via `assetforge.exe build-pack`.
    zone_name = "mod_s2"
    iwd_path = job_dir / "iw_s2.iwd"
    spec = {
        "stage": {
            "zone_name": zone_name,
            "target": "t5",
            "use_default_stock_ignore": True,
            "materials": glb_mats,
            "images": list(seen_images),
            "xmodels": [
                {
                    "name": "af_s2_mangler",
                    "lods": [{"distance": 4000.0, "file": "model_export/af_s2_mangler_lod0.glb"}],
                    "model_type": "animated",
                    "root_bone_name": "tag_origin",
                    "flags": 0,
                }
            ],
            "part_classification": [
                {"bone_name": "j_head", "hitloc": "head"},
                {"bone_name": "j_spine4", "hitloc": "torso_upper"},
                {"bone_name": "j_spinelower", "hitloc": "torso_lower"},
                {"bone_name": "j_shoulder_le", "hitloc": "left_arm_upper"},
                {"bone_name": "j_shoulder_ri", "hitloc": "right_arm_upper"},
                {"bone_name": "j_hip_le", "hitloc": "left_leg_upper"},
                {"bone_name": "j_hip_ri", "hitloc": "right_leg_upper"},
            ],
        },
        "image_patches": image_patch_entries,
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": iwd_path.name,
        "max_model_bones": port_rec["final_bones"],
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    build_rec = _run_af_json(
        af,
        [
            "build-pack",
            "--spec", str(spec_path),
            "--out-dir", str(job_dir),
            "--load-zone", str(t5_code_post_gfx),
            "--load-zone", str(t5_common_zombie),
            "--linker", str(linker_exe),
            "--unlinker", str(unlinker_exe),
            "--zone-verify", str(verify_exe),
            "--iwd-out", str(iwd_path),
        ],
        "S2 build-pack",
    )

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    verify_rep = _verify_zone_independently(
        unlinker_exe,
        verify_exe,
        ff_path,
        iwd_path,
        [t5_code_post_gfx, t5_common_zombie],
        "T5",
        job_dir / "independent_verify",
    )
    xmodels = {m["name"]: m for m in verify_rep.get("xmodels", [])}
    xm = xmodels.get("af_s2_mangler")
    if not xm or int(xm.get("num_bones", 999)) > 128 or xm.get("has_highmip_bounds") is not True:
        raise AssertionError(f"S2 Mangler XModel verification failed: {xm}")

    pixel_checks = [
        _decode_and_check_iwi(af, raw_dir / "images" / f"{armor_maps[k]}.iwi", job_dir / "iwi_decode", 13, 48)
        for k in ("color", "normal", "specular")
    ]

    return {
        "scenario": "s2_boss_enemy_t5",
        "status": "passed",
        "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        "src_bones": src_bones,
        "final_bones": port_rec["final_bones"],
        "verified_ff_bones": xm.get("num_bones"),
        "verts": [port_rec["original_verts"], port_rec["final_verts"]],
        "tris": [port_rec["original_tris"], port_rec["final_tris"]],
        "blender_decimated": port_rec.get("decimated"),
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "qa_visual": str(s2_qa_sheet),
        "asset_counts": verify_rep.get("asset_counts", {}),
        "highmip_patched": build_rec.get("highmip_patch", {}).get("patched_count"),
        "iwi_pixel_checks": pixel_checks,
    }


# ============================================================================
# Scenario 3: Quadruped Enemy (Plaguehound) -> T5 Pack
# ============================================================================

def run_scenario_3(ctx: dict[str, Any]) -> dict[str, Any]:
    t0 = time.perf_counter()
    af: Path = ctx["assetforge"]
    verify_exe: Path = ctx["verify_exe"]
    linker_exe: Path = ctx["linker_exe"]
    unlinker_exe: Path = ctx["unlinker_exe"]
    cw_dir: Path = ctx["cw_assets_dir"]
    t5_code_post_gfx: Path = ctx["t5_code_post_gfx"]
    t5_common_zombie: Path = ctx["t5_common_zombie"]

    job_dir: Path = ctx["out_dir"] / "s3_quadruped_t5"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "model_export").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)

    hound_dir = cw_dir / "enemies" / "cw_specials_elites" / "plaguehound" / "c_t9_zmb_hellhound"
    src_model = hound_dir / "c_t9_zmb_hellhound_LOD0.semodel"
    if not src_model.is_file():
        raise FileNotFoundError(f"Scenario 3 missing Plaguehound model: {src_model}")

    # 1. Port quadruped onto T5 hellhound/quadruped skeleton.
    hound_glb = raw_dir / "model_export" / "af_s3_plaguehound_lod0.glb"
    port_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(src_model),
            "--output", str(hound_glb),
            "--target", "t5",
            "--rig-profile", "quadruped",
            "--bonemap-preset", "t9_to_t5_quadruped",
            "--name", "af_s3_plaguehound",
        ],
        "S3 port-model plaguehound",
    )
    if port_rec["final_bones"] > 128:
        raise AssertionError(f"S3 Plaguehound exceeds 128 bones: {port_rec['final_bones']}")

    # 2. Bake real Plaguehound PBR texture sets -> native T5 IWI v13.
    bake_work = job_dir / "baked_pbr"
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    seen_images: set[str] = set()

    body_dir = hound_dir / "_images" / "mtl_c_t9_hellhound_body"
    leg_dir = hound_dir / "_images" / "mtl_c_t9_hellhound_front_leg_l"

    body_json = _write_pbr_input_json(
        bake_work / "s3_hound_body_input.json",
        name="s3_hound_body",
        mat_class="lit_opaque",
        albedo=body_dir / "i_c_t9_hellhound_body_c.png",
        normal=body_dir / "i_c_t9_hellhound_body_n.png",
        roughness=body_dir / "i_c_t9_hellhound_body_g.png",
        ao=body_dir / "i_c_t9_hellhound_body_o.png",
        emissive=body_dir / "i_c_t9_hellhound_body_e.png",
    )
    body_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(body_json),
            "--output", str(bake_work / "body"),
            "--target", "t5",
            "--class", "lit_opaque",
            "--name", "s3_hound_body",
            "--max-size", "1024",
            "--no-contact-sheet",
        ],
        "S3 bake-material body",
    )
    body_maps = _stage_baked_images_to_raw(
        body_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )

    leg_json = _write_pbr_input_json(
        bake_work / "s3_hound_leg_input.json",
        name="s3_hound_leg",
        mat_class="lit_opaque",
        albedo=leg_dir / "i_c_t9_hellhound_front_leg_l_c.png",
        normal=leg_dir / "i_c_t9_hellhound_front_leg_l_n.png",
        roughness=leg_dir / "i_c_t9_hellhound_front_leg_l_g.png",
        ao=leg_dir / "i_c_t9_hellhound_front_leg_l_o.png",
    )
    leg_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(leg_json),
            "--output", str(bake_work / "leg"),
            "--target", "t5",
            "--class", "lit_opaque",
            "--name", "s3_hound_leg",
            "--max-size", "1024",
            "--no-contact-sheet",
        ],
        "S3 bake-material leg",
    )
    leg_maps = _stage_baked_images_to_raw(
        leg_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )

    glb_mats = _extract_glb_material_names(hound_glb)
    for mat_name in glb_mats:
        maps = leg_maps if "leg" in mat_name.lower() else body_maps
        mat_obj = _build_material_json_from_preset(
            target="t5",
            preset_key="lit_opaque",
            mat_name=mat_name,
            color_map=maps["color"],
            normal_map=maps["normal"],
            spec_map=maps["specular"],
        )
        mat_path = raw_dir / "materials" / f"{mat_name}.json"
        mat_path.parent.mkdir(parents=True, exist_ok=True)
        mat_path.write_text(json.dumps(mat_obj, indent=2) + "\n", encoding="utf-8")

    # 3. Build mod_s3.ff + iw_s3.iwd via `assetforge.exe build-pack`.
    zone_name = "mod_s3"
    iwd_path = job_dir / "iw_s3.iwd"
    spec = {
        "stage": {
            "zone_name": zone_name,
            "target": "t5",
            "use_default_stock_ignore": True,
            "materials": glb_mats,
            "images": list(seen_images),
            "xmodels": [
                {
                    "name": "af_s3_plaguehound",
                    "lods": [{"distance": 4000.0, "file": "model_export/af_s3_plaguehound_lod0.glb"}],
                    "model_type": "animated",
                    "root_bone_name": "tag_origin",
                    "flags": 0,
                }
            ],
        },
        "image_patches": image_patch_entries,
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": iwd_path.name,
        "max_model_bones": port_rec["final_bones"],
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    build_rec = _run_af_json(
        af,
        [
            "build-pack",
            "--spec", str(spec_path),
            "--out-dir", str(job_dir),
            "--load-zone", str(t5_code_post_gfx),
            "--load-zone", str(t5_common_zombie),
            "--linker", str(linker_exe),
            "--unlinker", str(unlinker_exe),
            "--zone-verify", str(verify_exe),
            "--iwd-out", str(iwd_path),
        ],
        "S3 build-pack",
    )

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    verify_rep = _verify_zone_independently(
        unlinker_exe,
        verify_exe,
        ff_path,
        iwd_path,
        [t5_code_post_gfx, t5_common_zombie],
        "T5",
        job_dir / "independent_verify",
    )
    xmodels = {m["name"]: m for m in verify_rep.get("xmodels", [])}
    xm = xmodels.get("af_s3_plaguehound")
    if not xm or xm.get("has_highmip_bounds") is not True or int(xm.get("num_bones", 999)) > 128:
        raise AssertionError(f"S3 Plaguehound XModel verification failed: {xm}")

    pixel_checks = [
        _decode_and_check_iwi(af, raw_dir / "images" / f"{body_maps[k]}.iwi", job_dir / "iwi_decode", 13, 48)
        for k in ("color", "normal", "specular")
    ]

    return {
        "scenario": "s3_quadruped_t5",
        "status": "passed",
        "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        "bones": [port_rec["original_bones"], port_rec["final_bones"]],
        "matched_target_bones": (port_rec.get("retarget_report") or {}).get("matched_target_bones"),
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "asset_counts": verify_rep.get("asset_counts", {}),
        "highmip_patched": build_rec.get("highmip_patch", {}).get("patched_count"),
        "iwi_pixel_checks": pixel_checks,
    }


# ============================================================================
# Scenario 4: Modern Model + PBR + IWI v6 + Audio + WeaponDef -> T4 World at War
# ============================================================================

def run_scenario_4(ctx: dict[str, Any]) -> dict[str, Any]:
    t0 = time.perf_counter()
    af: Path = ctx["assetforge"]
    verify_exe: Path = ctx["verify_exe"]
    linker_exe: Path = ctx["linker_exe"]
    unlinker_exe: Path = ctx["unlinker_exe"]
    cw_dir: Path = ctx["cw_assets_dir"]
    t4_code_post_gfx: Path = ctx["t4_code_post_gfx"]
    t4_common: Path = ctx["t4_common"]
    qa_dir: Path = ctx["qa_visuals_dir"]

    job_dir: Path = ctx["out_dir"] / "s4_modern_t4_waw"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "model_export").mkdir(parents=True, exist_ok=True)
    (raw_dir / "xanim").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)
    (raw_dir / "weapons").mkdir(parents=True, exist_ok=True)
    (raw_dir / "soundaliases").mkdir(parents=True, exist_ok=True)

    wpn_root = cw_dir / "weapons" / "pmr360_bocw_weapons"
    pistol_model_src = wpn_root / "model_export" / "t9_wpn_ports" / "t9_1911" / "wpn_t9_1911_view.XMODEL_BIN"
    pistol_anim_src = wpn_root / "xanim_export" / "t9_wpn_ports" / "t9_1911" / "vm_t9_1911_fire.xanim_bin"
    pistol_img_dir = wpn_root / "model_export" / "t9_wpn_ports" / "t9_1911" / "attachments" / "compensator" / "images"
    pistol_audio_dir = wpn_root / "sound_assets" / "t9_weapons" / "t9_1911"

    for req in (pistol_model_src, pistol_anim_src):
        if not req.is_file():
            raise FileNotFoundError(f"Scenario 4 missing real-world input: {req}")

    # 1. Convert modern CW model into BOTH T4 .xmodel_export v6 AND .glb via assetforge.exe.
    t4_xmodel_export = raw_dir / "model_export" / "af_s4_1911_vm.xmodel_export"
    t4_glb = raw_dir / "model_export" / "af_s4_1911_vm.glb"
    xme_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(pistol_model_src),
            "--output", str(t4_xmodel_export),
            "--target", "t4",
            "--rig-profile", "articulated-weapon",
            "--format", "xmodel_export",
            "--name", "af_s4_1911_vm",
        ],
        "S4 port-model T4 xmodel_export v6",
    )
    glb_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(pistol_model_src),
            "--output", str(t4_glb),
            "--target", "t4",
            "--rig-profile", "articulated-weapon",
            "--format", "glb",
            "--name", "af_s4_1911_vm",
        ],
        "S4 port-model T4 glb",
    )
    xme_head = t4_xmodel_export.read_text(encoding="utf-8", errors="replace")[:128]
    if "MODEL" not in xme_head or "VERSION 6" not in xme_head:
        raise AssertionError(f"S4 T4 .xmodel_export missing MODEL/VERSION 6 header: {xme_head!r}")
    xme_inspect = _run_af_json(af, ["inspect", str(t4_xmodel_export)], "S4 inspect T4 xmodel_export v6")
    if not xme_inspect.get("validation_ok") or int(xme_inspect.get("bone_count", 999)) > 128:
        raise AssertionError(f"S4 T4 .xmodel_export inspect check failed: {xme_inspect}")

    # 2. Convert real CW XAnim into BOTH T4 v17 .xanim_export AND T4 v17 compiled binary xanim.
    t4_xanim_export = job_dir / "af_s4_1911_fire.xanim_export"
    t4_xanim_bin = raw_dir / "xanim" / "af_s4_1911_fire"
    _run_af_json(
        af,
        [
            "port-anim",
            "--input", str(pistol_anim_src),
            "--output", str(t4_xanim_export),
            "--target", "t4",
            "--format", "xanim_export",
            "--name", "af_s4_1911_fire",
        ],
        "S4 port-anim T4 xanim_export",
    )
    xanim_bin_rec = _run_af_json(
        af,
        [
            "port-anim",
            "--input", str(pistol_anim_src),
            "--output", str(t4_xanim_bin),
            "--target", "t4",
            "--format", "compiled",
            "--name", "af_s4_1911_fire",
        ],
        "S4 port-anim T4 v17 compiled",
    )
    if xanim_bin_rec.get("compiled_version") != 17:
        raise AssertionError(f"S4 expected T4 v17 compiled xanim, got {xanim_bin_rec.get('compiled_version')}")
    raw_xanim_ver = struct.unpack_from("<H", t4_xanim_bin.read_bytes(), 0)[0]
    if raw_xanim_ver != 17:
        raise AssertionError(f"S4 compiled xanim header version byte mismatch: {raw_xanim_ver}")

    # 3. Bake real PBR textures -> native pure-Rust T4 IWI v6 (`IWi\x06`) + QA contact sheet.
    bake_work = job_dir / "baked_pbr"
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    seen_images: set[str] = set()

    pbr_json = _write_pbr_input_json(
        bake_work / "s4_1911_input.json",
        name="s4_1911_body",
        mat_class="lit_opaque",
        albedo=pistol_img_dir / "i_attach_t9_compensator_01_pistol_semiauto_c.png",
        normal=pistol_img_dir / "i_attach_t9_compensator_01_pistol_semiauto_n.png",
        roughness=pistol_img_dir / "i_attach_t9_compensator_01_pistol_semiauto_g.png",
        ao=pistol_img_dir / "i_attach_t9_compensator_01_pistol_semiauto_o.png",
    )
    t4_bake = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(pbr_json),
            "--output", str(bake_work / "body"),
            "--target", "t4",
            "--class", "lit_opaque",
            "--name", "s4_1911_body",
            "--max-size", "1024",
        ],
        "S4 bake-material T4 IWI v6",
    )
    t4_maps = _stage_baked_images_to_raw(
        t4_bake, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )
    s4_qa_sheet = qa_dir / "s4_t4_pbr_contact_sheet.png"
    qa_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(Path(t4_bake["contact_sheet_path"]), s4_qa_sheet)

    # 4. Emit T4 material JSON (`_game: "t4"`, 59 stateBitsEntry, stock WaW mc_l_sm_r0c0n0s0).
    stock_techset = _select_t4_stock_techset(unlinker_exe, t4_common, t4_code_post_gfx)
    t4_mat_name = "mc/af_s4_1911_body"
    t4_mat_obj = _build_material_json_from_preset(
        target="t4",
        preset_key="phong",
        mat_name=t4_mat_name,
        color_map=t4_maps["color"],
        normal_map=t4_maps["normal"],
        spec_map=t4_maps["specular"],
        techset_override=stock_techset,
    )
    if t4_mat_obj.get("_game") != "t4" or len(t4_mat_obj.get("stateBitsEntry", [])) != 59:
        raise AssertionError("S4 T4 material JSON failed (_game='t4', 59 stateBitsEntry) invariant")
    mat_path = raw_dir / "materials" / "mc" / "af_s4_1911_body.json"
    mat_path.parent.mkdir(parents=True, exist_ok=True)
    mat_path.write_text(json.dumps(t4_mat_obj, indent=2) + "\n", encoding="utf-8")

    # 5. Transcode real 1911 audio -> 16-bit PCM WAV + 44-column T4 SoundAlias CSV via port-audio.
    audio_stage = job_dir / "audio_in"
    audio_stage.mkdir(parents=True, exist_ok=True)
    for wav_name in ("wpn_t9_1911_shot.wav", "wpn_t9_1911_act.wav"):
        src_wav = pistol_audio_dir / wav_name
        if src_wav.is_file():
            shutil.copy2(src_wav, audio_stage / wav_name)
    audio_out = job_dir / "audio_out"
    audio_rec = _run_af_json(
        af,
        [
            "port-audio",
            "--input", str(audio_stage),
            "--output", str(audio_out),
            "--target", "t4",
            "--format", "wav",
            "--prefix", "wpn_s4_1911",
        ],
        "S4 port-audio T4",
    )
    sa_src = Path(audio_rec["soundalias_csv_path"])
    sa_lines = sa_src.read_text(encoding="utf-8").splitlines()
    header_cols = len(sa_lines[0].split(",")) if sa_lines else 0
    if header_cols != 44:
        raise AssertionError(f"S4 expected 44-column T4 SoundAlias CSV, got {header_cols} columns")
    sa_rel = "soundaliases/s4_1911_t4.csv"
    shutil.copy2(sa_src, raw_dir / sa_rel)
    for tr in audio_rec.get("receipts", []):
        wav_out = Path(tr["output_path"])
        wav_hdr = wav_out.read_bytes()[:12]
        if wav_hdr[:4] != b"RIFF" or wav_hdr[8:12] != b"WAVE":
            raise AssertionError(f"S4 transcoded WAV {wav_out} missing RIFF/WAVE header")
        iwd_entries.append(
            {
                "archive_path": f"sound/weapons/s4_1911/{wav_out.name}",
                "source_path": str(wav_out),
            }
        )

    # 6. Emit T4 WeaponDef referencing our compiled T4 v17 xanim and stock WaW weapon/hand models
    #    (OAT v0.32.0 T4 linker supports disk image/material/xanim/weapon/rawfile; custom T4 xmodel
    #    geometry is exported above to .xmodel_export v6 and .glb for WaW Mod Tools).
    wpn_name = "af_s4_1911_waw"
    wpn_text = _build_weaponfile_from_template(
        target="t4",
        template_key="pistol",
        overrides={
            "displayName": "CW 1911 (ASSETFORGE T4 S4)",
            "gunModel": "viewmodel_usa_colt45_pistol",
            "worldModel": "weapon_usa_colt45_pistol",
            "handModel": "viewmodel_hands",
            "idleAnim": "af_s4_1911_fire",
            "fireAnim": "af_s4_1911_fire",
            "reloadAnim": "af_s4_1911_fire",
        },
    )
    (raw_dir / "weapons" / wpn_name).write_text(wpn_text, encoding="utf-8")

    # 7. Compile real T4 mod_s4.ff via `assetforge.exe build-pack` + `patch_t4_ff_gfx_images` + iw_s4.iwd.
    zone_name = "mod_s4"
    iwd_path = job_dir / "iw_s4.iwd"
    spec = {
        "stage": {
            "zone_name": zone_name,
            "target": "t4",
            "use_default_stock_ignore": True,
            "stock_ignore_entries": [
                {"kind": "techniqueset", "name": stock_techset},
                {"kind": "xmodel", "name": "viewmodel_hands"},
                {"kind": "xmodel", "name": "viewmodel_usa_colt45_pistol"},
                {"kind": "xmodel", "name": "weapon_usa_colt45_pistol"},
            ],
            "rawfiles": [sa_rel],
            "materials": [t4_mat_name],
            "images": list(seen_images),
            "xanims": ["af_s4_1911_fire"],
            "weapons": [wpn_name],
            "xmodels": [],
        },
        "image_patches": image_patch_entries,
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": iwd_path.name,
        "max_model_bones": glb_rec["final_bones"],
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    build_rec = _run_af_json(
        af,
        [
            "build-pack",
            "--spec", str(spec_path),
            "--out-dir", str(job_dir),
            "--load-zone", str(t4_code_post_gfx),
            "--load-zone", str(t4_common),
            "--linker", str(linker_exe),
            "--unlinker", str(unlinker_exe),
            "--zone-verify", str(verify_exe),
            "--iwd-out", str(iwd_path),
        ],
        "S4 build-pack T4",
    )

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    verify_rep = _verify_zone_independently(
        unlinker_exe,
        verify_exe,
        ff_path,
        iwd_path,
        [t4_code_post_gfx, t4_common],
        "T4",
        job_dir / "independent_verify",
    )

    # 8. Byte-level IWI v6 (`IWi\x06`, 28-byte header) & decoded-pixel checks (`std > 1.0`).
    pixel_checks = [
        _decode_and_check_iwi(af, raw_dir / "images" / f"{t4_maps[k]}.iwi", job_dir / "iwi_decode", 6, 28)
        for k in ("color", "normal", "specular")
    ]

    return {
        "scenario": "s4_modern_t4_waw",
        "status": "passed",
        "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        "stock_techset": stock_techset,
        "t4_xmodel_export_bytes": xme_rec["output_bytes"],
        "t4_glb_bytes": glb_rec["output_bytes"],
        "t4_xanim_v17_bytes": xanim_bin_rec["output_bytes"],
        "t4_soundalias_columns": header_cols,
        "audio_transcoded": audio_rec.get("transcoded_count"),
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "qa_visual": str(s4_qa_sheet),
        "asset_counts": verify_rep.get("asset_counts", {}),
        "gfx_images_patched": build_rec.get("gfx_image_patch", {}).get("patched_count"),
        "iwi_v6_pixel_checks": pixel_checks,
    }


# ============================================================================
# Scenario 5: Multi-Material Texture Atlas + Material Dedup + Animated Camo -> T5
# ============================================================================

def run_scenario_5(ctx: dict[str, Any]) -> dict[str, Any]:
    t0 = time.perf_counter()
    af: Path = ctx["assetforge"]
    verify_exe: Path = ctx["verify_exe"]
    linker_exe: Path = ctx["linker_exe"]
    unlinker_exe: Path = ctx["unlinker_exe"]
    cw_dir: Path = ctx["cw_assets_dir"]
    t5_code_post_gfx: Path = ctx["t5_code_post_gfx"]
    t5_common_zombie: Path = ctx["t5_common_zombie"]
    qa_dir: Path = ctx["qa_visuals_dir"]

    job_dir: Path = ctx["out_dir"] / "s5_atlas_camo_t5"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "model_export").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)

    wpn_root = cw_dir / "weapons" / "pmr360_bocw_weapons" / "model_export" / "t9_wpn_ports" / "t9_ak47"
    src_model = wpn_root / "wpn_t9_ak47_world.xmodel_bin"
    ak_img_dir = wpn_root / "images"
    pap_dir = cw_dir / "camos" / "t9_pap"
    mastery_dir = cw_dir / "camos" / "t9_mastery"

    if not src_model.is_file():
        raise FileNotFoundError(f"Scenario 5 missing multi-material CW model: {src_model}")

    # 1. Port multi-material CW model (12 original materials) -> GLB.
    raw_glb = job_dir / "af_s5_raw.glb"
    port_rec = _run_af_json(
        af,
        [
            "port-model",
            "--input", str(src_model),
            "--output", str(raw_glb),
            "--target", "t5",
            "--rig-profile", "articulated-weapon",
            "--name", "af_s5_ak47_camo",
        ],
        "S5 port-model multi-material AK-47",
    )

    # 2. Pack 8 real distinct weapon material albedo tiles via `bake-material --atlas`.
    atlas_tiles_dir = job_dir / "atlas_tiles"
    atlas_tiles_dir.mkdir(parents=True, exist_ok=True)
    tile_names = [
        "i_wpn_t9_ar_damage_barrel_c.png",
        "i_wpn_t9_ar_damage_grip_c.png",
        "i_wpn_t9_ar_damage_handguard_c.png",
        "i_wpn_t9_ar_damage_metal_mag_c.png",
        "i_wpn_t9_ar_damage_muzzle_slant_c.png",
        "i_wpn_t9_ar_damage_receiver_v2_c.png",
        "i_wpn_t9_ar_damage_sights_c.png",
        "i_wpn_t9_ar_damage_stock_c.png",
    ]
    copied_tiles = 0
    for tn in tile_names:
        src_tile = ak_img_dir / tn
        if src_tile.is_file():
            # Downscale tiles to 256x256 so all 8 pack cleanly into a 1024x1024 atlas with gutters.
            with Image.open(src_tile) as im:
                im.convert("RGBA").resize((256, 256), Image.Resampling.LANCZOS).save(atlas_tiles_dir / tn)
            copied_tiles += 1
    if copied_tiles < 4:
        raise RuntimeError(f"S5 expected >= 4 real weapon albedo tiles, found {copied_tiles}")

    atlas_bake_dir = job_dir / "atlas_bake"
    atlas_rec = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(atlas_tiles_dir),
            "--output", str(atlas_bake_dir),
            "--target", "t5",
            "--class", "lit_opaque",
            "--name", "s5_ak47_atlas",
            "--max-size", "1024",
            "--atlas",
        ],
        "S5 bake-material --atlas",
    )
    atlas_png_str = atlas_rec.get("atlas_png_path")
    if not atlas_png_str or not Path(atlas_png_str).is_file():
        raise AssertionError(f"S5 bake-material --atlas did not produce atlas_png_path: {atlas_rec}")
    atlas_png = Path(atlas_png_str)

    # Convert packed atlas PNG to native T5 IWI v13 (`s5_ak47_atlas_c.iwi`) and stage normal/spec IWIs.
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    seen_images: set[str] = set()

    atlas_maps = _stage_baked_images_to_raw(
        atlas_rec, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )
    # Overwrite the color IWI with the packed multi-material atlas image itself!
    atlas_color_name = atlas_maps["color"]
    atlas_color_iwi = raw_dir / "images" / f"{atlas_color_name}.iwi"
    _run_af_json(
        af,
        [
            "convert-iwi",
            "--input", str(atlas_png),
            "--output", str(atlas_color_iwi),
            "--target", "t5",
            "--format", "dxt1",
            "--max-size", "1024",
        ],
        "S5 convert-iwi packed atlas -> IWI v13",
    )

    # 3. Build 4x4 animated camo spritesheet from real Cold War PaP & Mastery camos + bake `animated_camo`.
    camo_candidates = [
        pap_dir / "i_mtl_wpn_t9_camo_pap_proto_7_c.png",
        pap_dir / "i_mtl_wpn_t9_camo_pap_proto_7_1_c.png",
        pap_dir / "i_mtl_wpn_t9_camo_pap_proto_7_2_c.png",
        pap_dir / "i_mtl_wpn_t9_camo_pap_containment_chamber_c.png",
        mastery_dir / "menu_camo_mastery_zm_darkmatter_pattern.png",
        mastery_dir / "i_p9_zm_ndu_dark_aether_crystals_c.png",
    ]
    camo_sources = [p for p in camo_candidates if p.is_file()]
    if len(camo_sources) < 2:
        raise FileNotFoundError(f"S5 could not locate real Cold War camo PNGs under {pap_dir} / {mastery_dir}")

    camo_sheet_png = job_dir / "s5_pap_camo_spritesheet.png"
    _build_4x4_camo_spritesheet(camo_sources, camo_sheet_png, cell_size=256)

    camo_bake_dir = job_dir / "camo_bake"
    camo_rec = _run_af_json(
        af,
        [
            "bake-material",
            "--input", str(camo_sheet_png),
            "--output", str(camo_bake_dir),
            "--target", "t5",
            "--class", "animated_camo",
            "--name", "s5_pap_camo",
            "--max-size", "1024",
        ],
        "S5 bake-material animated_camo",
    )
    camo_maps = _stage_baked_images_to_raw(
        camo_rec, raw_dir / "images", image_patch_entries, iwd_entries, seen_images
    )
    # Verify baked animated_camo OAT material JSON uses mc_unlit_replace + uvScroll + textureAtlas!
    baked_camo_mat = json.loads(Path(camo_rec["material_json_path"]).read_text(encoding="utf-8"))
    if baked_camo_mat.get("techniqueSet") != "mc_unlit_replace":
        raise AssertionError(f"S5 expected mc_unlit_replace for animated_camo, got {baked_camo_mat.get('techniqueSet')}")
    if not any(c.get("name") == "uvScroll" for c in baked_camo_mat.get("constants", [])):
        raise AssertionError("S5 animated_camo material JSON missing uvScroll constant")
    if baked_camo_mat.get("textureAtlas") != {"rows": 4, "columns": 4}:
        raise AssertionError(f"S5 animated_camo textureAtlas mismatch: {baked_camo_mat.get('textureAtlas')}")

    # 4. Consolidate multi-material GLB (12 -> 2 deduplicated/atlased materials) and run pool-budget audit!
    final_glb = raw_dir / "model_export" / "af_s5_ak47_camo_lod0.glb"
    camo_mat_name = "mc/s5_pap_animated_camo"
    atlas_mat_name = "mc/s5_ak47_atlased_body"
    original_materials, final_materials = _consolidate_glb_materials(
        raw_glb, final_glb, hero_material_name=camo_mat_name, atlas_material_name=atlas_mat_name
    )
    if not (final_materials < original_materials):
        raise AssertionError(
            f"S5 expected measurable material reduction (orig={original_materials}, final={final_materials})"
        )

    budget_before = _run_af_json(
        af,
        [
            "audit-budget",
            "--target", "t5",
            "--profile", "t5_linkermod_se",
            "--materials", str(original_materials),
            "--images", str(original_materials * 3),
            "--xmodels", "1",
        ],
        "S5 audit-budget before atlas",
    )
    budget_after = _run_af_json(
        af,
        [
            "audit-budget",
            "--target", "t5",
            "--profile", "t5_linkermod_se",
            "--materials", str(final_materials),
            "--images", str(len(seen_images)),
            "--xmodels", "1",
        ],
        "S5 audit-budget after atlas",
    )

    # Emit the 2 consolidated OAT T5 material JSONs.
    camo_mat_obj = _build_material_json_from_preset(
        target="t5",
        preset_key="animated_camo_scroll",
        mat_name=camo_mat_name,
        color_map=camo_maps["color"],
        normal_map=camo_maps["normal"],
        spec_map=camo_maps["specular"],
        uv_scroll=[0.25, 0.15, 0.0, 1.0],
        texture_atlas={"rows": 4, "columns": 4},
    )
    atlas_mat_obj = _build_material_json_from_preset(
        target="t5",
        preset_key="lit_opaque",
        mat_name=atlas_mat_name,
        color_map=atlas_maps["color"],
        normal_map=atlas_maps["normal"],
        spec_map=atlas_maps["specular"],
    )
    for m_name, m_obj in ((camo_mat_name, camo_mat_obj), (atlas_mat_name, atlas_mat_obj)):
        m_path = raw_dir / "materials" / f"{m_name}.json"
        m_path.parent.mkdir(parents=True, exist_ok=True)
        m_path.write_text(json.dumps(m_obj, indent=2) + "\n", encoding="utf-8")

    # 5. Decode IWI v13 outputs and compose QA visual contact sheet -> build/qa_visuals/s5_atlas_camo_contact_sheet.png.
    atlas_pixel = _decode_and_check_iwi(af, atlas_color_iwi, job_dir / "iwi_decode", 13, 48)
    camo_pixel = _decode_and_check_iwi(
        af, raw_dir / "images" / f"{camo_maps['color']}.iwi", job_dir / "iwi_decode", 13, 48
    )
    s5_qa_sheet = qa_dir / "s5_atlas_camo_contact_sheet.png"
    _compose_labeled_contact_sheet(
        f"S5 MULTI-MATERIAL ATLAS ({original_materials} -> {final_materials} MATS) + CW PAP ANIMATED CAMO (T5 IWI v13)",
        [
            ("PACKED 8-TILE ATLAS", atlas_png),
            ("DECODED ATLAS IWI v13", Path(atlas_pixel["decoded_png"])),
            ("4x4 CW PAP CAMO SHEET", camo_sheet_png),
            ("DECODED CAMO IWI v13", Path(camo_pixel["decoded_png"])),
        ],
        s5_qa_sheet,
    )

    # 6. Compile mod_s5.ff + iw_s5.iwd via `assetforge.exe build-pack`.
    zone_name = "mod_s5"
    iwd_path = job_dir / "iw_s5.iwd"
    spec = {
        "stage": {
            "zone_name": zone_name,
            "target": "t5",
            "use_default_stock_ignore": True,
            "materials": [camo_mat_name, atlas_mat_name],
            "images": list(seen_images),
            "xmodels": [
                {
                    "name": "af_s5_ak47_camo",
                    "lods": [{"distance": 4000.0, "file": "model_export/af_s5_ak47_camo_lod0.glb"}],
                    "model_type": "animated",
                    "root_bone_name": "j_gun",
                    "flags": 0,
                }
            ],
        },
        "image_patches": image_patch_entries,
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": iwd_path.name,
        "max_model_bones": port_rec["final_bones"],
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    build_rec = _run_af_json(
        af,
        [
            "build-pack",
            "--spec", str(spec_path),
            "--out-dir", str(job_dir),
            "--load-zone", str(t5_code_post_gfx),
            "--load-zone", str(t5_common_zombie),
            "--linker", str(linker_exe),
            "--unlinker", str(unlinker_exe),
            "--zone-verify", str(verify_exe),
            "--iwd-out", str(iwd_path),
        ],
        "S5 build-pack",
    )

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    verify_rep = _verify_zone_independently(
        unlinker_exe,
        verify_exe,
        ff_path,
        iwd_path,
        [t5_code_post_gfx, t5_common_zombie],
        "T5",
        job_dir / "independent_verify",
    )
    ff_mat_count = int(verify_rep.get("asset_counts", {}).get("materials", 999))
    if ff_mat_count >= original_materials:
        raise AssertionError(
            f"S5 compiled FastFile material count ({ff_mat_count}) did not beat original ({original_materials})"
        )

    return {
        "scenario": "s5_atlas_camo_t5",
        "status": "passed",
        "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        "atlas_tiles_packed": copied_tiles,
        "original_materials": original_materials,
        "final_materials": final_materials,
        "verified_ff_materials": ff_mat_count,
        "material_reduction_pct": round((1.0 - final_materials / original_materials) * 100.0, 1),
        "budget_before_passed": budget_before.get("passed"),
        "budget_after_passed": budget_after.get("passed"),
        "camo_techset": baked_camo_mat.get("techniqueSet"),
        "camo_texture_atlas": baked_camo_mat.get("textureAtlas"),
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "qa_visual": str(s5_qa_sheet),
        "asset_counts": verify_rep.get("asset_counts", {}),
        "highmip_patched": build_rec.get("highmip_patch", {}).get("patched_count"),
        "iwi_pixel_checks": [atlas_pixel, camo_pixel],
    }


SCENARIOS = [
    ("s1_cw_weapon_t5", run_scenario_1),
    ("s2_boss_enemy_t5", run_scenario_2),
    ("s3_quadruped_t5", run_scenario_3),
    ("s4_modern_t4_waw", run_scenario_4),
    ("s5_atlas_camo_t5", run_scenario_5),
]


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run all 5 real-world end-to-end CoD-AssetForge T4 and T5 porting scenarios."
    )
    parser.add_argument("--assetforge", type=Path, default=None, help="Path to assetforge.exe")
    parser.add_argument("--verify-exe", type=Path, default=None, help="Path to af_zone_verify.exe")
    parser.add_argument("--oat-root", type=Path, default=None, help="Path to OpenAssetTools directory")
    parser.add_argument("--t5-game-dir", type=Path, default=None, help="Path to retail BO1 (T5) install")
    parser.add_argument("--t4-game-dir", type=Path, default=None, help="Path to retail WaW (T4) install")
    parser.add_argument("--cw-assets-dir", type=Path, default=None, help="Path to read-only CW assets corpus")
    parser.add_argument("--blender", type=Path, default=None, help="Path to blender.exe")
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=REPO_ROOT / "build" / "scenarios",
        help="Output directory strictly under build/ (default: build/scenarios)",
    )
    parser.add_argument(
        "--qa-visuals-dir",
        type=Path,
        default=REPO_ROOT / "build" / "qa_visuals",
        help="QA contact sheets output directory (default: build/qa_visuals)",
    )
    parser.add_argument(
        "--only",
        type=str,
        default="",
        help="Optional comma-separated subset of scenario IDs to run",
    )
    parser.add_argument("--json", action="store_true", help="Emit structured JSON summary to stdout")
    args = parser.parse_args()

    assetforge_exe = discover_assetforge_exe(args.assetforge)
    verify_exe = discover_verify_exe(args.verify_exe)
    oat_root = discover_oat_root(args.oat_root)
    blender_exe = discover_blender_exe(args.blender)
    t5_dir = args.t5_game_dir or (
        Path(os.environ["AF_T5_GAME_DIR"]) if os.environ.get("AF_T5_GAME_DIR") else None
    )
    t4_dir = args.t4_game_dir or (
        Path(os.environ["AF_T4_GAME_DIR"]) if os.environ.get("AF_T4_GAME_DIR") else None
    )
    cw_dir = args.cw_assets_dir or (
        Path(os.environ["AF_CW_ASSETS_DIR"]) if os.environ.get("AF_CW_ASSETS_DIR") else None
    )

    out_dir = args.out_dir.resolve()
    qa_visuals_dir = args.qa_visuals_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    qa_visuals_dir.mkdir(parents=True, exist_ok=True)

    missing_prereqs: list[str] = []
    if not assetforge_exe:
        missing_prereqs.append("assetforge.exe (--assetforge / AF_ASSETFORGE_EXE)")
    if not verify_exe:
        missing_prereqs.append("af_zone_verify.exe (--verify-exe / AF_ZONE_VERIFY_EXE)")
    if not oat_root or not (oat_root / "Linker.exe").is_file() or not (oat_root / "Unlinker.exe").is_file():
        missing_prereqs.append("OpenAssetTools Linker.exe/Unlinker.exe (--oat-root / AF_OAT_ROOT)")
    if not t5_dir or not t5_dir.is_dir():
        missing_prereqs.append("T5 retail game dir (--t5-game-dir / AF_T5_GAME_DIR)")
    if not t4_dir or not t4_dir.is_dir():
        missing_prereqs.append("T4 retail game dir (--t4-game-dir / AF_T4_GAME_DIR)")
    if not cw_dir or not cw_dir.is_dir():
        missing_prereqs.append("Cold War read-only assets corpus (--cw-assets-dir / AF_CW_ASSETS_DIR)")

    if missing_prereqs:
        payload = {
            "status": "skipped",
            "reason": "Missing external read-only inputs or tools: " + "; ".join(missing_prereqs),
            "scenarios": {},
        }
        if args.json:
            print(json.dumps(payload, indent=2))
        else:
            print(f"Real-World Scenarios: SKIPPED ({payload['reason']})")
        return 0

    t5_code_post_gfx = _find_zone_ff(t5_dir, "code_post_gfx.ff", ("Common", "English", "english"))
    t5_common_zombie = _find_zone_ff(t5_dir, "common_zombie.ff", ("Common", "English", "english"))
    t4_code_post_gfx = _find_zone_ff(t4_dir, "code_post_gfx.ff", ("English", "english", "Common"))
    t4_common = _find_zone_ff(t4_dir, "common.ff", ("English", "english", "Common"))
    if not all((t5_code_post_gfx, t5_common_zombie, t4_code_post_gfx, t4_common)):
        raise RuntimeError(
            f"Missing stock .ff dependency zones: "
            f"t5_cpg={t5_code_post_gfx}, t5_cz={t5_common_zombie}, "
            f"t4_cpg={t4_code_post_gfx}, t4_common={t4_common}"
        )

    ctx = {
        "assetforge": assetforge_exe,
        "verify_exe": verify_exe,
        "oat_root": oat_root,
        "linker_exe": oat_root / "Linker.exe",
        "unlinker_exe": oat_root / "Unlinker.exe",
        "t5_game_dir": t5_dir,
        "t4_game_dir": t4_dir,
        "t5_code_post_gfx": t5_code_post_gfx,
        "t5_common_zombie": t5_common_zombie,
        "t4_code_post_gfx": t4_code_post_gfx,
        "t4_common": t4_common,
        "cw_assets_dir": cw_dir,
        "blender_exe": blender_exe,
        "out_dir": out_dir,
        "qa_visuals_dir": qa_visuals_dir,
    }

    only_set = {s.strip() for s in args.only.split(",") if s.strip()}
    results: dict[str, Any] = {}
    errors: list[str] = []
    suite_start = time.perf_counter()

    for name, fn in SCENARIOS:
        if only_set and name not in only_set:
            continue
        try:
            res = fn(ctx)
            results[name] = res
        except Exception as exc:  # noqa: BLE001
            results[name] = {"scenario": name, "status": "failed", "error": str(exc)}
            errors.append(f"{name}: {exc}")

    qa_pngs = sorted(str(p) for p in qa_visuals_dir.glob("*.png"))
    passed_count = sum(1 for r in results.values() if r.get("status") == "passed")
    total_count = len(results)
    overall_status = "passed" if not errors and total_count > 0 else "failed"

    summary = {
        "status": overall_status,
        "passed": passed_count,
        "total": total_count,
        "elapsed_ms": int((time.perf_counter() - suite_start) * 1000),
        "qa_visuals": qa_pngs,
        "scenarios": results,
    }
    if errors:
        summary["errors"] = errors

    report_path = out_dir / "scenarios_report.json"
    report_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")

    if args.json:
        print(json.dumps(summary, indent=2))
    else:
        print(
            f"CoD-AssetForge Real-World Scenarios: {overall_status.upper()} "
            f"({passed_count}/{total_count} passed in {summary['elapsed_ms']} ms)"
        )
        for name, res in results.items():
            st = str(res.get("status", "unknown")).upper()
            ms = res.get("elapsed_ms", 0)
            if st == "PASSED":
                ff_b = res.get("ff_bytes", 0)
                print(f"  [PASS] {name:20s} ({ms} ms, ff={ff_b} B)")
            else:
                print(f"  [FAIL] {name:20s} {res.get('error', '')}")
        print(f"QA Visuals ({len(qa_pngs)} PNGs under {qa_visuals_dir}):")
        for p in qa_pngs:
            print(f"  - {p}")
        print(f"Full JSON report: {report_path}")

    return 0 if overall_status == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
