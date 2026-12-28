//! High-level reusable asset porting, baking, inspection, audio, weapon/enemy packaging,
//! pool-budget auditing, and OAT FastFile build+verify pipelines for `af-cli` (`assetforge.exe`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use af_audio_weapons::{
    audit_pool_budget, build_dual_wield_pair, build_pap_variant, generate_soundalias_csv,
    parse_soundalias_csv, parse_weaponfile_named, probe_audio_file, probe_wav_header,
    serialize_weaponfile, transcode_audio_batch, validate_soundaliases, AudioTranscodeJob,
    BudgetAuditReport, BudgetAuditRequest, PoolBudgetConfig, TranscodeOptions, TranscodeReceipt,
    WeaponBuilder,
};
use af_core::{
    hash_bytes, hash_file, par_map_with_progress, AfAnim, AfAudioFormat, AfDiagnostic, AfError,
    AfIwiFlags, AfMaterial, AfMaterialClass, AfMesh, AfNotetrack, AfPackManifest, AfPbrInputs,
    AfPixelFormat, AfResult, AfSoundAlias, Mat3, PoolCounts, Quat, RigProfile, TargetGame,
    ToolRegistry, Vec3, MAX_COD_BONES,
};
use af_formats::{
    detect_and_load_anim, detect_and_load_mesh, import_fbx_via_blender, parse_gdt,
    read_compiled_xanim, write_compiled_xanim, write_glb, write_obj, write_seanim, write_semodel,
    write_t4_xanim_export, write_xanim_bin, write_xanim_export, write_xmodel_bin,
    write_xmodel_export, ObjOptions,
};
use af_materials::{
    bake_pbr_to_legacy, compute_diff_heatmap, compute_psnr, decode_format,
    decode_iwi_mip0_to_rgba, deduplicate_materials, emit_oat_material_json,
    encode_rgba_to_iwi_with_mip0, extract_channel_preview, mip_count_2d, pack_texture_atlas,
    read_iwi, render_pbr_contact_sheet, AtlasInput, DedupeReport, LoadedPbrMaps, PbrBakeConfig,
    RgbaImageBuf, IWI_MAGIC, IWI_VERSION_T4, IWI_VERSION_T5,
};
use af_rig::{
    collapse_skeleton_to_limit, generate_lod_qem, prepare_articulated_weapon,
    rebind_to_target_bind_pose, retarget_viewmodel_anim_with_options, run_blender_decimate_glb,
    AlignOptions, BoneMapPreset, CollapseReport, RetargetReport, ViewhandsWorldFrame,
    ViewmodelAnimMode, ViewmodelRetargetOptions, WeaponPrepOptions, WeaponPrepReport,
    WEAPON_HARD_MAX_BONES,
};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::staging::IgnoreAssetEntry;
use crate::ff_patcher::{
    decompress_fastfile_payload, patch_t4_ff_gfx_images, patch_t5_ff_gfx_images,
    patch_t5_ff_xmodel_highmip_bounds, read_fastfile_header, GfxImagePatchReport,
    HighMipPatchReport, ImagePatchEntry, ImageSemantic, FASTFILE_MAGIC,
};
use crate::iwd::{build_iwd_archive, list_iwd_entries, IwdEntry, IwdReceipt};
use crate::lmse::LmseManifest;
use crate::oat_driver::{run_oat_linker, OatRunResult};
use crate::staging::{
    stage_oat_project, PartClassificationEntry, StageSpec, StagedProject, XModelLodStage,
    XModelStageEntry, XModelType,
};
use crate::verify::{run_zone_verify, verify_pack_end_to_end, PackVerificationReceipt};

const T4_TECHSETS_JSON: &str = include_str!("../../../presets/techsets/t4_techsets.json");
const T5_TECHSETS_JSON: &str = include_str!("../../../presets/techsets/t5_techsets.json");

const BONEMAP_T9_TO_T5_HUMANOID: &str =
    include_str!("../../../presets/bonemaps/t9_to_t5_humanoid.json");
const BONEMAP_T9_TO_T5_QUADRUPED: &str =
    include_str!("../../../presets/bonemaps/t9_to_t5_quadruped.json");
const BONEMAP_T9_TO_T4_HUMANOID: &str =
    include_str!("../../../presets/bonemaps/t9_to_t4_humanoid.json");
const BONEMAP_MIXAMO_TO_T5: &str = include_str!("../../../presets/bonemaps/mixamo_to_t5.json");
const BONEMAP_MIXAMO_TO_T4: &str = include_str!("../../../presets/bonemaps/mixamo_to_t4.json");
const BONEMAP_T9_TO_T5_VIEWMODEL: &str =
    include_str!("../../../presets/bonemaps/t9_to_t5_viewmodel.json");

const BLENDER_FBX_BRIDGE_PY: &str =
    include_str!("../../../presets/blender/blender_fbx_bridge.py");
const BLENDER_DECIMATE_SKINNED_PY: &str =
    include_str!("../../../presets/blender/blender_decimate_skinned.py");

/// Load embedded OAT techset presets for T4 or T5.
pub fn load_techset_presets(target: TargetGame) -> AfResult<serde_json::Value> {
    let raw = match target {
        TargetGame::T4 => T4_TECHSETS_JSON,
        TargetGame::T5 => T5_TECHSETS_JSON,
    };
    Ok(serde_json::from_str(raw)?)
}

/// Load a built-in bonemap preset by ID (hydrating sibling target skeletons automatically).
pub fn load_builtin_bonemap(id: &str) -> AfResult<BoneMapPreset> {
    let key = id.trim().to_ascii_lowercase();
    let raw = match key.as_str() {
        "t9_to_t5_humanoid" | "humanoid_t5" | "t5_humanoid" => BONEMAP_T9_TO_T5_HUMANOID,
        "t9_to_t5_quadruped" | "quadruped_t5" | "t5_quadruped" | "quadruped" => {
            BONEMAP_T9_TO_T5_QUADRUPED
        }
        "t9_to_t4_humanoid" | "humanoid_t4" | "t4_humanoid" => BONEMAP_T9_TO_T4_HUMANOID,
        "mixamo_to_t5" => BONEMAP_MIXAMO_TO_T5,
        "mixamo_to_t4" => BONEMAP_MIXAMO_TO_T4,
        "t9_to_t5_viewmodel" | "viewmodel_t5" => BONEMAP_T9_TO_T5_VIEWMODEL,
        other => {
            return Err(AfError::invalid_input(format!(
                "unknown built-in bonemap preset '{other}' (available: t9_to_t5_humanoid, t9_to_t5_quadruped, t9_to_t4_humanoid, mixamo_to_t5, mixamo_to_t4, t9_to_t5_viewmodel)"
            )));
        }
    };
    let mut preset: BoneMapPreset = serde_json::from_str(raw)?;
    if preset.target_skeleton.is_empty() {
        if let Some(ref ref_id) = preset.target_skeleton_preset.clone() {
            if let Ok(parent_preset) = load_builtin_bonemap(ref_id) {
                preset.target_skeleton = parent_preset.target_skeleton;
            }
        }
    }
    preset.validate()?;
    Ok(preset)
}

/// Select the default built-in bonemap preset for a target game and rig profile.
pub fn default_bonemap_for_profile(
    target: TargetGame,
    profile: RigProfile,
) -> AfResult<Option<BoneMapPreset>> {
    let id = match (target, profile) {
        (TargetGame::T5, RigProfile::Humanoid) => Some("t9_to_t5_humanoid"),
        (TargetGame::T4, RigProfile::Humanoid) => Some("t9_to_t4_humanoid"),
        (TargetGame::T5 | TargetGame::T4, RigProfile::Quadruped) => Some("t9_to_t5_quadruped"),
        (TargetGame::T5 | TargetGame::T4, RigProfile::Viewmodel) => Some("t9_to_t5_viewmodel"),
        (_, RigProfile::ArticulatedWeapon | RigProfile::RigidProp) => None,
    };
    match id {
        Some(name) => Ok(Some(load_builtin_bonemap(name)?)),
        None => Ok(None),
    }
}

/// Locate a Blender helper script on disk or materialize the embedded fallback in a temp directory.
pub fn resolve_blender_script(script_name: &str) -> AfResult<PathBuf> {
    let mut candidates = Vec::new();
    candidates.push(PathBuf::from("presets").join("blender").join(script_name));
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..5 {
            if let Some(dir) = cur {
                candidates.push(dir.join("presets").join("blender").join(script_name));
                cur = dir.parent();
            } else {
                break;
            }
        }
    }
    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }

    let embedded = match script_name {
        "blender_fbx_bridge.py" => BLENDER_FBX_BRIDGE_PY,
        "blender_decimate_skinned.py" => BLENDER_DECIMATE_SKINNED_PY,
        other => {
            return Err(AfError::invalid_input(format!(
                "unknown Blender helper script '{other}'"
            )));
        }
    };
    let scratch_dir = std::env::temp_dir().join("cod_assetforge_scripts");
    fs::create_dir_all(&scratch_dir)?;
    let out_path = scratch_dir.join(script_name);
    fs::write(&out_path, embedded)?;
    Ok(out_path)
}

/// Parse a material class string (from CLI or UI) into `AfMaterialClass`.
pub fn parse_material_class(raw: &str) -> AfResult<AfMaterialClass> {
    match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "weapon_hero" | "weapon" | "hero" => Ok(AfMaterialClass::WeaponHero),
        "lit_opaque" | "opaque" | "phong" | "lit" => Ok(AfMaterialClass::LitOpaque),
        "alpha_cutout" | "cutout" | "alphatest" | "alpha_test" => Ok(AfMaterialClass::AlphaCutout),
        "alpha_blend" | "blend" | "glass" | "transparent" => Ok(AfMaterialClass::AlphaBlend),
        "reflex_sight" | "reflex" | "optic" | "reticle" => Ok(AfMaterialClass::ReflexSight),
        "emissive_replace" | "unlit" | "unlit_replace" | "emissive" => {
            Ok(AfMaterialClass::EmissiveReplace)
        }
        "emissive_add" | "unlit_add" | "additive" => Ok(AfMaterialClass::EmissiveAdd),
        "animated_camo" | "camo" | "flipbook" => Ok(AfMaterialClass::AnimatedCamo),
        other => Err(AfError::invalid_input(format!(
            "unknown material class '{other}' (expected weapon_hero, lit_opaque, alpha_cutout, alpha_blend, reflex_sight, emissive_replace, emissive_add, animated_camo)"
        ))),
    }
}

/// Sanitize a file stem into a clean CoD asset identifier (`[a-z0-9_]`).
pub fn sanitize_asset_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if matches!(ch, '_' | '-' | ' ' | '.') && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        String::from("af_asset")
    } else {
        trimmed
    }
}

// ============================================================================
// 1. Asset Inspection
// ============================================================================

/// Detect the container format by magic bytes and extension, and return a structured JSON summary.
pub fn inspect_path(path: &Path, registry: &ToolRegistry) -> AfResult<serde_json::Value> {
    if !path.is_file() {
        return Err(AfError::invalid_input(format!(
            "asset path '{}' does not exist or is not a file",
            path.display()
        )));
    }

    let meta = fs::metadata(path)?;
    let file_size = meta.len();
    let sha256 = hash_file(path)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();

    let raw = fs::read(path)?;

    // FastFile (.ff / IWffu100)
    if ext == "ff" || raw.starts_with(FASTFILE_MAGIC) {
        let hdr = read_fastfile_header(path)?;
        // Verify RFC 1950 zlib stream integrity and 36-byte XFile header.
        let _xfile = decompress_fastfile_payload(&raw, hdr.target)?;
        let zone_verify = if let Some(verifier) = registry.af_zone_verify.path.as_deref() {
            let rep = run_zone_verify(verifier, path, None, None)?;
            if !rep.ok {
                let reason = if !rep.errors.is_empty() {
                    rep.errors.join("; ")
                } else {
                    String::from("af_zone_verify reported ok=false")
                };
                return Err(AfError::verify(format!(
                    "FastFile '{}' failed zone verification: {reason}",
                    path.display()
                )));
            }
            Some(serde_json::to_value(rep)?)
        } else {
            None
        };
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "fastfile",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "target": hdr.target,
            "version": hdr.version,
            "zone_verify": zone_verify,
        }));
    }

    // IWD archive (.iwd)
    if ext == "iwd" {
        let entries = list_iwd_entries(path)?;
        let preview: Vec<_> = entries.iter().take(64).collect();
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "iwd",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "entry_count": entries.len(),
            "entries_preview": preview,
        }));
    }

    // Native IWI (.iwi / IWi magic)
    if ext == "iwi" || raw.starts_with(&IWI_MAGIC) {
        let (tex, version) = read_iwi(&raw)?;
        let target = if version == 6 {
            TargetGame::T4
        } else {
            TargetGame::T5
        };
        let mip_sizes: Vec<usize> = tex.mipmaps.iter().map(Vec::len).collect();
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "iwi",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "iwi_version": version,
            "target": target,
            "width": tex.width,
            "height": tex.height,
            "depth": tex.depth,
            "format": tex.format,
            "flags": tex.flags,
            "gamma": tex.gamma,
            "mip_count": tex.mipmaps.len(),
            "mip_byte_sizes": mip_sizes,
        }));
    }

    // GDT database (.gdt)
    if ext == "gdt" {
        let text = std::str::from_utf8(&raw).map_err(|e| {
            AfError::parse(format!(
                "GDT file '{}' is not valid UTF-8: {e}",
                path.display()
            ))
        })?;
        let db = parse_gdt(text)?;
        let image_names: Vec<&str> = db.images.values().map(|i| i.name.as_str()).collect();
        let material_names: Vec<&str> = db.materials.values().map(|m| m.name.as_str()).collect();
        let weapon_names: Vec<&str> = db.weapons.values().map(|w| w.name.as_str()).collect();
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "gdt",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "entry_count": db.entries.len(),
            "image_count": db.images.len(),
            "material_count": db.materials.len(),
            "weapon_count": db.weapons.len(),
            "images": image_names,
            "materials": material_names,
            "weapons": weapon_names,
        }));
    }

    // WeaponDef (WEAPONFILE\ magic)
    if raw.starts_with(b"WEAPONFILE\\") {
        let text = String::from_utf8_lossy(&raw);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("weapon");
        let wpn = parse_weaponfile_named(stem, &text, TargetGame::T5)?;
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "weapondef",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "name": wpn.name,
            "display_name": wpn.display_name,
            "weapon_class": wpn.weapon_class,
            "fire_type": wpn.fire_type,
            "view_model": wpn.view_model,
            "world_model": wpn.world_model,
            "damage": wpn.damage,
            "clip_size": wpn.clip_size,
            "max_ammo": wpn.max_ammo,
            "start_ammo": wpn.start_ammo,
            "hide_tags": wpn.hide_tags,
            "anim_count": wpn.anims.len(),
            "sound_count": wpn.sounds.len(),
            "is_dual_wield": wpn.is_dual_wield,
            "is_pap_variant": wpn.is_pap_variant,
        }));
    }

    // Audio (.wav, .ogg, .flac, .mp3, or RIFF WAVE magic)
    if matches!(ext.as_str(), "wav" | "ogg" | "flac" | "mp3")
        || (raw.len() >= 12 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE")
    {
        let ffprobe = registry
            .ffprobe
            .path
            .as_deref()
            .unwrap_or_else(|| Path::new(""));
        let info = probe_audio_file(ffprobe, path)?;
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "audio",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "sample_rate": info.sample_rate,
            "channels": info.channels,
            "duration_secs": info.duration_secs,
            "codec": info.codec,
            "bit_depth": info.bit_depth,
        }));
    }

    // Standard raster images (.png, .tga, .jpg, .jpeg, .bmp, .tif, .tiff)
    if matches!(
        ext.as_str(),
        "png" | "tga" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff"
    ) {
        let img = RgbaImageBuf::from_file(path)?;
        let has_alpha_variation = img.data.as_chunks::<4>().0.iter().any(|px| px[3] != 255);
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "image",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "width": img.width,
            "height": img.height,
            "is_pow2": img.width.is_power_of_two() && img.height.is_power_of_two(),
            "has_alpha_variation": has_alpha_variation,
        }));
    }

    // FBX via Blender bridge if available
    if ext == "fbx" {
        if let Ok(blender) = registry.require_blender() {
            let script = resolve_blender_script("blender_fbx_bridge.py")?;
            let mesh = import_fbx_via_blender(blender, &script, path, &std::env::temp_dir())?;
            return Ok(summarize_mesh(
                path, &file_name, file_size, &sha256, "fbx", &mesh,
            ));
        }
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "fbx",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "note": "Blender not configured; install or pass --blender to inspect FBX geometry",
        }));
    }

    // SoundAlias CSV
    if ext == "csv" {
        let text = String::from_utf8_lossy(&raw);
        let (target, aliases) = if let Ok(a) = parse_soundalias_csv(&text, TargetGame::T5) {
            (TargetGame::T5, a)
        } else {
            (
                TargetGame::T4,
                parse_soundalias_csv(&text, TargetGame::T4)?,
            )
        };
        let diags = validate_soundaliases(&aliases);
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "soundalias_csv",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "target": target,
            "alias_count": aliases.len(),
            "diagnostics": diags,
        }));
    }

    // JSON files (viewhands pose JSON, pack manifest, bonemap, or generic JSON)
    if ext == "json" {
        let val: serde_json::Value = serde_json::from_slice(&raw)?;
        if val.get("frames").and_then(serde_json::Value::as_array).is_some()
            && (val.get("bo1_reference_constants").is_some() || val.get("source_rig").is_some())
        {
            let frames = val["frames"].as_array().map_or(0, Vec::len);
            let bone_count = val["frames"]
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|f| f.get("bones"))
                .and_then(serde_json::Value::as_object)
                .map_or(0, serde_json::Map::len);
            return Ok(serde_json::json!({
                "ok": true,
                "kind": "viewhands_pose_json",
                "path": path,
                "file_name": file_name,
                "file_size": file_size,
                "sha256": sha256,
                "name": val.get("name").and_then(serde_json::Value::as_str).unwrap_or_default(),
                "fps": val.get("fps").and_then(serde_json::Value::as_f64).unwrap_or(30.0),
                "frame_count": frames,
                "bone_count": bone_count,
                "source_rig": val.get("source_rig"),
                "target_rig": val.get("target_rig"),
            }));
        }
        return Ok(serde_json::json!({
            "ok": true,
            "kind": "json",
            "path": path,
            "file_name": file_name,
            "file_size": file_size,
            "sha256": sha256,
            "top_level_keys": val.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()),
        }));
    }

    // Try explicit animation extensions or compiled xanim header first when matching
    let looks_like_anim_ext = matches!(ext.as_str(), "xanim_bin" | "xanim_export" | "seanim" | "xanim");
    let looks_like_compiled_xanim = ext.is_empty()
        && raw.len() >= 10
        && matches!(u16::from_le_bytes([raw[0], raw[1]]), 17 | 19);

    if looks_like_anim_ext || looks_like_compiled_xanim {
        if let Ok((anim, target)) = read_compiled_xanim(&raw) {
            let ver = if target == TargetGame::T4 { 17 } else { 19 };
            return Ok(summarize_anim(
                path,
                &file_name,
                file_size,
                &sha256,
                &format!("compiled_xanim_v{ver}"),
                Some(target),
                &anim,
            ));
        }
        if let Ok(anim) = detect_and_load_anim(path) {
            return Ok(summarize_anim(
                path, &file_name, file_size, &sha256, &ext, None, &anim,
            ));
        }
    }

    // Try model formats (.xmodel_bin, .xmodel_export, .semodel, .glb, .gltf, .obj)
    if let Ok(mesh) = detect_and_load_mesh(path) {
        let fmt = if ext.is_empty() { "xmodel" } else { ext.as_str() };
        return Ok(summarize_mesh(
            path, &file_name, file_size, &sha256, fmt, &mesh,
        ));
    }

    // Fallback to animation sniff (for extensionless or misnamed animation files)
    if let Ok((anim, target)) = read_compiled_xanim(&raw) {
        let ver = if target == TargetGame::T4 { 17 } else { 19 };
        return Ok(summarize_anim(
            path,
            &file_name,
            file_size,
            &sha256,
            &format!("compiled_xanim_v{ver}"),
            Some(target),
            &anim,
        ));
    }
    if let Ok(anim) = detect_and_load_anim(path) {
        let fmt = if ext.is_empty() { "xanim" } else { ext.as_str() };
        return Ok(summarize_anim(
            path, &file_name, file_size, &sha256, fmt, None, &anim,
        ));
    }

    Err(AfError::format(format!(
        "unrecognized asset format for '{}'",
        path.display()
    )))
}

fn summarize_mesh(
    path: &Path,
    file_name: &str,
    file_size: u64,
    sha256: &str,
    format: &str,
    mesh: &AfMesh,
) -> serde_json::Value {
    let aabb = mesh.compute_aabb();
    let size = if aabb.min.x <= aabb.max.x && aabb.min.y <= aabb.max.y && aabb.min.z <= aabb.max.z {
        aabb.max - aabb.min
    } else {
        Vec3::ZERO
    };
    let bone_count = mesh.skeleton.len();
    let validation = mesh.validate();
    let bones_preview: Vec<&str> = mesh
        .skeleton
        .bones
        .iter()
        .take(32)
        .map(|b| b.name.as_str())
        .collect();
    let material_names: Vec<&str> = mesh.materials.iter().map(|m| m.name.as_str()).collect();
    serde_json::json!({
        "ok": true,
        "kind": "xmodel",
        "format": format,
        "path": path,
        "file_name": file_name,
        "file_size": file_size,
        "sha256": sha256,
        "name": mesh.name,
        "bone_count": bone_count,
        "within_cod_bone_limit": bone_count <= MAX_COD_BONES,
        "surface_count": mesh.surfaces.len(),
        "vertex_count": mesh.total_verts(),
        "triangle_count": mesh.total_tris(),
        "material_count": mesh.materials.len(),
        "materials": material_names,
        "bones_preview": bones_preview,
        "aabb_min": aabb.min.to_array(),
        "aabb_max": aabb.max.to_array(),
        "aabb_size": size.to_array(),
        "validation_ok": validation.is_ok(),
        "validation_error": validation.err().map(|e| e.to_string()),
    })
}

fn summarize_anim(
    path: &Path,
    file_name: &str,
    file_size: u64,
    sha256: &str,
    format: &str,
    target: Option<TargetGame>,
    anim: &AfAnim,
) -> serde_json::Value {
    let bone_names: Vec<&str> = anim
        .tracks
        .iter()
        .take(64)
        .map(|t| t.bone_name.as_str())
        .collect();
    serde_json::json!({
        "ok": true,
        "kind": "xanim",
        "format": format,
        "target": target,
        "path": path,
        "file_name": file_name,
        "file_size": file_size,
        "sha256": sha256,
        "name": anim.name,
        "fps": anim.fps,
        "frame_count": anim.frame_count,
        "duration_secs": if anim.fps > 0.0 { anim.frame_count as f32 / anim.fps } else { 0.0 },
        "track_count": anim.tracks.len(),
        "notetrack_count": anim.notetracks.len(),
        "looped": anim.looped,
        "delta": anim.delta,
        "left_hand_grip_ik": anim.left_hand_grip_ik,
        "streamable": anim.streamable,
        "anim_type": anim.anim_type,
        "bones_preview": bone_names,
        "notetracks": anim.notetracks,
    })
}

// ============================================================================
// 2. Model Porting Pipeline
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelOutputFormat {
    Glb,
    XModelExport,
    XModelBin,
    SeModel,
    Obj,
}

impl ModelOutputFormat {
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Glb => "glb",
            Self::XModelExport => "xmodel_export",
            Self::XModelBin => "xmodel_bin",
            Self::SeModel => "semodel",
            Self::Obj => "obj",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "glb" | "gltf" => Some(Self::Glb),
            "xmodel_export" => Some(Self::XModelExport),
            "xmodel_bin" => Some(Self::XModelBin),
            "semodel" => Some(Self::SeModel),
            "obj" => Some(Self::Obj),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortModelOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    #[serde(default)]
    pub rig_profile: RigProfile,
    #[serde(default = "default_max_bones_u16")]
    pub max_bones: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonemap_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonemap_preset: Option<String>,
    #[serde(default = "default_true")]
    pub strip_offcamera: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_root_bone: Option<String>,
    #[serde(default = "default_true")]
    pub is_viewmodel: bool,
    #[serde(default = "default_true")]
    pub rebind_target_pose: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fk_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_pelvis_z: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimate_target_verts: Option<u32>,
    #[serde(default)]
    pub use_blender_decimate: bool,
    #[serde(default)]
    pub lod_ratios: Vec<f32>,
    #[serde(default = "default_true")]
    pub deduplicate_materials: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<ModelOutputFormat>,
    #[serde(default)]
    pub emit_oat_xmodel_json: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
}

const fn default_max_bones_u16() -> usize {
    MAX_COD_BONES
}

const fn default_true() -> bool {
    true
}

impl Default for PortModelOptions {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output: PathBuf::new(),
            target: TargetGame::T5,
            rig_profile: RigProfile::Humanoid,
            max_bones: MAX_COD_BONES,
            bonemap_path: None,
            bonemap_preset: None,
            strip_offcamera: true,
            weapon_root_bone: None,
            is_viewmodel: true,
            rebind_target_pose: true,
            fk_preset: None,
            target_height: None,
            target_pelvis_z: None,
            decimate_target_verts: None,
            use_blender_decimate: false,
            lod_ratios: Vec::new(),
            deduplicate_materials: true,
            output_format: None,
            emit_oat_xmodel_json: false,
            model_name: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortModelReceipt {
    pub ok: bool,
    pub model_name: String,
    pub target: TargetGame,
    pub rig_profile: RigProfile,
    pub output_format: ModelOutputFormat,
    pub output_path: PathBuf,
    pub output_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oat_xmodel_json_path: Option<PathBuf>,
    #[serde(default)]
    pub lod_paths: Vec<PathBuf>,
    pub original_bones: usize,
    pub final_bones: usize,
    pub original_verts: usize,
    pub final_verts: usize,
    pub original_tris: usize,
    pub final_tris: usize,
    pub original_materials: usize,
    pub final_materials: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapse_report: Option<CollapseReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retarget_report: Option<RetargetReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_prep_report: Option<WeaponPrepReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_report: Option<DedupeReport>,
    pub decimated: bool,
    pub elapsed_ms: u64,
}

fn load_mesh_with_fbx_support(path: &Path, registry: &ToolRegistry) -> AfResult<AfMesh> {
    if !path.is_file() {
        return Err(AfError::invalid_input(format!(
            "input model '{}' does not exist",
            path.display()
        )));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "fbx" {
        let blender = registry.require_blender()?;
        let script = resolve_blender_script("blender_fbx_bridge.py")?;
        import_fbx_via_blender(blender, &script, path, &std::env::temp_dir())
    } else {
        detect_and_load_mesh(path)
    }
}

fn write_mesh_to_format(mesh: &AfMesh, path: &Path, format: ModelOutputFormat) -> AfResult<u64> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    match format {
        ModelOutputFormat::Glb => {
            let bytes = write_glb(mesh)?;
            fs::write(path, &bytes)?;
            Ok(bytes.len() as u64)
        }
        ModelOutputFormat::XModelExport => {
            let text = write_xmodel_export(mesh);
            fs::write(path, text.as_bytes())?;
            Ok(text.len() as u64)
        }
        ModelOutputFormat::XModelBin => {
            let bytes = write_xmodel_bin(mesh, true)?;
            fs::write(path, &bytes)?;
            Ok(bytes.len() as u64)
        }
        ModelOutputFormat::SeModel => {
            let bytes = write_semodel(mesh)?;
            fs::write(path, &bytes)?;
            Ok(bytes.len() as u64)
        }
        ModelOutputFormat::Obj => {
            let mtl_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| format!("{s}.mtl"));
            let (obj_txt, mtl_txt) = write_obj(mesh, mtl_name.as_deref(), &ObjOptions::default());
            fs::write(path, obj_txt.as_bytes())?;
            if let Some(mtl) = mtl_name {
                let mtl_path = path.with_file_name(mtl);
                fs::write(&mtl_path, mtl_txt.as_bytes())?;
            }
            Ok(obj_txt.len() as u64)
        }
    }
}

/// Port and retarget a 3D model into a CoD T4/T5 ready asset.
pub fn port_model_pipeline(
    opts: &PortModelOptions,
    registry: &ToolRegistry,
) -> AfResult<PortModelReceipt> {
    let start = Instant::now();
    if opts.max_bones == 0 || opts.max_bones > MAX_COD_BONES {
        return Err(AfError::BoneLimitExceeded {
            asset: opts.input.display().to_string(),
            count: opts.max_bones,
            limit: MAX_COD_BONES,
        });
    }

    let mut mesh = load_mesh_with_fbx_support(&opts.input, registry)?;
    if let Some(ref custom_name) = opts.model_name {
        if !custom_name.trim().is_empty() {
            mesh.name = custom_name.trim().to_string();
        }
    }
    if mesh.name.trim().is_empty() {
        let stem = opts
            .input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("af_model");
        mesh.name = sanitize_asset_id(stem);
    }

    let original_bones = mesh.skeleton.len();
    let original_verts = mesh.total_verts();
    let original_tris = mesh.total_tris();
    let original_materials = mesh.materials.len();

    let mut collapse_report = None;
    let mut retarget_report = None;
    let mut weapon_prep_report = None;

    match opts.rig_profile {
        RigProfile::ArticulatedWeapon | RigProfile::Viewmodel => {
            let wp_opts = WeaponPrepOptions {
                root_bone: opts
                    .weapon_root_bone
                    .clone()
                    .unwrap_or_else(|| String::from("j_gun")),
                strip_offcamera: opts.strip_offcamera,
                is_viewmodel: opts.is_viewmodel,
                max_bones: opts.max_bones.min(WEAPON_HARD_MAX_BONES),
                ..Default::default()
            };
            weapon_prep_report = Some(prepare_articulated_weapon(&mut mesh, &wp_opts)?);
        }
        RigProfile::Humanoid | RigProfile::Quadruped => {
            let preset = if let Some(ref p) = opts.bonemap_path {
                BoneMapPreset::load_from_file(p)?
            } else if let Some(ref id) = opts.bonemap_preset {
                load_builtin_bonemap(id)?
            } else {
                default_bonemap_for_profile(opts.target, opts.rig_profile)?
                    .unwrap_or_default()
            };

            if opts.rebind_target_pose && !preset.target_skeleton.is_empty() {
                let target_skel = preset.build_target_skeleton()?;
                if target_skel.len() <= opts.max_bones {
                    let align_opts = AlignOptions {
                        target_height: opts.target_height,
                        target_pelvis_z: opts.target_pelvis_z,
                        fk_preset: opts.fk_preset.clone(),
                        ..Default::default()
                    };
                    retarget_report = Some(rebind_to_target_bind_pose(
                        &mut mesh,
                        &target_skel,
                        &preset,
                        &align_opts,
                    )?);
                } else {
                    collapse_report =
                        Some(collapse_skeleton_to_limit(&mut mesh, &preset, opts.max_bones)?);
                }
            } else {
                collapse_report =
                    Some(collapse_skeleton_to_limit(&mut mesh, &preset, opts.max_bones)?);
            }
        }
        RigProfile::RigidProp => {
            if mesh.skeleton.len() > opts.max_bones {
                let preset = BoneMapPreset::default();
                collapse_report =
                    Some(collapse_skeleton_to_limit(&mut mesh, &preset, opts.max_bones)?);
            }
        }
    }

    // Optional mesh decimation (QEM or headless Blender COLLAPSE)
    let mut decimated = false;
    if let Some(target_verts) = opts.decimate_target_verts {
        let target_v = target_verts as usize;
        if target_v > 0 && mesh.total_verts() > target_v {
            if opts.use_blender_decimate {
                let blender = registry.require_blender()?;
                let script = resolve_blender_script("blender_decimate_skinned.py")?;
                let tmp_dir = std::env::temp_dir().join("cod_assetforge_decimate");
                fs::create_dir_all(&tmp_dir)?;
                let in_glb = tmp_dir.join(format!("{}_in.glb", sanitize_asset_id(&mesh.name)));
                let out_glb = tmp_dir.join(format!("{}_out.glb", sanitize_asset_id(&mesh.name)));
                fs::write(&in_glb, write_glb(&mesh)?)?;
                run_blender_decimate_glb(blender, &script, &in_glb, &out_glb, target_v)?;
                let dec_mesh = detect_and_load_mesh(&out_glb)?;
                let _ = fs::remove_file(&in_glb);
                let _ = fs::remove_file(&out_glb);
                mesh = dec_mesh;
                decimated = true;
            } else {
                let ratio = (target_v as f32 / mesh.total_verts() as f32).clamp(0.05, 0.99);
                mesh = generate_lod_qem(&mesh, ratio)?;
                decimated = true;
            }
        }
    }

    let dedupe_report = if opts.deduplicate_materials && mesh.materials.len() > 1 {
        Some(deduplicate_materials(&mut mesh))
    } else {
        None
    };

    mesh.validate()?;
    if mesh.skeleton.len() > MAX_COD_BONES {
        return Err(AfError::BoneLimitExceeded {
            asset: mesh.name.clone(),
            count: mesh.skeleton.len(),
            limit: MAX_COD_BONES,
        });
    }

    // Determine output format and path
    let out_ext = opts
        .output
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let inferred_from_path = out_ext
        .as_deref()
        .and_then(ModelOutputFormat::from_extension);

    let output_format = opts
        .output_format
        .or(inferred_from_path)
        .unwrap_or(match opts.target {
            TargetGame::T5 => ModelOutputFormat::Glb,
            TargetGame::T4 => ModelOutputFormat::XModelExport,
        });

    let output_path = if inferred_from_path.is_some() {
        opts.output.clone()
    } else {
        fs::create_dir_all(&opts.output)?;
        opts.output.join(format!(
            "{}.{}",
            sanitize_asset_id(&mesh.name),
            output_format.extension()
        ))
    };

    let output_bytes = write_mesh_to_format(&mesh, &output_path, output_format)?;
    let sha256 = hash_file(&output_path)?;

    // Optional extra LOD chain files
    let mut lod_paths = Vec::new();
    let mut lod_stages = vec![XModelLodStage {
        distance: 400.0,
        file: format!(
            "model_export/{}",
            output_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("model.glb")
        ),
    }];
    let stem = output_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model")
        .to_string();
    for (idx, &ratio) in opts.lod_ratios.iter().enumerate() {
        if ratio <= 0.0 || ratio >= 0.999 {
            continue;
        }
        let lod_mesh = generate_lod_qem(&mesh, ratio)?;
        let lod_idx = idx + 1;
        let lod_file_name = format!("{stem}_lod{lod_idx}.{}", output_format.extension());
        let lod_path = output_path.with_file_name(&lod_file_name);
        write_mesh_to_format(&lod_mesh, &lod_path, output_format)?;
        lod_paths.push(lod_path);
        lod_stages.push(XModelLodStage {
            distance: 400.0 + (lod_idx as f32) * 800.0,
            file: format!("model_export/{lod_file_name}"),
        });
    }

    // Optional OAT xmodel/<name>.json
    let oat_xmodel_json_path = if opts.emit_oat_xmodel_json {
        let model_type = if matches!(opts.rig_profile, RigProfile::RigidProp) {
            XModelType::Rigid
        } else {
            XModelType::Animated
        };
        let root_bone = mesh
            .skeleton
            .bones
            .first()
            .map(|b| b.name.clone())
            .unwrap_or_else(|| String::from("tag_origin"));
        let xmodel_json = serde_json::json!({
            "$schema": "http://openassettools.dev/schema/xmodel.v1.json",
            "_game": opts.target.as_str(),
            "_type": "xmodel",
            "_version": 2,
            "flags": if model_type == XModelType::Rigid { 524_288 } else { 0 },
            "lods": lod_stages.iter().map(|l| serde_json::json!({"distance": l.distance, "file": l.file})).collect::<Vec<_>>(),
            "rootBoneName": root_bone,
            "type": model_type.as_str(),
        });
        let json_path = output_path.with_file_name(format!("{}.json", sanitize_asset_id(&mesh.name)));
        fs::write(&json_path, serde_json::to_string_pretty(&xmodel_json)? + "\n")?;
        Some(json_path)
    } else {
        None
    };

    Ok(PortModelReceipt {
        ok: true,
        model_name: mesh.name.clone(),
        target: opts.target,
        rig_profile: opts.rig_profile,
        output_format,
        output_path,
        output_bytes,
        sha256,
        oat_xmodel_json_path,
        lod_paths,
        original_bones,
        final_bones: mesh.skeleton.len(),
        original_verts,
        final_verts: mesh.total_verts(),
        original_tris,
        final_tris: mesh.total_tris(),
        original_materials,
        final_materials: mesh.materials.len(),
        collapse_report,
        retarget_report,
        weapon_prep_report,
        dedupe_report,
        decimated,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ============================================================================
// 3. Animation Porting & Viewhands IK Pipeline
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnimOutputFormat {
    CompiledXAnim,
    XAnimExport,
    XAnimBin,
    SeAnim,
}

impl AnimOutputFormat {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "xanim_export" => Some(Self::XAnimExport),
            "xanim_bin" => Some(Self::XAnimBin),
            "seanim" => Some(Self::SeAnim),
            "xanim" => Some(Self::CompiledXAnim),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortAnimOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_format: Option<AnimOutputFormat>,
    #[serde(default)]
    pub viewmodel_ik: bool,
    #[serde(default)]
    pub viewmodel_mode: ViewmodelAnimMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps_override: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looped: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anim_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skeleton_path: Option<PathBuf>,
}

impl Default for PortAnimOptions {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output: PathBuf::new(),
            target: TargetGame::T5,
            output_format: None,
            viewmodel_ik: false,
            viewmodel_mode: ViewmodelAnimMode::Standard,
            fps_override: None,
            looped: None,
            anim_name: None,
            skeleton_path: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortAnimReceipt {
    pub ok: bool,
    pub anim_name: String,
    pub target: TargetGame,
    pub output_format: AnimOutputFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compiled_version: Option<u16>,
    pub output_path: PathBuf,
    pub output_bytes: u64,
    pub sha256: String,
    pub fps: f32,
    pub frame_count: u32,
    pub track_count: usize,
    pub notetrack_count: usize,
    pub viewmodel_ik_applied: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Deserialize)]
struct ViewhandsPoseJsonBone {
    pos: [f32; 3],
    #[serde(default)]
    rot_mat3: Option<[[f32; 3]; 3]>,
    #[serde(default)]
    quat_xyzw: Option<[f32; 4]>,
}

#[derive(Debug, Deserialize)]
struct ViewhandsPoseJsonFrame {
    bones: HashMap<String, ViewhandsPoseJsonBone>,
}

#[derive(Debug, Deserialize)]
struct ViewhandsPoseJsonFile {
    #[serde(default)]
    name: String,
    #[serde(default = "default_fps_30")]
    fps: f32,
    #[serde(default)]
    looped: bool,
    #[serde(default)]
    notetracks: Vec<AfNotetrack>,
    frames: Vec<ViewhandsPoseJsonFrame>,
}

const fn default_fps_30() -> f32 {
    30.0
}

struct ParsedViewhandsPose {
    name: String,
    fps: f32,
    looped: bool,
    notetracks: Vec<AfNotetrack>,
    frames: Vec<ViewhandsWorldFrame>,
}

fn parse_viewhands_pose_json(path: &Path) -> AfResult<ParsedViewhandsPose> {
    let raw = fs::read_to_string(path)?;
    let parsed: ViewhandsPoseJsonFile = serde_json::from_str(&raw)?;
    if parsed.frames.is_empty() {
        return Err(AfError::validation("viewhands pose JSON contains 0 frames"));
    }
    let mut frames = Vec::with_capacity(parsed.frames.len());
    for fr in parsed.frames {
        let mut bones = HashMap::with_capacity(fr.bones.len());
        for (name, b) in fr.bones {
            let pos = Vec3::from_array(b.pos);
            let rot = if let Some(m) = b.rot_mat3 {
                // JSON stores row-major 3x3 rotation matrix rows [r0, r1, r2].
                Mat3::from_rows(
                    Vec3::from_array(m[0]),
                    Vec3::from_array(m[1]),
                    Vec3::from_array(m[2]),
                )
                .orthonormalize()
            } else if let Some(q) = b.quat_xyzw {
                Quat::new(q[0], q[1], q[2], q[3]).normalize().to_mat3()
            } else {
                Mat3::IDENTITY
            };
            bones.insert(name, (pos, rot));
        }
        frames.push(ViewhandsWorldFrame { bones });
    }
    let name = if parsed.name.trim().is_empty() {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("vm_anim")
            .to_string()
    } else {
        parsed.name
    };
    Ok(ParsedViewhandsPose {
        name,
        fps: parsed.fps,
        looped: parsed.looped,
        notetracks: parsed.notetracks,
        frames,
    })
}

fn anim_to_world_frames(anim: &AfAnim) -> Vec<ViewhandsWorldFrame> {
    let n = anim.frame_count.max(1) as usize;
    let mut frames = vec![ViewhandsWorldFrame::default(); n];
    for track in &anim.tracks {
        let mut rot_map: HashMap<u32, Quat> = HashMap::new();
        for &(f, q) in &track.rotations {
            rot_map.insert(f, q);
        }
        let mut pos_map: HashMap<u32, Vec3> = HashMap::new();
        for &(f, p) in &track.translations {
            pos_map.insert(f, p);
        }
        let mut last_pos = Vec3::ZERO;
        let mut last_rot = Mat3::IDENTITY;
        for (fi, frame) in frames.iter_mut().enumerate() {
            let f = fi as u32;
            if let Some(&p) = pos_map.get(&f) {
                last_pos = p;
            }
            if let Some(&q) = rot_map.get(&f) {
                last_rot = q.normalize().to_mat3();
            }
            frame
                .bones
                .insert(track.bone_name.clone(), (last_pos, last_rot));
        }
    }
    frames
}

/// Port an animation (or viewhands world-pose JSON) to T4 v17 or T5 v19 XAnim or interchange format.
pub fn port_anim_pipeline(opts: &PortAnimOptions) -> AfResult<PortAnimReceipt> {
    let start = Instant::now();
    if !opts.input.is_file() {
        return Err(AfError::invalid_input(format!(
            "input animation '{}' does not exist",
            opts.input.display()
        )));
    }

    let in_ext = opts
        .input
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    // Optional weapon rest poses from reference skeleton
    let mut rest_wpn: HashMap<String, (Vec3, Quat)> = HashMap::new();
    let mut weapon_parents: HashMap<String, String> = HashMap::new();
    if let Some(ref skel_path) = opts.skeleton_path {
        if skel_path.is_file() {
            if let Ok(mesh) = detect_and_load_mesh(skel_path) {
                if let Ok(locals) = mesh.skeleton.local_transforms() {
                    for (idx, b) in mesh.skeleton.bones.iter().enumerate() {
                        let loc = locals[idx];
                        rest_wpn.insert(b.name.clone(), (loc.pos, Quat::from_mat3(&loc.rot)));
                        if b.parent >= 0 && (b.parent as usize) < mesh.skeleton.bones.len() {
                            weapon_parents.insert(
                                b.name.clone(),
                                mesh.skeleton.bones[b.parent as usize].name.clone(),
                            );
                        }
                    }
                }
            }
        }
    }

    let mut viewmodel_ik_applied = false;
    let mut anim = if in_ext == "json" {
        let parsed_pose = parse_viewhands_pose_json(&opts.input)?;
        viewmodel_ik_applied = true;
        let vm_opts = ViewmodelRetargetOptions {
            name: opts.anim_name.clone().unwrap_or(parsed_pose.name),
            weapon_bone_parents: weapon_parents,
            ..Default::default()
        };
        retarget_viewmodel_anim_with_options(
            &parsed_pose.frames,
            &rest_wpn,
            opts.viewmodel_mode,
            opts.fps_override.unwrap_or(parsed_pose.fps),
            opts.looped.unwrap_or(parsed_pose.looped),
            true,
            parsed_pose.notetracks,
            &vm_opts,
        )?
    } else {
        let loaded = detect_and_load_anim(&opts.input)?;
        if opts.viewmodel_ik {
            let frames = anim_to_world_frames(&loaded);
            viewmodel_ik_applied = true;
            let vm_opts = ViewmodelRetargetOptions {
                name: opts.anim_name.clone().unwrap_or_else(|| loaded.name.clone()),
                weapon_bone_parents: weapon_parents,
                ..Default::default()
            };
            retarget_viewmodel_anim_with_options(
                &frames,
                &rest_wpn,
                opts.viewmodel_mode,
                opts.fps_override.unwrap_or(loaded.fps),
                opts.looped.unwrap_or(loaded.looped),
                true,
                loaded.notetracks.clone(),
                &vm_opts,
            )?
        } else {
            loaded
        }
    };

    if let Some(ref custom_name) = opts.anim_name {
        if !custom_name.trim().is_empty() {
            anim.name = custom_name.trim().to_string();
        }
    }
    if let Some(fps) = opts.fps_override {
        if fps.is_finite() && fps > 0.0 {
            anim.fps = fps;
        }
    }
    if let Some(looped) = opts.looped {
        anim.looped = looped;
    }

    let out_ext = opts
        .output
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    let inferred = out_ext.as_deref().and_then(AnimOutputFormat::from_extension);
    let output_format = opts
        .output_format
        .or(inferred)
        .unwrap_or(AnimOutputFormat::CompiledXAnim);

    let output_path = if opts.output.is_dir() {
        let stem = sanitize_asset_id(&anim.name);
        match output_format {
            AnimOutputFormat::CompiledXAnim => opts.output.join(stem),
            AnimOutputFormat::XAnimExport => opts.output.join(format!("{stem}.xanim_export")),
            AnimOutputFormat::XAnimBin => opts.output.join(format!("{stem}.xanim_bin")),
            AnimOutputFormat::SeAnim => opts.output.join(format!("{stem}.seanim")),
        }
    } else {
        if let Some(parent) = opts.output.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        opts.output.clone()
    };

    let (bytes, compiled_version) = match output_format {
        AnimOutputFormat::CompiledXAnim => {
            let ver = if opts.target == TargetGame::T4 { 17 } else { 19 };
            (write_compiled_xanim(&anim, opts.target)?, Some(ver))
        }
        AnimOutputFormat::XAnimExport => {
            let txt = if opts.target == TargetGame::T4 {
                write_t4_xanim_export(&anim)
            } else {
                write_xanim_export(&anim)
            };
            (txt.into_bytes(), None)
        }
        AnimOutputFormat::XAnimBin => (write_xanim_bin(&anim, true)?, None),
        AnimOutputFormat::SeAnim => (write_seanim(&anim)?, None),
    };

    fs::write(&output_path, &bytes)?;
    let sha256 = hash_file(&output_path)?;

    Ok(PortAnimReceipt {
        ok: true,
        anim_name: anim.name,
        target: opts.target,
        output_format,
        compiled_version,
        output_path,
        output_bytes: bytes.len() as u64,
        sha256,
        fps: anim.fps,
        frame_count: anim.frame_count,
        track_count: anim.tracks.len(),
        notetrack_count: anim.notetracks.len(),
        viewmodel_ik_applied,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ============================================================================
// 4. PBR Material Baking & IWI Conversion Pipelines
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BakeMaterialOptions {
    pub input: PathBuf,
    pub output_dir: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_name: Option<String>,
    #[serde(default)]
    pub class: AfMaterialClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub techset_override: Option<String>,
    #[serde(default)]
    pub normal_is_opengl: bool,
    #[serde(default = "default_max_tex_size")]
    pub max_size: u32,
    #[serde(default = "default_true")]
    pub emit_contact_sheet: bool,
    #[serde(default)]
    pub atlas: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_format: Option<AfPixelFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_format: Option<AfPixelFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_format: Option<AfPixelFormat>,
    #[serde(default)]
    pub two_sided: bool,
}

const fn default_max_tex_size() -> u32 {
    2048
}

impl Default for BakeMaterialOptions {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output_dir: PathBuf::new(),
            target: TargetGame::T5,
            material_name: None,
            class: AfMaterialClass::LitOpaque,
            techset_override: None,
            normal_is_opengl: false,
            max_size: 2048,
            emit_contact_sheet: true,
            atlas: false,
            color_format: None,
            normal_format: None,
            spec_format: None,
            two_sided: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BakedImageReceipt {
    pub name: String,
    pub semantic: ImageSemantic,
    pub iwi_path: PathBuf,
    pub iwi_version: u8,
    pub format: AfPixelFormat,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub psnr_db: f64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BakeMaterialReceipt {
    pub ok: bool,
    pub material_name: String,
    pub target: TargetGame,
    pub class: AfMaterialClass,
    pub material_json_path: PathBuf,
    pub images: Vec<BakedImageReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_sheet_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atlas_png_path: Option<PathBuf>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Deserialize)]
struct MaterialInputJson {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    class: Option<String>,
    #[serde(default)]
    techset: Option<String>,
    #[serde(flatten)]
    pbr: AfPbrInputs,
}

fn discover_pbr_maps_in_dir(dir: &Path) -> AfResult<(LoadedPbrMaps, bool)> {
    let mut maps = LoadedPbrMaps::default();
    let mut normal_is_opengl = false;

    let mut files: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && matches!(
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .as_deref(),
                    Some("png" | "tga" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff")
                )
        })
        .collect();
    files.sort();

    for path in &files {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if maps.albedo.is_none()
            && (stem.contains("albedo")
                || stem.contains("diffuse")
                || stem.contains("basecolor")
                || stem.contains("base_color")
                || stem.ends_with("_c")
                || stem.ends_with("_col"))
        {
            maps.albedo = Some(RgbaImageBuf::from_file(path)?);
        } else if maps.normal.is_none()
            && (stem.contains("normal_dx")
                || stem.contains("normal_gl")
                || stem.contains("normal")
                || stem.ends_with("_n")
                || stem.ends_with("_nrm"))
        {
            if stem.contains("normal_gl") || stem.ends_with("_gl") {
                normal_is_opengl = true;
            }
            maps.normal = Some(RgbaImageBuf::from_file(path)?);
        } else if maps.roughness.is_none()
            && (stem.contains("roughness") || stem.contains("rough") || stem.ends_with("_r"))
        {
            maps.roughness = Some(RgbaImageBuf::from_file(path)?);
        } else if maps.metallic.is_none()
            && (stem.contains("metallic") || stem.contains("metal") || stem.ends_with("_m"))
        {
            maps.metallic = Some(RgbaImageBuf::from_file(path)?);
        } else if maps.ao.is_none()
            && (stem.contains("_ao") || stem.ends_with("ao") || stem.contains("occlusion"))
        {
            maps.ao = Some(RgbaImageBuf::from_file(path)?);
        } else if maps.emissive.is_none()
            && (stem.contains("emissive") || stem.contains("emit") || stem.ends_with("_e"))
        {
            maps.emissive = Some(RgbaImageBuf::from_file(path)?);
        } else if maps.opacity.is_none()
            && (stem.contains("opacity") || stem.contains("alpha") || stem.ends_with("_a"))
        {
            maps.opacity = Some(RgbaImageBuf::from_file(path)?);
        }
    }

    if maps.albedo.is_none() && maps.normal.is_none() && maps.roughness.is_none() {
        if let Some(first) = files.first() {
            maps.albedo = Some(RgbaImageBuf::from_file(first)?);
        }
    }
    Ok((maps, normal_is_opengl))
}

fn load_pbr_source(
    opts: &BakeMaterialOptions,
) -> AfResult<(String, AfMaterialClass, Option<String>, LoadedPbrMaps, bool)> {
    let mut name = opts.material_name.clone();
    let mut class = opts.class;
    let mut techset = opts.techset_override.clone();
    let mut normal_is_opengl = opts.normal_is_opengl;

    if opts.input.is_dir() {
        let (maps, dir_gl) = discover_pbr_maps_in_dir(&opts.input)?;
        if dir_gl {
            normal_is_opengl = true;
        }
        let default_name = opts
            .input
            .file_name()
            .and_then(|s| s.to_str())
            .map(sanitize_asset_id)
            .unwrap_or_else(|| String::from("af_material"));
        return Ok((
            name.unwrap_or(default_name),
            class,
            techset,
            maps,
            normal_is_opengl,
        ));
    }

    if !opts.input.is_file() {
        return Err(AfError::invalid_input(format!(
            "material input '{}' does not exist",
            opts.input.display()
        )));
    }

    let ext = opts
        .input
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let base_dir = opts.input.parent();

    if ext == "json" {
        let raw = fs::read_to_string(&opts.input)?;
        let parsed: MaterialInputJson = serde_json::from_str(&raw)?;
        if name.is_none() {
            name = parsed.name;
        }
        if let Some(ref cls_str) = parsed.class {
            class = parse_material_class(cls_str)?;
        }
        if techset.is_none() {
            techset = parsed.techset;
        }
        if parsed.pbr.normal_is_opengl {
            normal_is_opengl = true;
        }
        let maps = LoadedPbrMaps::load_from_inputs(&parsed.pbr, base_dir)?;
        let fallback = opts
            .input
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_asset_id)
            .unwrap_or_else(|| String::from("af_material"));
        return Ok((
            name.unwrap_or(fallback),
            class,
            techset,
            maps,
            normal_is_opengl,
        ));
    }

    if ext == "gdt" {
        let raw = fs::read_to_string(&opts.input)?;
        let db = parse_gdt(&raw)?;
        let chosen = if let Some(ref want) = name {
            db.materials
                .get(&want.to_ascii_lowercase())
                .or_else(|| db.materials.values().next())
        } else {
            db.materials.values().next()
        }
        .ok_or_else(|| {
            AfError::validation(format!(
                "GDT '{}' contains no material entries",
                opts.input.display()
            ))
        })?;

        let resolve = |rel: &str| -> Option<String> {
            let trimmed = rel.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };
        let pbr_inputs = AfPbrInputs {
            albedo: resolve(&chosen.resolved_color_image),
            normal: resolve(&chosen.resolved_normal_image),
            roughness: resolve(&chosen.resolved_spec_image),
            emissive: resolve(&chosen.resolved_emissive_image),
            ..Default::default()
        };
        let maps = LoadedPbrMaps::load_from_inputs(&pbr_inputs, base_dir)?;
        let mat_name = name.unwrap_or_else(|| sanitize_asset_id(&chosen.name));
        return Ok((mat_name, class, techset, maps, normal_is_opengl));
    }

    // Single image file -> treat as albedo
    let albedo = RgbaImageBuf::from_file(&opts.input)?;
    let fallback = opts
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_asset_id)
        .unwrap_or_else(|| String::from("af_material"));
    Ok((
        name.unwrap_or(fallback),
        class,
        techset,
        LoadedPbrMaps {
            albedo: Some(albedo),
            ..Default::default()
        },
        normal_is_opengl,
    ))
}

struct BakeIwiJob<'a> {
    img: &'a RgbaImageBuf,
    name: String,
    semantic: ImageSemantic,
    iwi_path: PathBuf,
    format: AfPixelFormat,
    is_normal: bool,
    keep_decoded: bool,
}

fn encode_and_write_iwi_with_psnr(
    job: &BakeIwiJob<'_>,
    target: TargetGame,
) -> AfResult<(BakedImageReceipt, Option<RgbaImageBuf>)> {
    if let Some(parent) = job.iwi_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let (iwi_bytes, mip0_bytes) =
        encode_rgba_to_iwi_with_mip0(job.img, job.format, target, AfIwiFlags::NONE, job.is_normal)?;
    fs::write(&job.iwi_path, &iwi_bytes)?;
    let bytes_len = iwi_bytes.len() as u64;
    let sha256 = hash_bytes(&iwi_bytes);
    drop(iwi_bytes);
    let version = match target {
        TargetGame::T4 => IWI_VERSION_T4,
        TargetGame::T5 => IWI_VERSION_T5,
    };
    let decoded = decode_format(&mip0_bytes, job.img.width, job.img.height, job.format)?;
    drop(mip0_bytes);
    let psnr_db = compute_psnr(job.img, &decoded);
    let receipt = BakedImageReceipt {
        name: job.name.clone(),
        semantic: job.semantic,
        iwi_path: job.iwi_path.clone(),
        iwi_version: version,
        format: job.format,
        width: job.img.width,
        height: job.img.height,
        bytes: bytes_len,
        psnr_db,
        sha256,
    };
    let kept = if job.keep_decoded {
        Some(decoded)
    } else {
        None
    };
    Ok((receipt, kept))
}

/// Bake PBR Metallic-Roughness maps into T4/T5 legacy textures, native IWI v6/v13 files,
/// OAT material JSON, and optional QA contact-sheet PNG + PSNR metrics.
pub fn bake_material_pipeline(opts: &BakeMaterialOptions) -> AfResult<BakeMaterialReceipt> {
    let start = Instant::now();
    let (raw_name, class, techset_opt, maps, normal_is_opengl) = load_pbr_source(opts)?;
    let mat_id = sanitize_asset_id(&raw_name);

    let normal_fmt = opts.normal_format.unwrap_or(match opts.target {
        TargetGame::T5 => AfPixelFormat::Bc5,
        TargetGame::T4 => AfPixelFormat::Dxt5,
    });
    let pack_dxt5nm = normal_fmt == AfPixelFormat::Dxt5;
    let pack_bc5 = normal_fmt == AfPixelFormat::Bc5;

    let bake_cfg = PbrBakeConfig {
        normal_is_opengl,
        pack_dxt5nm,
        pack_bc5,
        target_game: opts.target,
        max_size: opts.max_size,
        ..Default::default()
    };
    let baked = bake_pbr_to_legacy(&maps, &bake_cfg)?;

    let images_dir = opts.output_dir.join("images");
    let materials_dir = opts.output_dir.join("materials");
    fs::create_dir_all(&images_dir)?;
    fs::create_dir_all(&materials_dir)?;

    let color_has_alpha = baked
        .color
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[3] < 254);
    let color_fmt = opts.color_format.unwrap_or(if color_has_alpha {
        AfPixelFormat::Dxt5
    } else {
        AfPixelFormat::Dxt1
    });
    let spec_fmt = opts.spec_format.unwrap_or(AfPixelFormat::Dxt5);

    let color_name = format!("{mat_id}_c");
    let normal_name = format!("{mat_id}_n");
    let spec_name = format!("{mat_id}_s");
    let emissive_name = baked.emissive.as_ref().map(|_| format!("{mat_id}_e"));

    let mut jobs = Vec::with_capacity(4);
    jobs.push(BakeIwiJob {
        img: &baked.color,
        name: color_name.clone(),
        semantic: ImageSemantic::Color,
        iwi_path: images_dir.join(format!("{color_name}.iwi")),
        format: color_fmt,
        is_normal: false,
        keep_decoded: opts.emit_contact_sheet,
    });
    jobs.push(BakeIwiJob {
        img: &baked.normal,
        name: normal_name.clone(),
        semantic: ImageSemantic::Normal,
        iwi_path: images_dir.join(format!("{normal_name}.iwi")),
        format: normal_fmt,
        is_normal: true,
        keep_decoded: false,
    });
    jobs.push(BakeIwiJob {
        img: &baked.specular_gloss,
        name: spec_name.clone(),
        semantic: ImageSemantic::Specular,
        iwi_path: images_dir.join(format!("{spec_name}.iwi")),
        format: spec_fmt,
        is_normal: false,
        keep_decoded: false,
    });
    if let (Some(ref emis), Some(ref ename)) = (&baked.emissive, &emissive_name) {
        jobs.push(BakeIwiJob {
            img: emis,
            name: ename.clone(),
            semantic: ImageSemantic::Color,
            iwi_path: images_dir.join(format!("{ename}.iwi")),
            format: AfPixelFormat::Dxt1,
            is_normal: false,
            keep_decoded: false,
        });
    }

    // Parallelize encoding/writing/PSNR/SHA-256 across color, normal, specular, and emissive via Rayon.
    let target = opts.target;
    let encoded_results = par_map_with_progress(
        &jobs,
        |job| job.name.clone(),
        |job| encode_and_write_iwi_with_psnr(job, target),
        |_| {},
    );

    let mut image_receipts = Vec::with_capacity(encoded_results.len());
    let mut color_dec: Option<RgbaImageBuf> = None;
    for res in encoded_results {
        let (receipt, decoded_opt) = res?;
        if color_dec.is_none() && decoded_opt.is_some() {
            color_dec = decoded_opt;
        }
        image_receipts.push(receipt);
    }

    // Emit OAT material JSON
    let af_mat = AfMaterial {
        name: format!("mc/{mat_id}"),
        class,
        target: opts.target,
        techset: techset_opt.unwrap_or_default(),
        color_map: color_name,
        normal_map: Some(normal_name),
        specular_map: Some(spec_name),
        emissive_map: emissive_name,
        detail_map: if class == AfMaterialClass::WeaponHero && opts.target == TargetGame::T5 {
            Some(String::from("weapon_camo_neutral"))
        } else {
            None
        },
        alpha_test: None,
        two_sided: opts.two_sided,
        uv_scroll: None,
        atlas_grid: None,
    };
    let preset_json = load_techset_presets(opts.target)?;
    let oat_json = emit_oat_material_json(&af_mat, &preset_json)?;
    let material_json_path = materials_dir.join(format!("{mat_id}.json"));
    fs::write(
        &material_json_path,
        serde_json::to_string_pretty(&oat_json)? + "\n",
    )?;

    // Optional QA contact sheet PNG (reuses already-decoded color_dec without re-reading IWI)
    let contact_sheet_path = if opts.emit_contact_sheet {
        let color_dec = color_dec.ok_or_else(|| {
            AfError::validation("missing decoded color mip 0 for QA contact sheet")
        })?;
        let diff_map = compute_diff_heatmap(&baked.color, &color_dec, 8.0)?;
        drop(color_dec);
        let gloss_preview = extract_channel_preview(&baked.specular_gloss, 3);
        let sheet = render_pbr_contact_sheet(
            &format!("{} ({})", mat_id.to_ascii_uppercase(), opts.target.as_str().to_ascii_uppercase()),
            &[
                ("COLOR", &baked.color),
                ("NORMAL", &baked.normal),
                ("SPEC RGB", &baked.specular_gloss),
                ("GLOSS A", &gloss_preview),
                ("COLOR DIFF 8X", &diff_map),
            ],
        )?;
        let qa_path = opts
            .output_dir
            .join("qa")
            .join(format!("{mat_id}_contact_sheet.png"));
        sheet.save_png(&qa_path)?;
        Some(qa_path)
    } else {
        None
    };

    // Optional texture atlas packing when input directory has multiple atlas tiles
    let atlas_png_path = if opts.atlas && opts.input.is_dir() {
        let mut inputs = Vec::new();
        let mut files: Vec<PathBuf> = fs::read_dir(&opts.input)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && matches!(
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .as_deref(),
                        Some("png" | "tga" | "jpg" | "jpeg")
                    )
            })
            .collect();
        files.sort();
        for (idx, p) in files.iter().enumerate() {
            if let Ok(img) = RgbaImageBuf::from_file(p) {
                inputs.push(AtlasInput {
                    material_index: idx,
                    name: p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("tile")
                        .to_string(),
                    image: img,
                });
            }
        }
        if inputs.len() >= 2 {
            let atlas_out = pack_texture_atlas(&inputs, opts.max_size, 4)?;
            let out_png = opts.output_dir.join(format!("{mat_id}_atlas.png"));
            atlas_out.atlas.save_png(&out_png)?;
            Some(out_png)
        } else {
            None
        }
    } else {
        None
    };

    Ok(BakeMaterialReceipt {
        ok: true,
        material_name: mat_id,
        target: opts.target,
        class,
        material_json_path,
        images: image_receipts,
        contact_sheet_path,
        atlas_png_path,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertIwiOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    #[serde(default = "default_dxt5")]
    pub format: AfPixelFormat,
    #[serde(default)]
    pub flags: u8,
    #[serde(default)]
    pub is_normal_map: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u32>,
}

const fn default_dxt5() -> AfPixelFormat {
    AfPixelFormat::Dxt5
}

impl Default for ConvertIwiOptions {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output: PathBuf::new(),
            target: TargetGame::T5,
            format: AfPixelFormat::Dxt5,
            flags: 0,
            is_normal_map: false,
            max_size: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertIwiReceipt {
    pub ok: bool,
    pub direction: String,
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    pub iwi_version: u8,
    pub format: AfPixelFormat,
    pub width: u32,
    pub height: u32,
    pub mip_count: usize,
    pub output_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub psnr_db: Option<f64>,
    pub sha256: String,
    pub elapsed_ms: u64,
}

/// Convert between standard image formats (PNG/TGA/JPG/BMP/TIFF) and native T4 IWI v6 / T5 IWI v13.
pub fn convert_iwi_pipeline(opts: &ConvertIwiOptions) -> AfResult<ConvertIwiReceipt> {
    let start = Instant::now();
    if !opts.input.is_file() {
        return Err(AfError::invalid_input(format!(
            "input image '{}' does not exist",
            opts.input.display()
        )));
    }

    // Sniff only the first 4 bytes to avoid reading large 4K PNG inputs into RAM twice.
    let mut magic = [0u8; 4];
    let magic_len = {
        let mut f = fs::File::open(&opts.input)?;
        f.read(&mut magic)?
    };
    let in_is_iwi = (magic_len >= IWI_MAGIC.len() && magic[..IWI_MAGIC.len()] == IWI_MAGIC)
        || opts
            .input
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("iwi"));
    let out_is_iwi = opts
        .output
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("iwi"));

    if in_is_iwi && !out_is_iwi {
        // IWI -> PNG/TGA/JPG/BMP (single parse + prompt drop of raw IWI buffer)
        let raw = fs::read(&opts.input)?;
        let (tex, version) = read_iwi(&raw)?;
        drop(raw);
        let mip_count = tex.mipmaps.len();
        let mip0 = tex
            .mipmaps
            .first()
            .ok_or_else(|| AfError::parse("IWI texture contains no mip 0 payload"))?;
        let single_slice = tex.format.mip_byte_size(tex.width as u32, tex.height as u32);
        if mip0.len() < single_slice {
            return Err(AfError::parse("IWI mip 0 slice truncated"));
        }
        let fmt = tex.format;
        let rgba = decode_format(&mip0[..single_slice], tex.width as u32, tex.height as u32, fmt)?;
        drop(tex);
        let width = rgba.width;
        let height = rgba.height;
        rgba.save(&opts.output)?;
        drop(rgba);
        let output_bytes = fs::metadata(&opts.output)?.len();
        let sha256 = hash_file(&opts.output)?;
        return Ok(ConvertIwiReceipt {
            ok: true,
            direction: String::from("iwi_to_image"),
            input_path: opts.input.clone(),
            output_path: opts.output.clone(),
            iwi_version: version,
            format: fmt,
            width,
            height,
            mip_count,
            output_bytes,
            psnr_db: None,
            sha256,
            elapsed_ms: start.elapsed().as_millis() as u64,
        });
    }

    // Image (or IWI re-encode) -> IWI v6 / v13
    let src_rgba = if in_is_iwi {
        let raw = fs::read(&opts.input)?;
        decode_iwi_mip0_to_rgba(&raw)?.0
    } else {
        RgbaImageBuf::from_file(&opts.input)?
    };
    let prepared = if let Some(max_sz) = opts.max_size {
        src_rgba.resize_to_pow2(max_sz, opts.is_normal_map)?
    } else {
        src_rgba
    };
    let width = prepared.width;
    let height = prepared.height;
    let mip_count = if (opts.flags & AfIwiFlags::NOMIPMAPS) != 0 {
        1
    } else {
        mip_count_2d(width, height)
    };

    let (iwi_bytes, mip0_bytes) = encode_rgba_to_iwi_with_mip0(
        &prepared,
        opts.format,
        opts.target,
        opts.flags,
        opts.is_normal_map,
    )?;
    if let Some(parent) = opts.output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(&opts.output, &iwi_bytes)?;
    let output_bytes = iwi_bytes.len() as u64;
    let sha256 = hash_bytes(&iwi_bytes);
    drop(iwi_bytes);
    let version = match opts.target {
        TargetGame::T4 => IWI_VERSION_T4,
        TargetGame::T5 => IWI_VERSION_T5,
    };
    let decoded = decode_format(&mip0_bytes, width, height, opts.format)?;
    drop(mip0_bytes);
    let psnr_db = compute_psnr(&prepared, &decoded);
    drop(decoded);
    drop(prepared);

    Ok(ConvertIwiReceipt {
        ok: true,
        direction: if in_is_iwi {
            String::from("iwi_to_iwi")
        } else {
            String::from("image_to_iwi")
        },
        input_path: opts.input.clone(),
        output_path: opts.output.clone(),
        iwi_version: version,
        format: opts.format,
        width,
        height,
        mip_count,
        output_bytes,
        psnr_db: Some(psnr_db),
        sha256,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ============================================================================
// 5. Audio Batch Transcoding & SoundAlias CSV Pipeline
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortAudioOptions {
    pub input: PathBuf,
    pub output_dir: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    #[serde(default)]
    pub format: AfAudioFormat,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_true")]
    pub spatial_3d_mono: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalize_lufs: Option<f32>,
    #[serde(default)]
    pub trim_silence: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
    #[serde(default)]
    pub looping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub csv_name: Option<String>,
}

const fn default_sample_rate() -> u32 {
    44_100
}

impl Default for PortAudioOptions {
    fn default() -> Self {
        Self {
            input: PathBuf::new(),
            output_dir: PathBuf::new(),
            target: TargetGame::T5,
            format: AfAudioFormat::Wav16Pcm,
            sample_rate: 44_100,
            spatial_3d_mono: true,
            normalize_lufs: None,
            trim_silence: false,
            alias_prefix: None,
            bus: None,
            looping: false,
            csv_name: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortAudioReceipt {
    pub ok: bool,
    pub target: TargetGame,
    pub format: AfAudioFormat,
    pub transcoded_count: usize,
    pub receipts: Vec<TranscodeReceipt>,
    pub soundalias_csv_path: PathBuf,
    pub alias_count: usize,
    pub diagnostics: Vec<AfDiagnostic>,
    pub elapsed_ms: u64,
}

fn collect_audio_inputs(input: &Path) -> AfResult<(PathBuf, Vec<PathBuf>)> {
    if input.is_file() {
        let base = input
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        return Ok((base, vec![input.to_path_buf()]));
    }
    if !input.is_dir() {
        return Err(AfError::invalid_input(format!(
            "audio input '{}' does not exist",
            input.display()
        )));
    }
    let mut files = Vec::new();
    for entry in WalkDir::new(input).into_iter().filter_map(Result::ok) {
        let p = entry.path();
        if p.is_file()
            && matches!(
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .as_deref(),
                Some("wav" | "ogg" | "flac" | "mp3")
            )
        {
            files.push(p.to_path_buf());
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(AfError::invalid_input(format!(
            "no audio files (.wav, .ogg, .flac, .mp3) found in '{}'",
            input.display()
        )));
    }
    Ok((input.to_path_buf(), files))
}

/// Batch-transcode audio files via FFmpeg and emit a validated T4 or T5 SoundAlias CSV.
pub fn port_audio_pipeline(
    opts: &PortAudioOptions,
    registry: &ToolRegistry,
) -> AfResult<PortAudioReceipt> {
    let start = Instant::now();
    if opts.target == TargetGame::T4 && opts.format == AfAudioFormat::OggVorbis {
        return Err(AfError::validation(
            "CoD T4 (World at War) does not support LinkerMod-SE OGG streaming; use WAV format",
        ));
    }

    let (base_dir, files) = collect_audio_inputs(&opts.input)?;
    let sound_dir = opts.output_dir.join("sound");
    let alias_dir = opts.output_dir.join("soundaliases");
    fs::create_dir_all(&sound_dir)?;
    fs::create_dir_all(&alias_dir)?;

    let out_ext = match opts.format {
        AfAudioFormat::Wav16Pcm => "wav",
        AfAudioFormat::OggVorbis => "ogg",
    };
    let trans_opts = TranscodeOptions {
        target_game: opts.target,
        sample_rate: opts.sample_rate,
        spatial_3d_mono: opts.spatial_3d_mono && opts.format == AfAudioFormat::Wav16Pcm,
        output_ogg_for_lmse: opts.format == AfAudioFormat::OggVorbis,
        normalize_lufs: opts.normalize_lufs,
        trim_silence: opts.trim_silence,
    };

    let mut jobs = Vec::with_capacity(files.len());
    let mut rel_specs = Vec::with_capacity(files.len());
    for file in &files {
        let rel = file.strip_prefix(&base_dir).unwrap_or(file);
        let rel_stem = rel.with_extension(out_ext);
        let rel_str = rel_stem.to_string_lossy().replace('\\', "/");
        let out_path = sound_dir.join(&rel_stem);
        jobs.push(AudioTranscodeJob {
            input: file.clone(),
            output: out_path,
            options: trans_opts.clone(),
        });
        rel_specs.push(rel_str);
    }

    let receipts = if let Ok(ffmpeg) = registry.require_ffmpeg() {
        transcode_audio_batch(ffmpeg, &jobs)?
    } else if opts.format == AfAudioFormat::Wav16Pcm
        && opts.normalize_lufs.is_none()
        && !opts.trim_silence
    {
        // Offline pure-Rust WAV copy fallback when ffmpeg is absent and source is already PCM WAV.
        let mut out = Vec::with_capacity(jobs.len());
        for job in &jobs {
            let info = probe_wav_header(&job.input)?;
            if let Some(parent) = job.output.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&job.input, &job.output)?;
            let bytes = fs::metadata(&job.output)?.len();
            out.push(TranscodeReceipt {
                input_path: job.input.clone(),
                output_path: job.output.clone(),
                format: AfAudioFormat::Wav16Pcm,
                sample_rate: info.sample_rate,
                channels: info.channels,
                output_bytes: bytes,
                duration_secs: Some(info.duration_secs),
                normalized_lufs: None,
                trimmed_silence: false,
                ffmpeg_args: Vec::new(),
            });
        }
        out
    } else {
        registry.require_ffmpeg()?;
        unreachable!()
    };

    let prefix = opts
        .alias_prefix
        .as_deref()
        .map(sanitize_asset_id)
        .filter(|s| !s.is_empty());
    let default_bus = opts.bus.clone().unwrap_or_else(|| {
        if opts.format == AfAudioFormat::OggVorbis {
            String::from("music")
        } else {
            String::from("wpn_plr")
        }
    });
    let default_channel = if opts.target == TargetGame::T4 {
        String::from("weapon")
    } else {
        String::from("auto")
    };

    let mut aliases = Vec::with_capacity(rel_specs.len());
    for rel_spec in &rel_specs {
        let stem = Path::new(rel_spec)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_asset_id)
            .unwrap_or_else(|| String::from("sfx"));
        let alias_name = match &prefix {
            Some(p) => format!("{p}_{stem}"),
            None => stem,
        };
        aliases.push(AfSoundAlias {
            name: alias_name,
            file_spec: rel_spec.clone(),
            vol_min: 0.85,
            vol_max: 0.95,
            pitch_min: 0.98,
            pitch_max: 1.02,
            dist_min: if opts.format == AfAudioFormat::OggVorbis {
                0.0
            } else {
                100.0
            },
            dist_max: if opts.format == AfAudioFormat::OggVorbis {
                0.0
            } else {
                2400.0
            },
            channel: default_channel.clone(),
            bus: default_bus.clone(),
            looping: opts.looping,
            secondary_alias: None,
            subtitle: None,
            target: opts.target,
        });
    }

    let diagnostics = validate_soundaliases(&aliases);
    let csv_text = generate_soundalias_csv(&aliases, opts.target)?;
    let csv_stem = opts
        .csv_name
        .as_deref()
        .map(sanitize_asset_id)
        .unwrap_or_else(|| format!("af_audio_{}", opts.target.as_str()));
    let soundalias_csv_path = alias_dir.join(format!("{csv_stem}.csv"));
    fs::write(&soundalias_csv_path, csv_text)?;

    Ok(PortAudioReceipt {
        ok: true,
        target: opts.target,
        format: opts.format,
        transcoded_count: receipts.len(),
        receipts,
        soundalias_csv_path,
        alias_count: aliases.len(),
        diagnostics,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ============================================================================
// 6. Weapon & Enemy Full Package Porting Pipelines
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortWeaponOptions {
    pub input: PathBuf,
    pub output_dir: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    pub name: String,
    #[serde(default = "default_weapon_template")]
    pub template: String,
    #[serde(default)]
    pub dual_wield: bool,
    #[serde(default)]
    pub pap: bool,
    #[serde(default = "default_true")]
    pub strip_offcamera: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

fn default_weapon_template() -> String {
    String::from("assault_rifle")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortWeaponReceipt {
    pub ok: bool,
    pub weapon_name: String,
    pub target: TargetGame,
    pub output_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewmodel: Option<PortModelReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worldmodel: Option<PortModelReceipt>,
    pub anims: Vec<PortAnimReceipt>,
    pub materials: Vec<BakeMaterialReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<PortAudioReceipt>,
    pub weapondef_paths: Vec<PathBuf>,
    pub pack_spec_path: PathBuf,
    pub budget_audit: BudgetAuditReport,
    pub elapsed_ms: u64,
}

fn is_model_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("glb" | "gltf" | "obj" | "fbx" | "xmodel_bin" | "xmodel_export" | "semodel")
    )
}

fn is_anim_file(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("xanim_bin" | "xanim_export" | "seanim" | "xanim")
    )
}

/// Port a complete weapon package (models, anims, materials/IWIs, WeaponDefs, SoundAliases,
/// ready-to-build PackBuildSpec, and pool-budget audit).
pub fn port_weapon_pipeline(
    opts: &PortWeaponOptions,
    registry: &ToolRegistry,
) -> AfResult<PortWeaponReceipt> {
    let start = Instant::now();
    let weapon_id = sanitize_asset_id(&opts.name);
    fs::create_dir_all(&opts.output_dir)?;

    let mut model_files = Vec::new();
    let mut anim_files = Vec::new();
    let mut gdt_files = Vec::new();
    let mut audio_files = Vec::new();
    let mut texture_dirs: HashSet<PathBuf> = HashSet::new();

    if opts.input.is_file() {
        if is_model_file(&opts.input) {
            model_files.push(opts.input.clone());
        } else if opts
            .input
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gdt"))
        {
            gdt_files.push(opts.input.clone());
        } else {
            return Err(AfError::invalid_input(format!(
                "unsupported single-file weapon input '{}'",
                opts.input.display()
            )));
        }
    } else if opts.input.is_dir() {
        for entry in WalkDir::new(&opts.input).into_iter().filter_map(Result::ok) {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if is_model_file(p) {
                model_files.push(p.to_path_buf());
            } else if is_anim_file(p) {
                anim_files.push(p.to_path_buf());
            } else if ext == "gdt" {
                gdt_files.push(p.to_path_buf());
            } else if matches!(ext.as_str(), "wav" | "ogg" | "flac" | "mp3") {
                audio_files.push(p.to_path_buf());
            } else if matches!(ext.as_str(), "png" | "tga" | "jpg" | "jpeg") {
                if let Some(parent) = p.parent() {
                    texture_dirs.insert(parent.to_path_buf());
                }
            }
        }
        model_files.sort();
        anim_files.sort();
        gdt_files.sort();
        audio_files.sort();
    } else {
        return Err(AfError::invalid_input(format!(
            "weapon input '{}' does not exist",
            opts.input.display()
        )));
    }

    let vm_name = format!("viewmodel_{weapon_id}");
    let wm_name = format!("worldmodel_{weapon_id}");
    let model_export_dir = opts.output_dir.join("model_export");
    fs::create_dir_all(&model_export_dir)?;

    let mut viewmodel = None;
    let mut worldmodel = None;
    let mut max_bones_seen = 0usize;

    // Pick viewmodel and optional worldmodel
    let vm_src = model_files
        .iter()
        .find(|p| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            s.contains("view") || s.contains("_vm")
        })
        .or_else(|| model_files.first())
        .cloned();
    let wm_src = model_files
        .iter()
        .find(|p| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            s.contains("world") || s.contains("_wm")
        })
        .cloned();

    if let Some(src) = vm_src {
        let rec = port_model_pipeline(
            &PortModelOptions {
                input: src,
                output: model_export_dir.clone(),
                target: opts.target,
                rig_profile: RigProfile::ArticulatedWeapon,
                max_bones: WEAPON_HARD_MAX_BONES,
                strip_offcamera: opts.strip_offcamera,
                is_viewmodel: true,
                emit_oat_xmodel_json: true,
                model_name: Some(vm_name.clone()),
                ..Default::default()
            },
            registry,
        )?;
        max_bones_seen = max_bones_seen.max(rec.final_bones);
        viewmodel = Some(rec);
    }

    if let Some(src) = wm_src {
        let rec = port_model_pipeline(
            &PortModelOptions {
                input: src,
                output: model_export_dir.clone(),
                target: opts.target,
                rig_profile: RigProfile::ArticulatedWeapon,
                max_bones: WEAPON_HARD_MAX_BONES,
                strip_offcamera: opts.strip_offcamera,
                is_viewmodel: false,
                emit_oat_xmodel_json: true,
                model_name: Some(wm_name.clone()),
                ..Default::default()
            },
            registry,
        )?;
        max_bones_seen = max_bones_seen.max(rec.final_bones);
        worldmodel = Some(rec);
    }

    // Port weapon animations
    let xanim_dir = opts.output_dir.join("raw").join("xanim");
    let mut anims = Vec::new();
    for anim_src in &anim_files {
        let stem = anim_src
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_asset_id)
            .unwrap_or_else(|| String::from("anim"));
        let anim_name = format!("vm_{weapon_id}_{stem}");
        let rec = port_anim_pipeline(&PortAnimOptions {
            input: anim_src.clone(),
            output: xanim_dir.join(&anim_name),
            target: opts.target,
            output_format: Some(AnimOutputFormat::CompiledXAnim),
            anim_name: Some(anim_name),
            ..Default::default()
        })?;
        anims.push(rec);
    }

    // Bake materials from GDT or discovered texture directory
    let mut materials = Vec::new();
    if let Some(gdt) = gdt_files.first() {
        let rec = bake_material_pipeline(&BakeMaterialOptions {
            input: gdt.clone(),
            output_dir: opts.output_dir.clone(),
            target: opts.target,
            material_name: Some(format!("{weapon_id}_body")),
            class: AfMaterialClass::WeaponHero,
            emit_contact_sheet: true,
            ..Default::default()
        })?;
        materials.push(rec);
    } else if let Some(tex_dir) = texture_dirs.iter().next() {
        let rec = bake_material_pipeline(&BakeMaterialOptions {
            input: tex_dir.clone(),
            output_dir: opts.output_dir.clone(),
            target: opts.target,
            material_name: Some(format!("{weapon_id}_body")),
            class: AfMaterialClass::WeaponHero,
            emit_contact_sheet: true,
            ..Default::default()
        })?;
        materials.push(rec);
    }

    // Optional audio transcode
    let audio = if !audio_files.is_empty() {
        let audio_input = if opts.input.is_dir() {
            opts.input.clone()
        } else {
            audio_files[0].clone()
        };
        Some(port_audio_pipeline(
            &PortAudioOptions {
                input: audio_input,
                output_dir: opts.output_dir.clone(),
                target: opts.target,
                format: AfAudioFormat::Wav16Pcm,
                alias_prefix: Some(format!("wpn_{weapon_id}")),
                csv_name: Some(format!("{weapon_id}_audio")),
                ..Default::default()
            },
            registry,
        )?)
    } else {
        None
    };

    // Build WeaponDef(s)
    let display = opts
        .display_name
        .clone()
        .unwrap_or_else(|| opts.name.to_ascii_uppercase());
    let mut builder = WeaponBuilder::from_template(opts.target, &opts.template)?
        .name(&weapon_id)
        .display_name(display)
        .view_model(if viewmodel.is_some() { &vm_name } else { "" })
        .world_model(if worldmodel.is_some() {
            &wm_name
        } else if viewmodel.is_some() {
            &vm_name
        } else {
            ""
        });
    for a in &anims {
        let lower = a.anim_name.to_ascii_lowercase();
        if lower.contains("idle") {
            builder = builder.anim("idleAnim", &a.anim_name);
        } else if lower.contains("fire") {
            builder = builder.anim("fireAnim", &a.anim_name);
        } else if lower.contains("reload") {
            builder = builder.anim("reloadAnim", &a.anim_name);
        }
    }
    let (base_wpn, _) = builder.build()?;

    let weapons_dir = match opts.target {
        TargetGame::T5 => opts.output_dir.join("raw").join("weapons").join("sp"),
        TargetGame::T4 => opts.output_dir.join("raw").join("weapons"),
    };
    fs::create_dir_all(&weapons_dir)?;

    let mut weapondef_paths = Vec::new();
    let mut weapon_names = Vec::new();
    let mut write_wpn = |w: &af_core::AfWeaponDef| -> AfResult<()> {
        let raw_text = serialize_weaponfile(w)?;
        let out_p = weapons_dir.join(&w.name);
        fs::write(&out_p, raw_text)?;
        weapondef_paths.push(out_p);
        weapon_names.push(w.name.clone());
        Ok(())
    };

    if opts.dual_wield {
        let lh_name = format!("{weapon_id}_lh");
        let (rh, lh) = build_dual_wield_pair(&base_wpn, &lh_name, None, None)?;
        write_wpn(&rh)?;
        write_wpn(&lh)?;
    } else {
        write_wpn(&base_wpn)?;
    }

    if opts.pap {
        let pap_name = format!("{weapon_id}_upgraded");
        let pap_wpn = build_pap_variant(&base_wpn, Some(&pap_name), None, None)?;
        write_wpn(&pap_wpn)?;
    }

    // Build StageSpec + PackBuildSpec JSON and run pool-budget audit
    let mut xmodels_stage = Vec::new();
    if let Some(ref vm) = viewmodel {
        xmodels_stage.push(XModelStageEntry::animated(
            &vm.model_name,
            format!(
                "model_export/{}",
                vm.output_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("vm.glb")
            ),
            4000.0,
        ));
    }
    if let Some(ref wm) = worldmodel {
        xmodels_stage.push(XModelStageEntry::animated(
            &wm.model_name,
            format!(
                "model_export/{}",
                wm.output_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("wm.glb")
            ),
            4000.0,
        ));
    }

    let mut stage_materials = Vec::new();
    let mut stage_images = Vec::new();
    let mut image_patches = Vec::new();
    let mut iwd_entries = Vec::new();
    for m in &materials {
        stage_materials.push(format!("mc/{}", m.material_name));
        for img in &m.images {
            stage_images.push(img.name.clone());
            image_patches.push(ImagePatchEntry::new(&img.name, &img.iwi_path, img.semantic));
            iwd_entries.push(IwdFileSpec {
                archive_path: format!("images/{}.iwi", img.name),
                source_path: img.iwi_path.clone(),
            });
        }
    }

    let budget_profile = match opts.target {
        TargetGame::T4 => af_core::BudgetProfile::T4Stock,
        TargetGame::T5 => af_core::BudgetProfile::T5LinkerModSe,
    };

    let pack_spec = PackBuildSpec {
        stage: StageSpec {
            zone_name: format!("af_{weapon_id}"),
            target: opts.target,
            materials: stage_materials,
            images: stage_images,
            xanims: anims.iter().map(|a| a.anim_name.clone()).collect(),
            xmodels: xmodels_stage,
            weapons: weapon_names,
            ..Default::default()
        },
        image_patches,
        iwd_entries,
        iwd_compress: true,
        iwd_filename: Some(format!("iw_af_{weapon_id}.iwd")),
        lmse: None,
        budget_profile: Some(budget_profile),
        stock_map: None,
        max_model_bones: Some(max_bones_seen),
        allow_budget_overflow: false,
    };

    let pack_spec_path = opts.output_dir.join("pack_spec.json");
    fs::write(
        &pack_spec_path,
        serde_json::to_string_pretty(&pack_spec)? + "\n",
    )?;

    let budget_cfg = PoolBudgetConfig::load_default()?;
    let budget_audit = audit_pool_budget(
        &budget_cfg,
        &BudgetAuditRequest {
            profile: budget_profile,
            stock_map: None,
            mod_counts: pool_counts_from_stage(&pack_spec.stage),
            max_model_bones: max_bones_seen,
            max_dobj_bones: None,
        },
    );

    Ok(PortWeaponReceipt {
        ok: budget_audit.passed,
        weapon_name: weapon_id,
        target: opts.target,
        output_dir: opts.output_dir.clone(),
        viewmodel,
        worldmodel,
        anims,
        materials,
        audio,
        weapondef_paths,
        pack_spec_path,
        budget_audit,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortEnemyOptions {
    pub input: PathBuf,
    pub output_dir: PathBuf,
    #[serde(default)]
    pub target: TargetGame,
    pub name: String,
    #[serde(default)]
    pub rig_profile: RigProfile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonemap_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bonemap_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimate_target_verts: Option<u32>,
    #[serde(default)]
    pub lod_ratios: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortEnemyReceipt {
    pub ok: bool,
    pub enemy_name: String,
    pub target: TargetGame,
    pub output_dir: PathBuf,
    pub model: PortModelReceipt,
    pub materials: Vec<BakeMaterialReceipt>,
    pub pack_spec_path: PathBuf,
    pub budget_audit: BudgetAuditReport,
    pub elapsed_ms: u64,
}

/// Port a character/enemy model onto the target T4/T5 skeleton with exact bind-pose rebinding,
/// hitloc part classification, baked materials, PackBuildSpec, and pool-budget audit.
pub fn port_enemy_pipeline(
    opts: &PortEnemyOptions,
    registry: &ToolRegistry,
) -> AfResult<PortEnemyReceipt> {
    let start = Instant::now();
    let enemy_id = sanitize_asset_id(&opts.name);
    fs::create_dir_all(&opts.output_dir)?;

    let (model_src, gdt_src, tex_dir_src) = if opts.input.is_file() {
        (opts.input.clone(), None, None)
    } else if opts.input.is_dir() {
        let mut models = Vec::new();
        let mut gdts = Vec::new();
        let mut tex_dirs = Vec::new();
        for entry in WalkDir::new(&opts.input).into_iter().filter_map(Result::ok) {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            if is_model_file(p) {
                models.push(p.to_path_buf());
            } else if p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("gdt"))
            {
                gdts.push(p.to_path_buf());
            } else if matches!(
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .as_deref(),
                Some("png" | "tga" | "jpg" | "jpeg")
            ) {
                if let Some(parent) = p.parent() {
                    tex_dirs.push(parent.to_path_buf());
                }
            }
        }
        models.sort();
        gdts.sort();
        tex_dirs.sort();
        let chosen = models.into_iter().next().ok_or_else(|| {
            AfError::invalid_input(format!(
                "no 3D model file found in enemy directory '{}'",
                opts.input.display()
            ))
        })?;
        (chosen, gdts.into_iter().next(), tex_dirs.into_iter().next())
    } else {
        return Err(AfError::invalid_input(format!(
            "enemy input '{}' does not exist",
            opts.input.display()
        )));
    };

    let profile = match opts.rig_profile {
        RigProfile::Quadruped => RigProfile::Quadruped,
        _ => RigProfile::Humanoid,
    };

    let model_export_dir = opts.output_dir.join("model_export");
    let model = port_model_pipeline(
        &PortModelOptions {
            input: model_src,
            output: model_export_dir,
            target: opts.target,
            rig_profile: profile,
            max_bones: MAX_COD_BONES,
            bonemap_path: opts.bonemap_path.clone(),
            bonemap_preset: opts.bonemap_preset.clone(),
            rebind_target_pose: true,
            decimate_target_verts: opts.decimate_target_verts,
            lod_ratios: opts.lod_ratios.clone(),
            emit_oat_xmodel_json: true,
            model_name: Some(enemy_id.clone()),
            ..Default::default()
        },
        registry,
    )?;

    let mut materials = Vec::new();
    if let Some(mat_input) = gdt_src.or(tex_dir_src) {
        let rec = bake_material_pipeline(&BakeMaterialOptions {
            input: mat_input,
            output_dir: opts.output_dir.clone(),
            target: opts.target,
            material_name: Some(format!("{enemy_id}_body")),
            class: AfMaterialClass::LitOpaque,
            emit_contact_sheet: true,
            ..Default::default()
        })?;
        materials.push(rec);
    }

    let mut stage_materials = Vec::new();
    let mut stage_images = Vec::new();
    let mut image_patches = Vec::new();
    let mut iwd_entries = Vec::new();
    for m in &materials {
        stage_materials.push(format!("mc/{}", m.material_name));
        for img in &m.images {
            stage_images.push(img.name.clone());
            image_patches.push(ImagePatchEntry::new(&img.name, &img.iwi_path, img.semantic));
            iwd_entries.push(IwdFileSpec {
                archive_path: format!("images/{}.iwi", img.name),
                source_path: img.iwi_path.clone(),
            });
        }
    }

    let part_classification = vec![
        PartClassificationEntry::new("j_head", "head"),
        PartClassificationEntry::new("j_neck", "neck"),
        PartClassificationEntry::new("j_spine4", "torso_upper"),
        PartClassificationEntry::new("j_spineupper", "torso_upper"),
        PartClassificationEntry::new("j_spinelower", "torso_lower"),
        PartClassificationEntry::new("j_shoulder_le", "left_arm_upper"),
        PartClassificationEntry::new("j_shoulder_ri", "right_arm_upper"),
        PartClassificationEntry::new("j_elbow_le", "left_arm_lower"),
        PartClassificationEntry::new("j_elbow_ri", "right_arm_lower"),
        PartClassificationEntry::new("j_hip_le", "left_leg_upper"),
        PartClassificationEntry::new("j_hip_ri", "right_leg_upper"),
        PartClassificationEntry::new("j_knee_le", "left_leg_lower"),
        PartClassificationEntry::new("j_knee_ri", "right_leg_lower"),
    ];

    let budget_profile = match opts.target {
        TargetGame::T4 => af_core::BudgetProfile::T4Stock,
        TargetGame::T5 => af_core::BudgetProfile::T5LinkerModSe,
    };

    let pack_spec = PackBuildSpec {
        stage: StageSpec {
            zone_name: format!("af_{enemy_id}"),
            target: opts.target,
            materials: stage_materials,
            images: stage_images,
            xmodels: vec![XModelStageEntry::animated(
                &model.model_name,
                format!(
                    "model_export/{}",
                    model
                        .output_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("enemy.glb")
                ),
                4000.0,
            )],
            part_classification,
            ..Default::default()
        },
        image_patches,
        iwd_entries,
        iwd_compress: true,
        iwd_filename: Some(format!("iw_af_{enemy_id}.iwd")),
        lmse: None,
        budget_profile: Some(budget_profile),
        stock_map: None,
        max_model_bones: Some(model.final_bones),
        allow_budget_overflow: false,
    };

    let pack_spec_path = opts.output_dir.join("pack_spec.json");
    fs::write(
        &pack_spec_path,
        serde_json::to_string_pretty(&pack_spec)? + "\n",
    )?;

    let budget_cfg = PoolBudgetConfig::load_default()?;
    let budget_audit = audit_pool_budget(
        &budget_cfg,
        &BudgetAuditRequest {
            profile: budget_profile,
            stock_map: None,
            mod_counts: pool_counts_from_stage(&pack_spec.stage),
            max_model_bones: model.final_bones,
            max_dobj_bones: None,
        },
    );

    Ok(PortEnemyReceipt {
        ok: budget_audit.passed,
        enemy_name: enemy_id,
        target: opts.target,
        output_dir: opts.output_dir.clone(),
        model,
        materials,
        pack_spec_path,
        budget_audit,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

// ============================================================================
// 7. Pack Build + Binary Post-Patch + Verification & Pool-Budget Audit
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IwdFileSpec {
    pub archive_path: String,
    pub source_path: PathBuf,
}

/// Complete JSON specification for staging, linking, patching, archiving, and verifying a mod pack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackBuildSpec {
    pub stage: StageSpec,
    #[serde(default)]
    pub image_patches: Vec<ImagePatchEntry>,
    #[serde(default)]
    pub iwd_entries: Vec<IwdFileSpec>,
    #[serde(default = "default_true")]
    pub iwd_compress: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd_filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lmse: Option<LmseManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_profile: Option<af_core::BudgetProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_model_bones: Option<usize>,
    #[serde(default)]
    pub allow_budget_overflow: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackBuildOptions {
    pub out_dir: PathBuf,
    #[serde(default)]
    pub load_zones: Vec<PathBuf>,
    #[serde(default)]
    pub search_paths: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd_out: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lmse_manifest: Option<PathBuf>,
    #[serde(default)]
    pub skip_link: bool,
    #[serde(default)]
    pub skip_patch: bool,
    #[serde(default)]
    pub skip_verify: bool,
    #[serde(default)]
    pub allow_budget_overflow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackBuildReceipt {
    pub ok: bool,
    pub target: TargetGame,
    pub zone_name: String,
    pub budget_audit: BudgetAuditReport,
    pub staged: StagedProject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linker: Option<OatRunResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gfx_image_patch: Option<GfxImagePatchReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highmip_patch: Option<HighMipPatchReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iwd: Option<IwdReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lmse_manifest_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<PackVerificationReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_weapon_zone_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_weapon_linker: Option<OatRunResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_weapon_verification: Option<PackVerificationReceipt>,
    pub elapsed_ms: u64,
}

/// Compute `PoolCounts` from an OAT `StageSpec`.
pub fn pool_counts_from_stage(stage: &StageSpec) -> PoolCounts {
    PoolCounts {
        weapon: stage.weapons.len() as u32,
        material: stage.materials.len() as u32,
        image: stage.images.len() as u32,
        xmodel: stage.xmodels.len() as u32,
        xanim: stage.xanims.len() as u32,
        sound_alias: 0,
        rawfile: stage.rawfiles.len() as u32,
        fx: 0,
    }
}

/// Stage an OAT project, enforce pool-budget limits, link FastFile, apply T4/T5 binary post-patches,
/// build `.iwd` and optional `lmse.json`, and run round-trip verification (`Unlinker.exe` + `af_zone_verify.exe`).
///
/// For T5 packs containing both custom `xmodels` and `weapons`, automatically stages and links a
/// retail/LinkerMod-SE-compliant two-zone split (`<zone>.ff` with materials/images/xanims/xmodels
/// and `<zone>_weapons.ff` linked with `-l <zone>.ff`) so `patch_t5_ff_xmodel_highmip_bounds`
/// never shifts `XFILE_BLOCK_VIRTUAL` alias pointers inside trailing `WeaponVariantDef` assets.
pub fn build_and_verify_pack_pipeline(
    spec: &PackBuildSpec,
    opts: &PackBuildOptions,
    registry: &ToolRegistry,
) -> AfResult<PackBuildReceipt> {
    let start = Instant::now();

    // 1. Pool-budget audit (hard error on overflow unless explicitly overridden).
    let profile = spec.budget_profile.unwrap_or(match spec.stage.target {
        TargetGame::T4 => af_core::BudgetProfile::T4Stock,
        TargetGame::T5 => af_core::BudgetProfile::T5LinkerModSe,
    });
    let budget_cfg = PoolBudgetConfig::load_default()?;
    let budget_audit = audit_pool_budget(
        &budget_cfg,
        &BudgetAuditRequest {
            profile,
            stock_map: spec.stock_map.clone(),
            mod_counts: pool_counts_from_stage(&spec.stage),
            max_model_bones: spec.max_model_bones.unwrap_or(0),
            max_dobj_bones: None,
        },
    );
    let allow_overflow = opts.allow_budget_overflow || spec.allow_budget_overflow;
    if !budget_audit.passed && !allow_overflow {
        return Err(budget_audit.into_result().unwrap_err());
    }

    let split_t5_weapons = spec.stage.target == TargetGame::T5
        && !spec.stage.xmodels.is_empty()
        && !spec.stage.weapons.is_empty();

    // 2. Stage OAT project directory (Zone 1 omits weapons when T5 two-zone split is active).
    let mut primary_stage = spec.stage.clone();
    if split_t5_weapons {
        primary_stage.weapons.clear();
    }
    let staged = stage_oat_project(&opts.out_dir, &primary_stage)?;

    let companion_weapon_zone_name = if split_t5_weapons {
        let wpn_zone_name = format!("{}_weapons", spec.stage.zone_name);
        let mut wpn_stage = StageSpec {
            zone_name: wpn_zone_name.clone(),
            target: TargetGame::T5,
            stock_ignore_name: Some(format!("{}_ignore", wpn_zone_name)),
            use_default_stock_ignore: spec.stage.use_default_stock_ignore,
            stock_ignore_entries: spec.stage.stock_ignore_entries.clone(),
            weapons: spec.stage.weapons.clone(),
            gdt_files: spec.stage.gdt_files.clone(),
            ..Default::default()
        };
        for rf in &spec.stage.rawfiles {
            wpn_stage
                .stock_ignore_entries
                .push(IgnoreAssetEntry::new("rawfile", rf));
        }
        for mat in &spec.stage.materials {
            wpn_stage
                .stock_ignore_entries
                .push(IgnoreAssetEntry::new("material", mat));
        }
        for img in &spec.stage.images {
            wpn_stage
                .stock_ignore_entries
                .push(IgnoreAssetEntry::new("image", img));
        }
        for xa in &spec.stage.xanims {
            wpn_stage
                .stock_ignore_entries
                .push(IgnoreAssetEntry::new("xanim", xa));
        }
        for xm in &spec.stage.xmodels {
            wpn_stage
                .stock_ignore_entries
                .push(IgnoreAssetEntry::new("xmodel", &xm.name));
        }
        let _ = stage_oat_project(&opts.out_dir, &wpn_stage)?;
        Some(wpn_zone_name)
    } else {
        None
    };

    // 3. Build optional .iwd archive.
    let iwd_receipt = if !spec.iwd_entries.is_empty() || opts.iwd_out.is_some() {
        let out_iwd = opts.iwd_out.clone().unwrap_or_else(|| {
            let fname = spec
                .iwd_filename
                .clone()
                .unwrap_or_else(|| format!("iw_{}.iwd", spec.stage.zone_name));
            opts.out_dir.join(fname)
        });
        let entries: Vec<IwdEntry> = spec
            .iwd_entries
            .iter()
            .map(|e| IwdEntry::from_file(&e.archive_path, &e.source_path))
            .collect();
        Some(build_iwd_archive(&out_iwd, &entries, spec.iwd_compress)?)
    } else {
        None
    };

    // 4. Write optional lmse.json manifest.
    let lmse_manifest_path = if let Some(ref manifest) = spec.lmse {
        let dest = opts
            .lmse_manifest
            .clone()
            .unwrap_or_else(|| opts.out_dir.join("lmse.json"));
        manifest.write_to_file(&dest)?;
        Some(dest)
    } else {
        None
    };

    // 5. Link, binary post-patch, and verify.
    let mut linker_res = None;
    let mut gfx_patch = None;
    let mut highmip_patch = None;
    let mut verification = None;
    let mut companion_weapon_linker = None;
    let mut companion_weapon_verification = None;
    let mut ok = budget_audit.passed || allow_overflow;

    if !opts.skip_link {
        let linker_exe = registry.require_linker()?;
        let run = run_oat_linker(
            linker_exe,
            &opts.out_dir,
            &spec.stage.zone_name,
            &opts.load_zones,
            &opts.search_paths,
        )?;
        let linked = run.ensure_success()?;
        let ff_path = linked.output_ff.clone();
        linker_res = Some(linked);

        if !opts.skip_patch {
            if !spec.image_patches.is_empty() {
                let rep = match spec.stage.target {
                    TargetGame::T5 => patch_t5_ff_gfx_images(&ff_path, &spec.image_patches)?,
                    TargetGame::T4 => patch_t4_ff_gfx_images(&ff_path, &spec.image_patches)?,
                };
                gfx_patch = Some(rep);
            }
            if spec.stage.target == TargetGame::T5 && !spec.stage.xmodels.is_empty() {
                let xmodel_names: Vec<String> =
                    spec.stage.xmodels.iter().map(|x| x.name.clone()).collect();
                let rep = patch_t5_ff_xmodel_highmip_bounds(&ff_path, &xmodel_names)?;
                highmip_patch = Some(rep);
            }
        }

        if let Some(ref wpn_zone) = companion_weapon_zone_name {
            let mut wpn_load_zones = opts.load_zones.clone();
            wpn_load_zones.push(ff_path.clone());
            let wpn_run = run_oat_linker(
                linker_exe,
                &opts.out_dir,
                wpn_zone,
                &wpn_load_zones,
                &opts.search_paths,
            )?;
            let wpn_linked = wpn_run.ensure_success()?;
            let wpn_ff_path = wpn_linked.output_ff.clone();
            companion_weapon_linker = Some(wpn_linked);

            if !opts.skip_verify {
                let unlinker_opt = registry.unlinker.path.as_deref();
                let verifier_opt = registry.af_zone_verify.path.as_deref();
                let wpn_scratch = opts.out_dir.join("verify_scratch_weapons");
                let wpn_vrep = verify_pack_end_to_end(
                    &wpn_ff_path,
                    None,
                    None,
                    unlinker_opt,
                    verifier_opt,
                    &wpn_load_zones,
                    &wpn_scratch,
                )?;
                ok = ok && wpn_vrep.ok;
                companion_weapon_verification = Some(wpn_vrep);
            }
        }

        if !opts.skip_verify {
            let unlinker_opt = registry.unlinker.path.as_deref();
            let verifier_opt = registry.af_zone_verify.path.as_deref();
            let iwd_opt = iwd_receipt.as_ref().map(|r| r.output_path.as_path());
            let scratch = opts.out_dir.join("verify_scratch");
            let vrep = verify_pack_end_to_end(
                &ff_path,
                iwd_opt,
                None,
                unlinker_opt,
                verifier_opt,
                &opts.load_zones,
                &scratch,
            )?;
            ok = ok && vrep.ok;
            verification = Some(vrep);
        }
    }

    Ok(PackBuildReceipt {
        ok,
        target: spec.stage.target,
        zone_name: spec.stage.zone_name.clone(),
        budget_audit,
        staged,
        linker: linker_res,
        gfx_image_patch: gfx_patch,
        highmip_patch,
        iwd: iwd_receipt,
        lmse_manifest_path,
        verification,
        companion_weapon_zone_name,
        companion_weapon_linker,
        companion_weapon_verification,
        elapsed_ms: start.elapsed().as_millis() as u64,
    })
}

/// Audit a pack manifest (`AfPackManifest` or `PackBuildSpec`), compiled `.ff`, or explicit counts
/// against T4 stock, T5 stock, or T5 LinkerMod-SE pool ceilings.
pub fn audit_budget_pipeline(
    profile: af_core::BudgetProfile,
    stock_map: Option<String>,
    manifest_path: Option<&Path>,
    ff_path: Option<&Path>,
    explicit_counts: Option<PoolCounts>,
    max_model_bones: Option<usize>,
    registry: &ToolRegistry,
) -> AfResult<BudgetAuditReport> {
    let mut mod_counts = explicit_counts.unwrap_or_default();
    let mut max_bones = max_model_bones.unwrap_or(0);

    if let Some(mp) = manifest_path {
        let raw = fs::read_to_string(mp)?;
        if let Ok(manifest) = serde_json::from_str::<AfPackManifest>(&raw) {
            let mut c = manifest.pool_counts;
            if c == PoolCounts::default() {
                c.weapon = manifest.weapons.len() as u32;
                c.material = manifest.materials.len() as u32;
                c.image = manifest.textures.len() as u32;
                c.xmodel = manifest.models.len() as u32;
                c.xanim = manifest.anims.len() as u32;
                c.sound_alias = manifest.sound_aliases.len() as u32;
                c.rawfile = manifest.rawfiles.len() as u32;
            }
            mod_counts.add(&c);
        } else if let Ok(spec) = serde_json::from_str::<PackBuildSpec>(&raw) {
            mod_counts.add(&pool_counts_from_stage(&spec.stage));
            if let Some(mb) = spec.max_model_bones {
                max_bones = max_bones.max(mb);
            }
        } else {
            return Err(AfError::parse(format!(
                "manifest '{}' is neither a valid AfPackManifest nor PackBuildSpec JSON",
                mp.display()
            )));
        }
    }

    if let Some(ff) = ff_path {
        if let Some(verifier) = registry.af_zone_verify.path.as_deref() {
            let rep = run_zone_verify(verifier, ff, None, None)?;
            let c = pool_counts_from_asset_map(&rep.asset_counts);
            mod_counts.add(&c);
        } else {
            let _ = read_fastfile_header(ff)?;
        }
    }

    let cfg = PoolBudgetConfig::load_default()?;
    Ok(audit_pool_budget(
        &cfg,
        &BudgetAuditRequest {
            profile,
            stock_map,
            mod_counts,
            max_model_bones: max_bones,
            max_dobj_bones: None,
        },
    ))
}

fn pool_counts_from_asset_map(map: &BTreeMap<String, usize>) -> PoolCounts {
    let get = |keys: &[&str]| -> u32 {
        keys.iter()
            .filter_map(|k| map.get(*k))
            .copied()
            .sum::<usize>() as u32
    };
    PoolCounts {
        weapon: get(&["weapon", "weapons"]),
        material: get(&["material", "materials"]),
        image: get(&["image", "images", "gfximage"]),
        xmodel: get(&["xmodel", "xmodels"]),
        xanim: get(&["xanim", "xanims"]),
        sound_alias: get(&["sound", "soundalias", "sndbank"]),
        rawfile: get(&["rawfile", "rawfiles"]),
        fx: get(&["fx"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_core::AssetForgeConfig;
    use tempfile::tempdir;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
    }

    #[test]
    fn test_pipeline_inspect_port_model_anim_material_and_iwi() {
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let dir = tempdir().expect("tempdir");

        // 1. Inspect synthetic weapon xmodel_export
        let wpn_path = fixtures_dir().join("models").join("synth_weapon.xmodel_export");
        let insp = inspect_path(&wpn_path, &reg).expect("inspect weapon");
        assert_eq!(insp["kind"], "xmodel");
        assert_eq!(insp["bone_count"], 8);
        assert_eq!(insp["within_cod_bone_limit"], true);

        // 2. Port 160-bone humanoid -> <=128-bone T5 GLB with exact bind-pose rebinding
        let hum_path = fixtures_dir()
            .join("models")
            .join("synth_humanoid_160bones.xmodel_export");
        let out_glb = dir.path().join("retargeted_enemy.glb");
        let pm = port_model_pipeline(
            &PortModelOptions {
                input: hum_path,
                output: out_glb.clone(),
                target: TargetGame::T5,
                rig_profile: RigProfile::Humanoid,
                max_bones: 128,
                emit_oat_xmodel_json: true,
                ..Default::default()
            },
            &reg,
        )
        .expect("port humanoid");
        assert!(pm.ok);
        assert_eq!(pm.original_bones, 160);
        assert!(pm.final_bones <= 128);
        assert!(out_glb.is_file());
        assert!(pm.oat_xmodel_json_path.as_ref().expect("oat json").is_file());

        // 3. Port viewhands pose JSON -> compiled T5 v19 XAnim
        let pose_path = fixtures_dir()
            .join("anims")
            .join("synth_viewhands_pose.json");
        let out_xanim = dir.path().join("vm_test_idle");
        let pa = port_anim_pipeline(&PortAnimOptions {
            input: pose_path,
            output: out_xanim.clone(),
            target: TargetGame::T5,
            viewmodel_ik: true,
            ..Default::default()
        })
        .expect("port viewhands anim");
        assert!(pa.ok);
        assert_eq!(pa.compiled_version, Some(19));
        assert!(pa.viewmodel_ik_applied);
        assert!(pa.track_count >= 10);
        assert!(out_xanim.is_file());

        // 4. Bake PBR textures -> IWI v13 + OAT material JSON + QA contact sheet
        let gdt_path = fixtures_dir().join("gdt").join("synth_weapon.gdt");
        let mat_out = dir.path().join("baked_mat");
        let bm = bake_material_pipeline(&BakeMaterialOptions {
            input: gdt_path,
            output_dir: mat_out,
            target: TargetGame::T5,
            class: AfMaterialClass::WeaponHero,
            emit_contact_sheet: true,
            ..Default::default()
        })
        .expect("bake material");
        assert!(bm.ok);
        assert!(bm.material_json_path.is_file());
        assert!(bm.images.len() >= 3);
        assert!(bm.contact_sheet_path.as_ref().expect("qa sheet").is_file());
        assert!(bm.images[0].psnr_db > 25.0);

        // 5. Convert PNG -> T4 IWI v6 -> PNG roundtrip
        let albedo_png = fixtures_dir().join("textures").join("synth_albedo.png");
        let iwi_v6 = dir.path().join("albedo_t4.iwi");
        let ci1 = convert_iwi_pipeline(&ConvertIwiOptions {
            input: albedo_png,
            output: iwi_v6.clone(),
            target: TargetGame::T4,
            format: AfPixelFormat::Dxt5,
            ..Default::default()
        })
        .expect("png to iwi v6");
        assert_eq!(ci1.iwi_version, 6);
        assert!(ci1.psnr_db.unwrap_or(0.0) > 28.0);

        let rt_png = dir.path().join("albedo_rt.png");
        let ci2 = convert_iwi_pipeline(&ConvertIwiOptions {
            input: iwi_v6,
            output: rt_png.clone(),
            target: TargetGame::T4,
            format: AfPixelFormat::Dxt5,
            ..Default::default()
        })
        .expect("iwi v6 to png");
        assert_eq!(ci2.direction, "iwi_to_image");
        assert!(rt_png.is_file());
    }

    #[test]
    fn test_build_and_verify_pack_pipeline_enforces_budget() {
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let dir = tempdir().expect("tempdir");

        // Overflow T5 weapon hard cap (115 worst-case + 200 mod = 315 > 254) must error!
        let overflow_spec = PackBuildSpec {
            stage: StageSpec {
                zone_name: "af_overflow".into(),
                target: TargetGame::T5,
                weapons: (0..200).map(|i| format!("af_wpn_{i}")).collect(),
                ..Default::default()
            },
            image_patches: Vec::new(),
            iwd_entries: Vec::new(),
            iwd_compress: true,
            iwd_filename: None,
            lmse: None,
            budget_profile: Some(af_core::BudgetProfile::T5LinkerModSe),
            stock_map: None,
            max_model_bones: Some(64),
            allow_budget_overflow: false,
        };
        let err = build_and_verify_pack_pipeline(
            &overflow_spec,
            &PackBuildOptions {
                out_dir: dir.path().join("overflow_out"),
                skip_link: true,
                ..Default::default()
            },
            &reg,
        )
        .unwrap_err();
        assert!(matches!(err, AfError::BudgetExceeded { .. }));
    }

    #[test]
    fn test_inspect_path_rejects_corrupt_gdt_and_corrupt_ff() {
        let reg = ToolRegistry::discover(&AssetForgeConfig::default());
        let dir = tempdir().expect("tempdir");

        // 1. Non-UTF-8 .gdt must be rejected strictly (no lossy conversion)
        let bad_utf8_gdt = dir.path().join("bad_utf8.gdt");
        fs::write(
            &bad_utf8_gdt,
            b"{\n\t\"a\" ( \"image.gdf\" )\n\t{\n\t\t\"baseImage\" \"\xFF\xFE.png\"\n\t}\n}\n",
        )
        .expect("write bad utf8 gdt");
        assert!(inspect_path(&bad_utf8_gdt, &reg).is_err());

        // 2. Empty and unclosed .gdt must be rejected
        let empty_gdt = dir.path().join("empty.gdt");
        fs::write(&empty_gdt, "   \n\t").expect("write empty gdt");
        assert!(inspect_path(&empty_gdt, &reg).is_err());

        // 3. FastFile with valid 12-byte IWffu100 header + T5 version 473 but corrupt zlib payload
        let corrupt_ff = dir.path().join("corrupt_zlib.ff");
        let mut ff_bytes = Vec::new();
        ff_bytes.extend_from_slice(FASTFILE_MAGIC);
        ff_bytes.extend_from_slice(&473u32.to_le_bytes());
        ff_bytes.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04]);
        fs::write(&corrupt_ff, &ff_bytes).expect("write corrupt ff");
        assert!(inspect_path(&corrupt_ff, &reg).is_err());
    }
}
