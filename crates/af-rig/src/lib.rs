//! CoD-AssetForge rig retargeting, FK LBS pose alignment, analytical BO1 viewhands IK,
//! articulated weapon preparation, and QEM/Blender skinned LOD simplification engine.

pub mod bonemap;
pub mod collapse;
pub mod fk_lbs;
pub mod lod;
pub mod rebind;
pub mod viewhands_ik;
pub mod weapon_prep;

pub use bonemap::{
    BoneMapPreset, DefaultFkDeltas, FkDeltaSpec, OffcameraXBounds, TargetBoneDef,
    ViewmodelIkConstants, ViewmodelIkPreset,
};
pub use collapse::{
    collapse_skeleton_to_limit, scale_and_align_mesh, AlignOptions, AlignTransform,
    CollapseReport, MAX_PARENT_CLIMB_HOPS,
};
pub use fk_lbs::apply_fk_lbs_world_rotations;
pub use lod::{generate_lod_chain, generate_lod_qem, run_blender_decimate_glb};
pub use rebind::{
    merge_skinned_meshes, prepare_detachable_attach_part,
    prepare_detachable_attach_part_from_pose, rebind_to_target_bind_pose, RetargetReport,
};
pub use viewhands_ik::{
    retarget_viewmodel_anim, retarget_viewmodel_anim_with_options, solve_bo1_arm_ik,
    ArmIkSolution, ArmSide, ViewhandsWorldFrame, ViewmodelAnimMode, ViewmodelRetargetOptions,
    BO1_ELBOW_POLE_LE, BO1_ELBOW_POLE_RI, BO1_FORE_ARM_LE, BO1_FORE_ARM_LEN, BO1_FORE_ARM_RI,
    BO1_SH_ANCHOR_LE, BO1_SH_ANCHOR_RI, BO1_SLEEVE_BONES_LE, BO1_SLEEVE_BONES_RI, BO1_TORSO_REST,
    BO1_UPPER_ARM_LE, BO1_UPPER_ARM_LEN, BO1_UPPER_ARM_RI, MAX_SH_X_LE, MAX_SH_X_RI, RX180,
};
pub use weapon_prep::{
    prepare_articulated_weapon, WeaponPrepOptions, WeaponPrepReport, WEAPON_FUNCTIONAL_TAGS,
    WEAPON_HARD_MAX_BONES, WEAPON_KEEP_HIDEABLE_SIGHTS, WEAPON_OFFCAMERA_SWAP_BONES,
};

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use af_core::error::AfError;
    use af_core::ir::{
        AfBone, AfMaterialRef, AfMesh, AfNotetrack, AfSkeleton, AfSurface, AfVertex, BoneWeight,
        MAX_COD_BONES, MAX_COD_WEIGHTS_PER_VERTEX,
    };
    use af_core::math::{rodrigues_mat3, Mat3, Quat, Vec2, Vec3};

    use super::*;

    fn presets_bonemap_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("presets")
            .join("bonemaps")
    }

    fn make_simple_grid_mesh(nx: usize, ny: usize, skel: AfSkeleton) -> AfMesh {
        let mut verts = Vec::with_capacity((nx + 1) * (ny + 1));
        for j in 0..=ny {
            for i in 0..=nx {
                let u = i as f32 / nx as f32;
                let v = j as f32 / ny as f32;
                let x = u * 20.0 - 10.0;
                let y = v * 20.0 - 10.0;
                let z = 30.0 + (u * std::f32::consts::PI).sin() * 2.0;
                let b0 = (i % skel.bones.len().max(1)) as u16;
                let b1 = ((i + 1) % skel.bones.len().max(1)) as u16;
                verts.push(AfVertex {
                    pos: Vec3::new(x, y, z),
                    normal: Vec3::Z,
                    uv: Vec2::new(u, v),
                    uv2: None,
                    color: [255, 255, 255, 255],
                    weights: vec![
                        BoneWeight {
                            bone_index: b0,
                            weight: 0.7,
                        },
                        BoneWeight {
                            bone_index: b1,
                            weight: 0.3,
                        },
                    ],
                });
            }
        }
        let mut tris = Vec::with_capacity(nx * ny * 2);
        let stride = nx + 1;
        for j in 0..ny {
            for i in 0..nx {
                let a = (j * stride + i) as u32;
                let b = a + 1;
                let c = ((j + 1) * stride + i) as u32;
                let d = c + 1;
                tris.push([a, b, d]);
                tris.push([a, d, c]);
            }
        }
        AfMesh {
            name: String::from("test_grid"),
            skeleton: skel,
            surfaces: vec![AfSurface {
                name: String::from("surf0"),
                material_index: 0,
                vertices: verts,
                triangles: tris,
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef {
                name: String::from("mat_0"),
                ..AfMaterialRef::default()
            }],
            lod_distance: 0.0,
        }
    }

    #[test]
    fn load_and_validate_all_bonemap_presets() {
        let dir = presets_bonemap_dir();
        let humanoid_t5 = BoneMapPreset::load_from_file(&dir.join("t9_to_t5_humanoid.json"))
            .expect("t9_to_t5_humanoid preset must load");
        assert_eq!(humanoid_t5.id, "t9_to_t5_humanoid");
        let skel_t5 = humanoid_t5
            .build_target_skeleton()
            .expect("T5 humanoid target skeleton must build");
        assert_eq!(skel_t5.len(), 74);
        assert!(skel_t5.len() <= MAX_COD_BONES);

        let quadruped_t5 = BoneMapPreset::load_from_file(&dir.join("t9_to_t5_quadruped.json"))
            .expect("t9_to_t5_quadruped preset must load");
        let skel_quad = quadruped_t5
            .build_target_skeleton()
            .expect("T5 quadruped target skeleton must build");
        assert_eq!(skel_quad.len(), 58);

        let humanoid_t4 = BoneMapPreset::load_from_file(&dir.join("t9_to_t4_humanoid.json"))
            .expect("t9_to_t4_humanoid preset must load");
        let skel_t4 = humanoid_t4
            .build_target_skeleton()
            .expect("T4 humanoid target skeleton must build");
        assert!(!skel_t4.is_empty() && skel_t4.len() <= MAX_COD_BONES);

        let mixamo_t5 = BoneMapPreset::load_from_file(&dir.join("mixamo_to_t5.json"))
            .expect("mixamo_to_t5 preset must hydrate sibling skeleton");
        assert_eq!(mixamo_t5.target_skeleton.len(), 74);

        let mixamo_t4 = BoneMapPreset::load_from_file(&dir.join("mixamo_to_t4.json"))
            .expect("mixamo_to_t4 preset must hydrate sibling skeleton");
        assert_eq!(mixamo_t4.target_skeleton.len(), skel_t4.len());

        let vm = ViewmodelIkPreset::load_from_file(&dir.join("t9_to_t5_viewmodel.json"))
            .expect("t9_to_t5_viewmodel preset must load");
        assert!((vm.ik_constants.upper_arm_len - BO1_UPPER_ARM_LEN).abs() < 1e-4);
        assert!((vm.ik_constants.fore_arm_len - BO1_FORE_ARM_LEN).abs() < 1e-4);
    }

    #[test]
    fn collapse_160_bones_to_limit_with_weight_conservation_and_zero_orphans() {
        let dir = presets_bonemap_dir();
        let preset = BoneMapPreset::load_from_file(&dir.join("t9_to_t5_humanoid.json")).unwrap();
        let target_skel = preset.build_target_skeleton().unwrap();

        // Build a 160-bone source skeleton: 74 target bones + 86 extra helper/face/cloth/twist bones.
        let mut src_bones = target_skel.bones.clone();
        let head_idx = target_skel.bone_index("j_head").unwrap() as i32;
        let spine_idx = target_skel.bone_index("j_spine4").unwrap() as i32;
        for extra in 0..86 {
            let parent = if extra % 2 == 0 { head_idx } else { spine_idx };
            let name = if extra == 0 {
                String::from("j_jaw")
            } else if extra % 2 == 0 {
                format!("j_face_helper_{extra:02}")
            } else {
                format!("j_cloth_pouch_{extra:02}")
            };
            src_bones.push(AfBone {
                name,
                parent,
                global_pos: Vec3::new(1.0, 0.0, 55.0 + (extra as f32) * 0.1),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            });
        }
        assert_eq!(src_bones.len(), 160);

        // Create vertices weighted across 6 extra bones, plus an orphan vertex with no weights.
        let mut verts = Vec::new();
        for i in 0..20 {
            let b_base = 74 + (i * 3) % 80;
            verts.push(AfVertex {
                pos: Vec3::new(0.0, i as f32 * 0.5, 40.0 + i as f32),
                normal: Vec3::X,
                uv: Vec2::ZERO,
                uv2: None,
                color: [255, 255, 255, 255],
                weights: vec![
                    BoneWeight {
                        bone_index: b_base as u16,
                        weight: 0.25,
                    },
                    BoneWeight {
                        bone_index: (b_base + 1) as u16,
                        weight: 0.25,
                    },
                    BoneWeight {
                        bone_index: (b_base + 2) as u16,
                        weight: 0.20,
                    },
                    BoneWeight {
                        bone_index: (b_base + 3) as u16,
                        weight: 0.15,
                    },
                    BoneWeight {
                        bone_index: (b_base + 4) as u16,
                        weight: 0.15,
                    },
                ],
            });
        }
        // Intentional orphan vertex (empty weights).
        verts.push(AfVertex {
            pos: Vec3::new(0.0, 0.0, 37.0),
            normal: Vec3::X,
            uv: Vec2::ZERO,
            uv2: None,
            color: [255, 255, 255, 255],
            weights: Vec::new(),
        });

        let mut mesh = AfMesh {
            name: String::from("oversized_160_enemy"),
            skeleton: AfSkeleton::new(src_bones),
            surfaces: vec![AfSurface {
                name: String::from("body"),
                material_index: 0,
                vertices: verts,
                triangles: vec![[0, 1, 2], [2, 3, 4]],
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef::default()],
            lod_distance: 0.0,
        };

        // Enforcing >128 cap returns BoneLimitExceeded.
        let err = collapse_skeleton_to_limit(&mut mesh, &preset, 140).unwrap_err();
        assert!(matches!(err, AfError::BoneLimitExceeded { .. }));

        let report = collapse_skeleton_to_limit(&mut mesh, &preset, 128).unwrap();
        assert_eq!(report.original_bone_count, 160);
        assert!(report.final_bone_count <= 128);
        assert_eq!(report.final_bone_count, 74);
        assert_eq!(report.collapsed_bone_count, 86);
        assert_eq!(report.orphan_vertices_repaired, 1);
        assert_eq!(report.bone_remap.get("j_jaw").map(String::as_str), Some("j_head"));
        mesh.validate().expect("collapsed mesh must validate cleanly");

        // Verify weight conservation (sum == 1.0, 1..=4 weights, 0 orphans).
        for v in &mesh.surfaces[0].vertices {
            assert!(!v.weights.is_empty());
            assert!(v.weights.len() <= MAX_COD_WEIGHTS_PER_VERTEX);
            let sum: f32 = v.weights.iter().map(|w| w.weight).sum();
            assert!((sum - 1.0).abs() < 1e-5, "weight sum drifted: {sum}");
            for bw in &v.weights {
                assert!((bw.bone_index as usize) < mesh.skeleton.len());
            }
        }
    }

    #[test]
    fn collapse_handles_cyclic_skeleton_without_panicking() {
        let preset = BoneMapPreset::default();
        let cyclic_skel = AfSkeleton::new(vec![
            AfBone {
                name: String::from("a"),
                parent: 1,
                global_pos: Vec3::ZERO,
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("b"),
                parent: 0,
                global_pos: Vec3::new(0.0, 0.0, 10.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
        ]);
        let mut mesh = AfMesh {
            name: String::from("cyclic"),
            skeleton: cyclic_skel,
            surfaces: vec![AfSurface {
                name: String::from("s"),
                material_index: 0,
                vertices: vec![AfVertex {
                    pos: Vec3::new(1.0, 0.0, 5.0),
                    normal: Vec3::Z,
                    uv: Vec2::ZERO,
                    uv2: None,
                    color: [255; 4],
                    weights: vec![BoneWeight {
                        bone_index: 1,
                        weight: 1.0,
                    }],
                }],
                triangles: Vec::new(),
                hideable_sight: false,
            }],
            materials: Vec::new(),
            lod_distance: 0.0,
        };

        let report = collapse_skeleton_to_limit(&mut mesh, &preset, 128).unwrap();
        assert!(report.final_bone_count <= 2);
        mesh.skeleton
            .validate_hierarchy()
            .expect("compacted skeleton must break cycles");
    }

    #[test]
    fn fk_lbs_rotates_descendants_vertices_and_normals() {
        let skel = AfSkeleton::new(vec![
            AfBone {
                name: String::from("tag_origin"),
                parent: -1,
                global_pos: Vec3::ZERO,
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("j_spinelower"),
                parent: 0,
                global_pos: Vec3::new(0.0, 0.0, 40.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("j_head"),
                parent: 1,
                global_pos: Vec3::new(0.0, 0.0, 60.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
        ]);

        let mut mesh = AfMesh {
            name: String::from("fk_test"),
            skeleton: skel,
            surfaces: vec![AfSurface {
                name: String::from("s0"),
                material_index: 0,
                vertices: vec![AfVertex {
                    pos: Vec3::new(0.0, 0.0, 60.0),
                    normal: Vec3::Z,
                    uv: Vec2::ZERO,
                    uv2: None,
                    color: [255; 4],
                    weights: vec![BoneWeight {
                        bone_index: 2,
                        weight: 1.0,
                    }],
                }],
                triangles: Vec::new(),
                hideable_sight: false,
            }],
            materials: Vec::new(),
            lod_distance: 0.0,
        };

        let mut deltas = HashMap::new();
        // Rotate j_spinelower by +90 degrees around world +Y: +Z maps to +X!
        deltas.insert(String::from("j_spinelower"), (Vec3::Y, 90.0));
        apply_fk_lbs_world_rotations(&mut mesh, &deltas).unwrap();

        // j_head moved from (0,0,60) around pivot (0,0,40) by +90 deg about Y -> (20, 0, 40).
        let head_pos = mesh.skeleton.bones[2].global_pos;
        assert!((head_pos - Vec3::new(20.0, 0.0, 40.0)).length() < 1e-4);

        let v = &mesh.surfaces[0].vertices[0];
        assert!((v.pos - Vec3::new(20.0, 0.0, 40.0)).length() < 1e-4);
        assert!((v.normal - Vec3::X).length() < 1e-4);
    }

    #[test]
    fn rebind_writes_exact_target_bind_rotations_and_merges_detachable_parts() {
        let dir = presets_bonemap_dir();
        let preset = BoneMapPreset::load_from_file(&dir.join("t9_to_t5_humanoid.json")).unwrap();
        let target_skel = preset.build_target_skeleton().unwrap();

        // Build a source skeleton with deliberate foreign 95-deg wrist roll & scaled height (2x).
        let twisted_rot = rodrigues_mat3(Vec3::X, 95.0);
        let mut src_bones = Vec::new();
        for b in &target_skel.bones {
            src_bones.push(AfBone {
                name: b.name.clone(),
                parent: b.parent,
                global_pos: b.global_pos * 1.5 + Vec3::new(5.0, -3.0, 10.0),
                global_rot: twisted_rot,
                scale: Vec3::ONE,
            });
        }
        // Add an extra aliased bone j_jaw under j_head.
        let head_idx = target_skel.bone_index("j_head").unwrap();
        src_bones.push(AfBone {
            name: String::from("j_jaw"),
            parent: head_idx as i32,
            global_pos: src_bones[head_idx].global_pos + Vec3::new(2.0, 0.0, -1.0),
            global_rot: twisted_rot,
            scale: Vec3::ONE,
        });

        let mut mesh = AfMesh {
            name: String::from("cw_enemy"),
            skeleton: AfSkeleton::new(src_bones),
            surfaces: vec![AfSurface {
                name: String::from("body"),
                material_index: 0,
                vertices: vec![
                    AfVertex {
                        pos: Vec3::new(5.0, -3.0, 10.0),
                        normal: Vec3::X,
                        uv: Vec2::ZERO,
                        uv2: None,
                        color: [255; 4],
                        weights: vec![BoneWeight {
                            bone_index: 1,
                            weight: 1.0,
                        }],
                    },
                    AfVertex {
                        pos: Vec3::new(5.0, -3.0, 118.0),
                        normal: Vec3::X,
                        uv: Vec2::ZERO,
                        uv2: None,
                        color: [255; 4],
                        weights: vec![BoneWeight {
                            bone_index: (target_skel.len()) as u16, // j_jaw
                            weight: 1.0,
                        }],
                    },
                ],
                triangles: Vec::new(),
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef::default()],
            lod_distance: 0.0,
        };

        let sh_ri_idx = mesh.skeleton.bone_index("j_shoulder_ri").unwrap();
        let src_sh_bone = mesh.skeleton.bones[sh_ri_idx].clone();

        let align_opts = AlignOptions {
            target_pelvis_z: Some(37.0),
            align_mainroot_xy: true,
            ground_z: true,
            ..AlignOptions::default()
        };
        let report = rebind_to_target_bind_pose(&mut mesh, &target_skel, &preset, &align_opts)
            .expect("rebind must succeed");
        assert_eq!(report.target_bone_count, target_skel.len());
        assert_eq!(report.orphan_vertices_repaired, 0);

        // Verify EVERY output bone has the EXACT target bind-pose global rotation matrix.
        for (out_b, ref_b) in mesh.skeleton.bones.iter().zip(target_skel.bones.iter()) {
            assert_eq!(out_b.name, ref_b.name);
            assert_eq!(out_b.global_rot, ref_b.global_rot);
        }

        // Verify vertex originally weighted to j_jaw is now weighted 1.0 to j_head.
        let head_out_idx = mesh.skeleton.bone_index("j_head").unwrap() as u16;
        assert_eq!(mesh.surfaces[0].vertices[1].weights[0].bone_index, head_out_idx);

        // Verify detachable attach part maps accurately into target attach bone frame.
        let mut cannon = AfMesh {
            name: String::from("arm_cannon"),
            skeleton: AfSkeleton::new(vec![AfBone {
                name: String::from("j_shoulder_ri"),
                parent: -1,
                global_pos: src_sh_bone.global_pos,
                global_rot: src_sh_bone.global_rot,
                scale: Vec3::ONE,
            }]),
            surfaces: vec![AfSurface {
                name: String::from("cannon"),
                material_index: 0,
                vertices: vec![AfVertex {
                    pos: Vec3::new(4.0, 1.0, -2.0),
                    normal: Vec3::X,
                    uv: Vec2::ZERO,
                    uv2: None,
                    color: [255; 4],
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                }],
                triangles: Vec::new(),
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef::default()],
            lod_distance: 0.0,
        };
        let orig_local = cannon.surfaces[0].vertices[0].pos;
        let expected_world_aligned =
            report.align.apply_point(src_sh_bone.global_rot.mul_vec3(orig_local) + src_sh_bone.global_pos);

        let out_sh = &mesh.skeleton.bones[sh_ri_idx];
        prepare_detachable_attach_part(
            &mut cannon,
            "j_shoulder_ri",
            out_sh.global_pos,
            out_sh.global_rot,
            &report.align,
        )
        .unwrap();
        assert_eq!(cannon.skeleton.len(), 1);
        assert_eq!(cannon.skeleton.bones[0].name, "tag_origin");

        // Re-attaching onto out_sh recovers expected_world_aligned exactly!
        let mut merged = mesh.clone();
        merge_skinned_meshes(&mut merged, &cannon, Some("j_shoulder_ri")).unwrap();
        let merged_pt = merged.surfaces.last().unwrap().vertices[0].pos;
        assert!((merged_pt - expected_world_aligned).length() < 1e-3);
    }

    #[test]
    fn bo1_viewhands_ik_wrist_lock_under_1e4_and_viewmodel_retarget() {
        let test_wrists = [
            (ArmSide::Left, Vec3::new(8.5, 2.2, -5.8)),
            (ArmSide::Left, Vec3::new(16.0, 4.0, -3.0)),
            (ArmSide::Left, Vec3::new(2.0, 6.0, -10.0)),
            (ArmSide::Right, Vec3::new(5.5, -2.8, -6.4)),
            (ArmSide::Right, Vec3::new(12.0, -1.5, -4.5)),
            (ArmSide::Right, Vec3::new(-4.0, -5.0, -9.0)),
        ];

        let sh_cw = rodrigues_mat3(Vec3::Z, 18.0);
        let el_cw = rodrigues_mat3(Vec3::Y, -12.0);
        let wr_cw = rodrigues_mat3(Vec3::X, 42.0);

        for (side, wr_p) in test_wrists {
            let sol = solve_bo1_arm_ik(side, wr_p, sh_cw, el_cw, wr_cw, None);
            assert!(
                sol.wrist_error < 1e-4,
                "wrist lock error too large for {:?} at {:?}: {}",
                side,
                wr_p,
                sol.wrist_error
            );
            // Verify pure X-axis wristtwist quaternion (y == 0, z == 0).
            assert!(sol.wrist_twist_quat.y.abs() < 1e-6);
            assert!(sol.wrist_twist_quat.z.abs() < 1e-6);
            // Verify orthonormal arm frames (det == +1).
            assert!((sol.shoulder_rot.det() - 1.0).abs() < 1e-4);
            assert!((sol.elbow_rot.det() - 1.0).abs() < 1e-4);
            // Verify exact BO1 segment lengths.
            let upper_len = (sol.elbow_pos - sol.shoulder_pos).length();
            let fore_len = (sol.fk_wrist_pos - sol.elbow_pos).length();
            assert!((upper_len - BO1_UPPER_ARM_LEN).abs() < 1e-3);
            assert!((fore_len - BO1_FORE_ARM_LEN).abs() < 1e-3);
        }

        // Build 3-frame ViewhandsWorldFrame sequence with fingers, moving tag_clip, static bone, and idle teleport.
        let mut frames = Vec::new();
        for fi in 0..3 {
            let mut bones = HashMap::new();
            let shift = fi as f32 * 0.5;
            bones.insert(String::from("tag_torso"), (Vec3::ZERO, Mat3::IDENTITY));
            bones.insert(
                String::from("tag_weapon"),
                (Vec3::new(9.0, -2.0, -6.0), Mat3::IDENTITY),
            );
            bones.insert(
                String::from("j_shoulder_le"),
                (Vec3::new(-4.0, 8.0, -3.0), sh_cw),
            );
            bones.insert(
                String::from("j_elbow_le"),
                (Vec3::new(2.0, 7.0, -9.0), el_cw),
            );
            bones.insert(
                String::from("j_wrist_le"),
                (Vec3::new(8.5 + shift * 0.1, 2.2, -5.8), wr_cw),
            );
            bones.insert(
                String::from("j_shoulder_ri"),
                (Vec3::new(-10.0, -7.0, -5.0), sh_cw),
            );
            bones.insert(
                String::from("j_elbow_ri"),
                (Vec3::new(-2.0, -6.0, -10.0), el_cw),
            );
            bones.insert(
                String::from("j_wrist_ri"),
                (Vec3::new(5.5, -2.8, -6.4), wr_cw),
            );
            for side in ["le", "ri"] {
                for f in ["thumb", "index", "mid", "ring", "pinky"] {
                    for seg in 1..=3 {
                        bones.insert(
                            format!("j_{f}_{side}_{seg}"),
                            (Vec3::new(6.0, 0.0, -6.0), rodrigues_mat3(Vec3::Y, 15.0)),
                        );
                    }
                }
            }
            // Moving magazine child bone (`tag_clip`).
            bones.insert(
                String::from("tag_clip"),
                (Vec3::new(12.0, -2.0, -8.0 - shift), Mat3::IDENTITY),
            );
            // Completely static bone (`tag_static_part`).
            bones.insert(
                String::from("tag_static_part"),
                (Vec3::new(11.0, -2.0, -6.0), Mat3::IDENTITY),
            );
            // Off-camera idle teleport bone (`tag_copy_cat_animate`).
            bones.insert(
                String::from("tag_copy_cat_animate"),
                (Vec3::new(-90.0, -40.0, -6.0), Mat3::IDENTITY),
            );
            frames.push(ViewhandsWorldFrame { bones });
        }

        let mut rest_wpn = HashMap::new();
        rest_wpn.insert(
            String::from("tag_clip"),
            (Vec3::new(3.0, 0.0, -2.0), Quat::IDENTITY),
        );
        rest_wpn.insert(
            String::from("tag_static_part"),
            (Vec3::new(2.0, 0.0, 0.0), Quat::IDENTITY),
        );
        rest_wpn.insert(
            String::from("tag_copy_cat_animate"),
            (Vec3::new(1.0, 0.0, 0.0), Quat::IDENTITY),
        );

        let anim = retarget_viewmodel_anim(
            &frames,
            &rest_wpn,
            ViewmodelAnimMode::Standard,
            30.0,
            true,
            true,
            vec![AfNotetrack {
                frame: 1,
                name: String::from("mag_out"),
            }],
        )
        .unwrap();

        let track_names: Vec<&str> = anim.tracks.iter().map(|t| t.bone_name.as_str()).collect();
        assert!(track_names.contains(&"j_gun"));
        assert!(track_names.contains(&"tag_weapon"));
        assert!(track_names.contains(&"j_wristtwist_le"));
        assert!(track_names.contains(&"j_ringpalm_le"));
        assert!(track_names.contains(&"j_pinkypalm_ri"));
        assert!(track_names.contains(&"j_thumb_le_0"));
        assert!(track_names.contains(&"j_index_ri_2"));
        // Fingertip caps `_3` must be omitted (sleeve reshape bone `_3` is preserved).
        assert!(!track_names
            .iter()
            .any(|n| n.ends_with("_3") && !n.starts_with("j_sleave_")));
        assert!(track_names.contains(&"j_sleave_reshape_top_le_3"));
        // Moving `tag_clip` must be present with delta trans; static & idle teleport omitted.
        assert!(track_names.contains(&"tag_clip"));
        assert!(!track_names.contains(&"tag_static_part"));
        assert!(!track_names.contains(&"tag_copy_cat_animate"));

        let clip_tr = anim.tracks.iter().find(|t| t.bone_name == "tag_clip").unwrap();
        assert!((clip_tr.translations[0].1 - Vec3::ZERO).length() < 1e-4);
        assert!((clip_tr.translations[2].1 - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-4);

        // ADS mode emits exactly 1 track: `tag_torso`.
        let ads = retarget_viewmodel_anim(
            &frames,
            &rest_wpn,
            ViewmodelAnimMode::Ads,
            30.0,
            false,
            false,
            Vec::new(),
        )
        .unwrap();
        assert_eq!(ads.tracks.len(), 1);
        assert_eq!(ads.tracks[0].bone_name, "tag_torso");

        // Dual wield left uses `j_gun1` / `tag_weapon1` and left arm only.
        let dw_left = retarget_viewmodel_anim(
            &frames,
            &rest_wpn,
            ViewmodelAnimMode::DwLeft,
            30.0,
            false,
            false,
            Vec::new(),
        )
        .unwrap();
        assert!(dw_left.tracks.iter().any(|t| t.bone_name == "j_gun1"));
        assert!(dw_left.tracks.iter().any(|t| t.bone_name == "tag_weapon1"));
        assert!(dw_left.tracks.iter().any(|t| t.bone_name == "j_shoulder_le"));
        assert!(!dw_left.tracks.iter().any(|t| t.bone_name == "j_shoulder_ri"));
    }

    #[test]
    fn weapon_prep_strips_offcamera_marks_sights_and_enforces_safety_guard() {
        let mut bones = vec![
            AfBone {
                name: String::from("tag_weapon"),
                parent: -1,
                global_pos: Vec3::ZERO,
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("tag_clip"),
                parent: 0,
                global_pos: Vec3::new(3.5, 0.0, -2.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("tag_bolt_animate"),
                parent: 0,
                global_pos: Vec3::new(2.0, 0.0, 1.5),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("tag_sights_on"),
                parent: 0,
                global_pos: Vec3::new(1.0, 0.0, 2.8),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("tag_clip1"),
                parent: 0,
                global_pos: Vec3::new(-30.0, 0.0, -5.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("tag_clip1_child"),
                parent: 4,
                global_pos: Vec3::new(2.0, 0.0, 0.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
        ];
        // Add extra unused bones so original skeleton exceeds 96.
        for i in 0..105 {
            bones.push(AfBone {
                name: format!("j_extra_wpn_{i:03}"),
                parent: 0,
                global_pos: Vec3::new(4.0, 0.0, 0.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            });
        }

        let make_quad_tris = |n_tris: usize, b_idx: u16, x_off: f32| -> (Vec<AfVertex>, Vec<[u32; 3]>) {
            let mut vs = Vec::new();
            let mut ts = Vec::new();
            for i in 0..n_tris {
                let base = vs.len() as u32;
                let y = i as f32 * 0.1;
                for (dx, dz) in [(0.0, 0.0), (1.0, 0.0), (0.5, 1.0)] {
                    vs.push(AfVertex {
                        pos: Vec3::new(x_off + dx, y, dz),
                        normal: Vec3::Y,
                        uv: Vec2::ZERO,
                        uv2: None,
                        color: [255; 4],
                        weights: vec![BoneWeight {
                            bone_index: b_idx,
                            weight: 1.0,
                        }],
                    });
                }
                ts.push([base, base + 1, base + 2]);
            }
            (vs, ts)
        };

        let (body_v, body_t) = make_quad_tris(20, 0, 2.0);
        let (sight_v, sight_t) = make_quad_tris(4, 3, 1.0);
        let (swap_v, swap_t) = make_quad_tris(6, 5, 2.0); // weighted to child of tag_clip1

        let mut mesh = AfMesh {
            name: String::from("cw_xm4_vm"),
            skeleton: AfSkeleton::new(bones),
            surfaces: vec![
                AfSurface {
                    name: String::from("receiver"),
                    material_index: 0,
                    vertices: body_v,
                    triangles: body_t,
                    hideable_sight: false,
                },
                AfSurface {
                    name: String::from("iron_sights"),
                    material_index: 1,
                    vertices: sight_v,
                    triangles: sight_t,
                    hideable_sight: false,
                },
                AfSurface {
                    name: String::from("swap_mag"),
                    material_index: 2,
                    vertices: swap_v,
                    triangles: swap_t,
                    hideable_sight: false,
                },
            ],
            materials: vec![
                AfMaterialRef::default(),
                AfMaterialRef::default(),
                AfMaterialRef::default(),
            ],
            lod_distance: 0.0,
        };

        let report = prepare_articulated_weapon(&mut mesh, &WeaponPrepOptions::default()).unwrap();
        assert!(!report.safety_guard_triggered);
        assert_eq!(report.stripped_face_count, 6);
        assert_eq!(report.final_face_count, 24);
        assert_eq!(report.hideable_sight_surfaces, 1);
        assert!(report.final_bone_count <= 96);
        assert_eq!(mesh.skeleton.bones[0].name, "j_gun");
        assert!(mesh.skeleton.bone_index("tag_clip").is_some());
        assert!(mesh.skeleton.bone_index("tag_bolt_animate").is_some());
        assert!(mesh.skeleton.bone_index("tag_sights_on").is_some());
        assert!(mesh.skeleton.bone_index("tag_clip1").is_none());
        assert!(mesh.skeleton.bone_index("tag_clip1_child").is_none());
        // Synthesized missing functional tags exist.
        assert!(mesh.skeleton.bone_index("tag_flash").is_some());
        assert!(mesh.skeleton.bone_index("tag_optic").is_some());
        assert!(mesh.skeleton.bone_index("tag_muzzle").is_some());
        assert!(mesh.skeleton.bone_index("tag_foregrip").is_some());
        assert!(mesh.skeleton.bone_index("tag_laser").is_some());
        assert!(mesh.surfaces.iter().any(|s| s.hideable_sight));

        // Now verify the 15% surviving-face safety guard aborts stripping if >85% would be dropped.
        let (bad_v, bad_t) = make_quad_tris(20, 0, -25.0); // all X < -18.5
        let mut all_offcam = AfMesh {
            name: String::from("offcam_guard"),
            skeleton: AfSkeleton::new(vec![AfBone::default()]),
            surfaces: vec![AfSurface {
                name: String::from("all_off"),
                material_index: 0,
                vertices: bad_v,
                triangles: bad_t,
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef::default()],
            lod_distance: 0.0,
        };
        let guard_rep =
            prepare_articulated_weapon(&mut all_offcam, &WeaponPrepOptions::default()).unwrap();
        assert!(guard_rep.safety_guard_triggered);
        assert_eq!(guard_rep.final_face_count, 20);
    }

    #[test]
    fn qem_lod_reduces_triangles_and_preserves_skin_weights() {
        let skel = AfSkeleton::new(vec![
            AfBone {
                name: String::from("j_mainroot"),
                parent: -1,
                global_pos: Vec3::ZERO,
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("j_spine4"),
                parent: 0,
                global_pos: Vec3::new(0.0, 0.0, 20.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: String::from("j_head"),
                parent: 1,
                global_pos: Vec3::new(0.0, 0.0, 40.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
        ]);

        let mesh = make_simple_grid_mesh(10, 10, skel);
        assert_eq!(mesh.total_tris(), 200);

        let chain = generate_lod_chain(&mesh, &[1.0, 0.5, 0.25]).unwrap();
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0].mesh.total_tris(), 200);
        assert!(chain[1].mesh.total_tris() <= 115 && chain[1].mesh.total_tris() >= 70);
        assert!(chain[2].mesh.total_tris() < chain[1].mesh.total_tris());

        for lod in &chain {
            lod.mesh.validate().expect("LOD mesh must validate cleanly");
            for surf in &lod.mesh.surfaces {
                for v in &surf.vertices {
                    assert!(!v.weights.is_empty());
                    assert!(v.weights.len() <= MAX_COD_WEIGHTS_PER_VERTEX);
                    let sum: f32 = v.weights.iter().map(|w| w.weight).sum();
                    assert!((sum - 1.0).abs() < 1e-5);
                }
            }
        }
    }
}
