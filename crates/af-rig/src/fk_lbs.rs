//! Forward Kinematics Linear Blend Skinning (FK LBS) rest-pose alignment.
//!
//! Applies world-space axis-angle FK rotations to named bones in source rig space,
//! propagates transforms through all descendants in topological order, and deforms
//! every vertex position and corner normal by weighted LBS average.

use std::collections::HashMap;

use af_core::error::{AfError, AfResult};
use af_core::ir::AfMesh;
use af_core::math::{rodrigues_mat3, Mat3, Vec3};

/// Apply world-space axis-angle FK rotations to named bones and deform vertices, normals,
/// and skeleton bone transforms via Linear Blend Skinning (LBS).
///
/// `bone_world_deltas` maps bone names (matched case-insensitively) to `(axis, angle_degrees)`.
/// Each delta rotates the named bone and all its descendants around the bone's current pivot.
pub fn apply_fk_lbs_world_rotations(
    mesh: &mut AfMesh,
    bone_world_deltas: &HashMap<String, (Vec3, f32)>,
) -> AfResult<()> {
    if bone_world_deltas.is_empty() || mesh.skeleton.bones.is_empty() {
        return Ok(());
    }

    let mut deltas_lower: HashMap<String, (Vec3, f32)> =
        HashMap::with_capacity(bone_world_deltas.len());
    for (name, &(axis, deg)) in bone_world_deltas {
        if !axis.is_finite() || !deg.is_finite() {
            return Err(AfError::invalid_input(format!(
                "non-finite FK delta for bone '{name}'"
            )));
        }
        deltas_lower.insert(name.to_ascii_lowercase(), (axis, deg));
    }

    let nb = mesh.skeleton.bones.len();
    // Validate acyclic parent hierarchy and compute parent-before-child topological DFS order.
    let order = mesh.skeleton.topological_order()?;

    let p_old: Vec<Vec3> = mesh.skeleton.bones.iter().map(|b| b.global_pos).collect();
    let r_old: Vec<Mat3> = mesh
        .skeleton
        .bones
        .iter()
        .map(|b| b.global_rot.orthonormalize())
        .collect();

    let mut p_new = p_old.clone();
    let mut r_new = r_old.clone();

    // Forward kinematics propagation from roots to leaves.
    for &i in &order {
        let p = mesh.skeleton.bones[i].parent;
        if p >= 0 && (p as usize) < nb && (p as usize) != i {
            let pi = p as usize;
            let r_old_p_t = r_old[pi].transpose();
            let t_local = r_old_p_t.mul_vec3(p_old[i] - p_old[pi]);
            let r_local = r_old_p_t.mul_mat3(&r_old[i]);
            p_new[i] = p_new[pi] + r_new[pi].mul_vec3(t_local);
            r_new[i] = r_new[pi].mul_mat3(&r_local).orthonormalize();
        }
        let bn_lower = mesh.skeleton.bones[i].name.to_ascii_lowercase();
        if let Some(&(axis, deg)) = deltas_lower.get(&bn_lower) {
            let r_delta = rodrigues_mat3(axis, deg);
            r_new[i] = r_delta.mul_mat3(&r_new[i]).orthonormalize();
        }
    }

    // Build per-bone skinning transforms:
    //   S_rot[i] = R_new[i] * R_old[i]^T
    //   S_trn[i] = P_new[i] - S_rot[i] * P_old[i]
    let mut s_rot = Vec::with_capacity(nb);
    let mut s_trn = Vec::with_capacity(nb);
    for i in 0..nb {
        let sr = r_new[i].mul_mat3(&r_old[i].transpose());
        let st = p_new[i] - sr.mul_vec3(p_old[i]);
        s_rot.push(sr);
        s_trn.push(st);
    }

    // Deform every vertex position and normal across all surfaces by weighted LBS average.
    for surface in &mut mesh.surfaces {
        for v in &mut surface.vertices {
            if v.weights.is_empty() {
                continue;
            }
            let pos = v.pos;
            let mut v_out = Vec3::ZERO;
            let mut r_acc_c0 = Vec3::ZERO;
            let mut r_acc_c1 = Vec3::ZERO;
            let mut r_acc_c2 = Vec3::ZERO;
            let mut w_sum = 0.0_f32;

            for bw in &v.weights {
                let bi = bw.bone_index as usize;
                let w = bw.weight;
                if bi < nb && w.is_finite() && w > 1e-6 {
                    let sr = &s_rot[bi];
                    v_out += (sr.mul_vec3(pos) + s_trn[bi]) * w;
                    r_acc_c0 += sr.cols[0] * w;
                    r_acc_c1 += sr.cols[1] * w;
                    r_acc_c2 += sr.cols[2] * w;
                    w_sum += w;
                }
            }

            if w_sum > 1e-6 && w_sum.is_finite() {
                let inv_w = 1.0 / w_sum;
                v.pos = v_out * inv_w;
                let r_blend = Mat3::from_cols(
                    r_acc_c0 * inv_w,
                    r_acc_c1 * inv_w,
                    r_acc_c2 * inv_w,
                );
                let nw = r_blend.mul_vec3(v.normal);
                if nw.length() > 1e-6 && nw.is_finite() {
                    v.normal = nw.normalize();
                }
            }
        }
    }

    // Update skeleton bone global positions and rotations.
    for i in 0..nb {
        mesh.skeleton.bones[i].global_pos = p_new[i];
        mesh.skeleton.bones[i].global_rot = r_new[i];
    }

    Ok(())
}
