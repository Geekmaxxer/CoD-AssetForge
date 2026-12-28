pub mod cache;
pub mod config;
pub mod error;
pub mod ir;
pub mod lz4;
pub mod math;
pub mod parallel;

pub use cache::{hash_bytes, hash_file, AfCache, CacheKey, CacheKeyBuilder, CacheStats};
pub use config::{AssetForgeConfig, ToolOverrides, ToolRegistry, ToolSource, ToolStatus};
pub use error::{AfDiagnostic, AfError, AfResult, DiagnosticLedger, Severity};
pub use ir::{
    AfAnim, AfAnimBoneTrack, AfAnimType, AfAudioFormat, AfAudioSpec, AfBone, AfIwiFlags, AfLod,
    AfMaterial, AfMaterialClass, AfMaterialRef, AfMesh, AfNotetrack, AfPackManifest, AfPbrInputs,
    AfPixelFormat, AfSkeleton, AfSoundAlias, AfSurface, AfTexture, AfVertex, AfWeaponDef,
    BoneWeight, BudgetProfile, PoolCounts, RigProfile, TargetGame, MAX_COD_BONES,
    MAX_COD_WEIGHTS_PER_VERTEX,
};
pub use lz4::{
    compress_cod_lz4, compress_lz4_block, decompress_cod_lz4, decompress_lz4_block, COD_LZ4_MAGIC,
    MAX_LZ4_DECOMPRESSED_BYTES,
};
pub use math::{
    compute_fk_transforms, compute_local_transforms, flip_winding, lhc_to_rhc, lhc_to_rhc_mat3,
    rhc_to_lhc, rhc_to_lhc_mat3, rodrigues_mat3, topological_bone_order, Aabb, FkTransform, Mat3,
    Mat4, Quat, Vec2, Vec3, Vec4, CM_TO_INCH, INCH_TO_CM, INCH_TO_M, LHC_TO_RHC_BASIS, M_TO_INCH,
    RX180,
};
pub use parallel::{build_thread_pool, configure_thread_pool, par_map_with_progress, ProgressEvent};

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    fn vec3_approx_eq(a: Vec3, b: Vec3, eps: f32) -> bool {
        approx_eq(a.x, b.x, eps) && approx_eq(a.y, b.y, eps) && approx_eq(a.z, b.z, eps)
    }

    fn mat3_approx_eq(a: &Mat3, b: &Mat3, eps: f32) -> bool {
        vec3_approx_eq(a.cols[0], b.cols[0], eps)
            && vec3_approx_eq(a.cols[1], b.cols[1], eps)
            && vec3_approx_eq(a.cols[2], b.cols[2], eps)
    }

    #[test]
    fn test_lhc_rhc_roundtrip_and_winding() {
        let samples = [
            Vec3::new(1.25, -4.5, 9.75),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.0, 0.0, 1.0),
            Vec3::new(-12.0, 3.5, -7.25),
        ];
        for v in samples {
            let rhc = lhc_to_rhc(v);
            assert_eq!(rhc, Vec3::new(v.x, v.z, -v.y));
            let back = rhc_to_lhc(rhc);
            assert!(vec3_approx_eq(v, back, 1e-6));
        }

        assert_eq!(flip_winding([10, 20, 30]), [30, 20, 10]);
        assert_eq!(flip_winding(flip_winding([1, 2, 3])), [1, 2, 3]);
        assert!(approx_eq(CM_TO_INCH * 2.54, 1.0, 1e-6));
        assert!(approx_eq(M_TO_INCH * 0.0254, 1.0, 1e-6));
    }

    #[test]
    fn test_mat3_quat_rodrigues_and_orthonormalize() {
        let axes = [
            (Vec3::X, 90.0),
            (Vec3::Y, -45.0),
            (Vec3::Z, 180.0),
            (Vec3::new(1.0, 2.0, -3.0), 137.5),
            (Vec3::new(-0.5, 0.7, 0.2), -179.9),
        ];

        for (axis, deg) in axes {
            let r = rodrigues_mat3(axis, deg);
            assert!(approx_eq(r.det(), 1.0, 1e-5));
            let rt_r = r.transpose().mul_mat3(&r);
            assert!(mat3_approx_eq(&rt_r, &Mat3::IDENTITY, 1e-5));

            let q = Quat::from_mat3(&r);
            assert!(approx_eq(q.length(), 1.0, 1e-5));
            let r2 = q.to_mat3();
            assert!(mat3_approx_eq(&r, &r2, 1e-5));

            let v = Vec3::new(3.0, -2.0, 5.0);
            assert!(vec3_approx_eq(r.mul_vec3(v), q.rotate_vec3(v), 1e-4));
        }

        // RX180 must match 180-degree rotation around +X.
        let rx180_rod = rodrigues_mat3(Vec3::X, 180.0);
        assert!(mat3_approx_eq(&RX180, &rx180_rod, 1e-5));

        // Perturbed matrix with skew and scale must orthonormalize to det == +1.
        let skewed = Mat3::from_axes(
            Vec3::new(2.1, 0.15, -0.05),
            Vec3::new(-0.1, 1.8, 0.2),
            Vec3::new(0.08, -0.12, 0.9),
        );
        let ortho = skewed.orthonormalize();
        assert!(approx_eq(ortho.det(), 1.0, 1e-5));
        assert!(mat3_approx_eq(
            &ortho.transpose().mul_mat3(&ortho),
            &Mat3::IDENTITY,
            1e-5
        ));

        // Reflection matrix (det = -1) must be projected to proper SO(3) rotation (det = +1).
        let reflected = Mat3::from_diag(1.0, 1.0, -1.0);
        let fixed = reflected.orthonormalize();
        assert!(approx_eq(fixed.det(), 1.0, 1e-5));

        // Degenerate zero/NaN matrices must never panic and fall back to IDENTITY.
        assert_eq!(Mat3::ZERO.orthonormalize(), Mat3::IDENTITY);
        let nan_mat = Mat3::from_diag(f32::NAN, 1.0, 1.0);
        assert_eq!(nan_mat.orthonormalize(), Mat3::IDENTITY);
    }

    #[test]
    fn test_quat_slerp_and_mat4_inverse() {
        let q0 = Quat::IDENTITY;
        let q1 = Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_2);
        let mid = q0.slerp(q1, 0.5);
        let expected = Quat::from_axis_angle(Vec3::Z, std::f32::consts::FRAC_PI_4);
        assert!(approx_eq(mid.dot(expected).abs(), 1.0, 1e-5));

        let m = Mat4::from_rot_trans(
            rodrigues_mat3(Vec3::new(1.0, 1.0, 0.0), 60.0),
            Vec3::new(10.0, -4.0, 2.5),
        );
        let inv_rigid = m.inverse_rigid();
        let inv_gen = m.inverse().expect("rigid matrix must be invertible");
        let prod = m.mul_mat4(&inv_rigid);
        for i in 0..16 {
            assert!(approx_eq(
                prod.to_cols_array()[i],
                Mat4::IDENTITY.to_cols_array()[i],
                1e-4
            ));
            assert!(approx_eq(
                inv_rigid.to_cols_array()[i],
                inv_gen.to_cols_array()[i],
                1e-4
            ));
        }
    }

    #[test]
    fn test_fk_transforms_and_skeleton_validation() {
        // Out-of-order skeleton (child at index 0, parent at index 2) must resolve cleanly.
        let skel = AfSkeleton::new(vec![
            AfBone {
                name: "j_elbow_le".into(),
                parent: 2,
                global_pos: Vec3::new(12.0, 10.0, 50.0),
                global_rot: rodrigues_mat3(Vec3::Z, 90.0),
                scale: Vec3::ONE,
            },
            AfBone {
                name: "tag_origin".into(),
                parent: -1,
                global_pos: Vec3::ZERO,
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
            AfBone {
                name: "j_shoulder_le".into(),
                parent: 1,
                global_pos: Vec3::new(0.0, 10.0, 50.0),
                global_rot: Mat3::IDENTITY,
                scale: Vec3::ONE,
            },
        ]);

        assert!(skel.validate_hierarchy().is_ok());
        assert_eq!(skel.bone_index("J_SHOULDER_LE"), Some(2));
        let order = skel.topological_order().expect("valid hierarchy");
        assert_eq!(order, vec![1, 2, 0]);

        let locals = skel.local_transforms().expect("local transforms");
        let parents: Vec<i32> = skel.bones.iter().map(|b| b.parent).collect();
        let local_pos: Vec<Vec3> = locals.iter().map(|t| t.pos).collect();
        let local_rot: Vec<Mat3> = locals.iter().map(|t| t.rot).collect();
        let globals = compute_fk_transforms(&parents, &local_pos, &local_rot).expect("fk");

        for (i, bone) in skel.bones.iter().enumerate() {
            assert!(vec3_approx_eq(globals[i].pos, bone.global_pos, 1e-4));
            assert!(mat3_approx_eq(&globals[i].rot, &bone.global_rot, 1e-4));
        }

        // Cycle detection (0 -> 1 -> 0).
        let cyclic = AfSkeleton::new(vec![
            AfBone {
                name: "a".into(),
                parent: 1,
                ..Default::default()
            },
            AfBone {
                name: "b".into(),
                parent: 0,
                ..Default::default()
            },
        ]);
        assert!(cyclic.topological_order().is_err());
        assert!(cyclic.validate_hierarchy().is_err());

        // Self-parent rejection.
        let self_parent = AfSkeleton::new(vec![AfBone {
            name: "self".into(),
            parent: 0,
            ..Default::default()
        }]);
        assert!(self_parent.validate_hierarchy().is_err());

        // Out-of-range parent rejection.
        let bad_parent = AfSkeleton::new(vec![AfBone {
            name: "oob".into(),
            parent: 99,
            ..Default::default()
        }]);
        assert!(bad_parent.validate_hierarchy().is_err());
    }

    #[test]
    fn test_lz4_roundtrip_and_corrupt_input_rejection() {
        let mut payloads: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"hi".to_vec(),
            b"short literal".to_vec(),
            vec![0xAA; 4096],
            b"ABCDEFGH".repeat(512),
        ];

        // Mixed structured + pseudo-random payload (simulating XModel binary streams).
        let mut mixed = Vec::with_capacity(65536);
        let mut state: u32 = 0x1234_5678;
        for i in 0..16384 {
            if i % 5 == 0 {
                mixed.extend_from_slice(b"BONE");
            } else {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                mixed.extend_from_slice(&state.to_le_bytes());
            }
        }
        payloads.push(mixed);

        for data in payloads {
            let block = compress_lz4_block(&data);
            let dec_block = decompress_lz4_block(&block, data.len()).expect("block decode");
            assert_eq!(dec_block, data);

            let cod = compress_cod_lz4(&data);
            assert!(cod.starts_with(COD_LZ4_MAGIC));
            let dec_cod = decompress_cod_lz4(&cod).expect("cod container decode");
            assert_eq!(dec_cod, data);
        }

        // Plain data without *LZ4* magic passes through unchanged.
        let plain = b"MODEL\nVERSION 6\n";
        assert_eq!(decompress_cod_lz4(plain).expect("passthrough"), plain);

        // Corrupt inputs must return Err, never panic.
        assert!(decompress_cod_lz4(b"*LZ4*\x01\x02").is_err()); // truncated header
        // Oversized declared size (> 512 MiB).
        let mut bomb = Vec::from(COD_LZ4_MAGIC.as_slice());
        bomb.extend_from_slice(&u32::MAX.to_le_bytes());
        bomb.push(0x00);
        assert!(decompress_cod_lz4(&bomb).is_err());

        // Zero match offset.
        assert!(decompress_lz4_block(&[0x10, b'A', 0x00, 0x00], 10).is_err());
        // Match offset larger than output buffer.
        assert!(decompress_lz4_block(&[0x10, b'A', 0x05, 0x00], 10).is_err());
        // Literal overrun past end of slice.
        assert!(decompress_lz4_block(&[0x50, b'A', b'B'], 5).is_err());
        // Truncated literal extension.
        assert!(decompress_lz4_block(&[0xF0, 0xFF, 0xFF], 1024).is_err());
    }

    #[test]
    fn test_sha256_cache_hit_miss_and_json_roundtrip() {
        let dir = tempdir().expect("tempdir");
        let cache = AfCache::new(dir.path().join("cache")).expect("cache init");

        let key = CacheKey::new("materials")
            .with_str("weapon_ak47")
            .with_bytes(b"albedo_v1")
            .finish();

        assert_eq!(cache.get_bytes(&key).expect("miss"), None);
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().hits, 0);

        let payload = b"baked-iwi-payload-bytes";
        cache.put_bytes(&key, payload).expect("put");
        assert_eq!(cache.stats().writes, 1);

        let fetched = cache.get_bytes(&key).expect("hit");
        assert_eq!(fetched.as_deref(), Some(payload.as_slice()));
        assert_eq!(cache.stats().hits, 1);

        // JSON round-trip + overwrite safety on Windows.
        let mat_ref = AfMaterialRef {
            name: "mtl_test".into(),
            mat_type: "lit".into(),
            color_map: "test_c".into(),
            ..Default::default()
        };
        cache.put_json(&key, &mat_ref).expect("put json");
        cache.put_json(&key, &mat_ref).expect("overwrite json");
        let decoded: Option<AfMaterialRef> = cache.get_json(&key).expect("get json");
        assert_eq!(decoded, Some(mat_ref));

        // File hashing matches bytes hashing.
        let sample_file = dir.path().join("sample.bin");
        fs::write(&sample_file, b"deterministic-file-content").expect("write");
        assert_eq!(
            hash_file(&sample_file).expect("hash_file"),
            hash_bytes(b"deterministic-file-content")
        );
    }

    #[test]
    fn test_parallel_map_with_progress_preserves_order() {
        let items: Vec<u32> = (0..64).collect();
        let events = AtomicUsize::new(0);
        let results = par_map_with_progress(
            &items,
            |v| format!("item_{v}"),
            |&v| Ok(v * v),
            |ev| {
                assert_eq!(ev.total, 64);
                assert!(!ev.failed);
                events.fetch_add(1, Ordering::Relaxed);
            },
        );
        assert_eq!(events.load(Ordering::Relaxed), 64);
        assert_eq!(results.len(), 64);
        for (i, r) in results.into_iter().enumerate() {
            assert_eq!(r.expect("ok"), (i as u32) * (i as u32));
        }
    }

    #[test]
    fn test_portable_config_and_tool_discovery_overrides() {
        let dir = tempdir().expect("tempdir");
        let fake_oat = dir.path().join("oat");
        fs::create_dir_all(&fake_oat).expect("mkdir");
        let linker_path = fake_oat.join(if cfg!(windows) { "Linker.exe" } else { "Linker" });
        let unlinker_path = fake_oat.join(if cfg!(windows) {
            "Unlinker.exe"
        } else {
            "Unlinker"
        });
        let blender_path = dir
            .path()
            .join(if cfg!(windows) { "blender.exe" } else { "blender" });
        fs::write(&linker_path, b"stub").expect("write linker");
        fs::write(&unlinker_path, b"stub").expect("write unlinker");
        fs::write(&blender_path, b"stub").expect("write blender");

        let cfg = AssetForgeConfig {
            oat_root: Some(fake_oat.clone()),
            blender_exe: Some(blender_path.clone()),
            default_target: TargetGame::T4,
            ..Default::default()
        };
        let cfg_file = dir.path().join("assetforge.toml");
        cfg.save_to_file(&cfg_file).expect("save toml");
        let loaded = AssetForgeConfig::load_from_file(&cfg_file).expect("load toml");
        assert_eq!(loaded, cfg);

        let overrides = ToolOverrides {
            oat_root: Some(fake_oat),
            blender: Some(blender_path.clone()),
            ..Default::default()
        };
        let reg = ToolRegistry::discover_with_overrides(&loaded, &overrides);
        assert!(reg.linker.found);
        assert_eq!(reg.linker.source, ToolSource::Override);
        assert_eq!(reg.require_linker().expect("linker"), linker_path.as_path());
        assert!(reg.unlinker.found);
        assert_eq!(
            reg.require_unlinker().expect("unlinker"),
            unlinker_path.as_path()
        );
        assert_eq!(
            reg.require_blender().expect("blender"),
            blender_path.as_path()
        );
    }

    #[test]
    fn test_vertex_weight_normalization_and_mesh_aabb() {
        let mut v = AfVertex {
            pos: Vec3::new(1.0, 2.0, 3.0),
            normal: Vec3::Z,
            uv: Vec2::new(0.5, 0.5),
            uv2: None,
            color: [255, 255, 255, 255],
            weights: vec![
                BoneWeight {
                    bone_index: 1,
                    weight: 0.2,
                },
                BoneWeight {
                    bone_index: 1,
                    weight: 0.3,
                },
                BoneWeight {
                    bone_index: 2,
                    weight: 0.4,
                },
                BoneWeight {
                    bone_index: 3,
                    weight: 0.1,
                },
                BoneWeight {
                    bone_index: 4,
                    weight: 0.05,
                },
                BoneWeight {
                    bone_index: 5,
                    weight: 0.02,
                },
                BoneWeight {
                    bone_index: 6,
                    weight: f32::NAN,
                },
            ],
        };
        v.normalize_weights(MAX_COD_WEIGHTS_PER_VERTEX);
        assert_eq!(v.weights.len(), 4);
        assert_eq!(v.weights[0].bone_index, 1);
        let sum: f32 = v.weights.iter().map(|w| w.weight).sum();
        assert!(approx_eq(sum, 1.0, 1e-5));

        let mesh = AfMesh {
            name: "test_mesh".into(),
            skeleton: AfSkeleton::new(vec![AfBone::default()]),
            surfaces: vec![AfSurface {
                name: "s0".into(),
                material_index: 0,
                vertices: vec![
                    AfVertex {
                        pos: Vec3::new(-2.0, 0.0, 1.0),
                        ..Default::default()
                    },
                    AfVertex {
                        pos: Vec3::new(4.0, 6.0, 5.0),
                        ..Default::default()
                    },
                    AfVertex {
                        pos: Vec3::new(0.0, 2.0, 3.0),
                        ..Default::default()
                    },
                ],
                triangles: vec![[0, 1, 2]],
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef::default()],
            lod_distance: 0.0,
        };
        assert_eq!(mesh.total_verts(), 3);
        assert_eq!(mesh.total_tris(), 1);
        assert_eq!(mesh.max_bone_count(), 1);
        assert!(mesh.validate().is_ok());
        let aabb = mesh.compute_aabb();
        assert_eq!(aabb.min, Vec3::new(-2.0, 0.0, 1.0));
        assert_eq!(aabb.max, Vec3::new(4.0, 6.0, 5.0));
        assert_eq!(aabb.center(), Vec3::new(1.0, 3.0, 3.0));
        assert!(aabb.radius() > 0.0);
    }

    #[test]
    fn test_iwi_format_ids_and_flags() {
        let formats = [
            (AfPixelFormat::Bgra8, 0x01),
            (AfPixelFormat::Bgr8, 0x02),
            (AfPixelFormat::La8, 0x03),
            (AfPixelFormat::L8, 0x04),
            (AfPixelFormat::A8, 0x05),
            (AfPixelFormat::Dxt1, 0x0B),
            (AfPixelFormat::Dxt3, 0x0C),
            (AfPixelFormat::Dxt5, 0x0D),
            (AfPixelFormat::Bc5, 0x0E),
            (AfPixelFormat::Rgba16F, 0x13),
        ];
        for (fmt, id) in formats {
            assert_eq!(fmt.iwi_format_id(), id);
            assert_eq!(AfPixelFormat::from_iwi_format_id(id), Some(fmt));
        }
        assert_eq!(AfPixelFormat::Dxt1.mip_byte_size(4, 4), 8);
        assert_eq!(AfPixelFormat::Dxt1.mip_byte_size(1, 1), 8);
        assert_eq!(AfPixelFormat::Dxt5.mip_byte_size(8, 8), 64);
        assert_eq!(AfPixelFormat::Bc5.mip_byte_size(16, 16), 256);

        let mut flags = AfIwiFlags::empty();
        flags.insert(AfIwiFlags::NOPICMIP);
        flags.insert(AfIwiFlags::CLAMP_U | AfIwiFlags::CLAMP_V);
        assert!(flags.contains(AfIwiFlags::NOPICMIP));
        assert!(flags.contains(AfIwiFlags::CLAMP_U));
        assert!(!flags.contains(AfIwiFlags::CUBEMAP));
        flags.remove(AfIwiFlags::NOPICMIP);
        assert!(!flags.contains(AfIwiFlags::NOPICMIP));
    }

    #[test]
    fn test_diagnostic_ledger() {
        let mut ledger = DiagnosticLedger::new();
        assert!(ledger.is_empty());
        ledger.info("AF001", "started");
        ledger.warn("AF100", "high polycount");
        assert!(!ledger.has_errors());
        ledger.error("AF900", "bone limit exceeded");
        assert!(ledger.has_errors());
        assert_eq!(ledger.info_count(), 1);
        assert_eq!(ledger.warning_count(), 1);
        assert_eq!(ledger.error_count(), 1);
        assert_eq!(ledger.len(), 3);
    }
}
