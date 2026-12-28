//! Asset pack readiness audit pipeline.
//!
//! Recursively scans an asset directory, groups related meshes, animations, textures,
//! and GDT files into logical asset units, inspects them in parallel via Rayon
//! (`af_core::par_map_with_progress`), and classifies every asset as `READY`,
//! `PARTIAL_REPAIRABLE`, or `INCOMPLETE_BLOCKED` with exact missing files,
//! auto-repair actions, and blocking reasons.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use af_core::{par_map_with_progress, AfError, AfResult, MAX_COD_BONES};
use af_formats::{detect_and_load_anim, detect_and_load_mesh, parse_gdt};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

/// Optional asset kind override for readiness classification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKindFilter {
    #[default]
    Auto,
    Weapon,
    Character,
    Prop,
}

/// Overall readiness status for a single logical asset unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadinessStatus {
    #[serde(rename = "READY")]
    Ready,
    #[serde(rename = "PARTIAL_REPAIRABLE")]
    PartialRepairable,
    #[serde(rename = "INCOMPLETE_BLOCKED")]
    IncompleteBlocked,
}

fn default_max_bones() -> usize {
    MAX_COD_BONES
}

/// Configuration for `audit_asset_pack_pipeline`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetPackAuditOptions {
    #[serde(default)]
    pub kind: AssetKindFilter,
    #[serde(default = "default_max_bones", alias = "max_bones")]
    pub max_bones: usize,
}

impl Default for AssetPackAuditOptions {
    fn default() -> Self {
        Self {
            kind: AssetKindFilter::Auto,
            max_bones: MAX_COD_BONES,
        }
    }
}

/// Detailed readiness inspection result for a single logical asset unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetReadinessEntry {
    pub name: String,
    pub rel_dir: String,
    pub kind: String,
    pub status: ReadinessStatus,
    pub mesh_count: usize,
    pub corrupt_mesh_count: usize,
    pub anim_count: usize,
    pub corrupt_anim_count: usize,
    pub texture_count: usize,
    pub gdt_count: usize,
    pub max_bone_count: usize,
    pub has_diffuse: bool,
    pub has_normal: bool,
    pub has_spec_rough: bool,
    pub has_idle_anim: bool,
    pub has_fire_anim: bool,
    pub has_reload_anim: bool,
    pub missing_files: Vec<String>,
    pub auto_repair_actions: Vec<String>,
    pub blocking_reasons: Vec<String>,
}

/// Complete report returned by `audit_asset_pack_pipeline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetPackReadinessReport {
    pub root_dir: String,
    pub scanned_files: usize,
    pub total_assets: usize,
    pub ready_count: usize,
    pub partial_repairable_count: usize,
    pub incomplete_blocked_count: usize,
    pub assets: Vec<AssetReadinessEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssetFileCategory {
    Mesh,
    Anim,
    Texture,
    Gdt,
}

#[derive(Debug, Clone)]
struct AssetGroup {
    name: String,
    rel_dir: String,
    meshes: Vec<PathBuf>,
    anims: Vec<PathBuf>,
    textures: Vec<PathBuf>,
    gdts: Vec<PathBuf>,
}

fn normalize_path_str(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn classify_file_ext(path: &Path) -> Option<AssetFileCategory> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "xmodel_bin" | "xmodel_export" | "semodel" | "glb" | "gltf" | "obj" => {
            Some(AssetFileCategory::Mesh)
        }
        "xanim_bin" | "xanim_export" | "seanim" => Some(AssetFileCategory::Anim),
        "png" | "tga" | "dds" | "tif" | "tiff" | "jpg" | "jpeg" | "bmp" | "iwi" => {
            Some(AssetFileCategory::Texture)
        }
        "gdt" => Some(AssetFileCategory::Gdt),
        _ => None,
    }
}

fn is_standard_asset_child_dir(segment: &str) -> bool {
    let low = segment.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "_images"
            | "images"
            | "textures"
            | "tex"
            | "xanims"
            | "anims"
            | "animations"
            | "anim"
            | "models"
            | "xmodels"
            | "meshes"
            | "gdt"
            | "materials"
            | "mats"
            | "lods"
            | "lod"
            | "source_data"
    ) {
        return true;
    }
    if let Some(rest) = low.strip_prefix("lod") {
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    false
}

fn rel_parent_components(file: &Path, root: &Path) -> Vec<String> {
    let rel = file.strip_prefix(root).unwrap_or(file);
    let Some(parent) = rel.parent() else {
        return Vec::new();
    };
    let mut comps = Vec::new();
    for comp in parent.components() {
        if let Component::Normal(os) = comp {
            if let Some(s) = os.to_str() {
                comps.push(s.to_string());
            }
        }
    }
    comps
}

fn resolve_group_rel_dir(comps: &[String], root_is_single_structured_asset: bool) -> String {
    if comps.is_empty() {
        return ".".to_string();
    }
    if let Some(child_idx) = comps.iter().position(|c| is_standard_asset_child_dir(c)) {
        if child_idx >= 1 {
            return comps[..child_idx].join("/");
        }
        // child_idx == 0: e.g. `images/foo.png` or `models/gun.xmodel_export`
        if comps.len() == 1 || root_is_single_structured_asset {
            return ".".to_string();
        }
        return comps[..2].join("/");
    }
    comps.join("/")
}

fn group_name_for_rel_dir(rel_dir: &str, root: &Path) -> String {
    if rel_dir == "." || rel_dir.is_empty() {
        return root
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("root_asset")
            .to_string();
    }
    rel_dir
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(rel_dir)
        .to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextureRole {
    Diffuse,
    Normal,
    SpecRough,
    Untagged,
}

fn contains_tilde_tag(stem_low: &str, tag: &str) -> bool {
    let bytes = stem_low.as_bytes();
    let needle = tag.as_bytes();
    let mut start = 0;
    while let Some(pos) = stem_low[start..].find(tag) {
        let abs = start + pos;
        let after = abs + needle.len();
        if after >= bytes.len() || !bytes[after].is_ascii_alphabetic() {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn classify_texture_stem(stem: &str) -> TextureRole {
    let low = stem.to_ascii_lowercase();
    let tokens: Vec<&str> = low
        .split(['_', '-', '.', ' ', '~'])
        .filter(|t| !t.is_empty())
        .collect();
    let last_token = tokens.last().copied().unwrap_or("");
    let penultimate_token = if tokens.len() >= 2 {
        tokens[tokens.len() - 2]
    } else {
        ""
    };
    let last_is_hash = last_token.len() >= 6
        && last_token.bytes().all(|b| b.is_ascii_hexdigit())
        && last_token.bytes().any(|b| b.is_ascii_digit());
    let effective_suffix = if last_is_hash || matches!(last_token, "dx" | "gl" | "rgb" | "rgba") {
        penultimate_token
    } else {
        last_token
    };

    // 1. Normal map detection
    let is_normal = tokens
        .iter()
        .any(|t| matches!(*t, "nml" | "normal" | "norm" | "normals" | "bump"))
        || last_token == "n"
        || effective_suffix == "n"
        || contains_tilde_tag(&low, "~n");
    if is_normal {
        return TextureRole::Normal;
    }

    // 2. Specular / gloss / roughness / metallic / ORM detection
    let is_spec_rough = tokens.iter().any(|t| {
        matches!(
            *t,
            "spec"
                | "specular"
                | "gloss"
                | "rough"
                | "roughness"
                | "metal"
                | "metallic"
                | "metalness"
                | "orm"
                | "arm"
                | "rma"
                | "spg"
                | "cs"
                | "sg"
        )
    }) || matches!(last_token, "s" | "g" | "r" | "m")
        || matches!(effective_suffix, "s" | "g" | "r" | "m")
        || contains_tilde_tag(&low, "~s")
        || contains_tilde_tag(&low, "~g")
        || contains_tilde_tag(&low, "~r");
    if is_spec_rough {
        return TextureRole::SpecRough;
    }

    // 3. Diffuse / albedo / color detection
    let is_diffuse = tokens.iter().any(|t| {
        matches!(
            *t,
            "col" | "color" | "colour" | "albedo" | "diff" | "diffuse" | "basecolor" | "bc"
        )
    }) || last_token == "c"
        || effective_suffix == "c"
        || contains_tilde_tag(&low, "~c");
    if is_diffuse {
        return TextureRole::Diffuse;
    }

    TextureRole::Untagged
}

fn classify_anim_slots(name_or_stem: &str) -> (bool, bool, bool) {
    let low = name_or_stem.to_ascii_lowercase();
    let is_idle = low.contains("idle");
    let is_fire = low.contains("fire") || low.contains("shoot");
    let is_reload = low.contains("reload");
    (is_idle, is_fire, is_reload)
}

fn contains_weapon_marker(text_low: &str) -> bool {
    const WEAPON_SUBSTRINGS: &[&str] = &[
        "vm_",
        "wm_",
        "wpn_",
        "weapon",
        "gun",
        "rifle",
        "pistol",
        "smg",
        "shotgun",
        "sniper",
        "lmg",
        "launcher",
        "reload",
        "fire",
        "j_gun",
        "tag_clip",
    ];
    WEAPON_SUBSTRINGS.iter().any(|m| text_low.contains(m))
}

fn contains_character_marker(text_low: &str) -> bool {
    const CHAR_SUBSTRINGS: &[&str] = &[
        "j_spine",
        "j_head",
        "j_hip",
        "enemy",
        "zombie",
        "boss",
        "character",
        "hound",
        "player",
    ];
    CHAR_SUBSTRINGS.iter().any(|m| text_low.contains(m))
}

fn gdt_ref_exists(ref_str: &str, gdt_path: &Path, texture_stems: &HashSet<String>) -> bool {
    let trimmed = ref_str.trim();
    if trimmed.is_empty() {
        return false;
    }
    let normalized = trimmed.replace('\\', "/");
    if let Some(stem) = Path::new(&normalized)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        if texture_stems.contains(&stem) {
            return true;
        }
    }
    if let Some(parent) = gdt_path.parent() {
        if parent.join(&normalized).is_file() {
            return true;
        }
    }
    false
}

fn inspect_asset_group(group: &AssetGroup, opts: &AssetPackAuditOptions) -> AssetReadinessEntry {
    let mut mesh_count = 0usize;
    let mut corrupt_mesh_count = 0usize;
    let mut anim_count = 0usize;
    let mut corrupt_anim_count = 0usize;
    let mut max_bone_count = 0usize;
    let mut has_diffuse = false;
    let mut has_normal = false;
    let mut has_spec_rough = false;
    let mut has_idle_anim = false;
    let mut has_fire_anim = false;
    let mut has_reload_anim = false;

    let mut missing_files: Vec<String> = Vec::new();
    let mut auto_repair_actions: Vec<String> = Vec::new();
    let mut blocking_reasons: Vec<String> = Vec::new();

    let mut has_weapon_marker =
        contains_weapon_marker(&group.rel_dir.to_ascii_lowercase())
            || contains_weapon_marker(&group.name.to_ascii_lowercase());
    let mut has_character_marker =
        contains_character_marker(&group.rel_dir.to_ascii_lowercase())
            || contains_character_marker(&group.name.to_ascii_lowercase());

    // 1. Inspect meshes via af_formats::detect_and_load_mesh (catching all errors, zero panics).
    for mesh_path in &group.meshes {
        let fname = mesh_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown_mesh");
        let fname_low = fname.to_ascii_lowercase();
        if contains_weapon_marker(&fname_low) {
            has_weapon_marker = true;
        }
        if contains_character_marker(&fname_low) {
            has_character_marker = true;
        }

        match detect_and_load_mesh(mesh_path) {
            Ok(mesh) => {
                mesh_count += 1;
                let bone_count = mesh.skeleton.bones.len();
                max_bone_count = max_bone_count.max(bone_count);
                for bone in &mesh.skeleton.bones {
                    let b_low = bone.name.to_ascii_lowercase();
                    if contains_weapon_marker(&b_low) {
                        has_weapon_marker = true;
                    }
                    if contains_character_marker(&b_low) {
                        has_character_marker = true;
                    }
                }
            }
            Err(err) => {
                corrupt_mesh_count += 1;
                blocking_reasons.push(format!("corrupt mesh '{fname}': {err}"));
            }
        }
    }

    // 2. Inspect animations via af_formats::detect_and_load_anim.
    for anim_path in &group.anims {
        let fname = anim_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown_anim");
        let stem = anim_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(fname);
        let fname_low = fname.to_ascii_lowercase();
        if contains_weapon_marker(&fname_low) {
            has_weapon_marker = true;
        }
        if contains_character_marker(&fname_low) {
            has_character_marker = true;
        }

        match detect_and_load_anim(anim_path) {
            Ok(anim) => {
                anim_count += 1;
                let (idle_f, fire_f, reload_f) = classify_anim_slots(stem);
                let (idle_a, fire_a, reload_a) = classify_anim_slots(&anim.name);
                has_idle_anim |= idle_f || idle_a;
                has_fire_anim |= fire_f || fire_a;
                has_reload_anim |= reload_f || reload_a;

                for track in &anim.tracks {
                    let t_low = track.bone_name.to_ascii_lowercase();
                    if contains_weapon_marker(&t_low) {
                        has_weapon_marker = true;
                    }
                    if contains_character_marker(&t_low) {
                        has_character_marker = true;
                    }
                }
            }
            Err(err) => {
                corrupt_anim_count += 1;
                blocking_reasons.push(format!("corrupt animation '{fname}': {err}"));
            }
        }
    }

    // 3. Classify textures by suffix/stem tokens.
    let mut untagged_texture_count = 0usize;
    let mut texture_stems: HashSet<String> = HashSet::new();
    for tex_path in &group.textures {
        let stem = tex_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        texture_stems.insert(stem.to_ascii_lowercase());
        match classify_texture_stem(stem) {
            TextureRole::Diffuse => has_diffuse = true,
            TextureRole::Normal => has_normal = true,
            TextureRole::SpecRough => has_spec_rough = true,
            TextureRole::Untagged => untagged_texture_count += 1,
        }
    }

    // 4. Parse any .gdt files and check referenced diffuse/normal/spec textures.
    for gdt_path in &group.gdts {
        if let Ok(text) = fs::read_to_string(gdt_path) {
            if let Ok(db) = parse_gdt(&text) {
                if !db.weapons.is_empty() {
                    has_weapon_marker = true;
                }
                for mat in db.materials.values() {
                    if !mat.resolved_color_image.is_empty()
                        && gdt_ref_exists(&mat.resolved_color_image, gdt_path, &texture_stems)
                    {
                        has_diffuse = true;
                    }
                    if !mat.resolved_normal_image.is_empty()
                        && gdt_ref_exists(&mat.resolved_normal_image, gdt_path, &texture_stems)
                    {
                        has_normal = true;
                    }
                    if !mat.resolved_spec_image.is_empty()
                        && gdt_ref_exists(&mat.resolved_spec_image, gdt_path, &texture_stems)
                    {
                        has_spec_rough = true;
                    }
                }
            }
        }
    }

    // Standalone untagged texture in a folder counts as diffuse when no tagged diffuse exists.
    if !has_diffuse && untagged_texture_count > 0 {
        has_diffuse = true;
    }

    // 5. Infer asset kind when opts.kind == Auto.
    let kind = match opts.kind {
        AssetKindFilter::Weapon => "weapon".to_string(),
        AssetKindFilter::Character => "character".to_string(),
        AssetKindFilter::Prop => "prop".to_string(),
        AssetKindFilter::Auto => {
            if has_weapon_marker {
                "weapon".to_string()
            } else if has_character_marker || max_bone_count >= 16 {
                "character".to_string()
            } else {
                "prop".to_string()
            }
        }
    };

    // 6. Apply exact blocking & repairable classification rules.
    if mesh_count == 0 {
        missing_files
            .push("base mesh (.xmodel_bin/.xmodel_export/.semodel/.glb/.gltf/.obj)".to_string());
        blocking_reasons.push("missing base mesh".to_string());
    }
    if !has_diffuse {
        missing_files.push("diffuse/albedo texture".to_string());
        blocking_reasons.push("missing diffuse/albedo texture".to_string());
    }
    if kind == "weapon" {
        if !has_idle_anim {
            missing_files.push("idle animation".to_string());
            blocking_reasons.push("weapon missing required idle animation".to_string());
        }
        if !has_fire_anim {
            missing_files.push("fire animation".to_string());
            blocking_reasons.push("weapon missing required fire animation".to_string());
        }
        if !has_reload_anim {
            missing_files.push("reload animation".to_string());
            blocking_reasons.push("weapon missing required reload animation".to_string());
        }
    }

    let max_bones = opts.max_bones.max(1);
    if max_bone_count > max_bones {
        auto_repair_actions.push(format!(
            "collapse_bones: {max_bone_count} -> <={max_bones} via af-rig"
        ));
    }
    if !has_normal {
        auto_repair_actions.push("derive_normal: Sobel/Scharr via af-materials".to_string());
    }
    if !has_spec_rough {
        auto_repair_actions.push("derive_spec_rough: via af-materials".to_string());
    }

    let status = if !blocking_reasons.is_empty() {
        ReadinessStatus::IncompleteBlocked
    } else if !auto_repair_actions.is_empty() {
        ReadinessStatus::PartialRepairable
    } else {
        ReadinessStatus::Ready
    };

    AssetReadinessEntry {
        name: group.name.clone(),
        rel_dir: group.rel_dir.clone(),
        kind,
        status,
        mesh_count,
        corrupt_mesh_count,
        anim_count,
        corrupt_anim_count,
        texture_count: group.textures.len(),
        gdt_count: group.gdts.len(),
        max_bone_count,
        has_diffuse,
        has_normal,
        has_spec_rough,
        has_idle_anim,
        has_fire_anim,
        has_reload_anim,
        missing_files,
        auto_repair_actions,
        blocking_reasons,
    }
}

/// Recursively scan `input_dir`, group files into logical asset units, inspect meshes/anims/GDTs/textures
/// in parallel via Rayon, and classify every asset as `READY`, `PARTIAL_REPAIRABLE`, or `INCOMPLETE_BLOCKED`.
pub fn audit_asset_pack_pipeline(
    input_dir: &Path,
    opts: &AssetPackAuditOptions,
) -> AfResult<AssetPackReadinessReport> {
    if !input_dir.exists() {
        return Err(AfError::invalid_input(format!(
            "asset pack directory does not exist: '{}'",
            input_dir.display()
        )));
    }
    if !input_dir.is_dir() {
        return Err(AfError::invalid_input(format!(
            "asset pack audit input must be a directory: '{}'",
            input_dir.display()
        )));
    }

    let mut scanned_files = 0usize;
    let mut categorized: Vec<(PathBuf, Vec<String>, AssetFileCategory)> = Vec::new();
    let mut root_has_direct_asset = false;
    let mut root_child_subdirs: HashSet<String> = HashSet::new();

    for entry in WalkDir::new(input_dir).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        scanned_files += 1;
        let path = entry.path().to_path_buf();
        if let Some(cat) = classify_file_ext(&path) {
            let comps = rel_parent_components(&path, input_dir);
            if comps.is_empty() {
                root_has_direct_asset = true;
            } else if is_standard_asset_child_dir(&comps[0]) {
                root_child_subdirs.insert(comps[0].to_ascii_lowercase());
            }
            categorized.push((path, comps, cat));
        }
    }

    // If root has direct asset files OR multiple distinct asset-child folders (e.g. `models/` + `images/`),
    // treat root-level child subdirs as belonging to the single root asset unit.
    let root_is_single_structured_asset = root_has_direct_asset || root_child_subdirs.len() >= 2;

    let mut group_map: BTreeMap<String, AssetGroup> = BTreeMap::new();
    for (path, comps, cat) in categorized {
        let rel_dir = resolve_group_rel_dir(&comps, root_is_single_structured_asset);
        let group = group_map.entry(rel_dir.clone()).or_insert_with(|| AssetGroup {
            name: group_name_for_rel_dir(&rel_dir, input_dir),
            rel_dir,
            meshes: Vec::new(),
            anims: Vec::new(),
            textures: Vec::new(),
            gdts: Vec::new(),
        });
        match cat {
            AssetFileCategory::Mesh => group.meshes.push(path),
            AssetFileCategory::Anim => group.anims.push(path),
            AssetFileCategory::Texture => group.textures.push(path),
            AssetFileCategory::Gdt => group.gdts.push(path),
        }
    }

    let mut groups: Vec<AssetGroup> = group_map.into_values().collect();
    for g in &mut groups {
        g.meshes.sort();
        g.anims.sort();
        g.textures.sort();
        g.gdts.sort();
    }

    let mut assets: Vec<AssetReadinessEntry> = par_map_with_progress(
        &groups,
        |g| g.rel_dir.clone(),
        |g| Ok(inspect_asset_group(g, opts)),
        |_| {},
    )
    .into_iter()
    .collect::<AfResult<Vec<_>>>()?;

    assets.sort_by(|a, b| a.rel_dir.cmp(&b.rel_dir).then_with(|| a.name.cmp(&b.name)));

    let total_assets = assets.len();
    let ready_count = assets
        .iter()
        .filter(|a| a.status == ReadinessStatus::Ready)
        .count();
    let partial_repairable_count = assets
        .iter()
        .filter(|a| a.status == ReadinessStatus::PartialRepairable)
        .count();
    let incomplete_blocked_count = assets
        .iter()
        .filter(|a| a.status == ReadinessStatus::IncompleteBlocked)
        .count();

    Ok(AssetPackReadinessReport {
        root_dir: normalize_path_str(input_dir),
        scanned_files,
        total_assets,
        ready_count,
        partial_repairable_count,
        incomplete_blocked_count,
        assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_core::{
        AfAnim, AfAnimBoneTrack, AfAnimType, AfBone, AfMaterialRef, AfMesh, AfSkeleton, AfSurface,
        AfVertex, BoneWeight, Mat3, Quat, Vec2, Vec3,
    };
    use af_formats::{write_xanim_export, write_xmodel_export};
    use af_materials::RgbaImageBuf;
    use tempfile::tempdir;

    fn write_mesh_with_bones(path: &Path, name: &str, bone_names: &[String]) {
        let mut bones = Vec::with_capacity(bone_names.len());
        for (i, bname) in bone_names.iter().enumerate() {
            bones.push(AfBone {
                name: bname.clone(),
                parent: if i == 0 { -1 } else { 0 },
                global_pos: Vec3::new(0.0, 0.0, i as f32),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            });
        }
        let mesh = AfMesh {
            name: name.to_string(),
            skeleton: AfSkeleton::new(bones),
            surfaces: vec![AfSurface {
                name: "body".into(),
                material_index: 0,
                vertices: vec![
                    AfVertex {
                        pos: Vec3::new(0.0, 0.0, 0.0),
                        normal: Vec3::Z,
                        uv: Vec2::new(0.0, 0.0),
                        weights: vec![BoneWeight {
                            bone_index: 0,
                            weight: 1.0,
                        }],
                        ..Default::default()
                    },
                    AfVertex {
                        pos: Vec3::new(1.0, 0.0, 0.0),
                        normal: Vec3::Z,
                        uv: Vec2::new(1.0, 0.0),
                        weights: vec![BoneWeight {
                            bone_index: 0,
                            weight: 1.0,
                        }],
                        ..Default::default()
                    },
                    AfVertex {
                        pos: Vec3::new(0.0, 1.0, 0.0),
                        normal: Vec3::Z,
                        uv: Vec2::new(0.0, 1.0),
                        weights: vec![BoneWeight {
                            bone_index: 0,
                            weight: 1.0,
                        }],
                        ..Default::default()
                    },
                ],
                triangles: vec![[0, 1, 2]],
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef {
                name: "mtl_body".into(),
                ..Default::default()
            }],
            lod_distance: 0.0,
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, write_xmodel_export(&mesh)).expect("write xmodel_export");
    }

    fn write_simple_anim(path: &Path, name: &str, bone_name: &str) {
        let anim = AfAnim {
            name: name.to_string(),
            fps: 30.0,
            frame_count: 4,
            looped: false,
            delta: false,
            left_hand_grip_ik: false,
            streamable: false,
            anim_type: AfAnimType::Relative,
            tracks: vec![AfAnimBoneTrack {
                bone_name: bone_name.to_string(),
                rotations: vec![(0, Quat::IDENTITY), (3, Quat::IDENTITY)],
                translations: vec![(0, Vec3::ZERO), (3, Vec3::new(0.0, 0.0, 0.5))],
                scales: Vec::new(),
                world_space: false,
            }],
            notetracks: Vec::new(),
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(path, write_xanim_export(&anim)).expect("write xanim_export");
    }

    fn write_tiny_png(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        RgbaImageBuf::filled(8, 8, [128, 128, 255, 255])
            .expect("rgba")
            .save_png(path)
            .expect("save png");
    }

    #[test]
    fn test_audit_asset_pack_three_asset_classification() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();

        // 1. ready_rifle -> READY (weapon with mesh, diffuse+normal+spec, idle+fire+reload anims)
        let rifle_dir = root.join("ready_rifle");
        write_mesh_with_bones(
            &rifle_dir.join("models").join("vm_ready_rifle.xmodel_export"),
            "vm_ready_rifle",
            &["j_gun".into(), "tag_clip".into(), "tag_bolt".into()],
        );
        write_tiny_png(&rifle_dir.join("images").join("rifle_c.png"));
        write_tiny_png(&rifle_dir.join("images").join("rifle_n.png"));
        write_tiny_png(&rifle_dir.join("images").join("rifle_s.png"));
        write_simple_anim(
            &rifle_dir.join("anims").join("vm_rifle_idle.xanim_export"),
            "vm_rifle_idle",
            "j_gun",
        );
        write_simple_anim(
            &rifle_dir.join("anims").join("vm_rifle_fire.xanim_export"),
            "vm_rifle_fire",
            "j_gun",
        );
        write_simple_anim(
            &rifle_dir.join("anims").join("vm_rifle_reload.xanim_export"),
            "vm_rifle_reload",
            "j_gun",
        );

        // 2. partial_boss -> PARTIAL_REPAIRABLE (>128 bones + missing normal & spec/rough)
        let boss_dir = root.join("partial_boss");
        let mut boss_bones = vec!["j_mainroot".to_string(), "j_spine".to_string(), "j_head".to_string()];
        for i in 3..140 {
            boss_bones.push(format!("j_extra_{i}"));
        }
        write_mesh_with_bones(
            &boss_dir.join("models").join("boss_body.xmodel_export"),
            "boss_body",
            &boss_bones,
        );
        write_tiny_png(&boss_dir.join("textures").join("boss_albedo.png"));

        // 3. broken_smg -> INCOMPLETE_BLOCKED (missing reload anim + corrupt mesh)
        let smg_dir = root.join("broken_smg");
        write_mesh_with_bones(
            &smg_dir.join("vm_smg.xmodel_export"),
            "vm_smg",
            &["j_gun".into(), "tag_clip".into()],
        );
        fs::write(smg_dir.join("vm_smg_corrupt.xmodel_bin"), b"*LZ4*\xFF\xFF\xFF\xFFbad")
            .expect("write corrupt mesh");
        write_tiny_png(&smg_dir.join("smg_c.png"));
        write_tiny_png(&smg_dir.join("smg_n.png"));
        write_tiny_png(&smg_dir.join("smg_s.png"));
        write_simple_anim(&smg_dir.join("smg_idle.xanim_export"), "smg_idle", "j_gun");
        write_simple_anim(&smg_dir.join("smg_fire.xanim_export"), "smg_fire", "j_gun");

        let report =
            audit_asset_pack_pipeline(root, &AssetPackAuditOptions::default()).expect("audit");

        assert_eq!(report.total_assets, 3);
        assert_eq!(report.ready_count, 1);
        assert_eq!(report.partial_repairable_count, 1);
        assert_eq!(report.incomplete_blocked_count, 1);

        // Deterministic sort order by rel_dir: broken_smg, partial_boss, ready_rifle
        let broken = report
            .assets
            .iter()
            .find(|a| a.name == "broken_smg")
            .expect("broken_smg");
        assert_eq!(broken.kind, "weapon");
        assert_eq!(broken.status, ReadinessStatus::IncompleteBlocked);
        assert_eq!(broken.corrupt_mesh_count, 1);
        assert!(broken.has_idle_anim);
        assert!(broken.has_fire_anim);
        assert!(!broken.has_reload_anim);
        assert!(broken.missing_files.iter().any(|m| m.contains("reload")));
        assert!(broken
            .blocking_reasons
            .iter()
            .any(|r| r.contains("vm_smg_corrupt.xmodel_bin")));

        let partial = report
            .assets
            .iter()
            .find(|a| a.name == "partial_boss")
            .expect("partial_boss");
        assert_eq!(partial.kind, "character");
        assert_eq!(partial.status, ReadinessStatus::PartialRepairable);
        assert_eq!(partial.max_bone_count, 140);
        assert!(partial.has_diffuse);
        assert!(!partial.has_normal);
        assert!(!partial.has_spec_rough);
        assert!(partial
            .auto_repair_actions
            .iter()
            .any(|a| a.contains("collapse_bones: 140 -> <=128")));
        assert!(partial
            .auto_repair_actions
            .iter()
            .any(|a| a.contains("derive_normal")));
        assert!(partial
            .auto_repair_actions
            .iter()
            .any(|a| a.contains("derive_spec_rough")));

        let ready = report
            .assets
            .iter()
            .find(|a| a.name == "ready_rifle")
            .expect("ready_rifle");
        assert_eq!(ready.kind, "weapon");
        assert_eq!(ready.status, ReadinessStatus::Ready);
        assert_eq!(ready.mesh_count, 1);
        assert_eq!(ready.anim_count, 3);
        assert_eq!(ready.texture_count, 3);
        assert!(ready.has_diffuse && ready.has_normal && ready.has_spec_rough);
        assert!(ready.has_idle_anim && ready.has_fire_anim && ready.has_reload_anim);
        assert!(ready.missing_files.is_empty());
        assert!(ready.blocking_reasons.is_empty());
        assert!(ready.auto_repair_actions.is_empty());
    }

    #[test]
    fn test_audit_single_root_prop_with_untagged_diffuse_and_corrupt_anim() {
        let dir = tempdir().expect("tempdir");
        let root = dir.path();

        write_mesh_with_bones(
            &root.join("crate_prop.xmodel_export"),
            "crate_prop",
            &["tag_origin".into()],
        );
        // Standalone untagged texture counts as diffuse.
        write_tiny_png(&root.join("images").join("wooden_crate.png"));
        write_tiny_png(&root.join("images").join("wooden_crate_n.png"));
        write_tiny_png(&root.join("images").join("wooden_crate_g.png"));

        let rep = audit_asset_pack_pipeline(root, &AssetPackAuditOptions::default()).expect("audit");
        assert_eq!(rep.total_assets, 1);
        assert_eq!(rep.ready_count, 1);
        assert_eq!(rep.assets[0].rel_dir, ".");
        assert_eq!(rep.assets[0].kind, "prop");
        assert_eq!(rep.assets[0].status, ReadinessStatus::Ready);

        // Add a corrupt animation file -> must never panic and must mark INCOMPLETE_BLOCKED.
        fs::write(root.join("broken_anim.seanim"), b"SEAnim\x01\x00corrupt").expect("write bad anim");
        let rep2 = audit_asset_pack_pipeline(root, &AssetPackAuditOptions::default()).expect("audit2");
        assert_eq!(rep2.incomplete_blocked_count, 1);
        assert_eq!(rep2.assets[0].corrupt_anim_count, 1);
        assert!(rep2.assets[0]
            .blocking_reasons
            .iter()
            .any(|r| r.contains("broken_anim.seanim")));
    }
}
