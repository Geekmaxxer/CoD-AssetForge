#!/usr/bin/env python3
"""Live offline OpenAssetTools (OAT) v0.32.0 T5 and T4 smoke pack compiler and verifier.

100% portable: accepts all external paths via CLI flags or environment variables
(`AF_ASSETFORGE_EXE`, `AF_ZONE_VERIFY_EXE`, `AF_OAT_ROOT`, `AF_T5_GAME_DIR`, `AF_T4_GAME_DIR`).
Strictly read-only on all external folders; writes all outputs strictly under `--out-dir`
(default: `<repo>/build/parity`).

Verifies:
  1. T5 (Black Ops 1) live pack:
     - Generates synthetic GLB, T5 v19 compiled binary xanim, native T5 IWI v13 textures,
       T5 material JSON (`mc_l_sm_r0c0n0s0`), and T5 WeaponDef via `assetforge.exe`.
     - Negative proof: links unpatched `.ff` via OAT `Linker.exe`, runs `af_zone_verify.exe`,
       and asserts non-zero exit with `T5_XMODEL_NULL_HIGHMIP_BOUNDS` and
       `GFXIMAGE_ZERO_METADATA`.
     - Positive proof: applies CoD-AssetForge T5 binary post-patches (`build-pack`), builds
       `.iwd` + `lmse.json`, and verifies via BOTH `Unlinker.exe --skip-obj` and
       `af_zone_verify.exe --json --iwd ...` (exit 0, ok=true, game="T5", 0 errors).
  2. T4 (World at War) live pack:
     - Generates T4 v17 compiled binary xanim, native T4 IWI v6 (`IWi\\x06`) textures,
       T4 material JSON (`_game: "t4"`, 59 `stateBitsEntry`, verified stock T4 techset
       `mc_l_sm_r0c0n0s0` from `common.ff`), T4 WeaponDef, and T4 SoundAlias CSV rawfile.
     - Compiles via OAT `Linker.exe -l <t4_code_post_gfx.ff> -l <t4_common.ff>`, applies
       `patch_t4_ff_gfx_images`, builds `.iwd`, and verifies via BOTH `Unlinker.exe --skip-obj`
       (confirming `(T4)`) and `af_zone_verify.exe --json --iwd ...` (exit 0, ok=true,
       game="T4", 0 errors).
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
from typing import Any


REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURES_DIR = REPO_ROOT / "tests" / "fixtures"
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
            REPO_ROOT / "target" / "release" / "assetforge.exe",
            REPO_ROOT / "target" / "debug" / "assetforge.exe",
            REPO_ROOT / "build" / "bin" / "assetforge.exe",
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


def _run_cmd(cmd: list[str], cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def _parse_json_stdout(proc: subprocess.CompletedProcess[str], label: str) -> dict[str, Any]:
    text = (proc.stdout or "").strip()
    if not text:
        raise RuntimeError(
            f"{label} produced empty stdout (rc={proc.returncode}). stderr: {(proc.stderr or '')[:500]}"
        )
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"{label} produced invalid JSON (rc={proc.returncode}): {exc}\n"
            f"stdout: {text[:600]}\nstderr: {(proc.stderr or '')[:400]}"
        ) from exc


def _build_material_json_from_preset(
    target: str,
    preset_key: str,
    mat_name: str,
    color_map: str,
    normal_map: str,
    spec_map: str,
    techset_override: str | None = None,
) -> dict[str, Any]:
    preset_file = PRESETS_DIR / "techsets" / f"{target}_techsets.json"
    bundle = json.loads(preset_file.read_text(encoding="utf-8"))
    preset = bundle["presets"][preset_key]

    textures: list[dict[str, Any]] = []
    for tex in preset.get("textures", []):
        entry = dict(tex)
        img = str(entry.get("image", ""))
        if img == "<color_map>":
            entry["image"] = color_map
        elif img == "<normal_map>":
            entry["image"] = normal_map
        elif img == "<specular_map>":
            entry["image"] = spec_map
        elif img == "<reflection_ao_map>":
            entry["image"] = "$white"
        elif img.startswith("<") and img.endswith(">"):
            entry["image"] = color_map
        textures.append(entry)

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
        "textureAtlas": preset.get("textureAtlas", {"rows": 1, "columns": 1}),
        "constants": preset.get("constants", []),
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


def _build_t4_soundalias_csv() -> str:
    header = (
        "name,sequence,file,subtitle,vol_min,vol_max,pitch_min,pitch_max,"
        "dist_min,dist_max,dist_reverb_max,channel,type,probability,loop,"
        "masterslave,loadspec,secondaryaliasname,chainaliasname,volumefalloffcurve,"
        "startdelay,speakermap,reverb,lfe percentage,center percentage,platform,"
        "envelop_min,envelop_max,envelop percentage,occlusion_level,occlusion_wet_dry,"
        "real_delay,distance_lpf,move_type,move_time,min_priority,max_priority,"
        "min_priority_threshold,max_priority_threshold,isbig,limit_count,limit_type,"
        "entity_limit_count,entity_limit_type"
    )
    row = (
        "af_parity_t4_fire,1,weapons/af_parity_t4_fire.wav,,0.9,1.0,0.98,1.02,"
        "120,2400,3200,weapon,loaded,1,nonlooping,,all_sp,,,default,0,,1,0,0,all,"
        "0,0,0,0.5,0.5,0,0,none,0,50,90,0.2,1.0,0,4,oldest,2,oldest"
    )
    return f"{header}\n{row}\n"


def _select_t4_stock_techset(unlinker_exe: Path, common_ff: Path, code_post_gfx_ff: Path) -> str:
    """Query stock T4 zones read-only via Unlinker.exe --list to confirm a real stock techset."""
    preferred = ("mc_l_sm_r0c0n0s0", "mc_l_sm_r0c0", "unlit")
    found_techsets: set[str] = set()
    for ff_path in (common_ff, code_post_gfx_ff):
        proc = _run_cmd([str(unlinker_exe), "--list", str(ff_path)])
        for line in (proc.stdout or "").splitlines():
            stripped = line.strip()
            if stripped.startswith("techniqueset,"):
                name = stripped.split(",", 1)[1].strip()
                if name:
                    found_techsets.add(name)
    for cand in preferred:
        if cand in found_techsets:
            return cand
    if found_techsets:
        return sorted(found_techsets)[0]
    return "mc_l_sm_r0c0n0s0"


def _extract_glb_material_names(glb_path: Path) -> list[str]:
    """Read glTF 2.0 material names directly from a .glb JSON chunk."""
    raw = glb_path.read_bytes()
    if len(raw) < 20 or raw[:4] != b"glTF":
        return []
    chunk_len, chunk_type = struct.unpack_from("<II", raw, 12)
    if chunk_type != 0x4E4F534A or 20 + chunk_len > len(raw):
        return []
    doc = json.loads(raw[20 : 20 + chunk_len].decode("utf-8"))
    names: list[str] = []
    for mat in doc.get("materials", []):
        name = str(mat.get("name", "")).strip()
        if name and name not in names:
            names.append(name)
    return names


def _ensure_cli_succeeded(proc: subprocess.CompletedProcess[str], label: str) -> None:
    if proc.returncode != 0:
        raise RuntimeError(
            f"{label} failed (rc={proc.returncode}).\n"
            f"stdout: {(proc.stdout or '')[:800]}\n"
            f"stderr: {(proc.stderr or '')[:800]}"
        )
    if "pending_wave2_wiring" in (proc.stdout or ""):
        raise RuntimeError(
            f"{label} returned pending_wave2_wiring placeholder; wire af-cli before running live smoke."
        )


def run_live_t5_smoke(
    assetforge_exe: Path,
    verify_exe: Path,
    oat_root: Path,
    t5_game_dir: Path | None,
    out_dir: Path,
) -> dict[str, Any]:
    """Run T5 live OAT Linker smoke pack with both negative (unpatched) and positive (patched) proofs."""
    linker_exe = oat_root / "Linker.exe"
    unlinker_exe = oat_root / "Unlinker.exe"

    if not linker_exe.is_file() or not unlinker_exe.is_file():
        return {
            "status": "skipped",
            "reason": f"OAT Linker.exe/Unlinker.exe not found under {oat_root}",
        }
    if t5_game_dir is None or not t5_game_dir.is_dir():
        return {
            "status": "skipped",
            "reason": "T5 game directory not provided (--t5-game-dir or AF_T5_GAME_DIR)",
        }

    code_post_gfx = _find_zone_ff(t5_game_dir, "code_post_gfx.ff", ("Common", "English", "english"))
    common_zombie = _find_zone_ff(t5_game_dir, "common_zombie.ff", ("Common", "English", "english"))
    if code_post_gfx is None or common_zombie is None:
        return {
            "status": "skipped",
            "reason": (
                f"Missing T5 stock zones under {t5_game_dir} "
                f"(code_post_gfx={code_post_gfx}, common_zombie={common_zombie})"
            ),
        }

    job_dir = out_dir / "live_t5"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "model_export").mkdir(parents=True, exist_ok=True)
    (raw_dir / "xanim").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)
    (raw_dir / "weapons").mkdir(parents=True, exist_ok=True)

    # 1. Port synthetic weapon model to GLB via assetforge.exe.
    model_src = FIXTURES_DIR / "models" / "synth_weapon.xmodel_export"
    glb_dst = raw_dir / "model_export" / "af_parity_t5_wpn_lod0.glb"
    proc = _run_cmd(
        [
            str(assetforge_exe),
            "--json",
            "port-model",
            "--input",
            str(model_src),
            "--output",
            str(glb_dst),
            "--target",
            "t5",
            "--rig-profile",
            "articulated-weapon",
        ]
    )
    _ensure_cli_succeeded(proc, "T5 port-model")
    if not glb_dst.is_file():
        # Handle directory-style output fallback if CLI created a file inside glb_dst.
        found_glbs = list((raw_dir / "model_export").rglob("*.glb"))
        if found_glbs:
            shutil.copy2(found_glbs[0], glb_dst)
    if not glb_dst.is_file():
        raise RuntimeError(f"T5 port-model did not produce expected GLB at {glb_dst}")

    # 2. Port synthetic weapon reload xanim to T5 v19 compiled binary xanim.
    anim_src = FIXTURES_DIR / "anims" / "synth_weapon_reload.xanim_export"
    xanim_dst = raw_dir / "xanim" / "af_parity_t5_reload"
    proc = _run_cmd(
        [
            str(assetforge_exe),
            "--json",
            "port-anim",
            "--input",
            str(anim_src),
            "--output",
            str(xanim_dst),
            "--target",
            "t5",
        ]
    )
    _ensure_cli_succeeded(proc, "T5 port-anim")
    if not xanim_dst.is_file():
        raise RuntimeError(f"T5 port-anim did not produce expected xanim at {xanim_dst}")

    # 3. Convert synthetic PBR maps to native T5 IWI v13 images.
    tex_dir = FIXTURES_DIR / "textures"
    iwi_specs = [
        ("af_parity_t5_c", tex_dir / "synth_albedo.png", "dxt1", "color"),
        ("af_parity_t5_n", tex_dir / "synth_normal_dx.png", "dxt5", "normal"),
        ("af_parity_t5_s", tex_dir / "synth_roughness.png", "dxt5", "specular"),
    ]
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    for img_name, src_png, fmt, semantic in iwi_specs:
        dst_iwi = raw_dir / "images" / f"{img_name}.iwi"
        proc = _run_cmd(
            [
                str(assetforge_exe),
                "--json",
                "convert-iwi",
                "--input",
                str(src_png),
                "--output",
                str(dst_iwi),
                "--target",
                "t5",
                "--format",
                fmt,
            ]
        )
        _ensure_cli_succeeded(proc, f"T5 convert-iwi ({img_name})")
        if not dst_iwi.is_file():
            raise RuntimeError(f"T5 convert-iwi did not produce {dst_iwi}")
        image_patch_entries.append(
            {
                "name": img_name,
                "iwi_path": str(dst_iwi),
                "semantic": semantic,
            }
        )
        iwd_entries.append(
            {
                "archive_path": f"images/{img_name}.iwi",
                "source_path": str(dst_iwi),
            }
        )

    # 4. Emit T5 material JSONs matching the actual material names written inside the GLB.
    t5_materials = _extract_glb_material_names(glb_dst) or ["mtl_synth_body", "mtl_synth_optic"]
    for mat_name in t5_materials:
        mat_obj = _build_material_json_from_preset(
            target="t5",
            preset_key="lit_opaque",
            mat_name=mat_name,
            color_map="af_parity_t5_c",
            normal_map="af_parity_t5_n",
            spec_map="af_parity_t5_s",
            techset_override="mc_l_sm_r0c0n0s0",
        )
        mat_path = raw_dir / "materials" / f"{mat_name}.json"
        mat_path.parent.mkdir(parents=True, exist_ok=True)
        mat_path.write_text(json.dumps(mat_obj, indent=2) + "\n", encoding="utf-8")

    # 5. Emit T5 WeaponDef referencing the synthetic xmodel, xanim, and stock viewhands_usmc.
    wpn_name = "af_parity_t5_rifle"
    wpn_text = _build_weaponfile_from_template(
        target="t5",
        template_key="assault_rifle",
        overrides={
            "displayName": "AF PARITY T5 RIFLE",
            "gunModel": "af_parity_t5_wpn",
            "worldModel": "af_parity_t5_wpn",
            "handModel": "viewhands_usmc",
            "idleAnim": "af_parity_t5_reload",
            "reloadAnim": "af_parity_t5_reload",
        },
    )
    (raw_dir / "weapons" / wpn_name).write_text(wpn_text, encoding="utf-8")

    # 6. Build PackBuildSpec JSON for `assetforge.exe build-pack`.
    zone_name = "af_parity_t5"
    iwd_path = job_dir / f"iw_{zone_name}.iwd"
    lmse_path = job_dir / "lmse.json"
    spec = {
        "stage": {
            "zone_name": zone_name,
            "target": "t5",
            "use_default_stock_ignore": True,
            "stock_ignore_entries": [
                {"kind": "xmodel", "name": "viewhands_usmc"},
            ],
            "materials": t5_materials,
            "images": [s[0] for s in iwi_specs],
            "xanims": ["af_parity_t5_reload"],
            "weapons": [wpn_name],
            "xmodels": [
                {
                    "name": "af_parity_t5_wpn",
                    "lods": [
                        {
                            "distance": 4000.0,
                            "file": "model_export/af_parity_t5_wpn_lod0.glb",
                        }
                    ],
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
        "lmse": {
            "name": zone_name,
            "version": "1.0.0",
            "min_lmse_version": "2.0.0",
            "description": "CoD-AssetForge T5 live parity smoke pack",
            "fastfiles": [f"{zone_name}.ff"],
            "iwds": [iwd_path.name],
            "autoload_scripts": [],
        },
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    # 7. NEGATIVE PROOF: link unpatched `.ff` (`--skip-patch --skip-verify`) and verify
    #    `af_zone_verify.exe` catches T5_XMODEL_NULL_HIGHMIP_BOUNDS and GFXIMAGE_ZERO_METADATA.
    unpatched_build = _run_cmd(
        [
            str(assetforge_exe),
            "--json",
            "build-pack",
            "--spec",
            str(spec_path),
            "--out-dir",
            str(job_dir),
            "--load-zone",
            str(code_post_gfx),
            "--load-zone",
            str(common_zombie),
            "--linker",
            str(linker_exe),
            "--unlinker",
            str(unlinker_exe),
            "--zone-verify",
            str(verify_exe),
            "--iwd-out",
            str(iwd_path),
            "--lmse-manifest",
            str(lmse_path),
            "--skip-patch",
            "--skip-verify",
        ]
    )
    _ensure_cli_succeeded(unpatched_build, "T5 build-pack (unpatched negative proof)")

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    if not ff_path.is_file():
        raise RuntimeError(f"OAT Linker did not produce unpatched T5 FastFile at {ff_path}")

    neg_proc = _run_cmd([str(verify_exe), str(ff_path), "--json"])
    neg_report = _parse_json_stdout(neg_proc, "af_zone_verify (unpatched T5)")
    neg_codes = sorted({e.get("code", "") for e in neg_report.get("errors", [])})
    if neg_proc.returncode == 0 or neg_report.get("ok") is not False:
        raise AssertionError(
            f"Negative proof failed: unpatched T5 .ff unexpectedly passed af_zone_verify "
            f"(rc={neg_proc.returncode}, codes={neg_codes})"
        )
    if "T5_XMODEL_NULL_HIGHMIP_BOUNDS" not in neg_codes:
        raise AssertionError(
            f"Negative proof failed: expected T5_XMODEL_NULL_HIGHMIP_BOUNDS in {neg_codes}"
        )
    if "GFXIMAGE_ZERO_METADATA" not in neg_codes:
        raise AssertionError(
            f"Negative proof failed: expected GFXIMAGE_ZERO_METADATA in {neg_codes}"
        )

    # 8. POSITIVE PROOF: run full `build-pack` (link + T5 patches + IWD + LMSE + verify).
    patched_build = _run_cmd(
        [
            str(assetforge_exe),
            "--json",
            "build-pack",
            "--spec",
            str(spec_path),
            "--out-dir",
            str(job_dir),
            "--load-zone",
            str(code_post_gfx),
            "--load-zone",
            str(common_zombie),
            "--linker",
            str(linker_exe),
            "--unlinker",
            str(unlinker_exe),
            "--zone-verify",
            str(verify_exe),
            "--iwd-out",
            str(iwd_path),
            "--lmse-manifest",
            str(lmse_path),
        ]
    )
    _ensure_cli_succeeded(patched_build, "T5 build-pack (patched positive proof)")
    build_report = _parse_json_stdout(patched_build, "T5 build-pack")
    if build_report.get("ok") is not True:
        raise AssertionError(f"T5 build-pack reported ok=false: {build_report}")
    if not iwd_path.is_file():
        raise AssertionError(f"Expected T5 .iwd archive at {iwd_path}")
    if not lmse_path.is_file():
        raise AssertionError(f"Expected lmse.json manifest at {lmse_path}")

    # 9. Independent round-trip Unlinker.exe --skip-obj check.
    unlink_out = job_dir / "unlink_verify"
    unlink_proc = _run_cmd(
        [
            str(unlinker_exe),
            "--skip-obj",
            "-l",
            str(code_post_gfx),
            "-l",
            str(common_zombie),
            "-o",
            str(unlink_out),
            str(ff_path),
        ]
    )
    unlink_combined = (unlink_proc.stdout or "") + "\n" + (unlink_proc.stderr or "")
    if unlink_proc.returncode != 0:
        raise AssertionError(
            f"T5 Unlinker --skip-obj failed (rc={unlink_proc.returncode}): {unlink_combined[:600]}"
        )
    if "(T5)" not in unlink_combined:
        raise AssertionError(
            f"T5 Unlinker output did not confirm '(T5)': {unlink_combined[:400]}"
        )

    # 10. Independent af_zone_verify.exe --json --iwd check.
    pos_proc = _run_cmd([str(verify_exe), str(ff_path), "--json", "--iwd", str(iwd_path)])
    pos_report = _parse_json_stdout(pos_proc, "af_zone_verify (patched T5)")
    if pos_proc.returncode != 0 or pos_report.get("ok") is not True:
        raise AssertionError(
            f"Patched T5 af_zone_verify failed (rc={pos_proc.returncode}): "
            f"errors={pos_report.get('errors', [])}"
        )
    if pos_report.get("game") != "T5":
        raise AssertionError(f"Expected game='T5', got {pos_report.get('game')!r}")
    if len(pos_report.get("errors", [])) != 0:
        raise AssertionError(f"Expected 0 errors on patched T5 .ff, got {pos_report['errors']}")

    patched_xmodels = pos_report.get("xmodels", [])
    if not any(
        m.get("name") == "af_parity_t5_wpn" and m.get("has_highmip_bounds") is True
        for m in patched_xmodels
    ):
        raise AssertionError(
            f"Expected patched af_parity_t5_wpn with has_highmip_bounds=true; got {patched_xmodels}"
        )

    # 11. Verify companion T5 weapon FastFile (`<zone>_weapons.ff`) via Unlinker + af_zone_verify.
    wpn_ff_path = job_dir / "zone_out" / f"{zone_name}_weapons" / f"{zone_name}_weapons.ff"
    if not wpn_ff_path.is_file():
        raise AssertionError(f"Expected companion T5 weapon FastFile at {wpn_ff_path}")
    wpn_unlink = _run_cmd(
        [
            str(unlinker_exe),
            "--skip-obj",
            "-l",
            str(code_post_gfx),
            "-l",
            str(common_zombie),
            "-l",
            str(ff_path),
            "-o",
            str(job_dir / "unlink_verify_weapons"),
            str(wpn_ff_path),
        ]
    )
    if wpn_unlink.returncode != 0:
        raise AssertionError(
            f"T5 companion weapon Unlinker failed (rc={wpn_unlink.returncode}): "
            f"{(wpn_unlink.stdout or '')[:400]} {(wpn_unlink.stderr or '')[:400]}"
        )
    wpn_verify = _run_cmd([str(verify_exe), str(wpn_ff_path), "--json"])
    wpn_report = _parse_json_stdout(wpn_verify, "af_zone_verify (T5 companion weapon)")
    if wpn_verify.returncode != 0 or wpn_report.get("ok") is not True:
        raise AssertionError(
            f"T5 companion weapon af_zone_verify failed: errors={wpn_report.get('errors', [])}"
        )
    if int(wpn_report.get("asset_counts", {}).get("weapons", 0)) < 1:
        raise AssertionError(
            f"Expected >= 1 weapon in companion T5 weapon FastFile, got {wpn_report.get('asset_counts')}"
        )

    return {
        "status": "passed",
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "companion_weapon_ff_path": str(wpn_ff_path),
        "companion_weapon_ff_bytes": wpn_ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "lmse_manifest": str(lmse_path),
        "negative_proof_error_codes": neg_codes,
        "positive_game": pos_report.get("game"),
        "positive_asset_counts": pos_report.get("asset_counts", {}),
        "companion_weapon_asset_counts": wpn_report.get("asset_counts", {}),
        "positive_errors": len(pos_report.get("errors", [])) + len(wpn_report.get("errors", [])),
    }


def run_live_t4_smoke(
    assetforge_exe: Path,
    verify_exe: Path,
    oat_root: Path,
    t4_game_dir: Path | None,
    out_dir: Path,
) -> dict[str, Any]:
    """Run T4 live OAT Linker smoke pack (v17 xanim, IWI v6, T4 material, T4 weapon, SoundAlias)."""
    linker_exe = oat_root / "Linker.exe"
    unlinker_exe = oat_root / "Unlinker.exe"

    if not linker_exe.is_file() or not unlinker_exe.is_file():
        return {
            "status": "skipped",
            "reason": f"OAT Linker.exe/Unlinker.exe not found under {oat_root}",
        }
    if t4_game_dir is None or not t4_game_dir.is_dir():
        return {
            "status": "skipped",
            "reason": "T4 game directory not provided (--t4-game-dir or AF_T4_GAME_DIR)",
        }

    code_post_gfx = _find_zone_ff(t4_game_dir, "code_post_gfx.ff", ("English", "english", "Common"))
    common_ff = _find_zone_ff(t4_game_dir, "common.ff", ("English", "english", "Common"))
    if code_post_gfx is None or common_ff is None:
        return {
            "status": "skipped",
            "reason": (
                f"Missing T4 stock zones under {t4_game_dir} "
                f"(code_post_gfx={code_post_gfx}, common={common_ff})"
            ),
        }

    # Verify a real stock T4 techset from common.ff / code_post_gfx.ff read-only.
    stock_techset = _select_t4_stock_techset(unlinker_exe, common_ff, code_post_gfx)

    job_dir = out_dir / "live_t4"
    if job_dir.exists():
        shutil.rmtree(job_dir)
    raw_dir = job_dir / "raw"
    (raw_dir / "xanim").mkdir(parents=True, exist_ok=True)
    (raw_dir / "images").mkdir(parents=True, exist_ok=True)
    (raw_dir / "materials").mkdir(parents=True, exist_ok=True)
    (raw_dir / "weapons").mkdir(parents=True, exist_ok=True)
    (raw_dir / "soundaliases").mkdir(parents=True, exist_ok=True)

    # 1. Port synthetic reload xanim to T4 v17 compiled binary xanim.
    anim_src = FIXTURES_DIR / "anims" / "synth_weapon_reload.xanim_export"
    xanim_dst = raw_dir / "xanim" / "af_parity_t4_reload"
    proc = _run_cmd(
        [
            str(assetforge_exe),
            "--json",
            "port-anim",
            "--input",
            str(anim_src),
            "--output",
            str(xanim_dst),
            "--target",
            "t4",
        ]
    )
    _ensure_cli_succeeded(proc, "T4 port-anim")
    if not xanim_dst.is_file():
        raise RuntimeError(f"T4 port-anim did not produce expected xanim at {xanim_dst}")

    # 2. Convert synthetic textures to native T4 IWI v6 (`IWi\x06`).
    tex_dir = FIXTURES_DIR / "textures"
    iwi_specs = [
        ("af_parity_t4_c", tex_dir / "synth_albedo.png", "dxt1", "color"),
        ("af_parity_t4_n", tex_dir / "synth_normal_dx.png", "dxt5", "normal"),
        ("af_parity_t4_s", tex_dir / "synth_roughness.png", "dxt5", "specular"),
    ]
    image_patch_entries: list[dict[str, Any]] = []
    iwd_entries: list[dict[str, Any]] = []
    for img_name, src_png, fmt, semantic in iwi_specs:
        dst_iwi = raw_dir / "images" / f"{img_name}.iwi"
        proc = _run_cmd(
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
                fmt,
            ]
        )
        _ensure_cli_succeeded(proc, f"T4 convert-iwi ({img_name})")
        if not dst_iwi.is_file():
            raise RuntimeError(f"T4 convert-iwi did not produce {dst_iwi}")
        raw_hdr = dst_iwi.read_bytes()[:4]
        if raw_hdr != b"IWi\x06":
            raise AssertionError(f"Expected T4 IWI v6 magic IWi\\x06 on {dst_iwi}, got {raw_hdr!r}")
        image_patch_entries.append(
            {
                "name": img_name,
                "iwi_path": str(dst_iwi),
                "semantic": semantic,
            }
        )
        iwd_entries.append(
            {
                "archive_path": f"images/{img_name}.iwi",
                "source_path": str(dst_iwi),
            }
        )

    # 3. Emit T4 material JSON (`_game: "t4"`, 59 `stateBitsEntry`, verified stock T4 techset).
    mat_name = "mc/af_parity_t4_mat"
    t4_preset_key = "unlit" if stock_techset == "unlit" else "phong"
    mat_obj = _build_material_json_from_preset(
        target="t4",
        preset_key=t4_preset_key,
        mat_name=mat_name,
        color_map="af_parity_t4_c",
        normal_map="af_parity_t4_n",
        spec_map="af_parity_t4_s",
        techset_override=stock_techset,
    )
    if mat_obj.get("_game") != "t4" or len(mat_obj.get("stateBitsEntry", [])) != 59:
        raise AssertionError("T4 material JSON invariant check failed (_game='t4', len(stateBitsEntry)=59)")
    mat_path = raw_dir / "materials" / "mc" / "af_parity_t4_mat.json"
    mat_path.parent.mkdir(parents=True, exist_ok=True)
    mat_path.write_text(json.dumps(mat_obj, indent=2) + "\n", encoding="utf-8")

    # 4. Emit T4 WeaponDef referencing our T4 v17 xanim + verified stock T4 models in common.ff.
    wpn_name = "af_parity_t4_rifle"
    wpn_text = _build_weaponfile_from_template(
        target="t4",
        template_key="rifle",
        overrides={
            "displayName": "AF PARITY T4 RIFLE",
            "gunModel": "viewmodel_usa_colt45_pistol",
            "worldModel": "weapon_usa_colt45_pistol",
            "handModel": "viewmodel_hands",
            "idleAnim": "af_parity_t4_reload",
            "reloadAnim": "af_parity_t4_reload",
        },
    )
    (raw_dir / "weapons" / wpn_name).write_text(wpn_text, encoding="utf-8")

    # 5. Emit T4 SoundAlias rawfile (44-column T4 SoundAlias CSV).
    sa_rel = "soundaliases/af_parity_t4.csv"
    (raw_dir / sa_rel).write_text(_build_t4_soundalias_csv(), encoding="utf-8")

    # 6. Build PackBuildSpec JSON for `assetforge.exe build-pack` (T4).
    zone_name = "af_parity_t4"
    iwd_path = job_dir / f"iw_{zone_name}.iwd"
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
            "materials": [mat_name],
            "images": [s[0] for s in iwi_specs],
            "xanims": ["af_parity_t4_reload"],
            "weapons": [wpn_name],
            "xmodels": [],
        },
        "image_patches": image_patch_entries,
        "iwd_entries": iwd_entries,
        "iwd_compress": True,
        "iwd_filename": iwd_path.name,
    }
    spec_path = job_dir / "pack_spec.json"
    spec_path.write_text(json.dumps(spec, indent=2) + "\n", encoding="utf-8")

    # 7. Link, apply `patch_t4_ff_gfx_images`, build `.iwd`, and verify via `build-pack`.
    build_proc = _run_cmd(
        [
            str(assetforge_exe),
            "--json",
            "build-pack",
            "--spec",
            str(spec_path),
            "--out-dir",
            str(job_dir),
            "--load-zone",
            str(code_post_gfx),
            "--load-zone",
            str(common_ff),
            "--linker",
            str(linker_exe),
            "--unlinker",
            str(unlinker_exe),
            "--zone-verify",
            str(verify_exe),
            "--iwd-out",
            str(iwd_path),
        ]
    )
    _ensure_cli_succeeded(build_proc, "T4 build-pack")
    build_report = _parse_json_stdout(build_proc, "T4 build-pack")
    if build_report.get("ok") is not True:
        raise AssertionError(f"T4 build-pack reported ok=false: {build_report}")

    ff_path = job_dir / "zone_out" / zone_name / f"{zone_name}.ff"
    if not ff_path.is_file():
        raise AssertionError(f"Expected T4 FastFile at {ff_path}")
    if not iwd_path.is_file():
        raise AssertionError(f"Expected T4 .iwd archive at {iwd_path}")

    # 8. Independent Unlinker.exe --skip-obj check confirming `(T4)`.
    unlink_out = job_dir / "unlink_verify"
    unlink_proc = _run_cmd(
        [
            str(unlinker_exe),
            "--skip-obj",
            "-l",
            str(code_post_gfx),
            "-l",
            str(common_ff),
            "-o",
            str(unlink_out),
            str(ff_path),
        ]
    )
    unlink_combined = (unlink_proc.stdout or "") + "\n" + (unlink_proc.stderr or "")
    if unlink_proc.returncode != 0:
        raise AssertionError(
            f"T4 Unlinker --skip-obj failed (rc={unlink_proc.returncode}): {unlink_combined[:600]}"
        )
    if "(T4)" not in unlink_combined:
        raise AssertionError(
            f"T4 Unlinker output did not confirm '(T4)': {unlink_combined[:400]}"
        )

    # 9. Independent af_zone_verify.exe --json --iwd check.
    pos_proc = _run_cmd([str(verify_exe), str(ff_path), "--json", "--iwd", str(iwd_path)])
    pos_report = _parse_json_stdout(pos_proc, "af_zone_verify (patched T4)")
    if pos_proc.returncode != 0 or pos_report.get("ok") is not True:
        raise AssertionError(
            f"Patched T4 af_zone_verify failed (rc={pos_proc.returncode}): "
            f"errors={pos_report.get('errors', [])}"
        )
    if pos_report.get("game") != "T4":
        raise AssertionError(f"Expected game='T4', got {pos_report.get('game')!r}")
    if len(pos_report.get("errors", [])) != 0:
        raise AssertionError(f"Expected 0 errors on patched T4 .ff, got {pos_report['errors']}")

    return {
        "status": "passed",
        "stock_techset": stock_techset,
        "ff_path": str(ff_path),
        "ff_bytes": ff_path.stat().st_size,
        "iwd_path": str(iwd_path),
        "positive_game": pos_report.get("game"),
        "positive_asset_counts": pos_report.get("asset_counts", {}),
        "positive_errors": len(pos_report.get("errors", [])),
    }


def run_live_oat_smoke(
    assetforge_exe: Path | None,
    verify_exe: Path | None,
    oat_root: Path | None,
    t5_game_dir: Path | None,
    t4_game_dir: Path | None,
    out_dir: Path,
) -> dict[str, Any]:
    """Run both T5 and T4 live offline OAT smoke packs and return a structured result dict."""
    if assetforge_exe is None or not assetforge_exe.is_file():
        return {
            "status": "failed",
            "error": "assetforge executable not found (pass --assetforge or AF_ASSETFORGE_EXE)",
        }
    if verify_exe is None or not verify_exe.is_file():
        return {
            "status": "skipped",
            "reason": "af_zone_verify executable not found (pass --verify-exe or AF_ZONE_VERIFY_EXE)",
        }
    if oat_root is None or not oat_root.is_dir():
        return {
            "status": "skipped",
            "reason": "OAT root directory not provided (pass --oat-root or AF_OAT_ROOT)",
        }

    out_dir.mkdir(parents=True, exist_ok=True)
    results: dict[str, Any] = {}
    errors: list[str] = []

    try:
        results["t5"] = run_live_t5_smoke(assetforge_exe, verify_exe, oat_root, t5_game_dir, out_dir)
    except Exception as exc:  # noqa: BLE001
        results["t5"] = {"status": "failed", "error": str(exc)}
        errors.append(f"t5: {exc}")

    try:
        results["t4"] = run_live_t4_smoke(assetforge_exe, verify_exe, oat_root, t4_game_dir, out_dir)
    except Exception as exc:  # noqa: BLE001
        results["t4"] = {"status": "failed", "error": str(exc)}
        errors.append(f"t4: {exc}")

    statuses = {results["t5"]["status"], results["t4"]["status"]}
    if "failed" in statuses:
        overall = "failed"
    elif statuses == {"skipped"}:
        overall = "skipped"
    else:
        overall = "passed"

    payload: dict[str, Any] = {
        "status": overall,
        "t5": results["t5"],
        "t4": results["t4"],
    }
    if errors:
        payload["errors"] = errors
    return payload


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Run live offline OAT v0.32.0 T5 and T4 smoke pack compiles and verifications."
    )
    parser.add_argument("--assetforge", type=Path, default=None, help="Path to assetforge.exe")
    parser.add_argument("--verify-exe", type=Path, default=None, help="Path to af_zone_verify.exe")
    parser.add_argument("--oat-root", type=Path, default=None, help="Path to OpenAssetTools directory")
    parser.add_argument("--t5-game-dir", type=Path, default=None, help="Path to retail BO1 (T5) install")
    parser.add_argument("--t4-game-dir", type=Path, default=None, help="Path to retail WaW (T4) install")
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=REPO_ROOT / "build" / "parity",
        help="Output directory strictly under build/ (default: build/parity)",
    )
    parser.add_argument("--json", action="store_true", help="Emit JSON summary to stdout")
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

    report = run_live_oat_smoke(
        assetforge_exe=assetforge_exe,
        verify_exe=verify_exe,
        oat_root=oat_root,
        t5_game_dir=t5_dir,
        t4_game_dir=t4_dir,
        out_dir=args.out_dir.resolve(),
    )

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(f"Live OAT Smoke Suite: {report['status'].upper()}")
        for key in ("t5", "t4"):
            sub = report.get(key)
            if isinstance(sub, dict):
                st = sub.get("status", "unknown").upper()
                detail = sub.get("error") or sub.get("reason") or sub.get("ff_path", "")
                print(f"  [{st}] {key}: {detail}")

    return 0 if report["status"] in ("passed", "skipped") else 1


if __name__ == "__main__":
    sys.exit(main())
