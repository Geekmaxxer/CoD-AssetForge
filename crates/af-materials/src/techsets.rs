use af_core::{AfError, AfMaterial, AfMaterialClass, AfResult, TargetGame};
use serde_json::{json, Map, Value};

use crate::pbr_baker::{nearest_pow2_clamped, validate_dimensions, RgbaImageBuf, MAX_IMAGE_DIM};

/// Expected `stateBitsEntry` array length for T5 (Black Ops) materials in OAT v0.32.0.
pub const T5_STATE_BITS_ENTRY_LEN: usize = 130;
/// Expected `stateBitsEntry` array length for T4 (World at War) materials in OAT v0.32.0.
pub const T4_STATE_BITS_ENTRY_LEN: usize = 59;

/// Select the default preset key inside `presets/techsets/{t4,t5}_techsets.json`
/// for a given `AfMaterial`.
pub fn select_preset_key(mat: &AfMaterial) -> &'static str {
    match mat.target {
        TargetGame::T5 => match mat.class {
            AfMaterialClass::WeaponHero => "weapon_hero",
            AfMaterialClass::LitOpaque => "lit_opaque",
            AfMaterialClass::AlphaCutout => "alpha_cutout",
            AfMaterialClass::AlphaBlend => "alpha_blend",
            AfMaterialClass::ReflexSight => "reflex_sight",
            AfMaterialClass::EmissiveReplace => "emissive_replace",
            AfMaterialClass::EmissiveAdd => "emissive_add",
            AfMaterialClass::AnimatedCamo => {
                let ts = mat.techset.to_ascii_lowercase();
                if ts.contains("burning_embers") {
                    "animated_camo_sw4_embers"
                } else if ts.contains("sw4_3d_animated") || ts.contains("flipbook") {
                    "animated_camo_sw4_flipbook"
                } else {
                    "animated_camo_scroll"
                }
            }
        },
        TargetGame::T4 => match mat.class {
            AfMaterialClass::WeaponHero | AfMaterialClass::LitOpaque => "phong",
            AfMaterialClass::AlphaCutout => "alpha_cutout",
            AfMaterialClass::AlphaBlend => "blend",
            AfMaterialClass::ReflexSight | AfMaterialClass::EmissiveAdd => "unlit_add",
            AfMaterialClass::EmissiveReplace | AfMaterialClass::AnimatedCamo => "unlit",
        },
    }
}

/// Emit an OpenAssetTools v0.32.0 compliant T4 or T5 material JSON document.
///
/// `preset_json` may be either the entire `presets/techsets/{t4,t5}_techsets.json` file
/// (containing a `"presets"` map) OR a single preset object directly.
pub fn emit_oat_material_json(mat: &AfMaterial, preset_json: &Value) -> AfResult<Value> {
    if mat.name.trim().is_empty() {
        return Err(AfError::validation("material name must not be empty"));
    }

    let preset_obj = if let Some(presets_map) = preset_json.get("presets").and_then(Value::as_object)
    {
        let key = select_preset_key(mat);
        presets_map
            .get(key)
            .and_then(Value::as_object)
            .ok_or_else(|| {
                AfError::validation(format!(
                    "techset preset '{}' not found for target '{}'",
                    key,
                    mat.target.as_str()
                ))
            })?
    } else if let Some(obj) = preset_json.as_object() {
        obj
    } else {
        return Err(AfError::validation(
            "preset_json must be a JSON object or techset preset bundle",
        ));
    };

    let schema_url = preset_json
        .get("oat_material_schema")
        .and_then(Value::as_str)
        .unwrap_or("http://openassettools.dev/schema/material.v1.json");

    let technique_set = if !mat.techset.trim().is_empty() {
        mat.techset.trim().to_string()
    } else {
        preset_obj
            .get("techniqueSet")
            .and_then(Value::as_str)
            .unwrap_or("mc_l_sm_r0c0n0s0")
            .to_string()
    };

    let state_bits_entry = preset_obj
        .get("stateBitsEntry")
        .and_then(Value::as_array)
        .ok_or_else(|| AfError::validation("preset missing stateBitsEntry array"))?
        .clone();

    let expected_sbe_len = match mat.target {
        TargetGame::T5 => T5_STATE_BITS_ENTRY_LEN,
        TargetGame::T4 => T4_STATE_BITS_ENTRY_LEN,
    };
    if state_bits_entry.len() != expected_sbe_len {
        return Err(AfError::validation(format!(
            "stateBitsEntry length {} does not match {} requirement ({})",
            state_bits_entry.len(),
            mat.target.as_str(),
            expected_sbe_len
        )));
    }

    let mut state_bits = preset_obj
        .get("stateBits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // Determine effective alphaTest override (T4 AlphaCutout defaults to "lt128").
    let alpha_test_override = mat.alpha_test.as_deref().or_else(|| {
        if mat.target == TargetGame::T4 && mat.class == AfMaterialClass::AlphaCutout {
            Some("lt128")
        } else {
            None
        }
    });

    for sb in &mut state_bits {
        if let Some(sb_obj) = sb.as_object_mut() {
            if mat.two_sided {
                sb_obj.insert("cullFace".to_string(), Value::String("none".to_string()));
            }
            let is_wireframe = sb_obj
                .get("polymodeLine")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !is_wireframe {
                if let Some(at) = alpha_test_override {
                    sb_obj.insert("alphaTest".to_string(), Value::String(at.to_string()));
                }
            }
        }
    }

    // Substitute texture map placeholders cleanly.
    let color_name = if mat.color_map.trim().is_empty() {
        "$white"
    } else {
        mat.color_map.trim()
    };
    let normal_name = mat
        .normal_map
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("$identitynormalmap");
    let spec_name = mat
        .specular_map
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("$black");
    let emissive_name = mat
        .emissive_map
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(color_name);
    let detail_name = mat
        .detail_map
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("$white");

    let mut textures = preset_obj
        .get("textures")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    for tex in &mut textures {
        if let Some(tex_obj) = tex.as_object_mut() {
            let current = tex_obj
                .get("image")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let resolved = match current.as_str() {
                "<color_map>"
                | "<reticle_color_map>"
                | "<camo_scroll_map>"
                | "<flipbook_atlas_map>" => color_name,
                "<normal_map>" => normal_name,
                "<specular_map>" => spec_name,
                "<reflection_ao_map>" => mat
                    .emissive_map
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("$white"),
                "<camo_detail_map>" | "<reticle_detail_map>" => detail_name,
                "<ember_map>" => emissive_name,
                "<heat_map>" => mat
                    .detail_map
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(normal_name),
                other if !other.is_empty() => other,
                _ => color_name,
            };
            tex_obj.insert("image".to_string(), Value::String(resolved.to_string()));
        }
    }

    // Texture atlas metadata.
    let texture_atlas = if let Some([cols, rows]) = mat.atlas_grid {
        json!({
            "rows": rows.max(1),
            "columns": cols.max(1)
        })
    } else {
        preset_obj
            .get("textureAtlas")
            .cloned()
            .unwrap_or_else(|| json!({ "rows": 1, "columns": 1 }))
    };

    // Constants with optional uvScroll injection/override.
    let mut constants = preset_obj
        .get("constants")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if let Some(scroll) = mat.uv_scroll {
        let scroll_val = json!([scroll[0], scroll[1], scroll[2], scroll[3]]);
        let mut updated = false;
        for c in &mut constants {
            if let Some(c_obj) = c.as_object_mut() {
                if c_obj.get("name").and_then(Value::as_str) == Some("uvScroll") {
                    c_obj.insert("literal".to_string(), scroll_val.clone());
                    updated = true;
                    break;
                }
            }
        }
        if !updated {
            constants.push(json!({
                "name": "uvScroll",
                "literal": scroll_val
            }));
        }
    }

    let mut out = Map::new();
    out.insert("$schema".to_string(), Value::String(schema_url.to_string()));
    out.insert("_type".to_string(), Value::String("material".to_string()));
    out.insert("_version".to_string(), json!(1));
    out.insert(
        "_game".to_string(),
        Value::String(mat.target.as_str().to_string()),
    );
    out.insert("name".to_string(), Value::String(mat.name.clone()));
    out.insert("techniqueSet".to_string(), Value::String(technique_set));

    if let Some(v) = preset_obj.get("cameraRegion") {
        out.insert("cameraRegion".to_string(), v.clone());
    }
    if let Some(v) = preset_obj.get("sortKey") {
        out.insert("sortKey".to_string(), v.clone());
    }
    if let Some(v) = preset_obj.get("stateFlags") {
        out.insert("stateFlags".to_string(), v.clone());
    }
    if let Some(v) = preset_obj.get("surfaceTypeBits") {
        out.insert("surfaceTypeBits".to_string(), v.clone());
    }

    // T5 requires layeredSurfaceTypes; T4 must NOT include layeredSurfaceTypes.
    if mat.target == TargetGame::T5 {
        let layered = preset_obj
            .get("layeredSurfaceTypes")
            .cloned()
            .unwrap_or_else(|| json!(536870912u64));
        out.insert("layeredSurfaceTypes".to_string(), layered);
    }

    out.insert(
        "gameFlags".to_string(),
        preset_obj
            .get("gameFlags")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    out.insert("textureAtlas".to_string(), texture_atlas);
    out.insert("constants".to_string(), Value::Array(constants));
    out.insert("stateBits".to_string(), Value::Array(state_bits));
    out.insert(
        "stateBitsEntry".to_string(),
        Value::Array(state_bits_entry),
    );
    out.insert("textures".to_string(), Value::Array(textures));

    Ok(Value::Object(out))
}

/// Output spritesheet and ready-to-emit scrolling & SW4 camo material descriptors.
#[derive(Debug, Clone)]
pub struct AnimatedCamoPack {
    pub spritesheet: RgbaImageBuf,
    pub cols: u32,
    pub rows: u32,
    pub frame_count: usize,
    pub fps: f32,
    pub target: TargetGame,
    pub scroll_material: AfMaterial,
    pub sw4_flipbook_material: Option<AfMaterial>,
    pub sw4_embers_material: Option<AfMaterial>,
}

/// Pack animation frames into a power-of-two spritesheet grid and emit both scrolling
/// (`mc_unlit_replace` with `uvScroll` + `textureAtlas`) and T5 SW4 animated camo descriptors.
pub fn build_animated_camo_spritesheet(
    frames: &[RgbaImageBuf],
    cols: u32,
    rows: u32,
    fps: f32,
    target: TargetGame,
) -> AfResult<AnimatedCamoPack> {
    if frames.is_empty() {
        return Err(AfError::invalid_input(
            "animated camo spritesheet requires at least one frame",
        ));
    }
    if cols == 0 || rows == 0 {
        return Err(AfError::validation(format!(
            "animated camo grid dimensions must be non-zero, got {cols}x{rows}"
        )));
    }
    if !fps.is_finite() || fps <= 0.0 {
        return Err(AfError::validation(format!(
            "animated camo fps must be positive and finite, got {fps}"
        )));
    }

    let first = &frames[0];
    validate_dimensions(first.width, first.height)?;

    let raw_sheet_w = first
        .width
        .checked_mul(cols)
        .ok_or_else(|| AfError::validation("spritesheet width overflow"))?;
    let raw_sheet_h = first
        .height
        .checked_mul(rows)
        .ok_or_else(|| AfError::validation("spritesheet height overflow"))?;

    let max_sheet = 4096u32.min(MAX_IMAGE_DIM);
    let sheet_w = nearest_pow2_clamped(raw_sheet_w, max_sheet).max(cols);
    let sheet_h = nearest_pow2_clamped(raw_sheet_h, max_sheet).max(rows);

    let cell_w = (sheet_w / cols).max(1);
    let cell_h = (sheet_h / rows).max(1);

    let mut sheet = RgbaImageBuf::filled(sheet_w, sheet_h, [0, 0, 0, 255])?;
    let total_cells = (cols as usize)
        .checked_mul(rows as usize)
        .ok_or_else(|| AfError::validation("spritesheet cell count overflow"))?;

    for cell_idx in 0..total_cells {
        let src_frame = &frames[cell_idx % frames.len()];
        let resized = if src_frame.width == cell_w && src_frame.height == cell_h {
            src_frame.clone()
        } else {
            src_frame.resize_bilinear(cell_w, cell_h)?
        };

        let col = (cell_idx as u32) % cols;
        let row = (cell_idx as u32) / cols;
        let dst_x0 = col * cell_w;
        let dst_y0 = row * cell_h;

        for y in 0..cell_h {
            for x in 0..cell_w {
                sheet.set_pixel(dst_x0 + x, dst_y0 + y, resized.pixel(x, y));
            }
        }
    }

    let map_name = "camo_animated_atlas_c".to_string();
    let scroll_material = AfMaterial {
        name: "mtl_camo_animated_scroll".to_string(),
        class: AfMaterialClass::AnimatedCamo,
        target,
        techset: "mc_unlit_replace".to_string(),
        color_map: map_name.clone(),
        normal_map: None,
        specular_map: None,
        emissive_map: None,
        detail_map: None,
        alpha_test: None,
        two_sided: false,
        uv_scroll: Some([1.0 / cols as f32, 1.0 / rows as f32, fps, 1.0]),
        atlas_grid: Some([cols, rows]),
    };

    let (sw4_flipbook_material, sw4_embers_material) = if target == TargetGame::T5 {
        let flipbook = AfMaterial {
            name: "mtl_camo_sw4_flipbook".to_string(),
            class: AfMaterialClass::AnimatedCamo,
            target,
            techset: "mc_sw4_3d_animated_unlit".to_string(),
            color_map: map_name.clone(),
            normal_map: None,
            specular_map: None,
            emissive_map: None,
            detail_map: None,
            alpha_test: None,
            two_sided: false,
            uv_scroll: Some([0.0, 0.0, fps, 1.0]),
            atlas_grid: Some([cols, rows]),
        };
        let embers = AfMaterial {
            name: "mtl_camo_sw4_embers".to_string(),
            class: AfMaterialClass::AnimatedCamo,
            target,
            techset: "mc_sw4_3d_burning_embers".to_string(),
            color_map: map_name.clone(),
            normal_map: None,
            specular_map: None,
            emissive_map: Some(map_name),
            detail_map: Some("$identitynormalmap".to_string()),
            alpha_test: None,
            two_sided: false,
            uv_scroll: Some([0.18, 0.12, fps, 1.0]),
            atlas_grid: Some([1, 1]),
        };
        (Some(flipbook), Some(embers))
    } else {
        (None, None)
    };

    Ok(AnimatedCamoPack {
        spritesheet: sheet,
        cols,
        rows,
        frame_count: frames.len(),
        fps,
        target,
        scroll_material,
        sw4_flipbook_material,
        sw4_embers_material,
    })
}
