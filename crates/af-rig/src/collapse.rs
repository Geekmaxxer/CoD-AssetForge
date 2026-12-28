//! Uniform scaling/alignment and weight-preserving skeleton collapse under the 128-bone cap.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use af_core::error::{AfError, AfResult};
use af_core::ir::{AfBone, AfMesh, BoneWeight, MAX_COD_BONES, MAX_COD_WEIGHTS_PER_VERTEX};
use af_core::math::Vec3;

use crate::bonemap::BoneMapPreset;

/// Maximum parent-chain hops allowed when walking bone ancestry (cycle guard).
pub const MAX_PARENT_CLIMB_HOPS: usize = 64;

/// Configuration for scaling and ground/root alignment before skeleton collapse or rebinding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignOptions {
    /// Target total Z height in CoD inches (ignored if `target_pelvis_z` is set and pelvis exists).
    pub target_height: Option<f32>,
    /// Target Z height for the pelvis/mainroot bone in CoD inches.
    pub target_pelvis_z: Option<f32>,
    /// Optional target XY coordinates for `root_bone_name` (defaults to `[0.0, 0.0]`).
    pub target_mainroot_xy: Option<[f32; 2]>,
    /// Align `root_bone_name` XY to `target_mainroot_xy` (else center bounding box XY at origin).
    pub align_mainroot_xy: bool,
    /// Shift mesh and bones vertically so minimum vertex Z sits at `0.0`.
    pub ground_z: bool,
    /// Root bone name used for pelvis-Z scaling and XY alignment (default `"j_mainroot"`).
    pub root_bone_name: String,
    /// Optional named FK delta preset from the bonemap (e.g. `"hunched_spine_straighten"`).
    #[serde(default)]
    pub fk_preset: Option<String>,
    /// Optional explicit per-bone FK world rotation deltas `(axis, deg)` overriding preset defaults.
    #[serde(default)]
    pub pose_deltas: HashMap<String, (Vec3, f32)>,
}

impl Default for AlignOptions {
    fn default() -> Self {
        Self {
            target_height: None,
            target_pelvis_z: None,
            target_mainroot_xy: None,
            align_mainroot_xy: true,
            ground_z: true,
            root_bone_name: String::from("j_mainroot"),
            fk_preset: None,
            pose_deltas: HashMap::new(),
        }
    }
}

/// Recorded uniform scale and pre-scale translation applied identically to vertices and bones.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AlignTransform {
    pub scale: f32,
    pub shift: Vec3,
}

impl Default for AlignTransform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            shift: Vec3::ZERO,
        }
    }
}

impl AlignTransform {
    /// Apply the exact alignment transform `(p + shift) * scale` to a point.
    #[inline]
    pub fn apply_point(&self, p: Vec3) -> Vec3 {
        (p + self.shift) * self.scale
    }
}

/// Summary report returned by `collapse_skeleton_to_limit`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollapseReport {
    pub original_bone_count: usize,
    pub final_bone_count: usize,
    pub collapsed_bone_count: usize,
    pub weighted_bone_count: usize,
    pub orphan_vertices_repaired: usize,
    pub fallback_root_name: String,
    pub bone_remap: HashMap<String, String>,
}

/// Uniformly scale and align a mesh and its skeleton identically in CoD Z-up LHC space.
pub fn scale_and_align_mesh(mesh: &mut AfMesh, opts: &AlignOptions) -> AfResult<AlignTransform> {
    if let Some(th) = opts.target_height {
        if !th.is_finite() || th <= 0.0 {
            return Err(AfError::invalid_input(format!(
                "target_height must be finite and positive, got {th}"
            )));
        }
    }
    if let Some(tpz) = opts.target_pelvis_z {
        if !tpz.is_finite() || tpz <= 0.0 {
            return Err(AfError::invalid_input(format!(
                "target_pelvis_z must be finite and positive, got {tpz}"
            )));
        }
    }

    let aabb = mesh.compute_aabb();
    let src_mr_pos = mesh
        .skeleton
        .bone_index(&opts.root_bone_name)
        .map(|i| mesh.skeleton.bones[i].global_pos);

    let mut scale = 1.0_f32;
    if let (Some(target_pz), Some(mr_pos)) = (opts.target_pelvis_z, src_mr_pos) {
        let base_z = if opts.ground_z && !aabb.is_empty() {
            aabb.min.z
        } else {
            0.0
        };
        let cur_pelvis_h = mr_pos.z - base_z;
        if cur_pelvis_h > 2.0 {
            scale = target_pz / cur_pelvis_h;
        }
    } else if let Some(target_h) = opts.target_height {
        if !aabb.is_empty() {
            let cur_h = (aabb.max.z - aabb.min.z).max(1e-3);
            let ratio = target_h / cur_h;
            if (ratio - 1.0).abs() > 0.02 {
                scale = ratio;
            }
        }
    }

    let (shift_x, shift_y) = if opts.align_mainroot_xy {
        if let Some(mr_pos) = src_mr_pos {
            let target_xy = opts.target_mainroot_xy.unwrap_or([0.0, 0.0]);
            (target_xy[0] / scale - mr_pos.x, target_xy[1] / scale - mr_pos.y)
        } else if !aabb.is_empty() {
            (-0.5 * (aabb.min.x + aabb.max.x), -0.5 * (aabb.min.y + aabb.max.y))
        } else {
            (0.0, 0.0)
        }
    } else if !aabb.is_empty() {
        (-0.5 * (aabb.min.x + aabb.max.x), -0.5 * (aabb.min.y + aabb.max.y))
    } else {
        (0.0, 0.0)
    };

    let shift_z = if opts.ground_z && !aabb.is_empty() {
        -aabb.min.z
    } else {
        0.0
    };

    let transform = AlignTransform {
        scale,
        shift: Vec3::new(shift_x, shift_y, shift_z),
    };

    for surface in &mut mesh.surfaces {
        for v in &mut surface.vertices {
            v.pos = transform.apply_point(v.pos);
        }
    }
    for bone in &mut mesh.skeleton.bones {
        bone.global_pos = transform.apply_point(bone.global_pos);
    }

    Ok(transform)
}

/// Collapse an oversized or unnormalized skeleton to at most `max_bones` (hard ceiling 128),
/// accumulating artist-painted skin weights up the parent chain into surviving target bones.
///
/// Guarantees:
/// - Enforces `max_bones <= 128` (`AfError::BoneLimitExceeded` if limit or protected set exceeds cap).
/// - Cycle-safe parent climbing (`< 64` hops) resolving exact match -> alias table -> fallback root.
/// - Every surviving vertex has 1..=4 bone weights summing to `1.0` (ZERO orphan vertices).
pub fn collapse_skeleton_to_limit(
    mesh: &mut AfMesh,
    preset: &BoneMapPreset,
    max_bones: usize,
) -> AfResult<CollapseReport> {
    if max_bones == 0 {
        return Err(AfError::invalid_input("max_bones must be at least 1"));
    }
    if max_bones > MAX_COD_BONES {
        return Err(AfError::BoneLimitExceeded {
            asset: mesh.name.clone(),
            count: max_bones,
            limit: MAX_COD_BONES,
        });
    }
    let effective_limit = max_bones.min(preset.max_bones.min(MAX_COD_BONES));
    if effective_limit == 0 {
        return Err(AfError::invalid_input(
            "effective bone limit resolved to 0",
        ));
    }

    let orig_bones = mesh.skeleton.bones.clone();
    let original_bone_count = orig_bones.len();

    // Handle degenerate empty skeleton cleanly without panicking.
    if original_bone_count == 0 {
        let root_name = if preset.fallback_root.trim().is_empty() {
            String::from("tag_origin")
        } else {
            preset.fallback_root.clone()
        };
        mesh.skeleton.bones.push(AfBone {
            name: root_name.clone(),
            ..AfBone::default()
        });
        let mut orphans = 0usize;
        for surface in &mut mesh.surfaces {
            for v in &mut surface.vertices {
                v.weights = vec![BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                }];
                orphans += 1;
            }
        }
        return Ok(CollapseReport {
            original_bone_count: 0,
            final_bone_count: 1,
            collapsed_bone_count: 0,
            weighted_bone_count: if orphans > 0 { 1 } else { 0 },
            orphan_vertices_repaired: orphans,
            fallback_root_name: root_name,
            bone_remap: HashMap::new(),
        });
    }

    let protected_set = preset.protected_bone_set();
    let alias_map = preset.lowercase_alias_map();
    let fallback_lower = preset.fallback_root.to_ascii_lowercase();

    // Determine which source bones to keep.
    let mut keep_mask = vec![false; original_bone_count];
    let has_preset_targets = !preset.protected_bones.is_empty()
        || !preset.protected_weapon_bones.is_empty()
        || !preset.target_skeleton.is_empty();

    if has_preset_targets {
        for (i, b) in orig_bones.iter().enumerate() {
            let low = b.name.to_ascii_lowercase();
            if protected_set.contains(&low) {
                keep_mask[i] = true;
            }
        }
    } else {
        // Preset has no explicit protected bone list: keep non-collapse-prefixed bones by weight.
        let mut bone_weight_sum = vec![0.0_f64; original_bone_count];
        for surface in &mesh.surfaces {
            for v in &surface.vertices {
                for bw in &v.weights {
                    let bi = bw.bone_index as usize;
                    if bi < original_bone_count && bw.weight.is_finite() && bw.weight > 0.0 {
                        bone_weight_sum[bi] += bw.weight as f64;
                    }
                }
            }
        }
        keep_mask[0] = true;
        if let Some(fb_idx) = orig_bones
            .iter()
            .position(|b| b.name.to_ascii_lowercase() == fallback_lower)
        {
            keep_mask[fb_idx] = true;
        }
        let mut candidates: Vec<(usize, f64)> = (0..original_bone_count)
            .filter(|&i| !keep_mask[i] && !preset.matches_collapse_prefix(&orig_bones[i].name))
            .map(|i| (i, bone_weight_sum[i]))
            .collect();
        candidates.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        let remaining = effective_limit.saturating_sub(keep_mask.iter().filter(|&&k| k).count());
        for (idx, _) in candidates.into_iter().take(remaining) {
            keep_mask[idx] = true;
        }
    }

    // Always ensure at least bone 0 (or fallback_root) is kept.
    if !keep_mask.iter().any(|&k| k) {
        if let Some(fb_idx) = orig_bones
            .iter()
            .position(|b| b.name.to_ascii_lowercase() == fallback_lower)
        {
            keep_mask[fb_idx] = true;
        } else {
            keep_mask[0] = true;
        }
    }

    // Ensure ancestor chain of kept bones is preserved when within budget (with cycle guard).
    let initial_kept: Vec<usize> = keep_mask
        .iter()
        .enumerate()
        .filter_map(|(i, &k)| k.then_some(i))
        .collect();
    if initial_kept.len() > effective_limit {
        return Err(AfError::BoneLimitExceeded {
            asset: mesh.name.clone(),
            count: initial_kept.len(),
            limit: effective_limit,
        });
    }

    for &bi in &initial_kept {
        let mut cur = orig_bones[bi].parent;
        let mut hops = 0usize;
        while cur >= 0 && (cur as usize) < original_bone_count && hops < MAX_PARENT_CLIMB_HOPS {
            let ci = cur as usize;
            if !keep_mask[ci] {
                let current_count = keep_mask.iter().filter(|&&k| k).count();
                if current_count < effective_limit && !preset.matches_collapse_prefix(&orig_bones[ci].name) {
                    keep_mask[ci] = true;
                }
            }
            let next_p = orig_bones[ci].parent;
            if next_p == cur {
                break;
            }
            cur = next_p;
            hops += 1;
        }
    }

    let kept_old_indices: Vec<usize> = keep_mask
        .iter()
        .enumerate()
        .filter_map(|(i, &k)| k.then_some(i))
        .collect();
    if kept_old_indices.len() > effective_limit {
        return Err(AfError::BoneLimitExceeded {
            asset: mesh.name.clone(),
            count: kept_old_indices.len(),
            limit: effective_limit,
        });
    }

    let mut old_to_new: HashMap<usize, usize> = HashMap::with_capacity(kept_old_indices.len());
    for (new_i, &old_i) in kept_old_indices.iter().enumerate() {
        old_to_new.insert(old_i, new_i);
    }

    // Build compacted bones with cycle-safe parent resolution onto kept ancestors.
    let mut new_bones: Vec<AfBone> = Vec::with_capacity(kept_old_indices.len());
    let mut kept_name_to_new: HashMap<String, usize> =
        HashMap::with_capacity(kept_old_indices.len());
    for (new_i, &old_i) in kept_old_indices.iter().enumerate() {
        let ob = &orig_bones[old_i];
        let mut cur = ob.parent;
        let mut new_parent = -1_i32;
        let mut visited_climb = HashSet::new();
        visited_climb.insert(old_i);
        let mut hops = 0usize;
        while cur >= 0 && (cur as usize) < original_bone_count && hops < MAX_PARENT_CLIMB_HOPS {
            let ci = cur as usize;
            if !visited_climb.insert(ci) {
                break;
            }
            if let Some(&mapped_p) = old_to_new.get(&ci) {
                if mapped_p != new_i {
                    new_parent = mapped_p as i32;
                }
                break;
            }
            cur = orig_bones[ci].parent;
            hops += 1;
        }
        kept_name_to_new.insert(ob.name.to_ascii_lowercase(), new_i);
        new_bones.push(AfBone {
            name: ob.name.clone(),
            parent: new_parent,
            global_pos: ob.global_pos,
            global_rot: ob.global_rot.orthonormalize(),
            scale: ob.scale,
        });
    }

    // Guard against any accidental cycle in compacted parent pointers (e.g. from cyclic input).
    break_any_cycles(&mut new_bones);

    let fallback_root_idx = kept_name_to_new
        .get(&fallback_lower)
        .copied()
        .unwrap_or(0);
    let fallback_root_name = new_bones[fallback_root_idx].name.clone();

    // Map every original source bone index -> compacted bone index by climbing parent chain:
    //   exact match -> alias table -> climb parent (< 64 hops) -> fallback root.
    let mut src_to_new: Vec<usize> = vec![fallback_root_idx; original_bone_count];
    let mut bone_remap: HashMap<String, String> = HashMap::with_capacity(original_bone_count);

    for (bi, src_bone) in orig_bones.iter().enumerate() {
        let mapped = resolve_bone_to_target_index(
            bi,
            &orig_bones,
            &kept_name_to_new,
            &alias_map,
            fallback_root_idx,
        );
        src_to_new[bi] = mapped;
        bone_remap.insert(src_bone.name.clone(), new_bones[mapped].name.clone());
    }

    // Remap and renormalize all vertex skin weights across all surfaces.
    let max_influences = preset
        .max_weights_per_vertex
        .clamp(1, MAX_COD_WEIGHTS_PER_VERTEX);
    let mut weighted_bones: HashSet<usize> = HashSet::new();
    let mut orphan_vertices_repaired = 0usize;

    for surface in &mut mesh.surfaces {
        for v in &mut surface.vertices {
            let mut acc: HashMap<usize, f32> = HashMap::new();
            for bw in &v.weights {
                if !bw.weight.is_finite() || bw.weight <= 1e-6 {
                    continue;
                }
                let sbi = bw.bone_index as usize;
                let tbi = if sbi < original_bone_count {
                    src_to_new[sbi]
                } else {
                    fallback_root_idx
                };
                *acc.entry(tbi).or_insert(0.0) += bw.weight;
            }

            if acc.is_empty() {
                orphan_vertices_repaired += 1;
                v.weights = vec![BoneWeight {
                    bone_index: fallback_root_idx as u16,
                    weight: 1.0,
                }];
                weighted_bones.insert(fallback_root_idx);
            } else {
                let mut pairs: Vec<(usize, f32)> = acc.into_iter().collect();
                pairs.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.0.cmp(&b.0))
                });
                pairs.truncate(max_influences);
                let sum: f32 = pairs.iter().map(|(_, w)| *w).sum();
                if sum > 1e-8 && sum.is_finite() {
                    v.weights = pairs
                        .into_iter()
                        .map(|(bi, w)| {
                            weighted_bones.insert(bi);
                            BoneWeight {
                                bone_index: bi as u16,
                                weight: w / sum,
                            }
                        })
                        .collect();
                } else {
                    orphan_vertices_repaired += 1;
                    v.weights = vec![BoneWeight {
                        bone_index: fallback_root_idx as u16,
                        weight: 1.0,
                    }];
                    weighted_bones.insert(fallback_root_idx);
                }
            }
        }
    }

    let final_bone_count = new_bones.len();
    mesh.skeleton.bones = new_bones;

    Ok(CollapseReport {
        original_bone_count,
        final_bone_count,
        collapsed_bone_count: original_bone_count.saturating_sub(final_bone_count),
        weighted_bone_count: weighted_bones.len(),
        orphan_vertices_repaired,
        fallback_root_name,
        bone_remap,
    })
}

/// Resolve a source bone index to a target skeleton index by walking the parent chain
/// with a strict cycle guard (`< MAX_PARENT_CLIMB_HOPS`), checking:
/// 1. Exact case-insensitive match in `target_name_to_idx`
/// 2. Alias lookup in `alias_map` into `target_name_to_idx`
/// 3. Parent climb -> fallback `fallback_root_idx`.
pub(crate) fn resolve_bone_to_target_index(
    start_idx: usize,
    source_bones: &[AfBone],
    target_name_to_idx: &HashMap<String, usize>,
    alias_map: &HashMap<String, String>,
    fallback_root_idx: usize,
) -> usize {
    let nb = source_bones.len();
    let mut cur = start_idx as i32;
    let mut hops = 0usize;
    let mut visited = HashSet::new();

    while cur >= 0 && (cur as usize) < nb && hops < MAX_PARENT_CLIMB_HOPS {
        let ci = cur as usize;
        if !visited.insert(ci) {
            break;
        }
        let bn_lower = source_bones[ci].name.to_ascii_lowercase();
        if let Some(&tidx) = target_name_to_idx.get(&bn_lower) {
            return tidx;
        }
        if let Some(alias) = alias_map.get(&bn_lower) {
            if let Some(&tidx) = target_name_to_idx.get(alias) {
                return tidx;
            }
        }
        cur = source_bones[ci].parent;
        hops += 1;
    }

    fallback_root_idx
}

/// Ensure a compacted bone list has no cycles by detaching any back-edge to root (`-1`).
fn break_any_cycles(bones: &mut [AfBone]) {
    let n = bones.len();
    for start in 0..n {
        let mut visited = HashSet::new();
        visited.insert(start);
        let mut cur = bones[start].parent;
        let mut hops = 0usize;
        while cur >= 0 && (cur as usize) < n && hops < n {
            let ci = cur as usize;
            if !visited.insert(ci) {
                bones[start].parent = -1;
                break;
            }
            cur = bones[ci].parent;
            hops += 1;
        }
    }
}
