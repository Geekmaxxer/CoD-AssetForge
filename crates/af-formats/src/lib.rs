//! Call of Duty and modern 3D/animation/GDT format readers and writers for CoD-AssetForge.

pub mod compiled_xanim;
pub mod fbx_bridge;
pub mod gdt;
pub mod gltf_io;
pub mod io_util;
pub mod obj_io;
pub mod seanim;
pub mod semodel;
pub mod xanim_bin;
pub mod xanim_export;
pub mod xmodel_bin;
pub mod xmodel_export;

use std::fs;
use std::path::Path;

use af_core::{AfAnim, AfError, AfMesh, AfResult, COD_LZ4_MAGIC};

pub use compiled_xanim::{
    read_compiled_xanim, write_compiled_xanim, FULL_TRANS_SIZE_SCALE, HALF_TRANS_SIZE_SCALE,
};
pub use fbx_bridge::import_fbx_via_blender;
pub use gdt::{
    is_placeholder_image, parse_gdt, parse_gdt_files, write_gdt, GdtDatabase, GdtEntry, GdtImage,
    GdtMaterial, GdtWeapon,
};
pub use gltf_io::{read_glb, read_gltf, write_glb, write_glb_with_options, GltfWriteOptions};
pub use obj_io::{parse_mtl, read_obj, read_obj_file, write_obj, ObjOptions};
pub use seanim::{read_seanim, write_seanim, SEANIM_MAGIC};
pub use semodel::{read_semodel, write_semodel, SEMODEL_MAGIC};
pub use xanim_bin::{read_xanim_bin, write_xanim_bin};
pub use xanim_export::{read_xanim_export, write_t4_xanim_export, write_xanim_export};
pub use xmodel_bin::{read_xmodel_bin, write_xmodel_bin};
pub use xmodel_export::{read_xmodel_export, write_xmodel_export};

/// Automatically detect the mesh container format by magic bytes and file extension,
/// and load it into the unified CoD Z-up LHC `AfMesh` IR.
///
/// Supported formats: `.xmodel_bin` (`*LZ4*` or uncompressed TLV), `.xmodel_export`,
/// `.semodel`, `.glb`, `.gltf`, and `.obj` (with sibling `.mtl`).
pub fn detect_and_load_mesh(path: &Path) -> AfResult<AfMesh> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "obj" {
        return read_obj_file(path, &ObjOptions::default());
    }
    if ext == "gltf" {
        return read_gltf(path);
    }

    let raw = fs::read(path)?;
    let mut mesh = if raw.starts_with(gltf_io::GLB_MAGIC) || ext == "glb" {
        read_glb(&raw)?
    } else if raw.starts_with(SEMODEL_MAGIC) || ext == "semodel" {
        read_semodel(&raw)?
    } else if raw.starts_with(COD_LZ4_MAGIC) || ext == "xmodel_bin" {
        read_xmodel_bin(&raw)?
    } else if ext == "xmodel_export" {
        let text = String::from_utf8_lossy(&raw);
        read_xmodel_export(&text)?
    } else {
        // Fallback sniff: check if text starts with MODEL or // comment
        let text = String::from_utf8_lossy(&raw);
        if text.contains("MODEL") && text.contains("NUMVERTS") {
            read_xmodel_export(&text)?
        } else if text.trim_start().starts_with('{') {
            read_gltf(path)?
        } else {
            return Err(AfError::format(format!(
                "unrecognized mesh format for '{}'",
                path.display()
            )));
        }
    };

    if mesh.name.is_empty() {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            mesh.name = stem.to_string();
        }
    }
    Ok(mesh)
}

/// Automatically detect the animation container format by magic bytes and file extension,
/// and load it into the unified `AfAnim` IR.
///
/// Supported formats: `.xanim_bin` (`*LZ4*` or uncompressed TLV), `.xanim_export`,
/// `.seanim`, and compiled T4 (v17) / T5 (v19) binary `xanim`.
pub fn detect_and_load_anim(path: &Path) -> AfResult<AfAnim> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let raw = fs::read(path)?;
    let mut anim = if raw.starts_with(SEANIM_MAGIC) || ext == "seanim" {
        read_seanim(&raw)?
    } else if raw.starts_with(COD_LZ4_MAGIC) || ext == "xanim_bin" {
        read_xanim_bin(&raw)?
    } else if ext == "xanim_export" {
        let text = String::from_utf8_lossy(&raw);
        read_xanim_export(&text)?
    } else if raw.len() >= 10 {
        let maybe_ver = u16::from_le_bytes([raw[0], raw[1]]);
        if maybe_ver == 17 || maybe_ver == 19 {
            read_compiled_xanim(&raw)?.0
        } else {
            let text = String::from_utf8_lossy(&raw);
            if text.contains("ANIMATION") && text.contains("NUMPARTS") {
                read_xanim_export(&text)?
            } else {
                return Err(AfError::format(format!(
                    "unrecognized animation format for '{}'",
                    path.display()
                )));
            }
        }
    } else {
        return Err(AfError::format(format!(
            "unrecognized or truncated animation file '{}'",
            path.display()
        )));
    };

    if anim.name.is_empty() {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            anim.name = stem.to_string();
        }
    }
    Ok(anim)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use af_core::{
        rodrigues_mat3, AfAnimBoneTrack, AfAnimType, AfBone, AfMaterialRef, AfNotetrack,
        AfSkeleton, AfSurface, AfVertex, BoneWeight, Mat3, Quat, TargetGame, Vec2, Vec3,
    };
    use base64::Engine as _;

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("fixtures")
    }

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    fn vec3_approx(a: Vec3, b: Vec3, eps: f32) -> bool {
        approx(a.x, b.x, eps) && approx(a.y, b.y, eps) && approx(a.z, b.z, eps)
    }

    fn quat_approx(a: Quat, b: Quat, eps: f32) -> bool {
        a.normalize().dot(b.normalize()).abs() >= 1.0 - eps
    }

    fn build_sample_skinned_mesh() -> AfMesh {
        let r_child = rodrigues_mat3(Vec3::Z, 45.0);
        let r_sight = rodrigues_mat3(Vec3::Y, -30.0);
        let bones = vec![
            AfBone {
                name: "j_gun".into(),
                parent: -1,
                global_pos: Vec3::ZERO,
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: "tag_clip".into(),
                parent: 0,
                global_pos: Vec3::new(4.0, 0.5, -3.0),
                global_rot: r_child,
                scale: Vec3::ONE,
            },
            AfBone {
                name: "tag_sights_on".into(),
                parent: 0,
                global_pos: Vec3::new(1.5, 0.0, 2.5),
                global_rot: r_sight,
                scale: Vec3::ONE,
            },
        ];

        let body_verts = vec![
            AfVertex {
                pos: Vec3::new(0.0, 0.0, 0.0),
                normal: Vec3::Z,
                uv: Vec2::new(0.1, 0.2),
                uv2: None,
                color: [255, 200, 150, 255],
                weights: vec![BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                }],
            },
            AfVertex {
                pos: Vec3::new(10.0, 0.0, 0.0),
                normal: Vec3::Z,
                uv: Vec2::new(0.9, 0.2),
                uv2: None,
                color: [255, 255, 255, 255],
                weights: vec![
                    BoneWeight {
                        bone_index: 0,
                        weight: 0.6,
                    },
                    BoneWeight {
                        bone_index: 1,
                        weight: 0.4,
                    },
                ],
            },
            AfVertex {
                pos: Vec3::new(5.0, 4.0, 1.0),
                normal: Vec3::Z,
                uv: Vec2::new(0.5, 0.9),
                uv2: None,
                color: [255, 255, 255, 255],
                weights: vec![BoneWeight {
                    bone_index: 1,
                    weight: 1.0,
                }],
            },
            // Sight triangle vertices weighted to tag_sights_on
            AfVertex {
                pos: Vec3::new(1.0, -0.5, 2.5),
                normal: Vec3::Z,
                uv: Vec2::new(0.2, 0.2),
                uv2: None,
                color: [255, 255, 255, 255],
                weights: vec![BoneWeight {
                    bone_index: 2,
                    weight: 1.0,
                }],
            },
            AfVertex {
                pos: Vec3::new(2.0, -0.5, 2.5),
                normal: Vec3::Z,
                uv: Vec2::new(0.8, 0.2),
                uv2: None,
                color: [255, 255, 255, 255],
                weights: vec![BoneWeight {
                    bone_index: 2,
                    weight: 1.0,
                }],
            },
            AfVertex {
                pos: Vec3::new(1.5, 0.5, 3.0),
                normal: Vec3::Z,
                uv: Vec2::new(0.5, 0.8),
                uv2: None,
                color: [255, 255, 255, 255],
                weights: vec![BoneWeight {
                    bone_index: 2,
                    weight: 1.0,
                }],
            },
        ];

        AfMesh {
            name: "sample_rifle".into(),
            skeleton: AfSkeleton::new(bones),
            surfaces: vec![AfSurface {
                name: "body".into(),
                material_index: 0,
                vertices: body_verts,
                triangles: vec![[0, 1, 2], [3, 4, 5]],
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef {
                name: "mtl_rifle".into(),
                mat_type: "Lambert".into(),
                color_map: "../textures/rifle_c.png".into(),
                normal_map: "../textures/rifle_n.png".into(),
                specular_map: "../textures/rifle_s.png".into(),
                emissive_map: String::new(),
            }],
            lod_distance: 0.0,
        }
    }

    fn build_sample_anim() -> AfAnim {
        let mut t_gun_rot = Vec::new();
        let mut t_gun_pos = Vec::new();
        let mut t_clip_rot = Vec::new();
        let mut t_clip_pos = Vec::new();

        for f in 0..8u32 {
            let angle = (f as f32) * 0.15;
            t_gun_rot.push((f, Quat::from_axis_angle(Vec3::Z, angle)));
            t_gun_pos.push((f, Vec3::new(f as f32 * 0.25, -0.5, 1.0 + f as f32 * 0.1)));
            t_clip_rot.push((f, Quat::from_axis_angle(Vec3::Y, -angle * 1.5)));
            t_clip_pos.push((f, Vec3::new(4.0, 0.0, -3.5 - f as f32 * 0.4)));
        }

        AfAnim {
            name: "sample_reload".into(),
            fps: 30.0,
            frame_count: 8,
            looped: false,
            delta: false,
            left_hand_grip_ik: false,
            streamable: false,
            anim_type: AfAnimType::Relative,
            tracks: vec![
                AfAnimBoneTrack {
                    bone_name: "j_gun".into(),
                    rotations: t_gun_rot,
                    translations: t_gun_pos,
                    scales: Vec::new(),
                    world_space: false,
                },
                AfAnimBoneTrack {
                    bone_name: "tag_clip".into(),
                    rotations: t_clip_rot,
                    translations: t_clip_pos,
                    scales: Vec::new(),
                    world_space: false,
                },
                AfAnimBoneTrack {
                    bone_name: "tag_static".into(),
                    rotations: Vec::new(),
                    translations: Vec::new(),
                    scales: Vec::new(),
                    world_space: false,
                },
            ],
            notetracks: vec![
                AfNotetrack {
                    frame: 2,
                    name: "clip_out".into(),
                },
                AfNotetrack {
                    frame: 6,
                    name: "clip_in".into(),
                },
            ],
        }
    }

    #[test]
    fn test_xmodel_export_fixture_and_roundtrip() {
        let path = fixtures_dir().join("models").join("synth_weapon.xmodel_export");
        let loaded = detect_and_load_mesh(&path).expect("load synth_weapon.xmodel_export");
        assert_eq!(loaded.skeleton.len(), 8);
        assert!(loaded.total_verts() >= 80);
        assert!(loaded.total_tris() > 0);
        assert_eq!(loaded.materials.len(), 2);
        assert!(loaded.validate().is_ok());

        // Round-trip through write_xmodel_export -> read_xmodel_export
        let exported = write_xmodel_export(&loaded);
        let reloaded = read_xmodel_export(&exported).expect("reload xmodel_export");
        assert_eq!(reloaded.skeleton.len(), loaded.skeleton.len());
        assert_eq!(reloaded.total_tris(), loaded.total_tris());
        assert_eq!(reloaded.materials.len(), loaded.materials.len());
        for (a, b) in loaded.skeleton.bones.iter().zip(reloaded.skeleton.bones.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.parent, b.parent);
            assert!(vec3_approx(a.global_pos, b.global_pos, 1e-4));
        }

        // Also test 160-bone humanoid & quadruped fixtures
        let hum = detect_and_load_mesh(
            &fixtures_dir()
                .join("models")
                .join("synth_humanoid_160bones.xmodel_export"),
        )
        .expect("load 160-bone humanoid");
        assert_eq!(hum.skeleton.len(), 160);
        assert!(hum.validate().is_ok());

        let quad = detect_and_load_mesh(
            &fixtures_dir()
                .join("models")
                .join("synth_quadruped.xmodel_export"),
        )
        .expect("load quadruped");
        assert!(quad.skeleton.len() > 10);
        assert!(quad.validate().is_ok());
    }

    #[test]
    fn test_xmodel_bin_compressed_and_raw_roundtrip() {
        let mesh = build_sample_skinned_mesh();

        for compress in [false, true] {
            let bytes = write_xmodel_bin(&mesh, compress).expect("write_xmodel_bin");
            if compress {
                assert!(bytes.starts_with(COD_LZ4_MAGIC));
            }
            let decoded = read_xmodel_bin(&bytes).expect("read_xmodel_bin");
            assert_eq!(decoded.skeleton.len(), mesh.skeleton.len());
            assert_eq!(decoded.total_tris(), mesh.total_tris());
            assert_eq!(decoded.materials.len(), mesh.materials.len());
            for (a, b) in mesh.skeleton.bones.iter().zip(decoded.skeleton.bones.iter()) {
                assert_eq!(a.name, b.name);
                assert_eq!(a.parent, b.parent);
                assert!(vec3_approx(a.global_pos, b.global_pos, 1e-4));
                let qa = Quat::from_mat3(&a.global_rot);
                let qb = Quat::from_mat3(&b.global_rot);
                assert!(quat_approx(qa, qb, 1e-3));
            }
        }
    }

    #[test]
    fn test_semodel_roundtrip_with_trailing_seblend() {
        let mesh = build_sample_skinned_mesh();
        let mut bytes = write_semodel(&mesh).expect("write_semodel");
        assert_eq!(&bytes[0..7], SEMODEL_MAGIC);
        // Append fake trailing SEBlend block that must be cleanly ignored.
        bytes.extend_from_slice(b"SEBlend\x01\x00\x00\x00extra_data");

        let decoded = read_semodel(&bytes).expect("read_semodel");
        assert_eq!(decoded.skeleton.len(), mesh.skeleton.len());
        assert_eq!(decoded.surfaces.len(), mesh.surfaces.len());
        assert_eq!(decoded.total_tris(), mesh.total_tris());
        assert_eq!(decoded.materials.len(), mesh.materials.len());
        assert_eq!(decoded.materials[0].name, "mtl_rifle");
        assert_eq!(decoded.materials[0].normal_map, "../textures/rifle_n.png");

        for (a, b) in mesh.skeleton.bones.iter().zip(decoded.skeleton.bones.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.parent, b.parent);
            assert!(vec3_approx(a.global_pos, b.global_pos, 1e-3));
            assert!(quat_approx(
                Quat::from_mat3(&a.global_rot),
                Quat::from_mat3(&b.global_rot),
                1e-4
            ));
        }
        for (va, vb) in mesh.surfaces[0]
            .vertices
            .iter()
            .zip(decoded.surfaces[0].vertices.iter())
        {
            assert!(vec3_approx(va.pos, vb.pos, 1e-3));
            assert_eq!(va.color, vb.color);
            assert_eq!(va.weights.len(), vb.weights.len());
        }
    }

    #[test]
    fn test_glb_and_gltf_roundtrip_sights_and_blender_suffix_strip() {
        let mesh = build_sample_skinned_mesh();
        let glb = write_glb(&mesh).expect("write_glb");
        let decoded = read_glb(&glb).expect("read_glb");

        // Hideable sight faces should be isolated into a second primitive surface.
        assert_eq!(decoded.surfaces.len(), 2);
        assert_eq!(decoded.total_tris(), mesh.total_tris());
        assert_eq!(decoded.skeleton.len(), mesh.skeleton.len());

        for (a, b) in mesh.skeleton.bones.iter().zip(decoded.skeleton.bones.iter()) {
            assert_eq!(a.name, b.name);
            assert_eq!(a.parent, b.parent);
            assert!(vec3_approx(a.global_pos, b.global_pos, 1e-3));
            assert!(quat_approx(
                Quat::from_mat3(&a.global_rot),
                Quat::from_mat3(&b.global_rot),
                1e-3
            ));
        }

        // Verify .gltf with embedded base64 data URI and Blender .001 bone suffix stripping.
        let json_len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
        let bin_off = 20 + json_len;
        let bin_len = u32::from_le_bytes([
            glb[bin_off],
            glb[bin_off + 1],
            glb[bin_off + 2],
            glb[bin_off + 3],
        ]) as usize;
        let bin_slice = &glb[bin_off + 8..bin_off + 8 + bin_len];
        let mut doc: serde_json::Value =
            serde_json::from_slice(&glb[20..20 + json_len]).expect("parse glb json");
        doc["nodes"][1]["name"] = serde_json::json!("tag_clip.001");
        let b64 = base64::engine::general_purpose::STANDARD.encode(bin_slice);
        doc["buffers"][0]["uri"] =
            serde_json::json!(format!("data:application/octet-stream;base64,{b64}"));

        let dir = std::env::temp_dir().join("af_formats_gltf_test");
        let _ = fs::create_dir_all(&dir);
        let gltf_path = dir.join("embedded_test.gltf");
        fs::write(&gltf_path, serde_json::to_vec(&doc).expect("ser")).expect("write gltf");

        let from_gltf = read_gltf(&gltf_path).expect("read_gltf");
        let _ = fs::remove_file(&gltf_path);
        assert_eq!(from_gltf.skeleton.bones[1].name, "tag_clip");
        assert_eq!(from_gltf.total_tris(), mesh.total_tris());
    }

    #[test]
    fn test_obj_fixture_and_roundtrip() {
        let path = fixtures_dir().join("models").join("synth_prop.obj");
        let loaded = detect_and_load_mesh(&path).expect("load synth_prop.obj");
        assert_eq!(loaded.surfaces.len(), 3);
        assert_eq!(loaded.materials.len(), 3);
        assert_eq!(loaded.materials[0].name, "atlas_mat_a");
        assert_eq!(loaded.materials[0].color_map, "../textures/atlas_mat_a.png");

        let opts = ObjOptions::default();
        let (obj_txt, mtl_txt) = write_obj(&loaded, Some("test.mtl"), &opts);
        let reloaded = read_obj(&obj_txt, Some(&mtl_txt), &opts).expect("reload obj");
        assert_eq!(reloaded.surfaces.len(), loaded.surfaces.len());
        assert_eq!(reloaded.total_tris(), loaded.total_tris());
        assert_eq!(reloaded.materials.len(), loaded.materials.len());

        // Test Y-up conversion roundtrip as well
        let yup_opts = ObjOptions {
            convert_yup_to_cod_zup: true,
        };
        let (obj_yup, mtl_yup) = write_obj(&loaded, Some("test.mtl"), &yup_opts);
        let reloaded_yup = read_obj(&obj_yup, Some(&mtl_yup), &yup_opts).expect("reload yup obj");
        assert_eq!(reloaded_yup.total_tris(), loaded.total_tris());
        assert!(vec3_approx(
            reloaded_yup.compute_aabb().min,
            loaded.compute_aabb().min,
            1e-4
        ));
    }

    #[test]
    fn test_xanim_export_fixture_and_xanim_bin_roundtrip() {
        let path = fixtures_dir()
            .join("anims")
            .join("synth_weapon_reload.xanim_export");
        let loaded = detect_and_load_anim(&path).expect("load synth_weapon_reload.xanim_export");
        assert_eq!(loaded.tracks.len(), 8);
        assert_eq!(loaded.frame_count, 16);
        assert_eq!(loaded.fps, 30.0);
        assert_eq!(loaded.notetracks.len(), 2);
        assert_eq!(loaded.notetracks[0].name, "clip_out");
        assert_eq!(loaded.notetracks[0].frame, 4);
        assert_eq!(loaded.notetracks[1].name, "clip_in");
        assert_eq!(loaded.notetracks[1].frame, 11);

        // ASCII roundtrip
        let ascii = write_xanim_export(&loaded);
        let reloaded_ascii = read_xanim_export(&ascii).expect("reload xanim_export");
        assert_eq!(reloaded_ascii.tracks.len(), loaded.tracks.len());
        assert_eq!(reloaded_ascii.frame_count, loaded.frame_count);
        assert_eq!(reloaded_ascii.notetracks, loaded.notetracks);

        // T4 dense ASCII helper
        let t4_ascii = write_t4_xanim_export(&loaded);
        let reloaded_t4 = read_xanim_export(&t4_ascii).expect("reload t4 xanim_export");
        assert_eq!(reloaded_t4.frame_count, 16);

        // Binary *LZ4* xanim_bin roundtrip
        let bin = write_xanim_bin(&loaded, true).expect("write_xanim_bin");
        assert!(bin.starts_with(COD_LZ4_MAGIC));
        let reloaded_bin = read_xanim_bin(&bin).expect("read_xanim_bin");
        assert_eq!(reloaded_bin.tracks.len(), loaded.tracks.len());
        assert_eq!(reloaded_bin.frame_count, loaded.frame_count);
        assert_eq!(reloaded_bin.notetracks, loaded.notetracks);
        for (ta, tb) in loaded.tracks.iter().zip(reloaded_bin.tracks.iter()) {
            assert_eq!(ta.bone_name, tb.bone_name);
            assert_eq!(ta.translations.len(), tb.translations.len());
            assert!(vec3_approx(
                ta.translations[3].1,
                tb.translations[3].1,
                1e-4
            ));
            assert!(quat_approx(ta.rotations[3].1, tb.rotations[3].1, 1e-3));
        }
    }

    #[test]
    fn test_seanim_roundtrip() {
        let anim = build_sample_anim();
        let bytes = write_seanim(&anim).expect("write_seanim");
        assert_eq!(&bytes[0..6], SEANIM_MAGIC);

        let decoded = read_seanim(&bytes).expect("read_seanim");
        assert_eq!(decoded.fps, anim.fps);
        assert_eq!(decoded.frame_count, anim.frame_count);
        assert_eq!(decoded.anim_type, anim.anim_type);
        assert_eq!(decoded.tracks.len(), anim.tracks.len());
        assert_eq!(decoded.notetracks, anim.notetracks);
        for (a, b) in anim.tracks.iter().zip(decoded.tracks.iter()) {
            assert_eq!(a.bone_name, b.bone_name);
            assert_eq!(a.translations.len(), b.translations.len());
            for (ka, kb) in a.translations.iter().zip(b.translations.iter()) {
                assert_eq!(ka.0, kb.0);
                assert!(vec3_approx(ka.1, kb.1, 1e-3));
            }
            for (qa, qb) in a.rotations.iter().zip(b.rotations.iter()) {
                assert_eq!(qa.0, qb.0);
                assert!(quat_approx(qa.1, qb.1, 1e-4));
            }
        }
    }

    #[test]
    fn test_compiled_xanim_t4_v17_and_t5_v19_roundtrip() {
        let anim = build_sample_anim();

        for target in [TargetGame::T4, TargetGame::T5] {
            let bytes = write_compiled_xanim(&anim, target).expect("write_compiled_xanim");
            let ver = u16::from_le_bytes([bytes[0], bytes[1]]);
            assert_eq!(ver, if target == TargetGame::T4 { 17 } else { 19 });

            // Verify critical OAT invariant: halfQuat bit is set for bone 2 ("tag_static", NO_QUAT).
            let bone_count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
            assert_eq!(bone_count, 3);
            let bm_sz = bone_count.div_ceil(8);
            let half_bits = &bytes[10 + bm_sz..10 + 2 * bm_sz];
            assert_ne!(half_bits[0] & (1 << 2), 0, "NO_QUAT bone must have halfQuat=1");

            let (decoded, decoded_target) =
                read_compiled_xanim(&bytes).expect("read_compiled_xanim");
            assert_eq!(decoded_target, target);
            assert_eq!(decoded.fps, anim.fps);
            assert_eq!(decoded.frame_count, anim.frame_count);
            assert_eq!(decoded.tracks.len(), anim.tracks.len());
            assert_eq!(decoded.notetracks, anim.notetracks);

            // Check animated tracks precision
            for ti in 0..2 {
                let src_t = &anim.tracks[ti];
                let dst_t = &decoded.tracks[ti];
                assert_eq!(src_t.bone_name, dst_t.bone_name);
                assert_eq!(src_t.rotations.len(), dst_t.rotations.len());
                assert_eq!(src_t.translations.len(), dst_t.translations.len());
                for (a, b) in src_t.rotations.iter().zip(dst_t.rotations.iter()) {
                    assert_eq!(a.0, b.0);
                    assert!(quat_approx(a.1, b.1, 1e-3));
                }
                for (a, b) in src_t.translations.iter().zip(dst_t.translations.iter()) {
                    assert_eq!(a.0, b.0);
                    assert!(vec3_approx(a.1, b.1, 1e-3));
                }
            }
            // Static bone remains empty (NO_QUAT / NO_TRANS)
            assert!(decoded.tracks[2].rotations.is_empty());
            assert!(decoded.tracks[2].translations.is_empty());
        }

        // Also test looped + streamable + left_hand_grip_ik flags on T5 v19
        let mut looped_anim = anim;
        looped_anim.looped = true;
        looped_anim.streamable = true;
        looped_anim.left_hand_grip_ik = true;
        let bytes = write_compiled_xanim(&looped_anim, TargetGame::T5).expect("write v19 flags");
        let (decoded, tgt) = read_compiled_xanim(&bytes).expect("read v19 flags");
        assert_eq!(tgt, TargetGame::T5);
        assert!(decoded.looped);
        assert!(decoded.streamable);
        assert!(decoded.left_hand_grip_ik);
    }

    #[test]
    fn test_gdt_fixture_two_pass_and_roundtrip() {
        let path = fixtures_dir().join("gdt").join("synth_weapon.gdt");
        let text = fs::read_to_string(&path).expect("read synth_weapon.gdt");
        let db = parse_gdt(&text).expect("parse synth_weapon.gdt");

        assert_eq!(db.images.len(), 4);
        assert_eq!(db.materials.len(), 2);
        assert_eq!(db.weapons.len(), 1);

        let body_mat = db.materials.get("mtl_synth_body").expect("mtl_synth_body");
        assert_eq!(body_mat.resolved_color_image, "../textures/synth_albedo.png");
        assert_eq!(
            body_mat.resolved_normal_image,
            "../textures/synth_normal_dx.png"
        );
        assert_eq!(
            body_mat.resolved_spec_image,
            "../textures/synth_roughness.png"
        );

        // Placeholder rejection on $white
        let optic_mat = db
            .materials
            .get("mtl_synth_optic")
            .expect("mtl_synth_optic");
        assert!(optic_mat.color_map.is_empty());
        assert!(optic_mat.resolved_color_image.is_empty());
        assert!(is_placeholder_image("$white"));
        assert!(is_placeholder_image("$black"));
        assert!(is_placeholder_image("tv_lookup"));
        assert!(!is_placeholder_image("synth_albedo"));

        let wpn = db.weapons.get("synth_rifle_zm").expect("synth_rifle_zm");
        assert_eq!(wpn.gun_model, "synth_weapon");
        assert_eq!(wpn.hide_tags, vec!["tag_clip1", "tag_sights_off"]);

        // Write -> re-parse roundtrip
        let written = write_gdt(&db);
        let reparsed = parse_gdt(&written).expect("reparse gdt");
        assert_eq!(reparsed.images.len(), db.images.len());
        assert_eq!(reparsed.materials.len(), db.materials.len());
        assert_eq!(reparsed.weapons.len(), db.weapons.len());
    }

    #[test]
    fn test_malformed_truncated_and_oversized_inputs_never_panic() {
        let bad_payloads: &[&[u8]] = &[
            b"",
            b"\x00\x01\x02\x03",
            b"*LZ4*\xFF\xFF\xFF\xFF\x00",
            b"SEModel\x01\x00\x14\x00\x07\x03\x0F\xFF\xFF\xFF\x7F\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
            b"SEAnim\x01\x00\x1C\x00\x00\x00\xFF\x00\x00\x00\x00\x00\xF0\x41\xFF\xFF\xFF\x7F\xFF\xFF\xFF\x7F\x00\x00\x00\x00\x00\x00\x00\x00",
            b"glTF\x02\x00\x00\x00\xFF\xFF\xFF\x7F\x00\x00\x00\x00JSON",
            b"\x13\x00\x10\x00\xFF\xFF\x01\x01\x1E\x00",
        ];

        for payload in bad_payloads {
            assert!(read_xmodel_bin(payload).is_err());
            assert!(read_semodel(payload).is_err());
            assert!(read_glb(payload).is_err());
            assert!(read_xanim_bin(payload).is_err());
            assert!(read_seanim(payload).is_err());
            assert!(read_compiled_xanim(payload).is_err());
        }

        assert!(read_xmodel_export("not a model").is_err());
        assert!(read_xanim_export("not an anim").is_err());
        assert!(read_xmodel_export("MODEL\nNUMBONES 999999999\n").is_err());
        assert!(read_xanim_export("ANIMATION\nNUMFRAMES 999999999\n").is_err());
        assert!(parse_gdt("}}}").is_err());

        // FBX bridge gracefully errors on missing tools/files
        let missing = Path::new("nonexistent_blender_exe_12345");
        assert!(import_fbx_via_blender(missing, missing, missing, &std::env::temp_dir()).is_err());
    }

    #[test]
    fn test_glb_primitive_chunking_and_u16_compiled_xanim_sparse_indices() {
        // 1. Test GLB primitive chunking at small vertex limit.
        let mut verts = Vec::new();
        let mut tris = Vec::new();
        for i in 0..12u32 {
            let x = (i as f32) * 1.5;
            verts.push(AfVertex {
                pos: Vec3::new(x, 0.0, 0.0),
                normal: Vec3::Z,
                uv: Vec2::new(0.0, 0.0),
                weights: vec![BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                }],
                ..Default::default()
            });
            verts.push(AfVertex {
                pos: Vec3::new(x + 1.0, 0.0, 0.0),
                normal: Vec3::Z,
                uv: Vec2::new(1.0, 0.0),
                weights: vec![BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                }],
                ..Default::default()
            });
            verts.push(AfVertex {
                pos: Vec3::new(x + 0.5, 1.0, 0.0),
                normal: Vec3::Z,
                uv: Vec2::new(0.5, 1.0),
                weights: vec![BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                }],
                ..Default::default()
            });
            let base = i * 3;
            tris.push([base, base + 1, base + 2]);
        }
        let mesh = AfMesh {
            name: "chunked".into(),
            skeleton: AfSkeleton::new(vec![AfBone::default()]),
            surfaces: vec![AfSurface {
                name: "s0".into(),
                material_index: 0,
                vertices: verts,
                triangles: tris,
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef {
                name: "m0".into(),
                ..Default::default()
            }],
            lod_distance: 0.0,
        };
        let opts = GltfWriteOptions {
            max_verts_per_primitive: 9,
            ..Default::default()
        };
        let glb = write_glb_with_options(&mesh, &opts).expect("write chunked glb");
        let decoded = read_glb(&glb).expect("read chunked glb");
        assert_eq!(decoded.surfaces.len(), 4);
        assert_eq!(decoded.total_tris(), 12);

        // 2. Test compiled xanim with >256 frames (u16 sparse indices) and <256 frames (u8 sparse indices).
        for total_frames in [20u32, 320u32] {
            let anim = AfAnim {
                name: "sparse_test".into(),
                fps: 30.0,
                frame_count: total_frames,
                looped: false,
                delta: false,
                left_hand_grip_ik: false,
                streamable: false,
                anim_type: AfAnimType::Relative,
                tracks: vec![AfAnimBoneTrack {
                    bone_name: "j_gun".into(),
                    rotations: vec![
                        (0, Quat::IDENTITY),
                        (total_frames / 2, Quat::from_axis_angle(Vec3::Z, 0.7)),
                        (total_frames - 1, Quat::from_axis_angle(Vec3::Z, 1.2)),
                    ],
                    translations: vec![
                        (0, Vec3::new(0.0, 0.0, 0.0)),
                        (total_frames / 2, Vec3::new(2.0, -1.0, 3.5)),
                        (total_frames - 1, Vec3::new(4.0, -2.0, 7.0)),
                    ],
                    scales: Vec::new(),
                    world_space: false,
                }],
                notetracks: vec![AfNotetrack {
                    frame: total_frames / 2,
                    name: "mid".into(),
                }],
            };

            let bin = write_compiled_xanim(&anim, TargetGame::T5).expect("write sparse v19");
            let (dec, tgt) = read_compiled_xanim(&bin).expect("read sparse v19");
            assert_eq!(tgt, TargetGame::T5);
            assert_eq!(dec.frame_count, total_frames);
            assert_eq!(dec.tracks[0].rotations.len(), 3);
            assert_eq!(dec.tracks[0].translations.len(), 3);
            assert_eq!(dec.tracks[0].rotations[1].0, total_frames / 2);
            assert!(quat_approx(
                dec.tracks[0].rotations[1].1,
                anim.tracks[0].rotations[1].1,
                1e-3
            ));
            assert!(vec3_approx(
                dec.tracks[0].translations[1].1,
                anim.tracks[0].translations[1].1,
                1e-3
            ));
            assert_eq!(dec.notetracks, anim.notetracks);
        }

        // 3. Test SEModel and SEAnim variable width transitions (>255 verts / >255 frames).
        let mut big_verts = Vec::with_capacity(300);
        for i in 0..300u32 {
            big_verts.push(AfVertex {
                pos: Vec3::new(i as f32 * 0.1, 0.0, 0.0),
                normal: Vec3::Z,
                uv: Vec2::ZERO,
                ..Default::default()
            });
        }
        let big_mesh = AfMesh {
            name: "big".into(),
            skeleton: AfSkeleton::new(vec![AfBone::default()]),
            surfaces: vec![AfSurface {
                name: "s".into(),
                material_index: 0,
                vertices: big_verts,
                triangles: vec![[0, 150, 299]],
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef {
                name: "m".into(),
                ..Default::default()
            }],
            lod_distance: 0.0,
        };
        let sem = write_semodel(&big_mesh).expect("write u16 semodel");
        let dec_sem = read_semodel(&sem).expect("read u16 semodel");
        assert_eq!(dec_sem.surfaces[0].triangles[0], [0, 150, 299]);

        let long_anim = AfAnim {
            name: "long".into(),
            fps: 60.0,
            frame_count: 400,
            anim_type: AfAnimType::Absolute,
            tracks: vec![AfAnimBoneTrack {
                bone_name: "tag_origin".into(),
                rotations: vec![(0, Quat::IDENTITY), (350, Quat::from_axis_angle(Vec3::X, 0.5))],
                translations: vec![(0, Vec3::ZERO), (350, Vec3::new(10.0, 5.0, -2.0))],
                scales: Vec::new(),
                world_space: false,
            }],
            ..Default::default()
        };
        let sea = write_seanim(&long_anim).expect("write u16 seanim");
        let dec_sea = read_seanim(&sea).expect("read u16 seanim");
        assert_eq!(dec_sea.tracks[0].rotations[1].0, 350);
        assert!(vec3_approx(
            dec_sea.tracks[0].translations[1].1,
            Vec3::new(10.0, 5.0, -2.0),
            1e-3
        ));
    }
}
