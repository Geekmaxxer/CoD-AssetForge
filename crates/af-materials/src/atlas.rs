use std::collections::HashMap;

use af_core::{AfError, AfMesh, AfResult, AfSurface};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::pbr_baker::{validate_dimensions, RgbaImageBuf, MAX_IMAGE_DIM};

/// Detect whether a surface uses tiling UVs outside `[0 - margin, 1 + margin]`.
/// Tiling surfaces must NEVER be packed into a shared texture atlas because
/// UV wrapping across atlas sub-rectangles bleeds into neighbor materials.
pub fn is_surface_tiling(surface: &AfSurface, margin: f32) -> bool {
    let m = if margin.is_finite() && margin >= 0.0 {
        margin
    } else {
        0.0
    };
    let min_uv = -m;
    let max_uv = 1.0 + m;

    for v in &surface.vertices {
        if !v.uv.is_finite() {
            return true;
        }
        if v.uv.x < min_uv || v.uv.x > max_uv || v.uv.y < min_uv || v.uv.y > max_uv {
            return true;
        }
    }
    false
}

/// Input tile to pack into a texture atlas.
#[derive(Debug, Clone)]
pub struct AtlasInput {
    pub material_index: usize,
    pub name: String,
    pub image: RgbaImageBuf,
}

/// UV sub-rectangle and pixel coordinates of a packed material tile inside an atlas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AtlasPlacement {
    pub material_index: usize,
    pub name: String,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub u_offset: f32,
    pub v_offset: f32,
    pub u_scale: f32,
    pub v_scale: f32,
}

/// Result of packing multiple non-tiling material textures into a single gutter-extruded atlas.
#[derive(Debug, Clone)]
pub struct AtlasOutput {
    pub atlas: RgbaImageBuf,
    pub placements: Vec<AtlasPlacement>,
    pub gutter: u32,
    pub occupancy: f32,
}

/// Report from remapping mesh UVs to a packed texture atlas.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasRemapReport {
    pub remapped_surfaces: Vec<usize>,
    pub skipped_tiling_surfaces: Vec<usize>,
    pub skipped_unmapped_surfaces: Vec<usize>,
}

/// Report from SHA-256 material deduplication on a mesh.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DedupeReport {
    pub original_count: usize,
    pub deduplicated_count: usize,
    pub merged_count: usize,
    pub index_remap: Vec<usize>,
    pub fingerprints: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

struct MaxRectsBin {
    free: Vec<Rect>,
}

impl MaxRectsBin {
    fn new(width: u32, height: u32) -> Self {
        Self {
            free: vec![Rect {
                x: 0,
                y: 0,
                w: width,
                h: height,
            }],
        }
    }

    fn insert(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let mut best_short = u32::MAX;
        let mut best_long = u32::MAX;
        let mut best_node: Option<Rect> = None;

        for &fr in &self.free {
            if fr.w >= w && fr.h >= h {
                let rem_w = fr.w - w;
                let rem_h = fr.h - h;
                let short_side = rem_w.min(rem_h);
                let long_side = rem_w.max(rem_h);
                if short_side < best_short || (short_side == best_short && long_side < best_long) {
                    best_short = short_side;
                    best_long = long_side;
                    best_node = Some(Rect {
                        x: fr.x,
                        y: fr.y,
                        w,
                        h,
                    });
                }
            }
        }

        let placed = best_node?;
        let mut new_free = Vec::with_capacity(self.free.len() + 4);
        for &fr in &self.free {
            if !rects_intersect(fr, placed) {
                new_free.push(fr);
                continue;
            }
            if placed.x > fr.x {
                new_free.push(Rect {
                    x: fr.x,
                    y: fr.y,
                    w: placed.x - fr.x,
                    h: fr.h,
                });
            }
            if placed.x + placed.w < fr.x + fr.w {
                new_free.push(Rect {
                    x: placed.x + placed.w,
                    y: fr.y,
                    w: (fr.x + fr.w) - (placed.x + placed.w),
                    h: fr.h,
                });
            }
            if placed.y > fr.y {
                new_free.push(Rect {
                    x: fr.x,
                    y: fr.y,
                    w: fr.w,
                    h: placed.y - fr.y,
                });
            }
            if placed.y + placed.h < fr.y + fr.h {
                new_free.push(Rect {
                    x: fr.x,
                    y: placed.y + placed.h,
                    w: fr.w,
                    h: (fr.y + fr.h) - (placed.y + placed.h),
                });
            }
        }

        prune_contained_rects(&mut new_free);
        self.free = new_free;
        Some((placed.x, placed.y))
    }
}

#[inline]
fn rects_intersect(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

#[inline]
fn rect_contained_in(inner: Rect, outer: Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.w <= outer.x + outer.w
        && inner.y + inner.h <= outer.y + outer.h
}

fn prune_contained_rects(rects: &mut Vec<Rect>) {
    let mut i = 0;
    while i < rects.len() {
        let mut removed = false;
        for j in 0..rects.len() {
            if i != j && rect_contained_in(rects[i], rects[j]) {
                rects.swap_remove(i);
                removed = true;
                break;
            }
        }
        if !removed {
            i += 1;
        }
    }
}

/// Pack multiple material textures into a power-of-two atlas using MaxRects bin-packing
/// with edge-pixel gutter extrusion (`gutter` px clamped border on all sides to prevent mip bleed).
pub fn pack_texture_atlas(
    inputs: &[AtlasInput],
    max_atlas_size: u32,
    gutter: u32,
) -> AfResult<AtlasOutput> {
    if inputs.is_empty() {
        return Err(AfError::invalid_input(
            "pack_texture_atlas requires at least one input texture",
        ));
    }
    let max_size = max_atlas_size.min(MAX_IMAGE_DIM);
    if max_size < 4 {
        return Err(AfError::validation(format!(
            "max_atlas_size {max_atlas_size} is too small"
        )));
    }

    for inp in inputs {
        validate_dimensions(inp.image.width, inp.image.height)?;
        let padded_w = inp
            .image
            .width
            .checked_add(gutter.saturating_mul(2))
            .ok_or_else(|| AfError::validation("atlas tile width overflow"))?;
        let padded_h = inp
            .image
            .height
            .checked_add(gutter.saturating_mul(2))
            .ok_or_else(|| AfError::validation("atlas tile height overflow"))?;
        if padded_w > max_size || padded_h > max_size {
            return Err(AfError::validation(format!(
                "tile '{}' ({}x{} + {}px gutter) exceeds max_atlas_size {max_size}",
                inp.name, inp.image.width, inp.image.height, gutter
            )));
        }
    }

    // Sort indices by largest side descending, then area descending for tight packing.
    let mut order: Vec<usize> = (0..inputs.len()).collect();
    order.sort_by(|&a, &b| {
        let ia = &inputs[a].image;
        let ib = &inputs[b].image;
        ib.width
            .max(ib.height)
            .cmp(&ia.width.max(ia.height))
            .then_with(|| (ib.width as u64 * ib.height as u64).cmp(&(ia.width as u64 * ia.height as u64)))
            .then_with(|| inputs[a].material_index.cmp(&inputs[b].material_index))
    });

    // Generate candidate power-of-two atlas dimensions ordered by area.
    let mut candidates = Vec::new();
    let mut w = 16u32;
    while w <= max_size {
        let mut h = 16u32;
        while h <= max_size {
            candidates.push((w, h));
            match h.checked_mul(2) {
                Some(nh) => h = nh,
                None => break,
            }
        }
        match w.checked_mul(2) {
            Some(nw) => w = nw,
            None => break,
        }
    }
    if candidates.is_empty() || !candidates.contains(&(max_size, max_size)) {
        candidates.push((max_size, max_size));
    }
    candidates.sort_by_key(|&(cw, ch)| {
        let area = cw as u64 * ch as u64;
        let aspect_penalty = cw.abs_diff(ch) as u64;
        (area, aspect_penalty)
    });

    let mut chosen_dims: Option<(u32, u32)> = None;
    let mut chosen_coords: Vec<(usize, u32, u32)> = Vec::new();

    for (aw, ah) in candidates {
        let mut bin = MaxRectsBin::new(aw, ah);
        let mut coords = Vec::with_capacity(order.len());
        let mut fits_all = true;

        for &idx in &order {
            let pw = inputs[idx].image.width + gutter * 2;
            let ph = inputs[idx].image.height + gutter * 2;
            if let Some((px, py)) = bin.insert(pw, ph) {
                coords.push((idx, px, py));
            } else {
                fits_all = false;
                break;
            }
        }

        if fits_all {
            chosen_dims = Some((aw, ah));
            chosen_coords = coords;
            break;
        }
    }

    let (atlas_w, atlas_h) = chosen_dims.ok_or_else(|| {
        AfError::validation(format!(
            "cannot pack {} textures with {}px gutter into {}x{} atlas",
            inputs.len(),
            gutter,
            max_size,
            max_size
        ))
    })?;

    let mut atlas = RgbaImageBuf::filled(atlas_w, atlas_h, [0, 0, 0, 0])?;
    let mut placements = Vec::with_capacity(chosen_coords.len());
    let mut used_area: u64 = 0;

    for (idx, px, py) in chosen_coords {
        let inp = &inputs[idx];
        let tile = &inp.image;
        let inner_x = px + gutter;
        let inner_y = py + gutter;

        // Blit tile interior plus clamped edge-pixel gutter extrusion on all 4 sides and corners.
        let total_w = tile.width + gutter * 2;
        let total_h = tile.height + gutter * 2;
        for ly in 0..total_h {
            let src_y = ly.saturating_sub(gutter).min(tile.height - 1);
            let dst_y = py + ly;
            for lx in 0..total_w {
                let src_x = lx.saturating_sub(gutter).min(tile.width - 1);
                let dst_x = px + lx;
                let rgba = tile.pixel(src_x, src_y);
                atlas.set_pixel(dst_x, dst_y, rgba);
            }
        }

        used_area += total_w as u64 * total_h as u64;
        placements.push(AtlasPlacement {
            material_index: inp.material_index,
            name: inp.name.clone(),
            x: inner_x,
            y: inner_y,
            width: tile.width,
            height: tile.height,
            u_offset: inner_x as f32 / atlas_w as f32,
            v_offset: inner_y as f32 / atlas_h as f32,
            u_scale: tile.width as f32 / atlas_w as f32,
            v_scale: tile.height as f32 / atlas_h as f32,
        });
    }

    placements.sort_by_key(|p| p.material_index);
    let occupancy = used_area as f32 / (atlas_w as f32 * atlas_h as f32);

    Ok(AtlasOutput {
        atlas,
        placements,
        gutter,
        occupancy,
    })
}

/// Remap non-tiling mesh surface UVs into their packed atlas sub-rectangles.
/// Any surface whose UVs tile outside `[0 - margin, 1 + margin]` is skipped safely.
pub fn remap_mesh_uvs_for_atlas(
    mesh: &mut AfMesh,
    atlas: &AtlasOutput,
    margin: f32,
) -> AfResult<AtlasRemapReport> {
    let lookup: HashMap<usize, &AtlasPlacement> = atlas
        .placements
        .iter()
        .map(|p| (p.material_index, p))
        .collect();

    let mut report = AtlasRemapReport::default();

    for (si, surface) in mesh.surfaces.iter_mut().enumerate() {
        let Some(placement) = lookup.get(&surface.material_index) else {
            report.skipped_unmapped_surfaces.push(si);
            continue;
        };

        if is_surface_tiling(surface, margin) {
            report.skipped_tiling_surfaces.push(si);
            continue;
        }

        for v in &mut surface.vertices {
            let u = v.uv.x.clamp(0.0, 1.0);
            let vt = v.uv.y.clamp(0.0, 1.0);
            v.uv.x = placement.u_offset + u * placement.u_scale;
            v.uv.y = placement.v_offset + vt * placement.v_scale;
        }
        report.remapped_surfaces.push(si);
    }

    Ok(report)
}

/// Deduplicate identical `AfMaterialRef` entries on a mesh using SHA-256 property hashing
/// and remap all `AfSurface::material_index` references cleanly.
pub fn deduplicate_materials(mesh: &mut AfMesh) -> DedupeReport {
    let original_count = mesh.materials.len();
    let mut canonical_map: HashMap<String, usize> = HashMap::with_capacity(original_count);
    let mut new_materials = Vec::with_capacity(original_count);
    let mut index_remap = Vec::with_capacity(original_count);
    let mut fingerprints = Vec::with_capacity(original_count);

    for mat in &mesh.materials {
        let mut hasher = Sha256::new();
        let mt = mat.mat_type.trim().to_ascii_lowercase();
        let cm = mat.color_map.trim().to_ascii_lowercase();
        let nm = mat.normal_map.trim().to_ascii_lowercase();
        let sm = mat.specular_map.trim().to_ascii_lowercase();
        let em = mat.emissive_map.trim().to_ascii_lowercase();

        hasher.update(mt.as_bytes());
        hasher.update([0u8]);
        hasher.update(cm.as_bytes());
        hasher.update([0u8]);
        hasher.update(nm.as_bytes());
        hasher.update([0u8]);
        hasher.update(sm.as_bytes());
        hasher.update([0u8]);
        hasher.update(em.as_bytes());

        // If all map slots are empty, include normalized material name so distinct
        // untextured placeholder slots are not collapsed inadvertently.
        if cm.is_empty() && nm.is_empty() && sm.is_empty() && em.is_empty() {
            hasher.update([0u8]);
            hasher.update(mat.name.trim().to_ascii_lowercase().as_bytes());
        }

        let fp = hex::encode(hasher.finalize());
        if let Some(&existing_idx) = canonical_map.get(&fp) {
            index_remap.push(existing_idx);
        } else {
            let new_idx = new_materials.len();
            canonical_map.insert(fp.clone(), new_idx);
            fingerprints.push(fp);
            new_materials.push(mat.clone());
            index_remap.push(new_idx);
        }
    }

    let deduplicated_count = new_materials.len();
    let merged_count = original_count.saturating_sub(deduplicated_count);
    mesh.materials = new_materials;

    for surface in &mut mesh.surfaces {
        if let Some(&mapped) = index_remap.get(surface.material_index) {
            surface.material_index = mapped;
        }
    }

    DedupeReport {
        original_count,
        deduplicated_count,
        merged_count,
        index_remap,
        fingerprints,
    }
}
