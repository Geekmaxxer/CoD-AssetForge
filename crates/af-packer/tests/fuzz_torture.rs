//! Adversarial fuzzing & geometry/rig/material/budget torture suite.
//!
//! Covers:
//! 1. Deterministic PRNG adversarial fuzzing (60+ mutated/truncated/0-byte/bit-flipped/
//!    u32::MAX-count/invalid-magic/non-UTF8 cases per format) across all binary & text parsers
//!    in `af-core`, `af-formats`, `af-materials`, `af-audio-weapons`, and `af-packer`.
//! 2. Extreme geometry, rig, texture, atlas, and hard pool-budget torture tests.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use af_audio_weapons::{
    audit_pool_budget, generate_soundalias_csv, parse_soundalias_csv, parse_wav_header_bytes,
    parse_weaponfile, probe_wav_header, serialize_weaponfile, BudgetAuditRequest, BudgetStatus,
    PoolBudgetConfig, WeaponBuilder,
};
use af_core::{
    compress_cod_lz4, decompress_cod_lz4, decompress_lz4_block, AfAnim, AfAnimBoneTrack,
    AfAnimType, AfBone, AfError, AfIwiFlags, AfMaterialRef, AfMesh, AfNotetrack, AfPixelFormat,
    AfSkeleton, AfSoundAlias, AfSurface, AfVertex, BoneWeight, BudgetProfile, Mat3, PoolCounts,
    Quat, TargetGame, Vec2, Vec3, COD_LZ4_MAGIC, MAX_COD_BONES, MAX_COD_WEIGHTS_PER_VERTEX,
    MAX_LZ4_DECOMPRESSED_BYTES,
};
use af_formats::{
    parse_gdt, read_compiled_xanim, read_glb, read_obj, read_seanim, read_semodel, read_xanim_bin,
    read_xanim_export, read_xmodel_bin, read_xmodel_export, write_compiled_xanim, write_gdt,
    write_glb, write_obj, write_seanim, write_semodel, write_xanim_bin, write_xanim_export,
    write_xmodel_bin, write_xmodel_export, ObjOptions,
};
use af_materials::{
    bake_pbr_to_legacy, decode_bc5, decode_dxt1, decode_dxt3, decode_dxt5, encode_dxt1,
    encode_dxt5, encode_rgba_to_iwi, generate_mipchain, is_surface_tiling, pack_texture_atlas,
    read_iwi, remap_mesh_uvs_for_atlas, AtlasInput, LoadedPbrMaps, PbrBakeConfig, RgbaImageBuf,
    IWI_V13_HEADER_SIZE, IWI_V6_HEADER_SIZE,
};
use af_packer::{
    compress_fastfile, patch_t4_ff_gfx_images, patch_t5_ff_gfx_images,
    patch_t5_ff_xmodel_highmip_bounds, ImagePatchEntry, ImageSemantic, FASTFILE_MAGIC,
    T4_FASTFILE_VERSION, T4_GFX_IMAGE_SIZE, T5_FASTFILE_VERSION, T5_GFX_IMAGE_SIZE, T5_XMODEL_SIZE,
    XFILE_HEADER_SIZE,
};
use af_rig::{
    apply_fk_lbs_world_rotations, collapse_skeleton_to_limit, generate_lod_qem,
    prepare_articulated_weapon, rebind_to_target_bind_pose, AlignOptions, BoneMapPreset,
    WeaponPrepOptions,
};
use tempfile::tempdir;

// ---------------------------------------------------------------------------
// Deterministic SplitMix64 PRNG & adversarial mutation corpus generator
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            0
        } else {
            (self.next_u64() as usize) % bound
        }
    }

    fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            let n = chunk.len();
            chunk.copy_from_slice(&v[..n]);
        }
    }
}

/// Produce 64 deterministic adversarial binary mutations from a valid seed.
/// Includes: 0-byte, short truncations, bit-flips, u32::MAX count injections,
/// invalid magic, non-UTF8/NUL injections, trailing garbage, and pure noise.
fn generate_adversarial_corpus(seed: &[u8], rng_seed: u64) -> Vec<Vec<u8>> {
    let mut rng = Rng::new(rng_seed);
    let mut cases: Vec<Vec<u8>> = Vec::with_capacity(68);

    // 1. Empty & fixed short edge payloads.
    cases.push(Vec::new());
    cases.push(vec![0u8]);
    cases.push(vec![0xFFu8; 4]);
    cases.push(vec![0xFFu8; 16]);
    cases.push(vec![0x00u8; 32]);
    // Non-UTF8 / NUL / control byte garbage.
    cases.push(vec![0xFF, 0xFE, 0x80, 0xC0, 0xAF, 0x00, 0xF5, 0xED, 0xA0, 0x80]);

    // 2. Prefix truncations of the valid seed (10 cases).
    if !seed.is_empty() {
        for i in 0..10 {
            let cut = if i < 5 {
                (i + 1).min(seed.len().saturating_sub(1))
            } else {
                rng.next_usize(seed.len())
            };
            cases.push(seed[..cut].to_vec());
        }
    }

    // 3. Invalid magic mutations (4 cases).
    if seed.len() >= 4 {
        for i in 0..4 {
            let mut m = seed.to_vec();
            for b in m.iter_mut().take(4) {
                *b ^= 0x5A ^ (i as u8).wrapping_mul(37);
            }
            cases.push(m);
        }
    }

    // 4. u32::MAX / i32::MAX / u16::MAX count-field bombs (12 cases).
    if seed.len() >= 8 {
        let bombs: [[u8; 4]; 4] = [
            u32::MAX.to_le_bytes(),
            0x7FFF_FFFFu32.to_le_bytes(),
            0x0FFF_FFFFu32.to_le_bytes(),
            0x00FF_FFFFu32.to_le_bytes(),
        ];
        for i in 0..12 {
            let mut m = seed.to_vec();
            let max_off = m.len() - 4;
            let off = if i < 6 && max_off > 0 {
                (i * 4).min(max_off)
            } else {
                rng.next_usize(max_off + 1)
            };
            m[off..off + 4].copy_from_slice(&bombs[i % bombs.len()]);
            cases.push(m);
        }
    }

    // 5. Random single-bit and multi-bit flips across the seed (18 cases).
    if !seed.is_empty() {
        for i in 0..18 {
            let mut m = seed.to_vec();
            let flips = 1 + (i % 6);
            for _ in 0..flips {
                let idx = rng.next_usize(m.len());
                let bit = 1u8 << (rng.next_usize(8));
                m[idx] ^= bit;
            }
            cases.push(m);
        }
    }

    // 6. Non-UTF8 & NUL injection inside seed body (8 cases).
    if seed.len() >= 8 {
        let bad_bytes = [0x00u8, 0x80, 0xC0, 0xFE, 0xFF, 0xED, 0xA0, 0xBF];
        for _ in 0..8 {
            let mut m = seed.to_vec();
            let pos = rng.next_usize(m.len().saturating_sub(4).max(1));
            for j in 0..4.min(m.len() - pos) {
                m[pos + j] = bad_bytes[(pos + j) % bad_bytes.len()];
            }
            cases.push(m);
        }
    }

    // 7. Pure PRNG noise payloads of varying lengths (10 cases).
    for i in 0..10 {
        let len = 8 + (i * 41) + rng.next_usize(64);
        let mut buf = vec![0u8; len];
        rng.fill_bytes(&mut buf);
        cases.push(buf);
    }

    assert!(cases.len() >= 60, "expected >= 60 fuzz cases per format");
    cases
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn build_seed_mesh() -> AfMesh {
    let bones = vec![
        AfBone {
            name: "tag_origin".into(),
            parent: -1,
            global_pos: Vec3::ZERO,
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        },
        AfBone {
            name: "j_gun".into(),
            parent: 0,
            global_pos: Vec3::new(0.0, 0.0, 2.0),
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        },
    ];
    let verts = vec![
        AfVertex {
            pos: Vec3::new(0.0, 0.0, 0.0),
            normal: Vec3::Z,
            uv: Vec2::new(0.0, 0.0),
            uv2: None,
            color: [255, 255, 255, 255],
            weights: vec![BoneWeight {
                bone_index: 0,
                weight: 1.0,
            }],
        },
        AfVertex {
            pos: Vec3::new(4.0, 0.0, 0.0),
            normal: Vec3::Z,
            uv: Vec2::new(1.0, 0.0),
            uv2: None,
            color: [255, 255, 255, 255],
            weights: vec![BoneWeight {
                bone_index: 1,
                weight: 1.0,
            }],
        },
        AfVertex {
            pos: Vec3::new(2.0, 4.0, 1.0),
            normal: Vec3::Z,
            uv: Vec2::new(0.5, 1.0),
            uv2: None,
            color: [255, 255, 255, 255],
            weights: vec![
                BoneWeight {
                    bone_index: 0,
                    weight: 0.5,
                },
                BoneWeight {
                    bone_index: 1,
                    weight: 0.5,
                },
            ],
        },
    ];
    AfMesh {
        name: "seed_mesh".into(),
        skeleton: AfSkeleton::new(bones),
        surfaces: vec![AfSurface {
            name: "body".into(),
            material_index: 0,
            vertices: verts,
            triangles: vec![[0, 1, 2]],
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef {
            name: "mtl_seed".into(),
            mat_type: "Lambert".into(),
            color_map: "seed_c".into(),
            normal_map: "seed_n".into(),
            specular_map: "seed_s".into(),
            emissive_map: String::new(),
        }],
        lod_distance: 0.0,
    }
}

fn build_seed_anim() -> AfAnim {
    AfAnim {
        name: "seed_anim".into(),
        fps: 30.0,
        frame_count: 4,
        looped: false,
        delta: false,
        left_hand_grip_ik: false,
        streamable: false,
        anim_type: AfAnimType::Relative,
        tracks: vec![AfAnimBoneTrack {
            bone_name: "j_gun".into(),
            rotations: (0..4)
                .map(|f| (f, Quat::from_axis_angle(Vec3::Z, f as f32 * 0.1)))
                .collect(),
            translations: (0..4)
                .map(|f| (f, Vec3::new(f as f32 * 0.2, 0.0, 1.0)))
                .collect(),
            scales: Vec::new(),
            world_space: false,
        }],
        notetracks: vec![AfNotetrack {
            frame: 2,
            name: "fire".into(),
        }],
    }
}

fn build_seed_wav() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + 64u32).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&44_100u32.to_le_bytes());
    wav.extend_from_slice(&(44_100u32 * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&64u32.to_le_bytes());
    wav.resize(wav.len() + 64, 0);
    wav
}

fn build_synthetic_ff_header(target: TargetGame) -> [u8; 12] {
    let mut hdr = [0u8; 12];
    hdr[0..8].copy_from_slice(FASTFILE_MAGIC);
    let ver = match target {
        TargetGame::T4 => T4_FASTFILE_VERSION,
        TargetGame::T5 => T5_FASTFILE_VERSION,
    };
    hdr[8..12].copy_from_slice(&ver.to_le_bytes());
    hdr
}

fn build_synthetic_t5_gfx_ff(image_name: &str) -> Vec<u8> {
    let mut payload = vec![0u8; XFILE_HEADER_SIZE];
    // Add T5::GfxImage struct (52 bytes) + name\0 + 12-byte zeroed loadDef
    let mut rec = vec![0u8; T5_GFX_IMAGE_SIZE];
    rec[0..4].copy_from_slice(&[0xFE, 0xFF, 0xFF, 0xFF]); // loadDef PTR_INSERT
    rec[T5_GFX_IMAGE_SIZE - 8..T5_GFX_IMAGE_SIZE - 4]
        .copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // name PTR_FOLLOWING
    payload.extend_from_slice(&rec);
    payload.extend_from_slice(image_name.as_bytes());
    payload.push(0);
    payload.extend_from_slice(&[0u8; 12]);
    let sz = (payload.len() - XFILE_HEADER_SIZE) as u32;
    payload[0..4].copy_from_slice(&sz.to_le_bytes());
    compress_fastfile(&build_synthetic_ff_header(TargetGame::T5), &payload).expect("compress t5 ff")
}

fn build_synthetic_t4_gfx_ff(image_name: &str) -> Vec<u8> {
    let mut payload = vec![0u8; XFILE_HEADER_SIZE];
    let mut rec = vec![0u8; T4_GFX_IMAGE_SIZE];
    rec[0x04..0x08].copy_from_slice(&[0xFE, 0xFF, 0xFF, 0xFF]); // loadDef PTR_INSERT
    rec[0x20..0x24].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // name PTR_FOLLOWING
    payload.extend_from_slice(&rec);
    payload.extend_from_slice(image_name.as_bytes());
    payload.push(0);
    payload.extend_from_slice(&[0u8; 16]);
    let sz = (payload.len() - XFILE_HEADER_SIZE) as u32;
    payload[0..4].copy_from_slice(&sz.to_le_bytes());
    compress_fastfile(&build_synthetic_ff_header(TargetGame::T4), &payload).expect("compress t4 ff")
}

fn build_synthetic_t5_xmodel_ff(model_name: &str) -> Vec<u8> {
    let mut payload = vec![0u8; XFILE_HEADER_SIZE];
    let mut rec = vec![0u8; T5_XMODEL_SIZE];
    rec[0..4].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // name PTR_FOLLOWING
    rec[4] = 4; // numBones
    rec[5] = 1; // numRootBones
    rec[6] = 2; // numsurfs
    // Bounds & radius
    rec[0xBC..0xC0].copy_from_slice(&12.0f32.to_le_bytes());
    rec[0xC0..0xC4].copy_from_slice(&(-5.0f32).to_le_bytes());
    rec[0xCC..0xD0].copy_from_slice(&5.0f32.to_le_bytes());
    payload.extend_from_slice(&rec);
    payload.extend_from_slice(model_name.as_bytes());
    payload.push(0);
    payload.extend_from_slice(&[0xFF, 0x00, 0x00, 0x00]); // boneinfo tail sentinel
    let sz = (payload.len() - XFILE_HEADER_SIZE) as u32;
    payload[0..4].copy_from_slice(&sz.to_le_bytes());
    compress_fastfile(&build_synthetic_ff_header(TargetGame::T5), &payload).expect("compress xm ff")
}

// ---------------------------------------------------------------------------
// 1. Adversarial Parser Fuzzing Suites (60+ cases per format)
// ---------------------------------------------------------------------------

#[test]
fn fuzz_af_core_lz4_codecs() {
    let seed = compress_cod_lz4(b"CoD-AssetForge LZ4 fuzz seed payload repeated repeated repeated");
    let corpus = generate_adversarial_corpus(&seed, 0xA11C_E001);

    // Explicit bomb cases with *LZ4* header + u32::MAX decompressed size.
    let mut bomb = Vec::from(COD_LZ4_MAGIC.as_slice());
    bomb.extend_from_slice(&u32::MAX.to_le_bytes());
    bomb.extend_from_slice(&[0xF0, 0xFF, 0xFF, 0xFF]);
    assert!(decompress_cod_lz4(&bomb).is_err());

    let mut bomb_over_cap = Vec::from(COD_LZ4_MAGIC.as_slice());
    bomb_over_cap.extend_from_slice(&((MAX_LZ4_DECOMPRESSED_BYTES as u32) + 1).to_le_bytes());
    bomb_over_cap.push(0x00);
    assert!(decompress_cod_lz4(&bomb_over_cap).is_err());

    for (idx, payload) in corpus.iter().enumerate() {
        let _ = decompress_cod_lz4(payload);
        let expected_len = match idx % 6 {
            0 => 0,
            1 => 16,
            2 => 256,
            3 => 4096,
            4 => MAX_LZ4_DECOMPRESSED_BYTES + 1,
            _ => usize::MAX,
        };
        let res = decompress_lz4_block(payload, expected_len);
        if expected_len > MAX_LZ4_DECOMPRESSED_BYTES {
            assert!(res.is_err(), "expected OOM cap error for len={expected_len}");
        }
    }
}

#[test]
fn fuzz_af_formats_mesh_parsers() {
    let mesh = build_seed_mesh();

    // 1. xmodel_bin (*LZ4* + raw TLV)
    let xmb_lz4 = write_xmodel_bin(&mesh, true).expect("seed xmodel_bin lz4");
    for payload in generate_adversarial_corpus(&xmb_lz4, 0xF001) {
        let _ = read_xmodel_bin(&payload);
    }
    let xmb_raw = write_xmodel_bin(&mesh, false).expect("seed xmodel_bin raw");
    for payload in generate_adversarial_corpus(&xmb_raw, 0xF002) {
        let _ = read_xmodel_bin(&payload);
    }

    // 2. xmodel_export
    let xme = write_xmodel_export(&mesh);
    let mut xme_cases = generate_adversarial_corpus(xme.as_bytes(), 0xF003);
    xme_cases.push(b"MODEL\nVERSION 6\nNUMBONES 4294967295\n".to_vec());
    xme_cases.push(b"MODEL\nVERSION 6\nNUMVERTS 4294967295\n".to_vec());
    xme_cases.push(b"MODEL\nVERSION 6\nNUMFACES 4294967295\n".to_vec());
    xme_cases.push(b"MODEL\nVERSION 6\nNUMOBJECTS 4294967295\n".to_vec());
    for payload in xme_cases {
        let text = String::from_utf8_lossy(&payload);
        let _ = read_xmodel_export(&text);
    }

    // 3. semodel
    let sem = write_semodel(&mesh).expect("seed semodel");
    for payload in generate_adversarial_corpus(&sem, 0xF004) {
        let _ = read_semodel(&payload);
    }

    // 4. glb
    let glb = write_glb(&mesh).expect("seed glb");
    for payload in generate_adversarial_corpus(&glb, 0xF005) {
        let _ = read_glb(&payload);
    }

    // 5. obj (+ mtl)
    let (obj_txt, mtl_txt) = write_obj(&mesh, Some("seed.mtl"), &ObjOptions::default());
    let mut obj_cases = generate_adversarial_corpus(obj_txt.as_bytes(), 0xF006);
    obj_cases.push(b"v NaN Inf -Inf\nvn NaN 0 0\nvt Inf -Inf\nf 9999999/9999999/9999999 -9999999 0\n".to_vec());
    obj_cases.push(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1//1 2//2 3//3 4//4 5//5\n".to_vec());
    let mtl_cases = generate_adversarial_corpus(mtl_txt.as_bytes(), 0xF007);
    for (idx, payload) in obj_cases.iter().enumerate() {
        let obj_s = String::from_utf8_lossy(payload);
        let mtl_s = String::from_utf8_lossy(&mtl_cases[idx % mtl_cases.len()]);
        let _ = read_obj(&obj_s, Some(&mtl_s), &ObjOptions::default());
        let _ = read_obj(
            &obj_s,
            None,
            &ObjOptions {
                convert_yup_to_cod_zup: true,
            },
        );
    }
}

#[test]
fn fuzz_af_formats_anim_and_gdt_parsers() {
    let anim = build_seed_anim();

    // 1. xanim_bin
    let xab = write_xanim_bin(&anim, true).expect("seed xanim_bin");
    for payload in generate_adversarial_corpus(&xab, 0xA001) {
        let _ = read_xanim_bin(&payload);
    }

    // 2. xanim_export
    let xae = write_xanim_export(&anim);
    let mut xae_cases = generate_adversarial_corpus(xae.as_bytes(), 0xA002);
    xae_cases.push(b"ANIMATION\nVERSION 3\nNUMPARTS 4294967295\nNUMFRAMES 4294967295\n".to_vec());
    xae_cases.push(b"ANIMATION\nVERSION 3\nFRAMERATE NaN\nNUMPARTS 1\nPART 0 \"j_gun\"\nNUMFRAMES 1\nFRAME 0\nPART 0\nOFFSET NaN Inf -Inf\n".to_vec());
    for payload in xae_cases {
        let text = String::from_utf8_lossy(&payload);
        let _ = read_xanim_export(&text);
    }

    // 3. seanim
    let sea = write_seanim(&anim).expect("seed seanim");
    for payload in generate_adversarial_corpus(&sea, 0xA003) {
        let _ = read_seanim(&payload);
    }

    // 4. compiled_xanim (T4 v17 & T5 v19)
    let cx_t5 = write_compiled_xanim(&anim, TargetGame::T5).expect("seed t5 xanim");
    for payload in generate_adversarial_corpus(&cx_t5, 0xA004) {
        let _ = read_compiled_xanim(&payload);
    }
    let cx_t4 = write_compiled_xanim(&anim, TargetGame::T4).expect("seed t4 xanim");
    for payload in generate_adversarial_corpus(&cx_t4, 0xA005) {
        let _ = read_compiled_xanim(&payload);
    }

    // 5. GDT
    let gdt_seed_src = "{\n\t\"seed_c\" ( \"image.gdf\" )\n\t{\n\t\t\"baseImage\" \"textures/seed_c.png\"\n\t\t\"semantic\" \"diffuseMap\"\n\t}\n\t\"mtl_seed\" ( \"material.gdf\" )\n\t{\n\t\t\"colorMap\" \"seed_c\"\n\t\t\"materialType\" \"model phong\"\n\t}\n}\n";
    let db = parse_gdt(gdt_seed_src).expect("parse seed gdt");
    let gdt_txt = write_gdt(&db);
    let mut gdt_cases = generate_adversarial_corpus(gdt_txt.as_bytes(), 0xA006);
    gdt_cases.push(b"{".repeat(512));
    gdt_cases.push(b"}".repeat(512));
    gdt_cases.push(b"{\n\"unclosed\" ( \"material.gdf\" ) {\n\"colorMap\" \"unterminated\n".to_vec());
    for payload in gdt_cases {
        let text = String::from_utf8_lossy(&payload);
        let _ = parse_gdt(&text);
    }
}

#[test]
fn fuzz_af_materials_iwi_and_dxt_decoders() {
    let img = RgbaImageBuf::filled(16, 16, [120, 180, 210, 255]).expect("seed img");

    // IWI v6 (T4)
    let v6 = encode_rgba_to_iwi(&img, AfPixelFormat::Dxt5, TargetGame::T4, 0, false).expect("v6");
    for payload in generate_adversarial_corpus(&v6, 0xB001) {
        let _ = read_iwi(&payload);
    }

    // IWI v13 (T5)
    let v13 =
        encode_rgba_to_iwi(&img, AfPixelFormat::Bc5, TargetGame::T5, 0, true).expect("v13");
    for payload in generate_adversarial_corpus(&v13, 0xB002) {
        let _ = read_iwi(&payload);
    }

    // DXT1 / DXT3 / DXT5 / BC5 decoders against adversarial payloads + extreme dimensions
    let dxt5_seed = encode_dxt5(&img);
    let dxt_corpus = generate_adversarial_corpus(&dxt5_seed, 0xB003);
    let dims: [(u32, u32); 8] = [
        (0, 0),
        (0, 16),
        (1, 1),
        (3, 5),
        (16, 16),
        (64, 64),
        (65536, 65536),
        (u32::MAX, 4),
    ];

    for (idx, payload) in dxt_corpus.iter().enumerate() {
        let (w, h) = dims[idx % dims.len()];
        let _ = decode_dxt1(payload, w, h);
        let _ = decode_dxt3(payload, w, h);
        let _ = decode_dxt5(payload, w, h);
        let _ = decode_bc5(payload, w, h);
    }
}

#[test]
fn fuzz_af_audio_weapons_parsers() {
    // 1. WEAPONFILE (T4 & T5)
    let (wpn, _) = WeaponBuilder::from_template(TargetGame::T5, "assault_rifle")
        .expect("template")
        .name("fuzz_ar")
        .build()
        .expect("build");
    let wpn_txt = serialize_weaponfile(&wpn).expect("serialize");
    let mut wpn_cases = generate_adversarial_corpus(wpn_txt.as_bytes(), 0xC001);
    wpn_cases.push(b"WEAPONFILE\\damage\\99999999999999999999\\fireTime\\NaN".to_vec());
    wpn_cases.push(b"WEAPONFILE\\clipSize\\-1\\maxAmmo\\Inf".to_vec());
    for payload in wpn_cases {
        let text = String::from_utf8_lossy(&payload);
        let _ = parse_weaponfile(&text, TargetGame::T5);
        let _ = parse_weaponfile(&text, TargetGame::T4);
    }

    // 2. SoundAlias CSV (T4 & T5)
    let sa_t5 = generate_soundalias_csv(
        &[AfSoundAlias {
            name: "wpn_fuzz_fire".into(),
            file_spec: "weapons/fuzz/fire.wav".into(),
            target: TargetGame::T5,
            ..Default::default()
        }],
        TargetGame::T5,
    )
    .expect("t5 csv");
    for payload in generate_adversarial_corpus(sa_t5.as_bytes(), 0xC002) {
        let text = String::from_utf8_lossy(&payload);
        let _ = parse_soundalias_csv(&text, TargetGame::T5);
    }

    let sa_t4 = generate_soundalias_csv(
        &[AfSoundAlias {
            name: "weap_fuzz_fire".into(),
            file_spec: "weapons/fuzz/fire.wav".into(),
            target: TargetGame::T4,
            ..Default::default()
        }],
        TargetGame::T4,
    )
    .expect("t4 csv");
    for payload in generate_adversarial_corpus(sa_t4.as_bytes(), 0xC003) {
        let text = String::from_utf8_lossy(&payload);
        let _ = parse_soundalias_csv(&text, TargetGame::T4);
    }

    // 3. WAV header prober (bytes + file API)
    let wav_seed = build_seed_wav();
    let wav_cases = generate_adversarial_corpus(&wav_seed, 0xC004);
    let dir = tempdir().expect("tempdir");
    let wav_path = dir.path().join("fuzz.wav");
    for (idx, payload) in wav_cases.iter().enumerate() {
        let _ = parse_wav_header_bytes(payload);
        if idx < 20 {
            fs::write(&wav_path, payload).expect("write wav");
            let _ = probe_wav_header(&wav_path);
        }
    }
}

#[test]
fn fuzz_af_packer_ff_patchers() {
    let dir = tempdir().expect("tempdir");

    // Valid IWI files to pair with fuzzed FastFiles
    let img = RgbaImageBuf::filled(8, 8, [200, 100, 50, 255]).expect("img");
    let iwi_v13 = encode_rgba_to_iwi(&img, AfPixelFormat::Dxt5, TargetGame::T5, 0, false)
        .expect("v13");
    let iwi_v6 = encode_rgba_to_iwi(&img, AfPixelFormat::Dxt5, TargetGame::T4, 0, false)
        .expect("v6");
    let iwi_v13_path = dir.path().join("fuzz_t5.iwi");
    let iwi_v6_path = dir.path().join("fuzz_t4.iwi");
    fs::write(&iwi_v13_path, &iwi_v13).expect("write v13");
    fs::write(&iwi_v6_path, &iwi_v6).expect("write v6");

    // 1. patch_t5_ff_gfx_images
    let t5_ff_seed = build_synthetic_t5_gfx_ff("fuzz_img_c");
    let t5_ff_path = dir.path().join("fuzz_t5_gfx.ff");
    let t5_entry = ImagePatchEntry::new("fuzz_img_c", &iwi_v13_path, ImageSemantic::Color);
    for payload in generate_adversarial_corpus(&t5_ff_seed, 0xD001) {
        fs::write(&t5_ff_path, &payload).expect("write t5 ff");
        let _ = patch_t5_ff_gfx_images(&t5_ff_path, std::slice::from_ref(&t5_entry));
    }

    // 2. patch_t4_ff_gfx_images
    let t4_ff_seed = build_synthetic_t4_gfx_ff("fuzz_img_t4_c");
    let t4_ff_path = dir.path().join("fuzz_t4_gfx.ff");
    let t4_entry = ImagePatchEntry::new("fuzz_img_t4_c", &iwi_v6_path, ImageSemantic::Color);
    for payload in generate_adversarial_corpus(&t4_ff_seed, 0xD002) {
        fs::write(&t4_ff_path, &payload).expect("write t4 ff");
        let _ = patch_t4_ff_gfx_images(&t4_ff_path, std::slice::from_ref(&t4_entry));
    }

    // 3. patch_t5_ff_xmodel_highmip_bounds
    let xm_ff_seed = build_synthetic_t5_xmodel_ff("fuzz_xmodel");
    let xm_ff_path = dir.path().join("fuzz_t5_xm.ff");
    let names = vec!["fuzz_xmodel".to_string()];
    for payload in generate_adversarial_corpus(&xm_ff_seed, 0xD003) {
        fs::write(&xm_ff_path, &payload).expect("write xm ff");
        let _ = patch_t5_ff_xmodel_highmip_bounds(&xm_ff_path, &names);
    }

    // Also test corrupt IWI passed to patchers with valid FF (must return Err, never panic)
    let bad_iwi_path = dir.path().join("corrupt.iwi");
    fs::write(&bad_iwi_path, b"NOPE").expect("write bad iwi");
    fs::write(&t5_ff_path, &t5_ff_seed).expect("write valid t5");
    assert!(patch_t5_ff_gfx_images(
        &t5_ff_path,
        &[ImagePatchEntry::new(
            "fuzz_img_c",
            &bad_iwi_path,
            ImageSemantic::Color
        )]
    )
    .is_err());

    fs::write(&t4_ff_path, &t4_ff_seed).expect("write valid t4");
    assert!(patch_t4_ff_gfx_images(
        &t4_ff_path,
        &[ImagePatchEntry::new(
            "fuzz_img_t4_c",
            &bad_iwi_path,
            ImageSemantic::Color
        )]
    )
    .is_err());
}

// ---------------------------------------------------------------------------
// 2. Extreme Geometry, Rig, Texture & Hard Pool-Budget Torture Tests
// ---------------------------------------------------------------------------

#[test]
fn torture_256_bone_rig_collapse_conserves_weights_zero_orphans() {
    let preset_path = workspace_root()
        .join("presets")
        .join("bonemaps")
        .join("t9_to_t5_humanoid.json");
    let preset = BoneMapPreset::load_from_file(&preset_path).expect("load humanoid preset");
    let target_skel = preset.build_target_skeleton().expect("target skeleton");
    let base_count = target_skel.len();
    assert!(base_count < 128);

    // Build a 256-bone skeleton: 74 target bones + 182 multi-level leaf/helper chains.
    let mut bones = target_skel.bones.clone();
    let anchors = [
        target_skel.bone_index("j_head").unwrap() as i32,
        target_skel.bone_index("j_spine4").unwrap() as i32,
        target_skel.bone_index("j_shoulder_le").unwrap() as i32,
        target_skel.bone_index("j_shoulder_ri").unwrap() as i32,
        target_skel.bone_index("j_hip_le").unwrap() as i32,
        target_skel.bone_index("j_hip_ri").unwrap() as i32,
    ];
    let extra_needed = 256 - base_count;
    for i in 0..extra_needed {
        // Build chains up to 4 bones deep off the anchor bones.
        let parent = if i % 4 == 0 {
            anchors[(i / 4) % anchors.len()]
        } else {
            (bones.len() - 1) as i32
        };
        bones.push(AfBone {
            name: format!("j_extra_helper_{i:03}"),
            parent,
            global_pos: Vec3::new(0.0, (i as f32) * 0.05, 40.0 + (i as f32) * 0.05),
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        });
    }
    assert_eq!(bones.len(), 256);

    // Create 256 vertices spanning all 256 bones (including deep leaf helpers).
    let mut verts = Vec::with_capacity(256);
    for i in 0..256 {
        let b0 = i as u16;
        let b1 = ((i + 37) % 256) as u16;
        let b2 = ((i + 113) % 256) as u16;
        verts.push(AfVertex {
            pos: Vec3::new((i % 16) as f32, (i / 16) as f32, 30.0),
            normal: Vec3::Z,
            uv: Vec2::new((i % 16) as f32 / 16.0, (i / 16) as f32 / 16.0),
            uv2: None,
            color: [255, 255, 255, 255],
            weights: vec![
                BoneWeight {
                    bone_index: b0,
                    weight: 0.50,
                },
                BoneWeight {
                    bone_index: b1,
                    weight: 0.30,
                },
                BoneWeight {
                    bone_index: b2,
                    weight: 0.20,
                },
            ],
        });
    }
    let tris = (0..80u32).map(|i| [i * 3, i * 3 + 1, i * 3 + 2]).collect();

    let mut mesh = AfMesh {
        name: "torture_256_bones".into(),
        skeleton: AfSkeleton::new(bones),
        surfaces: vec![AfSurface {
            name: "body".into(),
            material_index: 0,
            vertices: verts,
            triangles: tris,
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef::default()],
        lod_distance: 0.0,
    };

    let report = collapse_skeleton_to_limit(&mut mesh, &preset, MAX_COD_BONES)
        .expect("256-bone collapse must succeed");
    assert_eq!(report.original_bone_count, 256);
    assert!(report.final_bone_count <= MAX_COD_BONES);
    assert_eq!(report.orphan_vertices_repaired, 0);
    mesh.validate().expect("collapsed 256-bone mesh must validate");

    for (vi, v) in mesh.surfaces[0].vertices.iter().enumerate() {
        assert!(!v.weights.is_empty(), "vertex {vi} became orphan");
        assert!(v.weights.len() <= MAX_COD_WEIGHTS_PER_VERTEX);
        let sum: f32 = v.weights.iter().map(|w| w.weight).sum();
        assert!(
            (sum - 1.0).abs() < 1e-5,
            "vertex {vi} weight sum not conserved: {sum}"
        );
        for bw in &v.weights {
            assert!((bw.bone_index as usize) < mesh.skeleton.len());
        }
    }

    // Also test generic 256-bone collapse with an empty preset (no target_skeleton).
    let mut generic_bones = Vec::with_capacity(256);
    for i in 0..256 {
        generic_bones.push(AfBone {
            name: format!("bone_{i:03}"),
            parent: if i == 0 { -1 } else { i / 2 },
            global_pos: Vec3::new(0.0, 0.0, i as f32),
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        });
    }
    let mut generic_mesh = AfMesh {
        name: "generic_256".into(),
        skeleton: AfSkeleton::new(generic_bones),
        surfaces: vec![AfSurface {
            name: "s0".into(),
            material_index: 0,
            vertices: (0..256)
                .map(|i| AfVertex {
                    pos: Vec3::new(0.0, 0.0, i as f32),
                    normal: Vec3::Z,
                    uv: Vec2::ZERO,
                    weights: vec![BoneWeight {
                        bone_index: i as u16,
                        weight: 1.0,
                    }],
                    ..Default::default()
                })
                .collect(),
            triangles: vec![[0, 1, 2]],
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef::default()],
        lod_distance: 0.0,
    };
    let generic_report =
        collapse_skeleton_to_limit(&mut generic_mesh, &BoneMapPreset::default(), 128)
            .expect("generic 256 collapse");
    assert!(generic_report.final_bone_count <= 128);
    generic_mesh.validate().expect("generic collapsed mesh must validate");
    for v in &generic_mesh.surfaces[0].vertices {
        assert!(!v.weights.is_empty());
        let sum: f32 = v.weights.iter().map(|w| w.weight).sum();
        assert!((sum - 1.0).abs() < 1e-5);
    }
}

#[test]
fn torture_cyclic_and_out_of_bounds_parent_indices() {
    let bad_skeletons = vec![
        // 3-node cycle: 0 -> 2 -> 1 -> 0
        AfSkeleton::new(vec![
            AfBone {
                name: "b0".into(),
                parent: 2,
                ..Default::default()
            },
            AfBone {
                name: "b1".into(),
                parent: 0,
                ..Default::default()
            },
            AfBone {
                name: "b2".into(),
                parent: 1,
                ..Default::default()
            },
        ]),
        // Self-parent + out-of-bounds positive and negative parent indices
        AfSkeleton::new(vec![
            AfBone {
                name: "self_p".into(),
                parent: 0,
                ..Default::default()
            },
            AfBone {
                name: "oob_pos".into(),
                parent: 9999,
                ..Default::default()
            },
            AfBone {
                name: "oob_neg".into(),
                parent: -42,
                ..Default::default()
            },
            AfBone {
                name: "oob_max".into(),
                parent: i32::MAX,
                ..Default::default()
            },
            AfBone {
                name: "oob_min".into(),
                parent: i32::MIN,
                ..Default::default()
            },
        ]),
    ];

    let preset = BoneMapPreset::default();
    let target_skel = AfSkeleton::new(vec![AfBone::default()]);

    for skel in bad_skeletons {
        // Hierarchy validation & topological order MUST reject cleanly without hanging or panicking.
        assert!(skel.validate_hierarchy().is_err());
        assert!(skel.topological_order().is_err());

        let make_mesh = || AfMesh {
            name: "bad_parents".into(),
            skeleton: skel.clone(),
            surfaces: vec![AfSurface {
                name: "s0".into(),
                material_index: 0,
                vertices: vec![AfVertex {
                    pos: Vec3::new(1.0, 2.0, 3.0),
                    normal: Vec3::Z,
                    uv: Vec2::ZERO,
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                }],
                triangles: Vec::new(),
                hideable_sight: false,
            }],
            materials: vec![AfMaterialRef::default()],
            lod_distance: 0.0,
        };

        // collapse_skeleton_to_limit must break cycles/OOB parents cleanly with no infinite loop.
        let mut m1 = make_mesh();
        let _ = collapse_skeleton_to_limit(&mut m1, &preset, 128);
        assert!(m1.skeleton.validate_hierarchy().is_ok());

        // FK LBS must terminate without hanging or panicking.
        let mut m2 = make_mesh();
        let mut deltas = HashMap::new();
        deltas.insert("b0".to_string(), (Vec3::Z, 30.0));
        let _ = apply_fk_lbs_world_rotations(&mut m2, &deltas);

        // rebind must terminate without hanging or panicking.
        let mut m3 = make_mesh();
        let _ = rebind_to_target_bind_pose(&mut m3, &target_skel, &preset, &AlignOptions::default());
    }
}

#[test]
fn torture_12_influences_per_vertex_and_zero_weight_vertices() {
    let bones: Vec<AfBone> = (0..16)
        .map(|i| AfBone {
            name: format!("b_{i:02}"),
            parent: if i == 0 { -1 } else { 0 },
            global_pos: Vec3::new(0.0, 0.0, i as f32),
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        })
        .collect();

    // Vertex 0: 12 distinct influences with known top-4 bones (bones 11, 10, 9, 8)
    let twelve_weights: Vec<BoneWeight> = (0..12u16)
        .map(|i| BoneWeight {
            bone_index: i,
            weight: (i as f32 + 1.0) * 0.1,
        })
        .collect();
    assert_eq!(twelve_weights.len(), 12);

    let mut v12 = AfVertex {
        pos: Vec3::new(1.0, 0.0, 0.0),
        normal: Vec3::Z,
        uv: Vec2::new(0.25, 0.25),
        weights: twelve_weights.clone(),
        ..Default::default()
    };
    v12.normalize_weights(MAX_COD_WEIGHTS_PER_VERTEX);
    assert_eq!(v12.weights.len(), 4);
    assert_eq!(
        v12.weights.iter().map(|w| w.bone_index).collect::<Vec<_>>(),
        vec![11, 10, 9, 8]
    );
    let sum12: f32 = v12.weights.iter().map(|w| w.weight).sum();
    assert!((sum12 - 1.0).abs() < 1e-5, "sum12={sum12}");

    // Test through rig collapse with 12-influence vertex + 3 varieties of zero-weight vertices:
    // empty weights, all-0.0 weights, and negative/NaN weights.
    let mut mesh = AfMesh {
        name: "weights_torture".into(),
        skeleton: AfSkeleton::new(bones),
        surfaces: vec![AfSurface {
            name: "s0".into(),
            material_index: 0,
            vertices: vec![
                AfVertex {
                    pos: Vec3::new(0.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::ZERO,
                    weights: twelve_weights,
                    ..Default::default()
                },
                // Empty weights
                AfVertex {
                    pos: Vec3::new(1.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::new(1.0, 0.0),
                    weights: Vec::new(),
                    ..Default::default()
                },
                // Explicit 0.0 weights
                AfVertex {
                    pos: Vec3::new(0.0, 1.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::new(0.0, 1.0),
                    weights: vec![
                        BoneWeight {
                            bone_index: 1,
                            weight: 0.0,
                        },
                        BoneWeight {
                            bone_index: 2,
                            weight: 0.0,
                        },
                    ],
                    ..Default::default()
                },
                // Negative + NaN weights
                AfVertex {
                    pos: Vec3::new(1.0, 1.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::new(1.0, 1.0),
                    weights: vec![
                        BoneWeight {
                            bone_index: 3,
                            weight: -0.5,
                        },
                        BoneWeight {
                            bone_index: 4,
                            weight: f32::NAN,
                        },
                    ],
                    ..Default::default()
                },
            ],
            triangles: vec![[0, 1, 2], [1, 3, 2]],
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef::default()],
        lod_distance: 0.0,
    };

    let report = collapse_skeleton_to_limit(&mut mesh, &BoneMapPreset::default(), 128)
        .expect("collapse with 12-influence and zero-weight vertices");
    assert_eq!(report.orphan_vertices_repaired, 3);
    mesh.validate().expect("mesh must validate after weight repair");

    // Vertex 0: top 4 weights summing to 1.0
    let v0 = &mesh.surfaces[0].vertices[0];
    assert_eq!(v0.weights.len(), 4);
    let s0: f32 = v0.weights.iter().map(|w| w.weight).sum();
    assert!((s0 - 1.0).abs() < 1e-5);

    // Vertices 1..=3: fallback weighted to root (bone 0, weight 1.0)
    for vi in 1..=3 {
        let v = &mesh.surfaces[0].vertices[vi];
        assert_eq!(v.weights.len(), 1, "zero-weight vertex {vi} must fallback to root");
        assert_eq!(v.weights[0].bone_index, 0);
        assert!((v.weights[0].weight - 1.0).abs() < 1e-5);
    }
}

#[test]
fn torture_nan_inf_geometry_and_degenerate_zero_area_triangles() {
    let skel = AfSkeleton::new(vec![AfBone::default()]);

    // Mesh with NaN / Inf positions, normals, UVs + degenerate zero-area triangles.
    let nan_mesh = AfMesh {
        name: "nan_inf_degen".into(),
        skeleton: skel.clone(),
        surfaces: vec![AfSurface {
            name: "bad_surf".into(),
            material_index: 0,
            vertices: vec![
                AfVertex {
                    pos: Vec3::new(f32::NAN, 1.0, 2.0),
                    normal: Vec3::new(f32::INFINITY, 0.0, 0.0),
                    uv: Vec2::new(f32::NEG_INFINITY, 0.5),
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                AfVertex {
                    pos: Vec3::new(f32::INFINITY, f32::NEG_INFINITY, 0.0),
                    normal: Vec3::new(f32::NAN, f32::NAN, f32::NAN),
                    uv: Vec2::new(f32::NAN, 0.0),
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                AfVertex {
                    pos: Vec3::new(0.0, 0.0, 0.0),
                    normal: Vec3::ZERO,
                    uv: Vec2::ZERO,
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                // Collinear / coincident vertices forming zero-area triangles
                AfVertex {
                    pos: Vec3::new(0.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::ZERO,
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                AfVertex {
                    pos: Vec3::new(5.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::new(0.5, 0.0),
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                AfVertex {
                    pos: Vec3::new(10.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    uv: Vec2::new(1.0, 0.0),
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
            ],
            triangles: vec![
                [0, 1, 2], // NaN/Inf triangle
                [2, 2, 2], // Repeated index degenerate triangle
                [2, 3, 4], // Coincident vertex degenerate triangle
                [3, 4, 5], // Collinear zero-area triangle
            ],
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef::default()],
        lod_distance: 0.0,
    };

    // Validation MUST reject non-finite geometry cleanly.
    assert!(nan_mesh.validate().is_err());

    // AABB, QEM LOD, weapon prep, rig collapse, and all writers must never panic.
    let _aabb = nan_mesh.compute_aabb();
    let _ = generate_lod_qem(&nan_mesh, 0.5);
    let mut m_wpn = nan_mesh.clone();
    let _ = prepare_articulated_weapon(&mut m_wpn, &WeaponPrepOptions::default());
    let mut m_col = nan_mesh.clone();
    let _ = collapse_skeleton_to_limit(&mut m_col, &BoneMapPreset::default(), 128);
    let _ = write_xmodel_export(&nan_mesh);
    let _ = write_xmodel_bin(&nan_mesh, true);
    let _ = write_semodel(&nan_mesh);
    let _ = write_glb(&nan_mesh);

    // Pure finite degenerate-only mesh (zero-area triangles) through QEM LOD simplifier.
    let degen_finite = AfMesh {
        name: "degen_finite".into(),
        skeleton: skel,
        surfaces: vec![AfSurface {
            name: "s0".into(),
            material_index: 0,
            vertices: vec![
                AfVertex {
                    pos: Vec3::new(0.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                AfVertex {
                    pos: Vec3::new(5.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
                AfVertex {
                    pos: Vec3::new(10.0, 0.0, 0.0),
                    normal: Vec3::Z,
                    weights: vec![BoneWeight {
                        bone_index: 0,
                        weight: 1.0,
                    }],
                    ..Default::default()
                },
            ],
            triangles: vec![[0, 1, 2], [0, 0, 1], [1, 1, 1]],
            hideable_sight: false,
        }],
        materials: vec![AfMaterialRef::default()],
        lod_distance: 0.0,
    };
    assert!(degen_finite.validate().is_ok());
    let lod = generate_lod_qem(&degen_finite, 0.5).expect("QEM must handle degenerate tris safely");
    assert!(lod.validate().is_ok());
}

#[test]
fn torture_tiling_uvs_outside_01_protected_by_atlas() {
    let img_a = RgbaImageBuf::filled(32, 32, [255, 0, 0, 255]).expect("img a");
    let img_b = RgbaImageBuf::filled(32, 32, [0, 255, 0, 255]).expect("img b");
    let img_c = RgbaImageBuf::filled(32, 32, [0, 0, 255, 255]).expect("img c");

    let atlas = pack_texture_atlas(
        &[
            AtlasInput {
                material_index: 0,
                name: "safe_mat".into(),
                image: img_a,
            },
            AtlasInput {
                material_index: 1,
                name: "tiling_pos".into(),
                image: img_b,
            },
            AtlasInput {
                material_index: 2,
                name: "tiling_neg".into(),
                image: img_c,
            },
        ],
        256,
        4,
    )
    .expect("pack atlas");

    let safe_surf = AfSurface {
        name: "safe".into(),
        material_index: 0,
        vertices: vec![
            AfVertex {
                uv: Vec2::new(0.0, 0.0),
                ..Default::default()
            },
            AfVertex {
                uv: Vec2::new(0.5, 0.25),
                ..Default::default()
            },
            AfVertex {
                uv: Vec2::new(1.0, 1.0),
                ..Default::default()
            },
        ],
        triangles: vec![[0, 1, 2]],
        hideable_sight: false,
    };

    let tiling_pos = AfSurface {
        name: "tiling_pos".into(),
        material_index: 1,
        vertices: vec![
            AfVertex {
                uv: Vec2::new(0.0, 0.0),
                ..Default::default()
            },
            AfVertex {
                uv: Vec2::new(3.75, 0.5),
                ..Default::default()
            },
            AfVertex {
                uv: Vec2::new(0.5, 2.25),
                ..Default::default()
            },
        ],
        triangles: vec![[0, 1, 2]],
        hideable_sight: false,
    };

    let tiling_neg = AfSurface {
        name: "tiling_neg".into(),
        material_index: 2,
        vertices: vec![
            AfVertex {
                uv: Vec2::new(-1.5, 0.0),
                ..Default::default()
            },
            AfVertex {
                uv: Vec2::new(0.5, -0.75),
                ..Default::default()
            },
            AfVertex {
                uv: Vec2::new(0.5, 0.5),
                ..Default::default()
            },
        ],
        triangles: vec![[0, 1, 2]],
        hideable_sight: false,
    };

    assert!(!is_surface_tiling(&safe_surf, 0.01));
    assert!(is_surface_tiling(&tiling_pos, 0.01));
    assert!(is_surface_tiling(&tiling_neg, 0.01));

    let orig_pos_uvs: Vec<Vec2> = tiling_pos.vertices.iter().map(|v| v.uv).collect();
    let orig_neg_uvs: Vec<Vec2> = tiling_neg.vertices.iter().map(|v| v.uv).collect();

    let mut mesh = AfMesh {
        name: "tiling_uv_torture".into(),
        surfaces: vec![safe_surf, tiling_pos, tiling_neg],
        materials: vec![
            AfMaterialRef {
                name: "m0".into(),
                ..Default::default()
            },
            AfMaterialRef {
                name: "m1".into(),
                ..Default::default()
            },
            AfMaterialRef {
                name: "m2".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let report = remap_mesh_uvs_for_atlas(&mut mesh, &atlas, 0.01).expect("remap uvs");
    assert_eq!(report.remapped_surfaces, vec![0]);
    assert_eq!(report.skipped_tiling_surfaces, vec![1, 2]);

    // Verify tiling surfaces were NOT corrupted.
    let after_pos_uvs: Vec<Vec2> = mesh.surfaces[1].vertices.iter().map(|v| v.uv).collect();
    let after_neg_uvs: Vec<Vec2> = mesh.surfaces[2].vertices.iter().map(|v| v.uv).collect();
    assert_eq!(after_pos_uvs, orig_pos_uvs);
    assert_eq!(after_neg_uvs, orig_neg_uvs);
}

#[test]
fn torture_np2_1x1_4k_textures_and_missing_pbr_channels() {
    // 1. Non-power-of-two (300x517) texture through PBR bake, DXT1/DXT5, and IWI v6/v13
    let np2 = RgbaImageBuf::filled(300, 517, [140, 110, 90, 255]).expect("300x517");
    let baked_np2 = bake_pbr_to_legacy(
        &LoadedPbrMaps {
            albedo: Some(np2.clone()),
            ..Default::default()
        },
        &PbrBakeConfig {
            target_game: TargetGame::T5,
            max_size: 1024,
            ..Default::default()
        },
    )
    .expect("bake np2 albedo-only");
    assert_eq!((baked_np2.color.width, baked_np2.color.height), (300, 517));
    let pow2_np2 = baked_np2
        .color
        .resize_to_pow2(1024, false)
        .expect("resize np2 to pow2");
    assert!(pow2_np2.width.is_power_of_two());
    assert!(pow2_np2.height.is_power_of_two());

    // Direct NP2 DXT1/DXT5 encode/decode & IWI v6/v13 roundtrip
    let np2_dxt1 = encode_dxt1(&np2, false);
    let np2_dxt1_dec = decode_dxt1(&np2_dxt1, 300, 517).expect("decode np2 dxt1");
    assert_eq!((np2_dxt1_dec.width, np2_dxt1_dec.height), (300, 517));

    let np2_iwi6 = encode_rgba_to_iwi(&np2, AfPixelFormat::Dxt1, TargetGame::T4, 0, false)
        .expect("np2 iwi v6");
    let (np2_t6, v6) = read_iwi(&np2_iwi6).expect("read np2 iwi v6");
    assert_eq!((v6, np2_t6.width, np2_t6.height), (6, 300, 517));

    let np2_iwi13 = encode_rgba_to_iwi(&np2, AfPixelFormat::Dxt5, TargetGame::T5, 0, false)
        .expect("np2 iwi v13");
    let (np2_t13, v13) = read_iwi(&np2_iwi13).expect("read np2 iwi v13");
    assert_eq!((v13, np2_t13.width, np2_t13.height), (13, 300, 517));

    // 2. 1x1 texture across mipchain, codecs, PBR bake, and IWI v6 & v13
    let one = RgbaImageBuf::filled(1, 1, [128, 128, 255, 200]).expect("1x1");
    let mips_1 = generate_mipchain(&one, true, false);
    assert_eq!(mips_1.len(), 1);
    let baked_1 = bake_pbr_to_legacy(
        &LoadedPbrMaps {
            albedo: Some(one.clone()),
            normal: Some(one.clone()),
            ..Default::default()
        },
        &PbrBakeConfig::default(),
    )
    .expect("bake 1x1");
    assert_eq!((baked_1.color.width, baked_1.color.height), (1, 1));

    for target in [TargetGame::T4, TargetGame::T5] {
        for fmt in [
            AfPixelFormat::Dxt1,
            AfPixelFormat::Dxt3,
            AfPixelFormat::Dxt5,
            AfPixelFormat::Bc5,
            AfPixelFormat::Bgra8,
        ] {
            let bytes = encode_rgba_to_iwi(&one, fmt, target, 0, false).expect("1x1 iwi");
            let (tex, _) = read_iwi(&bytes).expect("read 1x1 iwi");
            assert_eq!((tex.width, tex.height), (1, 1));
        }
    }

    // 3. 4K (4096x4096) single-mip DXT1 texture -> IWI v6 & v13 roundtrip
    let tex_4k = RgbaImageBuf::filled(4096, 4096, [80, 120, 160, 255]).expect("4k");
    let expected_dxt1_bytes = AfPixelFormat::Dxt1.mip_byte_size(4096, 4096);
    assert_eq!(expected_dxt1_bytes, 1024 * 1024 * 8);

    let iwi_4k_t4 = encode_rgba_to_iwi(
        &tex_4k,
        AfPixelFormat::Dxt1,
        TargetGame::T4,
        AfIwiFlags::NOMIPMAPS,
        false,
    )
    .expect("4k t4 iwi");
    assert_eq!(iwi_4k_t4.len(), IWI_V6_HEADER_SIZE + expected_dxt1_bytes);
    let (t4_4k, ver4) = read_iwi(&iwi_4k_t4).expect("read 4k t4 iwi");
    assert_eq!((ver4, t4_4k.width, t4_4k.height, t4_4k.mipmaps.len()), (6, 4096, 4096, 1));

    let iwi_4k_t5 = encode_rgba_to_iwi(
        &tex_4k,
        AfPixelFormat::Dxt1,
        TargetGame::T5,
        AfIwiFlags::NOMIPMAPS,
        false,
    )
    .expect("4k t5 iwi");
    assert_eq!(iwi_4k_t5.len(), IWI_V13_HEADER_SIZE + expected_dxt1_bytes);
    let (t5_4k, ver5) = read_iwi(&iwi_4k_t5).expect("read 4k t5 iwi");
    assert_eq!((ver5, t5_4k.width, t5_4k.height, t5_4k.mipmaps.len()), (13, 4096, 4096, 1));

    // 4. Missing PBR channel combinations (each single channel alone + empty Err)
    let small = RgbaImageBuf::filled(16, 16, [128, 128, 200, 255]).expect("small");
    let partial_cases = [
        LoadedPbrMaps {
            normal: Some(small.clone()),
            ..Default::default()
        },
        LoadedPbrMaps {
            roughness: Some(small.clone()),
            ..Default::default()
        },
        LoadedPbrMaps {
            metallic: Some(small.clone()),
            ..Default::default()
        },
        LoadedPbrMaps {
            ao: Some(small.clone()),
            ..Default::default()
        },
        LoadedPbrMaps {
            emissive: Some(small.clone()),
            ..Default::default()
        },
        LoadedPbrMaps {
            opacity: Some(small),
            ..Default::default()
        },
    ];
    for inputs in partial_cases {
        let baked = bake_pbr_to_legacy(&inputs, &PbrBakeConfig::default())
            .expect("single-channel PBR bake must succeed with safe defaults");
        assert_eq!((baked.color.width, baked.color.height), (16, 16));
        assert_eq!((baked.normal.width, baked.normal.height), (16, 16));
        assert_eq!(
            (baked.specular_gloss.width, baked.specular_gloss.height),
            (16, 16)
        );
    }
    assert!(bake_pbr_to_legacy(&LoadedPbrMaps::default(), &PbrBakeConfig::default()).is_err());
}

#[test]
fn torture_hard_pool_budget_rejections() {
    let cfg = PoolBudgetConfig::load_default().expect("load pool_ceilings.json");

    // 1. T5 weapon = 255 (> 254 hard cap) -> must fail with BudgetExceeded.
    // Worst-case T5 stock weapon baseline is 115; 115 + 140 = 255. Also test direct mod=255.
    for mod_wpns in [140u32, 255u32] {
        let rep = audit_pool_budget(
            &cfg,
            &BudgetAuditRequest {
                profile: BudgetProfile::T5LinkerModSe,
                stock_map: None,
                mod_counts: PoolCounts {
                    weapon: mod_wpns,
                    ..Default::default()
                },
                max_model_bones: 96,
                max_dobj_bones: None,
            },
        );
        assert!(!rep.passed, "T5 weapon overflow (mod={mod_wpns}) must fail");
        assert_eq!(rep.overall_status, BudgetStatus::Fail);
        let err = rep.into_result().unwrap_err();
        assert!(
            matches!(err, AfError::BudgetExceeded { ref pool, .. } if pool == "weapon"),
            "expected BudgetExceeded for weapon, got {err:?}"
        );
    }

    // 2. T4 weapon = 129 (> 128 hard cap) -> must fail with BudgetExceeded.
    // Worst-case T4 stock weapon baseline is 76; 76 + 53 = 129. Also test direct mod=129.
    for mod_wpns in [53u32, 129u32] {
        let rep = audit_pool_budget(
            &cfg,
            &BudgetAuditRequest {
                profile: BudgetProfile::T4Stock,
                stock_map: None,
                mod_counts: PoolCounts {
                    weapon: mod_wpns,
                    ..Default::default()
                },
                max_model_bones: 64,
                max_dobj_bones: None,
            },
        );
        assert!(!rep.passed, "T4 weapon overflow (mod={mod_wpns}) must fail");
        assert_eq!(rep.overall_status, BudgetStatus::Fail);
        let err = rep.into_result().unwrap_err();
        assert!(
            matches!(err, AfError::BudgetExceeded { ref pool, .. } if pool == "weapon"),
            "expected BudgetExceeded for weapon, got {err:?}"
        );
    }

    // 3. max_model_bones = 129 (> 128 hard cap) -> must fail with BoneLimitExceeded.
    for profile in [
        BudgetProfile::T4Stock,
        BudgetProfile::T5Stock,
        BudgetProfile::T5LinkerModSe,
    ] {
        let rep = audit_pool_budget(
            &cfg,
            &BudgetAuditRequest {
                profile,
                stock_map: None,
                mod_counts: PoolCounts::default(),
                max_model_bones: 129,
                max_dobj_bones: None,
            },
        );
        assert!(!rep.passed, "max_model_bones=129 must fail on {profile:?}");
        assert_eq!(rep.overall_status, BudgetStatus::Fail);
        let err = rep.into_result().unwrap_err();
        assert!(
            matches!(err, AfError::BoneLimitExceeded { count: 129, limit: 128, .. }),
            "expected BoneLimitExceeded(129/128), got {err:?}"
        );
    }

    // 4. T4 material = 2049 (> 2048 hard cap) -> must fail with BudgetExceeded.
    // Worst-case T4 stock material baseline is 1250; 1250 + 799 = 2049. Also test direct mod=2049.
    for mod_mats in [799u32, 2049u32] {
        let rep = audit_pool_budget(
            &cfg,
            &BudgetAuditRequest {
                profile: BudgetProfile::T4Stock,
                stock_map: None,
                mod_counts: PoolCounts {
                    material: mod_mats,
                    ..Default::default()
                },
                max_model_bones: 64,
                max_dobj_bones: None,
            },
        );
        assert!(!rep.passed, "T4 material overflow (mod={mod_mats}) must fail");
        assert_eq!(rep.overall_status, BudgetStatus::Fail);
        let err = rep.into_result().unwrap_err();
        assert!(
            matches!(err, AfError::BudgetExceeded { ref pool, .. } if pool == "material"),
            "expected BudgetExceeded for material, got {err:?}"
        );
    }
}
