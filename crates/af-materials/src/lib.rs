//! CoD-AssetForge PBR-to-legacy material baker, pure-Rust DXT/BC5 compression,
//! native T4 IWI v6 & T5 IWI v13 binary codec, UV-aware texture atlassing,
//! OAT material JSON emission, animated camo packing, and QA contact sheets.

pub mod atlas;
pub mod dxt;
pub mod flipbook;
pub mod image_audit;
pub mod iwi;
pub mod pbr_baker;
pub mod pbr_derive;
pub mod qa_sheets;
pub mod techsets;

pub use atlas::{
    deduplicate_materials, is_surface_tiling, pack_texture_atlas, remap_mesh_uvs_for_atlas,
    AtlasInput, AtlasOutput, AtlasPlacement, AtlasRemapReport, DedupeReport,
};
pub use dxt::{
    compute_psnr, decode_a8, decode_bc5, decode_bgr8, decode_bgra8, decode_dxt1, decode_dxt3,
    decode_dxt5, decode_format, decode_l8, decode_la8, downsample_mip_once, encode_a8, encode_bc5,
    encode_bgr8, encode_bgra8, encode_dxt1, encode_dxt3, encode_dxt5, encode_format, encode_l8,
    encode_la8, generate_mipchain, mip_count_2d, mip_count_3d,
};
pub use flipbook::{
    build_video_flipbook, FlipbookLoopMode, FlipbookReceipt, FlipbookSnippets,
    VideoToFlipbookOptions,
};
pub use image_audit::{
    audit_font_file, audit_image_file, audit_images_path, FontFileAudit, ImageAuditIssue,
    ImageAuditMode, ImageAuditOptions, ImageAuditReport, ImageAuditSeverity, ImageFileAudit,
};
pub use iwi::{
    decode_iwi_mip0_to_rgba, encode_rgba_to_iwi, encode_rgba_to_iwi_with_mip0, read_iwi,
    write_iwi_v13, write_iwi_v6, IWI_MAGIC, IWI_V13_HEADER_SIZE, IWI_V6_HEADER_SIZE,
    IWI_VERSION_T4, IWI_VERSION_T5,
};
pub use pbr_baker::{
    bake_pbr_to_legacy, nearest_pow2_clamped, BakedMaterialMaps, LoadedPbrMaps, PbrBakeConfig,
    RgbaImageBuf, MAX_IMAGE_DIM,
};
pub use pbr_derive::{
    decode_dds_mip0_to_rgba, derive_normal_from_diffuse,
    derive_specular_and_roughness_from_diffuse, write_dds_bytes, write_dds_file,
    NormalDeriveKernel, PbrDeriveOptions,
};
pub use qa_sheets::{compute_diff_heatmap, extract_channel_preview, render_pbr_contact_sheet};
pub use techsets::{
    build_animated_camo_spritesheet, emit_oat_material_json, select_preset_key, AnimatedCamoPack,
    T4_STATE_BITS_ENTRY_LEN, T5_STATE_BITS_ENTRY_LEN,
};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use af_core::{
        AfIwiFlags, AfMaterial, AfMaterialClass, AfMaterialRef, AfMesh, AfPixelFormat, AfSurface,
        AfTexture, AfVertex, TargetGame, Vec2,
    };

    use super::*;

    fn workspace_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates dir")
            .parent()
            .expect("workspace root")
            .to_path_buf()
    }

    fn smooth_gradient_image(w: u32, h: u32, with_alpha: bool) -> RgbaImageBuf {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let fy = y as f32 / (h.saturating_sub(1).max(1)) as f32;
            for x in 0..w {
                let fx = x as f32 / (w.saturating_sub(1).max(1)) as f32;
                let r = (30.0 + fx * 200.0).round() as u8;
                let g = (25.0 + fy * 195.0).round() as u8;
                let b = (40.0 + ((fx + fy) * 0.5) * 180.0).round() as u8;
                let a = if with_alpha {
                    (20.0 + (fx * 0.6 + fy * 0.4) * 235.0).round() as u8
                } else {
                    255
                };
                data.extend_from_slice(&[r, g, b, a]);
            }
        }
        RgbaImageBuf::new(w, h, data).expect("gradient")
    }

    fn smooth_normal_image(w: u32, h: u32) -> RgbaImageBuf {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let fy = (y as f32 / (h.saturating_sub(1).max(1)) as f32) * 2.0 - 1.0;
            for x in 0..w {
                let fx = (x as f32 / (w.saturating_sub(1).max(1)) as f32) * 2.0 - 1.0;
                let nx = fx * 0.5;
                let ny = fy * 0.5;
                let nz = (1.0 - nx * nx - ny * ny).sqrt();
                let r = ((nx * 0.5 + 0.5) * 255.0).round() as u8;
                let g = ((ny * 0.5 + 0.5) * 255.0).round() as u8;
                let b = ((nz * 0.5 + 0.5) * 255.0).round() as u8;
                data.extend_from_slice(&[r, g, b, 255]);
            }
        }
        RgbaImageBuf::new(w, h, data).expect("normal")
    }

    #[test]
    fn test_pbr_bake_on_synthetic_fixtures() {
        let tex_dir = workspace_root().join("tests").join("fixtures").join("textures");
        let albedo = RgbaImageBuf::from_file(tex_dir.join("synth_albedo.png")).expect("albedo");
        let normal_gl =
            RgbaImageBuf::from_file(tex_dir.join("synth_normal_gl.png")).expect("normal gl");
        let normal_dx =
            RgbaImageBuf::from_file(tex_dir.join("synth_normal_dx.png")).expect("normal dx");
        let roughness =
            RgbaImageBuf::from_file(tex_dir.join("synth_roughness.png")).expect("roughness");
        let metallic =
            RgbaImageBuf::from_file(tex_dir.join("synth_metallic.png")).expect("metallic");
        let ao = RgbaImageBuf::from_file(tex_dir.join("synth_ao.png")).expect("ao");
        let emissive =
            RgbaImageBuf::from_file(tex_dir.join("synth_emissive.png")).expect("emissive");

        let inputs_gl = LoadedPbrMaps {
            albedo: Some(albedo.clone()),
            normal: Some(normal_gl),
            roughness: Some(roughness.clone()),
            metallic: Some(metallic.clone()),
            ao: Some(ao.clone()),
            emissive: Some(emissive.clone()),
            opacity: None,
        };
        let cfg_gl = PbrBakeConfig {
            normal_is_opengl: true,
            target_game: TargetGame::T5,
            ..Default::default()
        };
        let baked_gl = bake_pbr_to_legacy(&inputs_gl, &cfg_gl).expect("bake gl");

        let inputs_dx = LoadedPbrMaps {
            albedo: Some(albedo),
            normal: Some(normal_dx),
            roughness: Some(roughness),
            metallic: Some(metallic),
            ao: Some(ao),
            emissive: Some(emissive),
            opacity: None,
        };
        let cfg_dx = PbrBakeConfig {
            normal_is_opengl: false,
            target_game: TargetGame::T5,
            ..Default::default()
        };
        let baked_dx = bake_pbr_to_legacy(&inputs_dx, &cfg_dx).expect("bake dx");

        assert_eq!(baked_gl.color.width, baked_dx.color.width);
        assert_eq!(baked_gl.color.height, baked_dx.color.height);
        assert!(baked_gl.emissive.is_some());

        // OpenGL normal flipped to DirectX should closely match DirectX normal fixture!
        let psnr_norm = compute_psnr(&baked_gl.normal, &baked_dx.normal);
        assert!(
            psnr_norm > 35.0,
            "GL->DX flipped normal should match DX fixture, got PSNR {psnr_norm:.2} dB"
        );

        // Specular gloss alpha must be in [1, 255].
        for px in baked_gl.specular_gloss.data.as_chunks::<4>().0 {
            assert!(px[3] >= 1);
        }

        // Verify DXT5nm packing mode (`R=0, G=ny, B=0, A=nx`).
        let cfg_dxt5nm = PbrBakeConfig {
            pack_dxt5nm: true,
            ..cfg_dx
        };
        let baked_nm = bake_pbr_to_legacy(&inputs_dx, &cfg_dxt5nm).expect("bake dxt5nm");
        assert!(baked_nm.normal_packed_dxt5nm);
        for px in baked_nm.normal.data.as_chunks::<4>().0 {
            assert_eq!(px[0], 0);
            assert_eq!(px[2], 0);
        }
    }

    #[test]
    fn test_pbr_2channel_normal_z_reconstruction_and_empty_error() {
        let mut two_ch = RgbaImageBuf::filled(8, 8, [160, 128, 0, 255]).expect("2ch");
        two_ch.set_pixel(0, 0, [128, 128, 0, 255]);
        let baked = bake_pbr_to_legacy(
            &LoadedPbrMaps {
                normal: Some(two_ch),
                ..Default::default()
            },
            &PbrBakeConfig::default(),
        )
        .expect("bake 2ch");
        // Flat normal (128, 128, 0) must reconstruct Z ~= 255.
        assert!(baked.normal.pixel(0, 0)[2] >= 253);
        // Tilted normal (160, 128, 0) must reconstruct Z > 240.
        assert!(baked.normal.pixel(4, 4)[2] >= 240);

        // Empty PBR maps must return Err, never panic.
        assert!(bake_pbr_to_legacy(&LoadedPbrMaps::default(), &PbrBakeConfig::default()).is_err());
    }

    #[test]
    fn test_dxt_bc5_uncompressed_roundtrip_and_psnr() {
        let grad_opaque = smooth_gradient_image(64, 64, false);
        let grad_alpha = smooth_gradient_image(64, 64, true);
        let normal_img = smooth_normal_image(64, 64);

        // DXT1 opaque
        let dxt1_bytes = encode_dxt1(&grad_opaque, false);
        assert_eq!(dxt1_bytes.len(), AfPixelFormat::Dxt1.mip_byte_size(64, 64));
        let dxt1_dec = decode_dxt1(&dxt1_bytes, 64, 64).expect("decode dxt1");
        let psnr_dxt1 = compute_psnr(&grad_opaque, &dxt1_dec);
        assert!(
            psnr_dxt1 > 34.0,
            "DXT1 PSNR too low: {psnr_dxt1:.2} dB"
        );

        // DXT1 1-bit punchthrough alpha
        let mut punch = grad_opaque.clone();
        for y in 0..32 {
            for x in 0..32 {
                let mut p = punch.pixel(x, y);
                p[3] = 0;
                punch.set_pixel(x, y, p);
            }
        }
        let dxt1_a = encode_dxt1(&punch, true);
        let dxt1_a_dec = decode_dxt1(&dxt1_a, 64, 64).expect("decode dxt1 alpha");
        assert_eq!(dxt1_a_dec.pixel(4, 4)[3], 0);
        assert_eq!(dxt1_a_dec.pixel(48, 48)[3], 255);

        // DXT3
        let dxt3_bytes = encode_dxt3(&grad_alpha);
        assert_eq!(dxt3_bytes.len(), AfPixelFormat::Dxt3.mip_byte_size(64, 64));
        let dxt3_dec = decode_dxt3(&dxt3_bytes, 64, 64).expect("decode dxt3");
        let psnr_dxt3 = compute_psnr(&grad_alpha, &dxt3_dec);
        assert!(
            psnr_dxt3 > 32.0,
            "DXT3 PSNR too low: {psnr_dxt3:.2} dB"
        );

        // DXT5
        let dxt5_bytes = encode_dxt5(&grad_alpha);
        assert_eq!(dxt5_bytes.len(), AfPixelFormat::Dxt5.mip_byte_size(64, 64));
        let dxt5_dec = decode_dxt5(&dxt5_bytes, 64, 64).expect("decode dxt5");
        let psnr_dxt5 = compute_psnr(&grad_alpha, &dxt5_dec);
        assert!(
            psnr_dxt5 > 35.0,
            "DXT5 PSNR too low: {psnr_dxt5:.2} dB"
        );

        // BC5 normal map
        let bc5_bytes = encode_bc5(&normal_img);
        assert_eq!(bc5_bytes.len(), AfPixelFormat::Bc5.mip_byte_size(64, 64));
        let bc5_dec = decode_bc5(&bc5_bytes, 64, 64).expect("decode bc5");
        let psnr_bc5 = compute_psnr(&normal_img, &bc5_dec);
        assert!(
            psnr_bc5 > 40.0,
            "BC5 PSNR too low: {psnr_bc5:.2} dB"
        );

        // Also test PSNR on real synthetic fixture texture!
        let tex_dir = workspace_root().join("tests").join("fixtures").join("textures");
        let fixture_albedo =
            RgbaImageBuf::from_file(tex_dir.join("synth_albedo.png")).expect("fixture albedo");
        let fx_dxt5 = encode_dxt5(&fixture_albedo);
        let fx_dec =
            decode_dxt5(&fx_dxt5, fixture_albedo.width, fixture_albedo.height).expect("dec");
        let fx_psnr = compute_psnr(&fixture_albedo, &fx_dec);
        assert!(
            fx_psnr > 30.0,
            "Fixture albedo DXT5 PSNR too low: {fx_psnr:.2} dB"
        );

        // Uncompressed formats round-trip
        let bgra = encode_bgra8(&grad_alpha);
        let bgra_dec = decode_bgra8(&bgra, 64, 64).expect("bgra");
        assert_eq!(bgra_dec, grad_alpha);

        let bgr = encode_bgr8(&grad_opaque);
        let bgr_dec = decode_bgr8(&bgr, 64, 64).expect("bgr");
        assert_eq!(bgr_dec, grad_opaque);

        let la = encode_la8(&grad_alpha);
        let la_dec = decode_la8(&la, 64, 64).expect("la");
        assert_eq!(la_dec.pixel(10, 10)[3], grad_alpha.pixel(10, 10)[3]);

        let l8 = encode_l8(&grad_opaque);
        let l8_dec = decode_l8(&l8, 64, 64).expect("l8");
        assert_eq!(l8_dec.pixel(10, 10)[0], l8_dec.pixel(10, 10)[1]);

        let a8 = encode_a8(&grad_alpha);
        let a8_dec = decode_a8(&a8, 64, 64).expect("a8");
        assert_eq!(a8_dec.pixel(10, 10)[3], grad_alpha.pixel(10, 10)[3]);

        // Tiny / non-pow2 dimensions (1x1, 3x5) must never panic.
        for &(w, h) in &[(1, 1), (2, 2), (3, 5), (7, 13)] {
            let tiny = smooth_gradient_image(w, h, true);
            let mips = generate_mipchain(&tiny, false, false);
            assert_eq!(mips.len(), mip_count_2d(w, h));
            assert_eq!(mips.last().expect("last").width, 1);
            assert_eq!(mips.last().expect("last").height, 1);

            for fmt in [
                AfPixelFormat::Dxt1,
                AfPixelFormat::Dxt3,
                AfPixelFormat::Dxt5,
                AfPixelFormat::Bc5,
                AfPixelFormat::Bgra8,
            ] {
                let enc = encode_format(&tiny, fmt).expect("encode tiny");
                let dec = decode_format(&enc, w, h, fmt).expect("decode tiny");
                assert_eq!(dec.width, w);
                assert_eq!(dec.height, h);
            }
        }
    }

    #[test]
    fn test_mipchain_normal_renormalization() {
        let normal = smooth_normal_image(32, 32);
        let mips = generate_mipchain(&normal, true, false);
        assert_eq!(mips.len(), 6); // 32, 16, 8, 4, 2, 1
        for mip in &mips {
            for px in mip.data.as_chunks::<4>().0 {
                let nx = px[0] as f32 / 255.0 * 2.0 - 1.0;
                let ny = px[1] as f32 / 255.0 * 2.0 - 1.0;
                let nz = px[2] as f32 / 255.0 * 2.0 - 1.0;
                let len = (nx * nx + ny * ny + nz * nz).sqrt();
                assert!(
                    (len - 1.0).abs() < 0.04,
                    "mip normal vector not unit length: len={len}"
                );
            }
        }
    }

    #[test]
    fn test_iwi_v6_and_v13_exact_headers_picmip_and_roundtrip() {
        let img = smooth_gradient_image(32, 16, true);

        // T4 IWI v6 (28-byte header, 4 picmip slots)
        let v6_bytes =
            encode_rgba_to_iwi(&img, AfPixelFormat::Dxt5, TargetGame::T4, 0, false).expect("v6");
        assert_eq!(&v6_bytes[0..3], b"IWi");
        assert_eq!(v6_bytes[3], 6);
        assert_eq!(v6_bytes[4], AfPixelFormat::Dxt5.iwi_format_id() as u8);
        assert_eq!(u16::from_le_bytes([v6_bytes[6], v6_bytes[7]]), 32);
        assert_eq!(u16::from_le_bytes([v6_bytes[8], v6_bytes[9]]), 16);
        assert_eq!(u16::from_le_bytes([v6_bytes[10], v6_bytes[11]]), 1);

        // Verify exact cumulative fileSizeForPicmip table for 32x16 DXT5 (6 mips: 32x16, 16x8, 8x4, 4x2, 2x1, 1x1):
        // mip 5 (1x1)=16, mip 4 (2x1)=16, mip 3 (4x2)=16, mip 2 (8x4)=32, mip 1 (16x8)=128, mip 0 (32x16)=512
        let expected_p3 = IWI_V6_HEADER_SIZE + 16 + 16 + 16; // 76
        let expected_p2 = expected_p3 + 32; // 108
        let expected_p1 = expected_p2 + 128; // 236
        let expected_p0 = expected_p1 + 512; // 748
        assert_eq!(u32::from_le_bytes(v6_bytes[12..16].try_into().unwrap()), expected_p0 as u32);
        assert_eq!(u32::from_le_bytes(v6_bytes[16..20].try_into().unwrap()), expected_p1 as u32);
        assert_eq!(u32::from_le_bytes(v6_bytes[20..24].try_into().unwrap()), expected_p2 as u32);
        assert_eq!(u32::from_le_bytes(v6_bytes[24..28].try_into().unwrap()), expected_p3 as u32);
        assert_eq!(v6_bytes.len(), expected_p0);

        let (v6_tex, v6_ver) = read_iwi(&v6_bytes).expect("read v6");
        assert_eq!(v6_ver, 6);
        assert_eq!(v6_tex.width, 32);
        assert_eq!(v6_tex.height, 16);
        assert_eq!(v6_tex.mipmaps.len(), 6);
        assert_eq!(write_iwi_v6(&v6_tex).expect("rewrite v6"), v6_bytes);

        let (v6_mip0, ver, fmt) = decode_iwi_mip0_to_rgba(&v6_bytes).expect("decode v6 mip0");
        assert_eq!(ver, 6);
        assert_eq!(fmt, AfPixelFormat::Dxt5);
        assert!(compute_psnr(&img, &v6_mip0) > 33.0);

        // T5 IWI v13 (48-byte header, 8 picmip slots)
        let v13_bytes = encode_rgba_to_iwi(
            &img,
            AfPixelFormat::Bc5,
            TargetGame::T5,
            AfIwiFlags::CLAMP_U | AfIwiFlags::CLAMP_V,
            true,
        )
        .expect("v13");
        assert_eq!(&v13_bytes[0..3], b"IWi");
        assert_eq!(v13_bytes[3], 13);
        assert_eq!(v13_bytes[4], AfPixelFormat::Bc5.iwi_format_id() as u8);
        assert_eq!(v13_bytes[5], AfIwiFlags::CLAMP_U | AfIwiFlags::CLAMP_V);
        let p0 = u32::from_le_bytes(v13_bytes[16..20].try_into().unwrap()) as usize;
        assert_eq!(p0, v13_bytes.len());
        // Unused picmip slots (k = 6, 7 for 6-mip texture) must be 0.
        assert_eq!(u32::from_le_bytes(v13_bytes[40..44].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(v13_bytes[44..48].try_into().unwrap()), 0);

        let (v13_tex, v13_ver) = read_iwi(&v13_bytes).expect("read v13");
        assert_eq!(v13_ver, 13);
        assert_eq!(write_iwi_v13(&v13_tex).expect("rewrite v13"), v13_bytes);

        // NOMIPMAPS single-mip IWI
        let nomip = encode_rgba_to_iwi(
            &img,
            AfPixelFormat::Bgra8,
            TargetGame::T5,
            AfIwiFlags::NOMIPMAPS,
            false,
        )
        .expect("nomip");
        let (nomip_tex, _) = read_iwi(&nomip).expect("read nomip");
        assert_eq!(nomip_tex.mipmaps.len(), 1);
        assert_eq!(nomip.len(), IWI_V13_HEADER_SIZE + 32 * 16 * 4);

        // Corrupt/hostile inputs must never panic and must return Err.
        assert!(read_iwi(&[]).is_err());
        assert!(read_iwi(b"NOPE").is_err());
        assert!(read_iwi(b"IWi\x06short").is_err());
        assert!(read_iwi(b"IWi\x99xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx").is_err());
        let mut bad_picmip = v6_bytes.clone();
        bad_picmip[12] ^= 0xFF;
        assert!(read_iwi(&bad_picmip).is_err());
        assert!(read_iwi(&v6_bytes[..v6_bytes.len() - 4]).is_err());
        let mut trailing = v6_bytes.clone();
        trailing.push(0xAA);
        assert!(read_iwi(&trailing).is_err());

        // Zero-dim texture rejected cleanly.
        let zero_tex = AfTexture {
            width: 0,
            height: 16,
            ..Default::default()
        };
        assert!(write_iwi_v6(&zero_tex).is_err());
        assert!(write_iwi_v13(&zero_tex).is_err());
    }

    #[test]
    fn test_atlas_tiling_rejection_packing_and_material_dedupe() {
        let tex_dir = workspace_root().join("tests").join("fixtures").join("textures");
        let a = RgbaImageBuf::from_file(tex_dir.join("atlas_mat_a.png")).expect("mat a");
        let b = RgbaImageBuf::from_file(tex_dir.join("atlas_mat_b.png")).expect("mat b");
        let c = RgbaImageBuf::from_file(tex_dir.join("atlas_mat_c.png")).expect("mat c");

        let atlas_out = pack_texture_atlas(
            &[
                AtlasInput {
                    material_index: 0,
                    name: "mat_a".into(),
                    image: a.clone(),
                },
                AtlasInput {
                    material_index: 1,
                    name: "mat_b".into(),
                    image: b.clone(),
                },
                AtlasInput {
                    material_index: 2,
                    name: "mat_c".into(),
                    image: c.clone(),
                },
            ],
            512,
            4,
        )
        .expect("pack atlas");

        assert!(atlas_out.atlas.width.is_power_of_two());
        assert!(atlas_out.atlas.height.is_power_of_two());
        assert_eq!(atlas_out.placements.len(), 3);
        assert!(atlas_out.occupancy > 0.0 && atlas_out.occupancy <= 1.0);

        // Verify gutter extrusion copied edge pixels into the border.
        let p0 = &atlas_out.placements[0];
        assert_eq!(
            atlas_out.atlas.pixel(p0.x - 1, p0.y),
            atlas_out.atlas.pixel(p0.x, p0.y)
        );
        assert_eq!(
            atlas_out.atlas.pixel(p0.x, p0.y - 1),
            atlas_out.atlas.pixel(p0.x, p0.y)
        );

        let non_tiling_surface = AfSurface {
            name: "safe_panel".into(),
            material_index: 0,
            vertices: vec![
                AfVertex {
                    uv: Vec2::new(0.0, 0.0),
                    ..Default::default()
                },
                AfVertex {
                    uv: Vec2::new(1.0, 0.5),
                    ..Default::default()
                },
                AfVertex {
                    uv: Vec2::new(0.5, 1.0),
                    ..Default::default()
                },
            ],
            triangles: vec![[0, 1, 2]],
            hideable_sight: false,
        };
        let tiling_surface = AfSurface {
            name: "tiling_brick".into(),
            material_index: 1,
            vertices: vec![
                AfVertex {
                    uv: Vec2::new(0.0, 0.0),
                    ..Default::default()
                },
                AfVertex {
                    uv: Vec2::new(2.5, 0.0),
                    ..Default::default()
                },
                AfVertex {
                    uv: Vec2::new(0.0, -0.5),
                    ..Default::default()
                },
            ],
            triangles: vec![[0, 1, 2]],
            hideable_sight: false,
        };

        assert!(!is_surface_tiling(&non_tiling_surface, 0.01));
        assert!(is_surface_tiling(&tiling_surface, 0.01));

        let mut mesh = AfMesh {
            name: "atlas_test_mesh".into(),
            surfaces: vec![non_tiling_surface, tiling_surface],
            materials: vec![
                AfMaterialRef {
                    name: "mtl_a".into(),
                    mat_type: "lit".into(),
                    color_map: "tex_a".into(),
                    normal_map: "tex_a_n".into(),
                    specular_map: "tex_a_s".into(),
                    emissive_map: String::new(),
                },
                AfMaterialRef {
                    name: "mtl_b".into(),
                    mat_type: "lit".into(),
                    color_map: "tex_b".into(),
                    normal_map: "tex_b_n".into(),
                    specular_map: "tex_b_s".into(),
                    emissive_map: String::new(),
                },
                AfMaterialRef {
                    name: "mtl_a_duplicate".into(),
                    mat_type: "LIT".into(),
                    color_map: "TEX_A".into(),
                    normal_map: "tex_a_n".into(),
                    specular_map: "tex_a_s".into(),
                    emissive_map: String::new(),
                },
            ],
            ..Default::default()
        };

        let remap = remap_mesh_uvs_for_atlas(&mut mesh, &atlas_out, 0.01).expect("remap");
        assert_eq!(remap.remapped_surfaces, vec![0]);
        assert_eq!(remap.skipped_tiling_surfaces, vec![1]);
        // Surface 1 UVs must remain untouched!
        assert_eq!(mesh.surfaces[1].vertices[1].uv.x, 2.5);
        // Surface 0 UVs must now lie within placement 0's sub-rectangle.
        assert!((mesh.surfaces[0].vertices[0].uv.x - p0.u_offset).abs() < 1e-6);
        assert!((mesh.surfaces[0].vertices[1].uv.x - (p0.u_offset + p0.u_scale)).abs() < 1e-6);

        // Deduplicate materials (material 2 duplicates material 0).
        mesh.surfaces.push(AfSurface {
            name: "dup_user".into(),
            material_index: 2,
            ..Default::default()
        });
        let dedupe = deduplicate_materials(&mut mesh);
        assert_eq!(dedupe.original_count, 3);
        assert_eq!(dedupe.deduplicated_count, 2);
        assert_eq!(dedupe.merged_count, 1);
        assert_eq!(mesh.materials.len(), 2);
        assert_eq!(mesh.surfaces[2].material_index, 0);
    }

    #[test]
    fn test_oat_material_json_t4_and_t5_and_animated_camo() {
        let presets_dir = workspace_root().join("presets").join("techsets");
        let t5_preset: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(presets_dir.join("t5_techsets.json")).expect("read t5"),
        )
        .expect("parse t5");
        let t4_preset: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(presets_dir.join("t4_techsets.json")).expect("read t4"),
        )
        .expect("parse t4");

        // T5 WeaponHero material
        let t5_mat = AfMaterial {
            name: "mtl_wpn_test_hero".into(),
            class: AfMaterialClass::WeaponHero,
            target: TargetGame::T5,
            techset: "mc_l_sm_r0c0n0s0_wpn_clrdtl_hero".into(),
            color_map: "wpn_test_c".into(),
            normal_map: Some("wpn_test_n".into()),
            specular_map: Some("wpn_test_s".into()),
            emissive_map: None,
            detail_map: Some("camo_detail_c".into()),
            alpha_test: None,
            two_sided: false,
            uv_scroll: None,
            atlas_grid: None,
        };
        let t5_json = emit_oat_material_json(&t5_mat, &t5_preset).expect("emit t5");
        assert_eq!(t5_json["_game"], "t5");
        assert_eq!(t5_json["_type"], "material");
        assert_eq!(t5_json["stateBitsEntry"].as_array().expect("sbe").len(), 130);
        assert!(t5_json.get("layeredSurfaceTypes").is_some());

        // T4 AlphaCutout material: must have 59 stateBitsEntry, alphaTest="lt128", NO layeredSurfaceTypes!
        let t4_mat = AfMaterial {
            name: "mtl_t4_foliage".into(),
            class: AfMaterialClass::AlphaCutout,
            target: TargetGame::T4,
            techset: "mc_l_sm_t0c0n0s0".into(),
            color_map: "foliage_c".into(),
            normal_map: Some("foliage_n".into()),
            specular_map: Some("foliage_s".into()),
            emissive_map: None,
            detail_map: None,
            alpha_test: None,
            two_sided: true,
            uv_scroll: None,
            atlas_grid: None,
        };
        let t4_json = emit_oat_material_json(&t4_mat, &t4_preset).expect("emit t4");
        assert_eq!(t4_json["_game"], "t4");
        assert_eq!(t4_json["stateBitsEntry"].as_array().expect("sbe").len(), 59);
        assert!(t4_json.get("layeredSurfaceTypes").is_none());
        let sb0 = &t4_json["stateBits"][0];
        assert_eq!(sb0["alphaTest"], "lt128");
        assert_eq!(sb0["cullFace"], "none");

        // Animated camo spritesheet from 4 fixture frames
        let tex_dir = workspace_root().join("tests").join("fixtures").join("textures");
        let frames: Vec<RgbaImageBuf> = (0..4)
            .map(|i| {
                RgbaImageBuf::from_file(tex_dir.join(format!("camo_frame_{i}.png")))
                    .expect("camo frame")
            })
            .collect();
        let pack =
            build_animated_camo_spritesheet(&frames, 2, 2, 12.0, TargetGame::T5).expect("camo");
        assert!(pack.spritesheet.width.is_power_of_two());
        assert!(pack.spritesheet.height.is_power_of_two());
        assert!(pack.sw4_flipbook_material.is_some());
        assert!(pack.sw4_embers_material.is_some());

        let scroll_json =
            emit_oat_material_json(&pack.scroll_material, &t5_preset).expect("scroll json");
        assert_eq!(scroll_json["techniqueSet"], "mc_unlit_replace");
        assert_eq!(scroll_json["textureAtlas"]["columns"], 2);
        assert_eq!(scroll_json["textureAtlas"]["rows"], 2);

        let sw4_json = emit_oat_material_json(
            pack.sw4_flipbook_material.as_ref().expect("sw4"),
            &t5_preset,
        )
        .expect("sw4 json");
        assert_eq!(sw4_json["techniqueSet"], "mc_sw4_3d_animated_unlit");
    }

    #[test]
    fn test_qa_contact_sheet_and_diff_heatmap_png() {
        let orig = smooth_gradient_image(64, 64, false);
        let enc = encode_dxt1(&orig, false);
        let dec = decode_dxt1(&enc, 64, 64).expect("dec");
        let diff = compute_diff_heatmap(&orig, &dec, 8.0).expect("diff");
        let red_ch = extract_channel_preview(&orig, 0);

        let sheet = render_pbr_contact_sheet(
            "DXT1 QA SHEET",
            &[
                ("ORIG", &orig),
                ("DXT1", &dec),
                ("DIFF 8X", &diff),
                ("RED CH", &red_ch),
            ],
        )
        .expect("sheet");

        let png_bytes = sheet.encode_png().expect("encode png");
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = RgbaImageBuf::from_bytes(&png_bytes).expect("decode png");
        assert_eq!(decoded.width, sheet.width);
        assert_eq!(decoded.height, sheet.height);
    }

    #[test]
    fn test_iwi_cubemap_volmap_and_image_edge_cases() {
        // Cubemap IWI v6 (6 faces, NOMIPMAPS, 4x4 DXT1 -> 6 * 8 = 48 payload bytes)
        let cube = AfTexture {
            name: "sky_cube".into(),
            width: 4,
            height: 4,
            depth: 1,
            format: AfPixelFormat::Dxt1,
            flags: AfIwiFlags::CUBEMAP | AfIwiFlags::NOMIPMAPS,
            gamma: 0.0,
            mipmaps: vec![vec![0x5Au8; 6 * 8]],
        };
        let cube_bytes = write_iwi_v6(&cube).expect("cube v6");
        assert_eq!(cube_bytes.len(), IWI_V6_HEADER_SIZE + 48);
        let (cube_rt, ver) = read_iwi(&cube_bytes).expect("read cube v6");
        assert_eq!(ver, 6);
        assert_eq!(cube_rt.mipmaps[0], cube.mipmaps[0]);

        // 3D Volmap IWI v13 (4x4x4 BGRA8, NOMIPMAPS -> 4*4*4*4 = 256 payload bytes)
        let vol = AfTexture {
            name: "lut_vol".into(),
            width: 4,
            height: 4,
            depth: 4,
            format: AfPixelFormat::Bgra8,
            flags: AfIwiFlags::VOLMAP | AfIwiFlags::NOMIPMAPS,
            gamma: 2.2,
            mipmaps: vec![vec![0xCCu8; 256]],
        };
        let vol_bytes = write_iwi_v13(&vol).expect("vol v13");
        assert_eq!(vol_bytes.len(), IWI_V13_HEADER_SIZE + 256);
        let (vol_rt, ver13) = read_iwi(&vol_bytes).expect("read vol v13");
        assert_eq!(ver13, 13);
        assert_eq!(vol_rt.depth, 4);
        assert_eq!(vol_rt.mipmaps[0], vol.mipmaps[0]);

        // Reject Rgba16F in v6, accept in v13.
        let hdr = AfTexture {
            name: "hdr_tex".into(),
            width: 2,
            height: 2,
            depth: 1,
            format: AfPixelFormat::Rgba16F,
            flags: AfIwiFlags::NOMIPMAPS,
            gamma: 1.0,
            mipmaps: vec![vec![0u8; 2 * 2 * 8]],
        };
        assert!(write_iwi_v6(&hdr).is_err());
        let hdr_v13 = write_iwi_v13(&hdr).expect("hdr v13");
        let (hdr_rt, _) = read_iwi(&hdr_v13).expect("read hdr v13");
        assert_eq!(hdr_rt.format, AfPixelFormat::Rgba16F);

        // Corrupt image bytes and invalid dimensions must return Err without panicking.
        assert!(RgbaImageBuf::from_bytes(&[]).is_err());
        assert!(RgbaImageBuf::from_bytes(b"not an image").is_err());
        assert!(RgbaImageBuf::new(0, 8, vec![]).is_err());
        assert!(RgbaImageBuf::new(MAX_IMAGE_DIM + 1, 1, vec![]).is_err());
        assert!(RgbaImageBuf::new(4, 4, vec![0u8; 10]).is_err());

        // Non-pow2 resize_to_pow2
        let np2 = smooth_gradient_image(30, 50, false);
        let p2 = np2.resize_to_pow2(64, false).expect("pow2");
        assert!(p2.width.is_power_of_two() && p2.width <= 64);
        assert!(p2.height.is_power_of_two() && p2.height <= 64);
    }

    #[test]
    fn test_streaming_iwi_with_mip0_matches_mipchain_byte_exact() {
        for &(w, h) in &[(1, 1), (37, 19), (64, 32), (256, 128)] {
            let color = smooth_gradient_image(w, h, true);
            let normal = smooth_normal_image(w, h);

            for &(target, fmt, is_normal, flags) in &[
                (TargetGame::T4, AfPixelFormat::Dxt1, false, 0u8),
                (TargetGame::T5, AfPixelFormat::Dxt5, false, 0u8),
                (
                    TargetGame::T5,
                    AfPixelFormat::Bc5,
                    true,
                    AfIwiFlags::CLAMP_U | AfIwiFlags::CLAMP_V,
                ),
                (
                    TargetGame::T4,
                    AfPixelFormat::Bgra8,
                    false,
                    AfIwiFlags::NOMIPMAPS,
                ),
            ] {
                let img = if is_normal { &normal } else { &color };
                let (stream_iwi, stream_mip0) =
                    encode_rgba_to_iwi_with_mip0(img, fmt, target, flags, is_normal)
                        .expect("stream iwi");
                let plain_iwi =
                    encode_rgba_to_iwi(img, fmt, target, flags, is_normal).expect("plain iwi");
                assert_eq!(stream_iwi, plain_iwi);

                // Compare byte-for-byte against explicit generate_mipchain + write_iwi_*.
                let nomip = (flags & AfIwiFlags::NOMIPMAPS) != 0;
                let chain = generate_mipchain(img, is_normal, nomip);
                let encoded: Vec<Vec<u8>> = chain
                    .iter()
                    .map(|m| encode_format(m, fmt).expect("encode mip"))
                    .collect();
                let tex = AfTexture {
                    name: String::new(),
                    width: w as u16,
                    height: h as u16,
                    depth: 1,
                    format: fmt,
                    flags,
                    gamma: 0.0,
                    mipmaps: encoded,
                };
                let ref_iwi = match target {
                    TargetGame::T4 => write_iwi_v6(&tex).expect("ref v6"),
                    TargetGame::T5 => write_iwi_v13(&tex).expect("ref v13"),
                };
                assert_eq!(
                    stream_iwi, ref_iwi,
                    "streaming IWI mismatch for {w}x{h} {fmt:?} {target:?}"
                );
                assert_eq!(stream_mip0, tex.mipmaps[0]);

                // Decoding returned mip0 directly must match decode_iwi_mip0_to_rgba pixel-for-pixel.
                let dec_direct = decode_format(&stream_mip0, w, h, fmt).expect("direct decode");
                let (dec_iwi, _, _) = decode_iwi_mip0_to_rgba(&stream_iwi).expect("iwi decode");
                assert_eq!(dec_direct, dec_iwi);
            }
        }
    }

    #[test]
    fn test_fast_downsample_2x2_parity_color_and_normal() {
        for &(w, h) in &[(64u32, 64u32), (512u32, 256u32)] {
            let color = smooth_gradient_image(w, h, true);
            let down = downsample_mip_once(&color, w / 2, h / 2, false);
            assert_eq!(down.width, w / 2);
            assert_eq!(down.height, h / 2);

            for dy in 0..(h / 2) {
                for dx in 0..(w / 2) {
                    let p00 = color.pixel(dx * 2, dy * 2);
                    let p10 = color.pixel(dx * 2 + 1, dy * 2);
                    let p01 = color.pixel(dx * 2, dy * 2 + 1);
                    let p11 = color.pixel(dx * 2 + 1, dy * 2 + 1);
                    let got = down.pixel(dx, dy);
                    for c in 0..4 {
                        let expected = ((p00[c] as u32
                            + p10[c] as u32
                            + p01[c] as u32
                            + p11[c] as u32
                            + 2)
                            / 4) as u8;
                        assert_eq!(got[c], expected);
                    }
                }
            }

            let normal = smooth_normal_image(w, h);
            let down_n = downsample_mip_once(&normal, w / 2, h / 2, true);
            for px in down_n.data.as_chunks::<4>().0 {
                let nx = px[0] as f32 / 255.0 * 2.0 - 1.0;
                let ny = px[1] as f32 / 255.0 * 2.0 - 1.0;
                let nz = px[2] as f32 / 255.0 * 2.0 - 1.0;
                let len = (nx * nx + ny * ny + nz * nz).sqrt();
                assert!((len - 1.0).abs() < 0.03, "normal mip not unit length: {len}");
            }
        }
    }

    #[test]
    fn test_bc4_extremes_and_solid_nearsolid_fastpaths() {
        // 1. Solid & near-solid RGB blocks (within <= 2 levels per channel).
        let mut solid_blocks = RgbaImageBuf::filled(32, 32, [127, 83, 211, 255]).expect("solid");
        for y in 0..16 {
            for x in 0..16 {
                let dr = (x % 3) as u8;
                let dg = (y % 3) as u8;
                let db = ((x + y) % 3) as u8;
                solid_blocks.set_pixel(x, y, [126 + dr, 82 + dg, 210 + db, 255]);
            }
        }
        let dxt1 = encode_dxt1(&solid_blocks, true);
        let dxt1_dec = decode_dxt1(&dxt1, 32, 32).expect("decode solid dxt1");
        // Verify zero accidental 1-bit punchthrough transparency on opaque near-solid blocks.
        for px in dxt1_dec.data.as_chunks::<4>().0 {
            assert_eq!(px[3], 255);
        }
        let solid_psnr = compute_psnr(&solid_blocks, &dxt1_dec);
        assert!(
            solid_psnr > 44.0,
            "Solid/near-solid DXT1 PSNR too low: {solid_psnr:.2} dB"
        );

        // 2. DXT5 alpha block with {0, 255} extremes + tight interior cluster (triggers 6-level mode).
        let mut ext_img = RgbaImageBuf::filled(8, 8, [100, 150, 200, 124]).expect("ext");
        ext_img.set_pixel(0, 0, [100, 150, 200, 0]);
        ext_img.set_pixel(1, 0, [100, 150, 200, 255]);
        ext_img.set_pixel(2, 0, [100, 150, 200, 120]);
        ext_img.set_pixel(3, 0, [100, 150, 200, 128]);
        // Binary-only extreme block (0 and 255 only).
        for y in 4..8 {
            for x in 0..4 {
                let a = if (x + y) % 2 == 0 { 0 } else { 255 };
                ext_img.set_pixel(x, y, [80, 90, 100, a]);
            }
        }
        let dxt5 = encode_dxt5(&ext_img);
        let dxt5_dec = decode_dxt5(&dxt5, 8, 8).expect("decode ext dxt5");
        assert_eq!(dxt5_dec.pixel(0, 0)[3], 0);
        assert_eq!(dxt5_dec.pixel(1, 0)[3], 255);
        assert!((dxt5_dec.pixel(2, 0)[3] as i32 - 120).abs() <= 1);
        assert!((dxt5_dec.pixel(3, 0)[3] as i32 - 128).abs() <= 1);
        for y in 4..8 {
            for x in 0..4 {
                let expected = if (x + y) % 2 == 0 { 0 } else { 255 };
                assert_eq!(dxt5_dec.pixel(x, y)[3], expected);
            }
        }
    }

    struct TestTempDir(PathBuf);

    impl TestTempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "af_materials_test_{label}_{}_{}",
                std::process::id(),
                id
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create test temp dir");
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn build_minimal_valid_ttf() -> Vec<u8> {
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm = 1000
        let hhea = vec![0u8; 36];
        let mut maxp = vec![0u8; 32];
        maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&42u16.to_be_bytes()); // numGlyphs = 42
        let mut cmap = vec![0u8; 24];
        cmap[2..4].copy_from_slice(&1u16.to_be_bytes()); // numTables = 1
        cmap[4..6].copy_from_slice(&3u16.to_be_bytes()); // platformID = 3 (Windows)
        cmap[6..8].copy_from_slice(&1u16.to_be_bytes()); // encodingID = 1 (Unicode BMP)
        cmap[8..12].copy_from_slice(&12u32.to_be_bytes()); // subtable offset = 12
        let loca = vec![0u8; 16];
        let glyf = vec![0u8; 16];

        let table_defs: [([u8; 4], &[u8]); 6] = [
            (*b"cmap", &cmap),
            (*b"glyf", &glyf),
            (*b"head", &head),
            (*b"hhea", &hhea),
            (*b"loca", &loca),
            (*b"maxp", &maxp),
        ];

        let num_tables = table_defs.len() as u16;
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]); // TrueType sfntVersion
        out.extend_from_slice(&num_tables.to_be_bytes());
        out.extend_from_slice(&[0u8; 6]); // searchRange, entrySelector, rangeShift

        let mut data_offset = 12usize + table_defs.len() * 16;
        for (tag, payload) in &table_defs {
            out.extend_from_slice(tag);
            out.extend_from_slice(&0u32.to_be_bytes()); // checksum
            out.extend_from_slice(&(data_offset as u32).to_be_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            data_offset += (payload.len() + 3) & !3;
        }
        for (_, payload) in &table_defs {
            out.extend_from_slice(payload);
            while out.len() % 4 != 0 {
                out.push(0);
            }
        }
        out
    }

    #[test]
    fn test_pbr_derive_normals_spec_rough_and_dds_roundtrip() {
        // Build a bright raised circular bump on a mid-gray background.
        let mut bump = RgbaImageBuf::filled(64, 64, [90, 90, 90, 255]).expect("bump");
        for y in 0..64u32 {
            for x in 0..64u32 {
                let dx = x as f32 - 31.5;
                let dy = y as f32 - 31.5;
                let r = (dx * dx + dy * dy).sqrt();
                if r < 18.0 {
                    let h = ((1.0 - r / 18.0) * 140.0).round() as u8;
                    let v = 90u8.saturating_add(h);
                    bump.set_pixel(x, y, [v, v.saturating_sub(10), v.saturating_sub(20), 255]);
                }
            }
        }

        let opts_dx = PbrDeriveOptions {
            normal_strength: 4.0,
            opengl_y: false,
            tileable: true,
            base_roughness: 0.55,
            kernel: NormalDeriveKernel::Scharr,
        };
        let opts_gl = PbrDeriveOptions {
            opengl_y: true,
            ..opts_dx.clone()
        };
        let opts_sobel = PbrDeriveOptions {
            kernel: NormalDeriveKernel::Sobel,
            tileable: false,
            ..opts_dx.clone()
        };

        let n_dx = derive_normal_from_diffuse(&bump, &opts_dx);
        let n_gl = derive_normal_from_diffuse(&bump, &opts_gl);
        let n_sobel = derive_normal_from_diffuse(&bump, &opts_sobel);

        assert_eq!(n_dx.width, 64);
        assert_eq!(n_dx.height, 64);
        assert_eq!(n_sobel.width, 64);

        // Top slope of bright bump (x=32, y=20): DX green < 128, GL green > 128.
        let top_dx = n_dx.pixel(32, 20);
        let top_gl = n_gl.pixel(32, 20);
        assert!(top_dx[1] < 120, "expected DX top slope G < 120, got {}", top_dx[1]);
        assert!(top_gl[1] > 135, "expected GL top slope G > 135, got {}", top_gl[1]);
        assert_eq!(top_dx[0], top_gl[0]);
        assert!((top_dx[1] as i32 + top_gl[1] as i32 - 255).abs() <= 1);
        assert_eq!(top_dx[3], 255);

        // Flat corner pixel must have neutral normal ~(128, 128, 255).
        let flat = n_dx.pixel(2, 2);
        assert!((flat[0] as i32 - 128).abs() <= 1);
        assert!((flat[1] as i32 - 128).abs() <= 1);
        assert!(flat[2] >= 254);

        // Specular & roughness derivation checks.
        let (spec, rough) = derive_specular_and_roughness_from_diffuse(&bump, &opts_dx);
        assert_eq!(spec.width, 64);
        assert_eq!(rough.width, 64);
        for px in rough.data.as_chunks::<4>().0 {
            assert_eq!(px[0], px[1]);
            assert_eq!(px[1], px[2]);
            assert_eq!(px[3], 255);
        }
        // Bright raised peak should have lower roughness and higher specular than flat background.
        let peak_rough = rough.pixel(32, 32)[0];
        let bg_rough = rough.pixel(2, 2)[0];
        assert!(
            peak_rough < bg_rough,
            "expected raised peak roughness {peak_rough} < bg roughness {bg_rough}"
        );
        assert!(spec.pixel(32, 32)[0] > spec.pixel(2, 2)[0]);

        // DirectX DDS round-trip across DXT1, DXT3, DXT5, BGRA8.
        let grad_alpha = smooth_gradient_image(64, 32, true);
        let tmp = TestTempDir::new("dds_rt");
        for &(fmt, expect_alpha, min_psnr) in &[
            (AfPixelFormat::Dxt1, false, 30.0),
            (AfPixelFormat::Dxt3, true, 30.0),
            (AfPixelFormat::Dxt5, true, 34.0),
            (AfPixelFormat::Bgra8, true, 90.0),
        ] {
            let dds_path = tmp.path().join(format!("test_{fmt:?}.dds"));
            let written = write_dds_file(&dds_path, &grad_alpha, fmt, true, false).expect("dds");
            let bytes = std::fs::read(&dds_path).expect("read dds");
            assert_eq!(written, bytes.len());
            assert_eq!(&bytes[0..4], b"DDS ");

            let (dec, has_alpha) = decode_dds_mip0_to_rgba(&bytes).expect("decode dds");
            assert_eq!(has_alpha, expect_alpha);
            assert_eq!(dec.width, 64);
            assert_eq!(dec.height, 32);
            if fmt == AfPixelFormat::Bgra8 {
                assert_eq!(dec, grad_alpha);
            } else if fmt == AfPixelFormat::Dxt1 {
                // Compare RGB PSNR against opaque version.
                let opaque = smooth_gradient_image(64, 32, false);
                let dds_opaque =
                    write_dds_bytes(&opaque, AfPixelFormat::Dxt1, false, false).expect("dxt1");
                let (dec_op, ha) = decode_dds_mip0_to_rgba(&dds_opaque).expect("dec dxt1");
                assert!(!ha);
                assert!(compute_psnr(&opaque, &dec_op) > min_psnr);
            } else {
                assert!(compute_psnr(&grad_alpha, &dec) > min_psnr);
            }
        }

        // Corrupt/truncated DDS must return Err without panicking.
        assert!(decode_dds_mip0_to_rgba(&[]).is_err());
        assert!(decode_dds_mip0_to_rgba(b"NOPE").is_err());
        assert!(decode_dds_mip0_to_rgba(&[0u8; 128]).is_err());
    }

    #[test]
    fn test_image_and_font_audit_all_detectors() {
        let tmp = TestTempDir::new("audit_suite");

        // 1. Clean transparent RGBA icon -> PASS
        let mut clean_icon = RgbaImageBuf::filled(64, 64, [0, 0, 0, 0]).expect("clean icon");
        for y in 16..48 {
            for x in 16..48 {
                let r = (120 + (x - 16) * 3) as u8;
                let g = (40 + (y - 16) * 4) as u8;
                clean_icon.set_pixel(x, y, [r, g, 180, 255]);
            }
        }
        let clean_icon_path = tmp.path().join("perk_clean_icon.png");
        clean_icon.save_png(&clean_icon_path).expect("save clean icon");

        // 2. Fake checkerboard PNG (opaque 8x8 gray checkerboard behind an emblem) -> FAIL FAKE_CHECKERBOARD_BG
        let mut fake_cb = RgbaImageBuf::filled(64, 64, [255, 255, 255, 255]).expect("cb");
        for y in 0..64 {
            for x in 0..64 {
                let light = ((x / 8) + (y / 8)) % 2 == 0;
                let v = if light { 255 } else { 204 };
                fake_cb.set_pixel(x, y, [v, v, v, 255]);
            }
        }
        for y in 20..44 {
            for x in 20..44 {
                fake_cb.set_pixel(x, y, [180, 30, 40, 255]);
            }
        }
        let fake_cb_path = tmp.path().join("hud_fake_checkerboard.png");
        fake_cb.save_png(&fake_cb_path).expect("save fake cb");

        // 3. Solid white background icon -> FAIL SOLID_BACKGROUND_NO_ALPHA
        let mut solid_white_bg = RgbaImageBuf::filled(64, 64, [252, 252, 252, 255]).expect("sw");
        for y in 18..46 {
            for x in 18..46 {
                solid_white_bg.set_pixel(x, y, [30, 90, 210, 255]);
            }
        }
        let solid_white_path = tmp.path().join("badge_solid_white.png");
        solid_white_bg
            .save_png(&solid_white_path)
            .expect("save solid white");

        // 4. White fringe halo icon -> FAIL WHITE_ALPHA_HALO
        let mut white_halo = RgbaImageBuf::filled(64, 64, [0, 0, 0, 0]).expect("halo");
        for y in 16..48 {
            for x in 16..48 {
                let on_edge = x == 16 || x == 47 || y == 16 || y == 47;
                if on_edge {
                    white_halo.set_pixel(x, y, [250, 250, 250, 128]);
                } else {
                    white_halo.set_pixel(x, y, [40, 25, 90, 255]);
                }
            }
        }
        let white_halo_path = tmp.path().join("logo_white_halo.png");
        white_halo.save_png(&white_halo_path).expect("save white halo");

        // 5. Seamless periodic texture -> PASS
        let mut seamless = RgbaImageBuf::filled(64, 64, [0, 0, 0, 255]).expect("seamless");
        for y in 0..64 {
            let ay = (y as f64 / 64.0) * std::f64::consts::TAU;
            for x in 0..64 {
                let ax = (x as f64 / 64.0) * std::f64::consts::TAU;
                let r = (128.0 + 70.0 * ax.sin() * ay.cos()).round() as u8;
                let g = (120.0 + 60.0 * (ax * 2.0).cos()).round() as u8;
                let b = (110.0 + 65.0 * (ay * 2.0).sin()).round() as u8;
                seamless.set_pixel(x, y, [r, g, b, 255]);
            }
        }
        let seamless_path = tmp.path().join("tile_seamless_brick.png");
        seamless.save_png(&seamless_path).expect("save seamless");

        // 6. Seamed linear gradient -> FAIL VISIBLE_TILING_SEAM
        let seamed = smooth_gradient_image(64, 64, false);
        let seamed_path = tmp.path().join("camo_seamed_grad.png");
        seamed.save_png(&seamed_path).expect("save seamed");

        // 7. Blank solid texture -> FAIL BLANK_OR_SOLID_IMAGE
        let blank = RgbaImageBuf::filled(64, 64, [120, 120, 120, 255]).expect("blank");
        let blank_path = tmp.path().join("tex_blank_solid.png");
        blank.save_png(&blank_path).expect("save blank");

        // 8. Valid minimal SFNT .ttf -> PASS
        let valid_ttf_path = tmp.path().join("valid_font.ttf");
        std::fs::write(&valid_ttf_path, build_minimal_valid_ttf()).expect("write valid ttf");

        // 9. Corrupt/truncated .ttf -> FAIL (zero panics)
        let corrupt_ttf_path = tmp.path().join("corrupt_font.ttf");
        std::fs::write(&corrupt_ttf_path, b"NOT_A_FONT").expect("write corrupt ttf");

        let default_opts = ImageAuditOptions::default();

        let r_clean = audit_image_file(&clean_icon_path, &default_opts).expect("clean");
        assert!(r_clean.passed, "expected clean icon PASS: {:?}", r_clean.issues);

        let r_cb = audit_image_file(&fake_cb_path, &default_opts).expect("cb");
        assert!(!r_cb.passed);
        assert!(
            r_cb.issues.iter().any(|i| i.code == "FAKE_CHECKERBOARD_BG"),
            "expected FAKE_CHECKERBOARD_BG (score={}), got {:?}",
            r_cb.fake_checkerboard_score,
            r_cb.issues
        );

        let r_sw = audit_image_file(&solid_white_path, &default_opts).expect("sw");
        assert!(!r_sw.passed);
        assert!(
            r_sw.issues
                .iter()
                .any(|i| i.code == "SOLID_BACKGROUND_NO_ALPHA"),
            "expected SOLID_BACKGROUND_NO_ALPHA, got {:?}",
            r_sw.issues
        );

        let r_halo = audit_image_file(&white_halo_path, &default_opts).expect("halo");
        assert!(!r_halo.passed);
        assert!(
            r_halo.issues.iter().any(|i| i.code == "WHITE_ALPHA_HALO"),
            "expected WHITE_ALPHA_HALO (ratio={}), got {:?}",
            r_halo.white_halo_ratio,
            r_halo.issues
        );

        let r_seamless = audit_image_file(&seamless_path, &default_opts).expect("seamless");
        assert!(
            r_seamless.passed,
            "expected seamless PASS: {:?}",
            r_seamless.issues
        );

        let r_seamed = audit_image_file(&seamed_path, &default_opts).expect("seamed");
        assert!(!r_seamed.passed);
        assert!(
            r_seamed.issues.iter().any(|i| i.code == "VISIBLE_TILING_SEAM"),
            "expected VISIBLE_TILING_SEAM, got {:?}",
            r_seamed.issues
        );

        let r_blank = audit_image_file(&blank_path, &default_opts).expect("blank");
        assert!(!r_blank.passed);
        assert!(
            r_blank.issues.iter().any(|i| i.code == "BLANK_OR_SOLID_IMAGE"),
            "expected BLANK_OR_SOLID_IMAGE, got {:?}",
            r_blank.issues
        );

        let f_valid = audit_font_file(&valid_ttf_path).expect("valid ttf");
        assert!(f_valid.passed, "expected valid ttf PASS: {:?}", f_valid.issues);
        assert_eq!(f_valid.sfnt_flavor, "truetype");
        assert_eq!(f_valid.num_glyphs, 42);
        assert_eq!(f_valid.units_per_em, 1000);
        assert!(f_valid.has_unicode_cmap);

        let f_corrupt = audit_font_file(&corrupt_ttf_path).expect("corrupt ttf");
        assert!(!f_corrupt.passed);
        assert!(!f_corrupt.issues.is_empty());

        // Full directory audit report check.
        let report = audit_images_path(tmp.path(), &default_opts).expect("dir audit");
        assert_eq!(report.total_files, 9);
        assert_eq!(report.images.len(), 7);
        assert_eq!(report.fonts.len(), 2);
        assert_eq!(report.passed_count, 3);
        assert_eq!(report.failed_count, 6);
        assert!(!report.passed);

        // Additional edge cases: white logo on transparent background must NOT false-positive WHITE_ALPHA_HALO.
        let mut white_logo = RgbaImageBuf::filled(64, 64, [0, 0, 0, 0]).expect("white logo");
        for y in 16..48 {
            for x in 16..48 {
                let on_edge = x == 16 || x == 47 || y == 16 || y == 47;
                white_logo.set_pixel(x, y, [252, 252, 252, if on_edge { 128 } else { 255 }]);
            }
        }
        let white_logo_path = tmp.path().join("icon_white_clean.png");
        white_logo.save_png(&white_logo_path).expect("save white logo");
        let r_wlogo = audit_image_file(&white_logo_path, &default_opts).expect("white logo audit");
        assert!(
            r_wlogo.passed,
            "white icon on transparent bg should PASS without halo false-positive: {:?}",
            r_wlogo.issues
        );

        // RGB-only JPEG icon must trigger MISSING_ALPHA_CHANNEL.
        let rgb_jpg_path = tmp.path().join("perk_rgb_only.jpg");
        solid_white_bg.save(&rgb_jpg_path).expect("save jpg");
        let r_jpg = audit_image_file(&rgb_jpg_path, &default_opts).expect("jpg audit");
        assert!(!r_jpg.has_alpha_channel);
        assert!(r_jpg.issues.iter().any(|i| i.code == "MISSING_ALPHA_CHANNEL"));

        // Dimension / pow2 / aspect checks.
        let strict_opts = ImageAuditOptions {
            require_pow2: true,
            expected_width: Some(128),
            expected_height: Some(64),
            expected_aspect: Some(2.0),
            ..Default::default()
        };
        let r_dim = audit_image_file(&clean_icon_path, &strict_opts).expect("dim audit");
        assert!(!r_dim.passed);
        assert!(r_dim.issues.iter().any(|i| i.code == "UNEXPECTED_WIDTH"));
        assert!(r_dim.issues.iter().any(|i| i.code == "UNEXPECTED_ASPECT_RATIO"));
    }

    #[test]
    fn test_video_to_flipbook_sequence_modes_and_optional_ffmpeg() {
        let tmp = TestTempDir::new("flipbook");
        let frames_dir = tmp.path().join("frames");
        std::fs::create_dir_all(&frames_dir).expect("frames dir");

        // Create 12 synthetic frames ramping smoothly from dark blue to bright orange.
        for i in 0..12u32 {
            let t = i as f32 / 11.0;
            let r = (20.0 + t * 230.0).round() as u8;
            let g = (40.0 + t * 140.0).round() as u8;
            let b = (220.0 - t * 190.0).round() as u8;
            let frame = RgbaImageBuf::filled(32, 32, [r, g, b, 255]).expect("frame");
            frame
                .save_png(frames_dir.join(format!("frame_{i:03}.png")))
                .expect("save frame");
        }

        let dummy_ffmpeg = PathBuf::from("nonexistent_ffmpeg_not_used_for_dir");

        // Trim mode (2x2 grid = 4 frames, 32x32 tiles -> 64x64 sheet)
        let trim_sheet = tmp.path().join("out_trim.png");
        let trim_opts = VideoToFlipbookOptions {
            input: frames_dir.clone(),
            output_sheet: trim_sheet.clone(),
            output_meta_json: None,
            target_gfx_image: Some("mtl_camo_c".into()),
            overlay_id: Some("hud_anim".into()),
            rel_sheet_path: Some("textures/out_trim.png".into()),
            cols: 2,
            rows: 2,
            fps: 12.0,
            tile_size: 32,
            loop_mode: FlipbookLoopMode::Trim,
            max_sheet_dim: 2048,
        };
        let trim_receipt = build_video_flipbook(&dummy_ffmpeg, &trim_opts).expect("trim");
        assert_eq!(trim_receipt.sheet_width, 64);
        assert_eq!(trim_receipt.sheet_height, 64);
        assert_eq!(trim_receipt.frame_count, 4);
        assert_eq!(trim_receipt.source_frames_extracted, 12);
        assert_eq!(trim_receipt.loop_mode, "trim");
        assert!(trim_receipt
            .snippets
            .gsc_animated_image
            .contains("SE_LoadAnimatedImage(\"mtl_camo_c\", \"textures/out_trim.png\", 2, 2, 12, true);"));
        assert!(trim_receipt
            .snippets
            .gsc_overlay_sprite
            .contains("SE_OverlaySprite(\"hud_anim\", \"textures/out_trim.png\", 64, 64, 256, 256, 2, 2, 12, 1.0, 10);"));
        assert!(trim_receipt
            .snippets
            .cpp_animated_image
            .contains("SE_LoadAnimatedImage"));
        let meta_path = trim_receipt.meta_json_path.as_ref().expect("sibling meta");
        assert!(std::path::Path::new(meta_path).is_file());
        let decoded_sheet = RgbaImageBuf::from_file(&trim_sheet).expect("load sheet");
        assert_eq!(decoded_sheet.width, 64);
        assert_eq!(decoded_sheet.height, 64);

        // PingPong mode (4x2 = 8 frames) must have much lower loop_seam_rms than Trim.
        let pp_opts = VideoToFlipbookOptions {
            output_sheet: tmp.path().join("out_pingpong.png"),
            cols: 4,
            rows: 2,
            loop_mode: FlipbookLoopMode::PingPong,
            ..trim_opts.clone()
        };
        let pp_receipt = build_video_flipbook(&dummy_ffmpeg, &pp_opts).expect("pingpong");
        assert_eq!(pp_receipt.loop_mode, "ping_pong");
        assert!(
            pp_receipt.loop_seam_rms < trim_receipt.loop_seam_rms * 0.5,
            "expected ping_pong seam {} << trim seam {}",
            pp_receipt.loop_seam_rms,
            trim_receipt.loop_seam_rms
        );

        // Crossfade mode (4x2 = 8 frames, blend_frames = 3) must also have much lower seam than Trim.
        let cf_opts = VideoToFlipbookOptions {
            output_sheet: tmp.path().join("out_crossfade.png"),
            cols: 4,
            rows: 2,
            loop_mode: FlipbookLoopMode::Crossfade { blend_frames: 3 },
            ..trim_opts.clone()
        };
        let cf_receipt = build_video_flipbook(&dummy_ffmpeg, &cf_opts).expect("crossfade");
        assert_eq!(cf_receipt.loop_mode, "crossfade");
        assert!(
            cf_receipt.loop_seam_rms < trim_receipt.loop_seam_rms * 0.5,
            "expected crossfade seam {} << trim seam {}",
            cf_receipt.loop_seam_rms,
            trim_receipt.loop_seam_rms
        );

        // Optional real ffmpeg end-to-end test if ffmpeg is discovered on this machine.
        let registry = af_core::ToolRegistry::discover(&af_core::AssetForgeConfig::default());
        if let Some(ffmpeg_exe) = registry.ffmpeg.path {
            let clip_path = tmp.path().join("synth_clip.mp4");
            let gen_status = std::process::Command::new(&ffmpeg_exe)
                .args([
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc=duration=0.6:size=64x64:rate=15",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(&clip_path)
                .output();
            if let Ok(out) = gen_status {
                if out.status.success() && clip_path.is_file() {
                    let vid_opts = VideoToFlipbookOptions {
                        input: clip_path,
                        output_sheet: tmp.path().join("out_video.png"),
                        cols: 2,
                        rows: 2,
                        fps: 12.0,
                        tile_size: 32,
                        loop_mode: FlipbookLoopMode::PingPong,
                        ..trim_opts
                    };
                    let vid_receipt =
                        build_video_flipbook(&ffmpeg_exe, &vid_opts).expect("ffmpeg flipbook");
                    assert_eq!(vid_receipt.sheet_width, 64);
                    assert_eq!(vid_receipt.sheet_height, 64);
                    assert!(vid_receipt.source_frames_extracted >= 4);
                }
            }
        }
    }
}
