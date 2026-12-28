//! Exact target bind-pose rebinding, multi-part skinned mesh merging, and detachable part alignment.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use af_core::error::{AfError, AfResult};
use af_core::ir::{
    AfBone, AfMesh, AfSkeleton, BoneWeight, MAX_COD_BONES, MAX_COD_WEIGHTS_PER_VERTEX,
};
use af_core::math::{Mat3, Vec3};

use crate::bonemap::BoneMapPreset;
use crate::collapse::{
    resolve_bone_to_target_index, scale_and_align_mesh, AlignOptions, AlignTransform,
};
use crate::fk_lbs::apply_fk_lbs_world_rotations;

/// Report produced by `rebind_to_target_bind_pose`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetargetReport {
    pub align: AlignTransform,
    pub original_bone_count: usize,
    pub target_bone_count: usize,
    pub weighted_bone_count: usize,
    pub orphan_vertices_repaired: usize,
    pub fk_deltas_applied: usize,
    pub matched_target_bones: usize,
}

/// Retarget a skinned mesh onto an exact target T4/T5 skeleton:
/// 1. Applies FK LBS rest-pose alignment deltas (from `preset` + `align_opts`).
/// 2. Scales and aligns mesh vertices and source joints identically.
/// 3. Collapses and remaps artist-painted skin weights onto `target_skeleton` (top 4, sum = 1.0, 0 orphans).
/// 4. Writes the target skeleton's EXACT bind-pose global rotation matrices (`R_target_bind`)
///    onto every output bone, preserving scaled pose-aligned source joint positions where matched
///    and proportional target child offsets otherwise.
pub fn rebind_to_target_bind_pose(
    mesh: &mut AfMesh,
    target_skeleton: &AfSkeleton,
    preset: &BoneMapPreset,
    align_opts: &AlignOptions,
) -> AfResult<RetargetReport> {
    if target_skeleton.is_empty() {
        return Err(AfError::validation("target_skeleton cannot be empty"));
    }
    if target_skeleton.len() > MAX_COD_BONES {
        return Err(AfError::BoneLimitExceeded {
            asset: mesh.name.clone(),
            count: target_skeleton.len(),
            limit: MAX_COD_BONES,
        });
    }
    target_skeleton.validate_hierarchy()?;

    let original_bone_count = mesh.skeleton.bones.len();

    // 1. FK LBS rest-pose alignment in source rig space.
    let mut fk_deltas = preset.fk_deltas_map(align_opts.fk_preset.as_deref());
    for (k, v) in &align_opts.pose_deltas {
        fk_deltas.insert(k.to_ascii_lowercase(), *v);
    }
    let fk_deltas_applied = fk_deltas.len();
    if !fk_deltas.is_empty() && !mesh.skeleton.is_empty() {
        apply_fk_lbs_world_rotations(mesh, &fk_deltas)?;
    }

    // 2. Uniform scaling and ground / mainroot XY alignment.
    let mut effective_align = align_opts.clone();
    if effective_align.target_mainroot_xy.is_none() {
        if let Some(mr_idx) = target_skeleton.bone_index(&effective_align.root_bone_name) {
            let p = target_skeleton.bones[mr_idx].global_pos;
            effective_align.target_mainroot_xy = Some([p.x, p.y]);
        }
    }
    let align = scale_and_align_mesh(mesh, &effective_align)?;

    // Record pose-aligned scaled source joint positions keyed by lowercased bone name.
    let mut src_bone_pos_scaled: HashMap<String, Vec3> =
        HashMap::with_capacity(mesh.skeleton.bones.len());
    for b in &mesh.skeleton.bones {
        src_bone_pos_scaled.insert(b.name.to_ascii_lowercase(), b.global_pos);
    }

    // 3. Build source -> target bone index mapping via exact match -> alias -> parent climb -> fallback.
    let mut target_name_to_idx: HashMap<String, usize> =
        HashMap::with_capacity(target_skeleton.bones.len());
    for (i, b) in target_skeleton.bones.iter().enumerate() {
        target_name_to_idx.insert(b.name.to_ascii_lowercase(), i);
    }
    let alias_map = preset.lowercase_alias_map();
    let fallback_lower = preset.fallback_root.to_ascii_lowercase();
    let fallback_root_idx = target_name_to_idx
        .get(&fallback_lower)
        .copied()
        .unwrap_or(0);

    let src_bones = &mesh.skeleton.bones;
    let src_to_target: Vec<usize> = (0..src_bones.len())
        .map(|bi| {
            resolve_bone_to_target_index(
                bi,
                src_bones,
                &target_name_to_idx,
                &alias_map,
                fallback_root_idx,
            )
        })
        .collect();

    // Remap and renormalize vertex weights onto target bone indices (top 4, sum = 1.0, 0 orphans).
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
                let tbi = if sbi < src_to_target.len() {
                    src_to_target[sbi]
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

    // 4. Construct output target bones:
    //    - Rotation: ALWAYS exact `target_skeleton.bones[i].global_rot` (`R_target_bind`).
    //    - Position: scaled pose-aligned source joint position when matched (direct or reverse alias),
    //      else proportional target child offset from parent.
    let nb_out = target_skeleton.bones.len();
    let target_p: Vec<Vec3> = target_skeleton.bones.iter().map(|b| b.global_pos).collect();
    let target_r: Vec<Mat3> = target_skeleton
        .bones
        .iter()
        .map(|b| b.global_rot.orthonormalize())
        .collect();

    let target_mr_z = target_skeleton
        .bone_index(&effective_align.root_bone_name)
        .map(|i| target_p[i].z)
        .unwrap_or(37.0);
    let src_mr_z = src_bone_pos_scaled
        .get(&effective_align.root_bone_name.to_ascii_lowercase())
        .map(|p| p.z)
        .unwrap_or(target_mr_z);
    let rel_prop = (src_mr_z / target_mr_z.max(1.0)).clamp(0.75, 1.35);

    // Deterministic reverse alias table: target_lower -> sorted Vec<source_lower>.
    let mut alias_rev: HashMap<String, Vec<String>> = HashMap::new();
    for (src_k, dst_v) in &alias_map {
        alias_rev
            .entry(dst_v.clone())
            .or_default()
            .push(src_k.clone());
    }
    for list in alias_rev.values_mut() {
        list.sort();
    }

    let order = target_skeleton.topological_order()?;
    let mut out_p: Vec<Option<Vec3>> = vec![None; nb_out];
    let mut matched_target_bones = 0usize;

    for &i in &order {
        let bn = target_skeleton.bones[i].name.to_ascii_lowercase();
        let p = target_skeleton.bones[i].parent;
        if bn == "tag_origin" {
            out_p[i] = Some(Vec3::ZERO);
            continue;
        }
        if let Some(&src_pos) = src_bone_pos_scaled.get(&bn) {
            out_p[i] = Some(src_pos);
            matched_target_bones += 1;
            continue;
        }
        if let Some(cands) = alias_rev.get(&bn) {
            if let Some(found) = cands.iter().find_map(|c| src_bone_pos_scaled.get(c).copied()) {
                out_p[i] = Some(found);
                matched_target_bones += 1;
                continue;
            }
        }
        if p >= 0 && (p as usize) < nb_out {
            let pi = p as usize;
            if let Some(parent_out_pos) = out_p[pi] {
                let t_local_target = target_r[pi].transpose().mul_vec3(target_p[i] - target_p[pi]);
                out_p[i] = Some(parent_out_pos + target_r[pi].mul_vec3(t_local_target * rel_prop));
                continue;
            }
        }
        out_p[i] = Some(target_p[i]);
    }

    let mut out_bones = Vec::with_capacity(nb_out);
    for (i, tb) in target_skeleton.bones.iter().enumerate() {
        out_bones.push(AfBone {
            name: tb.name.clone(),
            parent: tb.parent,
            global_pos: out_p[i].unwrap_or(tb.global_pos),
            // Exact target bind-pose global rotation matrix (zero foreign limb twist!).
            global_rot: tb.global_rot,
            scale: tb.scale,
        });
    }

    mesh.skeleton = AfSkeleton::new(out_bones);

    Ok(RetargetReport {
        align,
        original_bone_count,
        target_bone_count: nb_out,
        weighted_bone_count: weighted_bones.len(),
        orphan_vertices_repaired,
        fk_deltas_applied,
        matched_target_bones,
    })
}

/// Merge a skinned sub-mesh (`part`) into `base`, preserving all bone weights.
///
/// If `attach_to_bone` is `Some(name)`, `part`'s geometry is treated as authored in that bone's
/// local space: vertices and normals are transformed into `base`'s world space using `base`'s
/// bone transform and weighted `1.0` to `attach_to_bone`.
/// Otherwise, `part`'s bones are merged by case-insensitive name (appending missing child bones
/// in topological order) and all per-vertex weights are remapped cleanly.
pub fn merge_skinned_meshes(
    base: &mut AfMesh,
    part: &AfMesh,
    attach_to_bone: Option<&str>,
) -> AfResult<()> {
    let m_off = base.materials.len();
    base.materials.extend(part.materials.iter().cloned());

    if let Some(attach_name) = attach_to_bone {
        let ab_idx = base.skeleton.bone_index(attach_name).ok_or_else(|| {
            AfError::validation(format!(
                "attach bone '{attach_name}' not found in base mesh '{}'",
                base.name
            ))
        })?;
        let r_ab = base.skeleton.bones[ab_idx].global_rot.orthonormalize();
        let p_ab = base.skeleton.bones[ab_idx].global_pos;

        for surf in &part.surfaces {
            let mut new_surf = surf.clone();
            new_surf.material_index += m_off;
            for v in &mut new_surf.vertices {
                v.pos = r_ab.mul_vec3(v.pos) + p_ab;
                let nw = r_ab.mul_vec3(v.normal);
                if nw.length() > 1e-6 && nw.is_finite() {
                    v.normal = nw.normalize();
                }
                v.weights = vec![BoneWeight {
                    bone_index: ab_idx as u16,
                    weight: 1.0,
                }];
            }
            base.surfaces.push(new_surf);
        }
        return Ok(());
    }

    // Merge skeletons by case-insensitive bone name (parents before children).
    let mut bone_by_name: HashMap<String, usize> = base
        .skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.to_ascii_lowercase(), i))
        .collect();

    let part_order = if part.skeleton.is_empty() {
        Vec::new()
    } else {
        part.skeleton
            .topological_order()
            .unwrap_or_else(|_| (0..part.skeleton.bones.len()).collect())
    };

    let mut part_bone_map: HashMap<usize, usize> = HashMap::with_capacity(part.skeleton.len());
    for pi in part_order {
        let pb = &part.skeleton.bones[pi];
        let pname = pb.name.to_ascii_lowercase();
        if let Some(&existing) = bone_by_name.get(&pname) {
            part_bone_map.insert(pi, existing);
        } else {
            let mapped_parent = if pb.parent >= 0 {
                part_bone_map
                    .get(&(pb.parent as usize))
                    .copied()
                    .map(|idx| idx as i32)
                    .unwrap_or(if base.skeleton.is_empty() { -1 } else { 0 })
            } else {
                -1
            };
            let new_idx = base.skeleton.bones.len();
            let mut nb = pb.clone();
            nb.parent = mapped_parent;
            base.skeleton.bones.push(nb);
            bone_by_name.insert(pname, new_idx);
            part_bone_map.insert(pi, new_idx);
        }
    }

    let has_bones = !base.skeleton.is_empty();
    for surf in &part.surfaces {
        let mut new_surf = surf.clone();
        new_surf.material_index += m_off;
        for v in &mut new_surf.vertices {
            let mut mapped: Vec<BoneWeight> = Vec::with_capacity(v.weights.len());
            for bw in &v.weights {
                if bw.weight.is_finite() && bw.weight > 1e-6 {
                    let target_bi = part_bone_map
                        .get(&(bw.bone_index as usize))
                        .copied()
                        .unwrap_or(0);
                    mapped.push(BoneWeight {
                        bone_index: target_bi as u16,
                        weight: bw.weight,
                    });
                }
            }
            v.weights = mapped;
            v.normalize_weights(MAX_COD_WEIGHTS_PER_VERTEX);
            if v.weights.is_empty() && has_bones {
                v.weights.push(BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                });
            }
        }
        base.surfaces.push(new_surf);
    }

    Ok(())
}

/// Transform a detachable sub-part (authored in `src_bone` local space) into the target
/// attach-bone local frame using the exact alignment transform applied to the parent character.
///
/// Looks up `src_bone` inside `part.skeleton` to recover the source world transform, maps
/// `local -> source world -> aligned world -> target attach-bone local`, and compacts `part.skeleton`
/// to a single rigid `tag_origin` root bone.
pub fn prepare_detachable_attach_part(
    part: &mut AfMesh,
    src_bone: &str,
    out_attach_pos: Vec3,
    out_attach_rot: Mat3,
    align: &AlignTransform,
) -> AfResult<()> {
    let src_idx = part.skeleton.bone_index(src_bone).ok_or_else(|| {
        AfError::validation(format!(
            "source attach bone '{src_bone}' not found in detachable part '{}'",
            part.name
        ))
    })?;
    let src_pos = part.skeleton.bones[src_idx].global_pos;
    let src_rot = part.skeleton.bones[src_idx].global_rot.orthonormalize();
    prepare_detachable_attach_part_from_pose(
        part,
        src_pos,
        src_rot,
        out_attach_pos,
        out_attach_rot,
        align,
    )
}

/// Same as `prepare_detachable_attach_part`, accepting explicit source bone world `(pos, rot)`
/// when the detachable mesh does not carry the parent character's full skeleton.
pub fn prepare_detachable_attach_part_from_pose(
    part: &mut AfMesh,
    src_bone_pos: Vec3,
    src_bone_rot: Mat3,
    out_attach_pos: Vec3,
    out_attach_rot: Mat3,
    align: &AlignTransform,
) -> AfResult<()> {
    if !src_bone_pos.is_finite()
        || !src_bone_rot.is_finite()
        || !out_attach_pos.is_finite()
        || !out_attach_rot.is_finite()
        || !align.scale.is_finite()
        || !align.shift.is_finite()
    {
        return Err(AfError::invalid_input(
            "non-finite transform passed to prepare_detachable_attach_part",
        ));
    }

    let r_src = src_bone_rot.orthonormalize();
    let r_out_t = out_attach_rot.orthonormalize().transpose();
    let r_comb = r_out_t.mul_mat3(&r_src);

    for surf in &mut part.surfaces {
        for v in &mut surf.vertices {
            // 1. Source bone local -> source world.
            let vw = r_src.mul_vec3(v.pos) + src_bone_pos;
            // 2. Apply identical character uniform scale & shift.
            let vs = align.apply_point(vw);
            // 3. Map into target attach-bone local frame.
            v.pos = r_out_t.mul_vec3(vs - out_attach_pos);

            let nw = r_comb.mul_vec3(v.normal);
            if nw.length() > 1e-6 && nw.is_finite() {
                v.normal = nw.normalize();
            }
            v.weights = vec![BoneWeight {
                bone_index: 0,
                weight: 1.0,
            }];
        }
    }

    part.skeleton = AfSkeleton::new(vec![AfBone {
        name: String::from("tag_origin"),
        parent: -1,
        global_pos: Vec3::ZERO,
        global_rot: Mat3::IDENTITY,
        scale: Vec3::ONE,
    }]);

    Ok(())
}
