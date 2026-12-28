use std::collections::{BTreeMap, HashMap};

use af_core::{
    compress_cod_lz4, decompress_cod_lz4, AfBone, AfError, AfMaterialRef, AfMesh, AfResult,
    AfSkeleton, AfSurface, AfVertex, BoneWeight, Mat3, Vec2, Vec3,
};

use crate::io_util::{
    check_cap, clamp_f32_to_i16, finite_or, write_aligned_cstr, BinReader, MAX_BONES, MAX_FACES,
    MAX_MATERIALS, MAX_OBJECTS, MAX_UV_LAYERS, MAX_VERTS,
};

// Verified CoD .xmodel_bin v7 TLV tags (matching OAT XModelBinWriter.cpp and BO3/CW exports).
const TAG_COMMENT: u16 = 0xC355;
const TAG_MODEL: u16 = 0x46C8;
const TAG_VERSION: u16 = 0x24D1;
const TAG_BONE_COUNT: u16 = 0x76BA;
const TAG_BONE: u16 = 0xF099;
const TAG_BONE_INDEX: u16 = 0xDD9A;
const TAG_OFFSET: u16 = 0x9383;
const TAG_BONE_SCALE: u16 = 0x1C56;
const TAG_BONE_MATRIX_X: u16 = 0xDCFD;
const TAG_BONE_MATRIX_Y: u16 = 0xCCDC;
const TAG_BONE_MATRIX_Z: u16 = 0xFCBF;
const TAG_VERT16_COUNT: u16 = 0x950D;
const TAG_VERT32_COUNT: u16 = 0x2AEC;
const TAG_VERT16: u16 = 0x8F03;
const TAG_VERT32: u16 = 0xB097;
const TAG_VERT_WEIGHT_COUNT: u16 = 0xEA46;
const TAG_VERT_WEIGHT: u16 = 0xF1AB;
const TAG_FACE_COUNT: u16 = 0xBE92;
const TAG_TRIANGLE16: u16 = 0x6711;
const TAG_TRIANGLE32: u16 = 0x562F;
const TAG_TRIANGLE_EXT: u16 = 0xC610;
const TAG_NORMAL: u16 = 0x89EC;
const TAG_COLOR: u16 = 0x6DD8;
const TAG_UV: u16 = 0x1AD4;
const TAG_OBJECT_COUNT: u16 = 0x62AF;
const TAG_OBJECT: u16 = 0x87D4;
const TAG_MATERIAL_COUNT: u16 = 0xA1B2;
const TAG_MATERIAL: u16 = 0xA700;

// Material float tags
const TAG_MAT_TRANSPARENCY: u16 = 0x6DAB;
const TAG_MAT_AMBIENT_COLOR: u16 = 0x37FF;
const TAG_MAT_INCANDESCENCE: u16 = 0x4265;
const TAG_MAT_SPECULAR_COLOR: u16 = 0x317C;
const TAG_MAT_REFLECTIVE_COLOR: u16 = 0xE593;
const TAG_MAT_COEFFS: u16 = 0xC835;
const TAG_MAT_GLOW: u16 = 0xFE0C;
const TAG_MAT_REFRACTIVE: u16 = 0x7E24;
const TAG_MAT_REFLECTIVE: u16 = 0x7D76;
const TAG_MAT_BLINN: u16 = 0x83C7;
const TAG_MAT_PHONG: u16 = 0x5CD2;

// T7 / BO3 optional extensions
const TAG_T7_EXT_U16_A: u16 = 0x8177;
const TAG_T7_EXT_U16_B: u16 = 0xEA64;
const TAG_T7_EXT_VEC3: u16 = 0x4935;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParseMode {
    Header,
    Bones,
    BonePose,
    Verts,
    Faces,
    Objects,
    Materials,
}

#[derive(Debug, Clone)]
struct RawBone {
    name: String,
    parent: i32,
    offset: Vec3,
    scale: Vec3,
    axis_x: Vec3,
    axis_y: Vec3,
    axis_z: Vec3,
}

impl Default for RawBone {
    fn default() -> Self {
        Self {
            name: String::new(),
            parent: -1,
            offset: Vec3::ZERO,
            scale: Vec3::ONE,
            axis_x: Vec3::X,
            axis_y: Vec3::Y,
            axis_z: Vec3::Z,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FaceCorner {
    vert_idx: u32,
    normal: Vec3,
    color: [u8; 4],
    uv: Vec2,
    uv2: Option<Vec2>,
}

#[derive(Debug, Clone, Copy)]
struct RawFace {
    obj_idx: u16,
    mat_idx: u16,
    corners: [FaceCorner; 3],
}

/// Read a CoD `.xmodel_bin` v7 binary TLV stream (either `*LZ4*`-compressed or uncompressed).
pub fn read_xmodel_bin(bytes: &[u8]) -> AfResult<AfMesh> {
    let data = decompress_cod_lz4(bytes)?;
    if data.is_empty() {
        return Err(AfError::parse("empty xmodel_bin payload"));
    }

    let mut reader = BinReader::new(&data);
    let mut mode = ParseMode::Header;
    let mut saw_model_tag = false;

    let mut bones: Vec<RawBone> = Vec::new();
    let mut cur_bone_idx: Option<usize> = None;

    let mut positions: Vec<Vec3> = Vec::new();
    let mut weights: Vec<Vec<BoneWeight>> = Vec::new();
    let mut cur_vert_idx: Option<usize> = None;

    let mut faces: Vec<RawFace> = Vec::new();
    let mut cur_tri_obj: u16 = 0;
    let mut cur_tri_mat: u16 = 0;
    let mut cur_corner_v: u32 = 0;
    let mut cur_corner_n = Vec3::Z;
    let mut cur_corner_col: [u8; 4] = [255, 255, 255, 255];
    let mut tri_corners: Vec<FaceCorner> = Vec::with_capacity(3);

    let mut object_names: Vec<String> = Vec::new();
    let mut materials: Vec<AfMaterialRef> = Vec::new();

    let flush_tri = |faces: &mut Vec<RawFace>,
                     tri_corners: &mut Vec<FaceCorner>,
                     obj_idx: u16,
                     mat_idx: u16|
     -> AfResult<()> {
        if tri_corners.len() == 3 {
            check_cap("xmodel_bin faces", faces.len() + 1, MAX_FACES)?;
            faces.push(RawFace {
                obj_idx,
                mat_idx,
                corners: [tri_corners[0], tri_corners[1], tri_corners[2]],
            });
        }
        tri_corners.clear();
        Ok(())
    };

    while reader.remaining() >= 2 {
        let tag_offset = reader.pos();
        let tag = reader.read_u16()?;

        match tag {
            TAG_COMMENT => {
                let _ = reader.read_u16()?;
                let _ = reader.read_aligned_cstr()?;
            }
            TAG_MODEL => {
                let _ = reader.read_u16()?;
                saw_model_tag = true;
            }
            TAG_VERSION => {
                let version = reader.read_u16()?;
                if version == 0 || version > 16 {
                    return Err(AfError::parse(format!(
                        "unsupported xmodel_bin version {version}"
                    )));
                }
            }
            TAG_BONE_COUNT => {
                let count = reader.read_u16()? as usize;
                check_cap("xmodel_bin bones", count, MAX_BONES)?;
                bones = (0..count)
                    .map(|i| RawBone {
                        name: format!("bone_{i}"),
                        ..Default::default()
                    })
                    .collect();
                mode = ParseMode::Bones;
            }
            TAG_BONE => {
                let _ = reader.read_u16()?;
                let bidx = reader.read_u32()? as usize;
                let parent = reader.read_i32()?;
                let name = reader.read_aligned_cstr()?;
                check_cap("xmodel_bin bone index", bidx + 1, MAX_BONES)?;
                if bones.len() <= bidx {
                    bones.resize_with(bidx + 1, RawBone::default);
                }
                bones[bidx].name = name;
                bones[bidx].parent = parent;
            }
            TAG_BONE_INDEX => {
                let idx = reader.read_u16()? as usize;
                check_cap("xmodel_bin bone pose index", idx + 1, MAX_BONES)?;
                if bones.len() <= idx {
                    bones.resize_with(idx + 1, RawBone::default);
                }
                cur_bone_idx = Some(idx);
                mode = ParseMode::BonePose;
            }
            TAG_OFFSET => {
                let _ = reader.read_u16()?;
                let [ox, oy, oz] = reader.read_f32x3()?;
                let v = Vec3::new(finite_or(ox, 0.0), finite_or(oy, 0.0), finite_or(oz, 0.0));
                match mode {
                    ParseMode::Verts => {
                        if let Some(vi) = cur_vert_idx {
                            if vi < positions.len() {
                                positions[vi] = v;
                            }
                        }
                    }
                    ParseMode::BonePose => {
                        if let Some(bi) = cur_bone_idx {
                            if bi < bones.len() {
                                bones[bi].offset = v;
                            }
                        }
                    }
                    _ => {}
                }
            }
            TAG_BONE_SCALE => {
                let _ = reader.read_u16()?;
                let [sx, sy, sz] = reader.read_f32x3()?;
                if mode == ParseMode::BonePose {
                    if let Some(bi) = cur_bone_idx {
                        if bi < bones.len() {
                            bones[bi].scale = Vec3::new(
                                finite_or(sx, 1.0),
                                finite_or(sy, 1.0),
                                finite_or(sz, 1.0),
                            );
                        }
                    }
                }
            }
            TAG_BONE_MATRIX_X | TAG_BONE_MATRIX_Y | TAG_BONE_MATRIX_Z => {
                let [mx, my, mz] = reader.read_i16x3()?;
                let axis = Vec3::new(
                    mx as f32 / 32767.0,
                    my as f32 / 32767.0,
                    mz as f32 / 32767.0,
                );
                if mode == ParseMode::BonePose {
                    if let Some(bi) = cur_bone_idx {
                        if bi < bones.len() {
                            match tag {
                                TAG_BONE_MATRIX_X => bones[bi].axis_x = axis,
                                TAG_BONE_MATRIX_Y => bones[bi].axis_y = axis,
                                _ => bones[bi].axis_z = axis,
                            }
                        }
                    }
                }
            }
            TAG_VERT16_COUNT => {
                let count = reader.read_u16()? as usize;
                check_cap("xmodel_bin vertices", count, MAX_VERTS)?;
                positions = vec![Vec3::ZERO; count];
                weights = vec![Vec::new(); count];
                mode = ParseMode::Verts;
            }
            TAG_VERT32_COUNT => {
                let _ = reader.read_u16()?;
                let count = reader.read_u32()? as usize;
                check_cap("xmodel_bin vertices", count, MAX_VERTS)?;
                positions = vec![Vec3::ZERO; count];
                weights = vec![Vec::new(); count];
                mode = ParseMode::Verts;
            }
            TAG_VERT16 => {
                let vidx = reader.read_u16()? as u32;
                if mode == ParseMode::Faces {
                    cur_corner_v = vidx;
                    cur_corner_n = Vec3::Z;
                    cur_corner_col = [255, 255, 255, 255];
                } else {
                    let idx = vidx as usize;
                    check_cap("xmodel_bin vertex index", idx + 1, MAX_VERTS)?;
                    if positions.len() <= idx {
                        positions.resize(idx + 1, Vec3::ZERO);
                        weights.resize_with(idx + 1, Vec::new);
                    }
                    cur_vert_idx = Some(idx);
                }
            }
            TAG_VERT32 => {
                let _ = reader.read_u16()?;
                let vidx = reader.read_u32()?;
                if mode == ParseMode::Faces {
                    cur_corner_v = vidx;
                    cur_corner_n = Vec3::Z;
                    cur_corner_col = [255, 255, 255, 255];
                } else {
                    let idx = vidx as usize;
                    check_cap("xmodel_bin vertex index", idx + 1, MAX_VERTS)?;
                    if positions.len() <= idx {
                        positions.resize(idx + 1, Vec3::ZERO);
                        weights.resize_with(idx + 1, Vec::new);
                    }
                    cur_vert_idx = Some(idx);
                }
            }
            TAG_VERT_WEIGHT_COUNT => {
                let _ = reader.read_u16()?;
            }
            TAG_VERT_WEIGHT => {
                let bone_index = reader.read_u16()?;
                let weight = reader.read_f32()?;
                if mode == ParseMode::Verts {
                    if let Some(vi) = cur_vert_idx {
                        if vi < weights.len() && weight.is_finite() && weight > 0.0 {
                            weights[vi].push(BoneWeight { bone_index, weight });
                        }
                    }
                }
            }
            TAG_FACE_COUNT => {
                let _ = reader.read_u16()?;
                let count = reader.read_u32()? as usize;
                check_cap("xmodel_bin faces", count, MAX_FACES)?;
                faces.reserve(count.min(65_536));
                mode = ParseMode::Faces;
            }
            TAG_TRIANGLE16 | TAG_TRIANGLE32 => {
                flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
                cur_tri_obj = reader.read_u8()? as u16;
                cur_tri_mat = reader.read_u8()? as u16;
                mode = ParseMode::Faces;
            }
            TAG_TRIANGLE_EXT => {
                flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
                cur_tri_obj = reader.read_u16()?;
                cur_tri_mat = reader.read_u16()?;
                mode = ParseMode::Faces;
            }
            TAG_NORMAL => {
                let [nx, ny, nz] = reader.read_i16x3()?;
                cur_corner_n = Vec3::new(
                    nx as f32 / 32767.0,
                    ny as f32 / 32767.0,
                    nz as f32 / 32767.0,
                )
                .normalize();
            }
            TAG_COLOR => {
                let _ = reader.read_u16()?;
                let b = reader.read_bytes(4)?;
                if mode == ParseMode::Faces {
                    cur_corner_col = [b[0], b[1], b[2], b[3]];
                }
            }
            TAG_UV => {
                let layers = reader.read_u16()? as usize;
                check_cap("xmodel_bin uv layers", layers, MAX_UV_LAYERS)?;
                let mut uv = Vec2::ZERO;
                let mut uv2 = None;
                for layer in 0..layers {
                    let u = finite_or(reader.read_f32()?, 0.0);
                    let v = finite_or(reader.read_f32()?, 0.0);
                    if layer == 0 {
                        uv = Vec2::new(u, v);
                    } else if layer == 1 {
                        uv2 = Some(Vec2::new(u, v));
                    }
                }
                if mode == ParseMode::Faces {
                    tri_corners.push(FaceCorner {
                        vert_idx: cur_corner_v,
                        normal: cur_corner_n,
                        color: cur_corner_col,
                        uv,
                        uv2,
                    });
                }
            }
            TAG_OBJECT_COUNT => {
                flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
                let count = reader.read_u16()? as usize;
                check_cap("xmodel_bin objects", count, MAX_OBJECTS)?;
                object_names = (0..count).map(|i| format!("object_{i}")).collect();
                mode = ParseMode::Objects;
            }
            TAG_OBJECT => {
                let idx = reader.read_u16()? as usize;
                let name = reader.read_aligned_cstr()?;
                check_cap("xmodel_bin object index", idx + 1, MAX_OBJECTS)?;
                if object_names.len() <= idx {
                    object_names.resize_with(idx + 1, String::new);
                }
                object_names[idx] = name;
            }
            TAG_MATERIAL_COUNT => {
                flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
                let count = reader.read_u16()? as usize;
                check_cap("xmodel_bin materials", count, MAX_MATERIALS)?;
                materials = (0..count)
                    .map(|i| AfMaterialRef {
                        name: format!("mat_{i}"),
                        mat_type: String::from("Lambert"),
                        ..Default::default()
                    })
                    .collect();
                mode = ParseMode::Materials;
            }
            TAG_MATERIAL => {
                let idx = reader.read_u16()? as usize;
                let name = reader.read_aligned_cstr()?;
                let mat_type = reader.read_aligned_cstr()?;
                let color_map = reader.read_aligned_cstr()?;
                check_cap("xmodel_bin material index", idx + 1, MAX_MATERIALS)?;
                if materials.len() <= idx {
                    materials.resize_with(idx + 1, AfMaterialRef::default);
                }
                materials[idx] = AfMaterialRef {
                    name,
                    mat_type,
                    color_map,
                    ..Default::default()
                };
            }
            TAG_MAT_TRANSPARENCY
            | TAG_MAT_AMBIENT_COLOR
            | TAG_MAT_INCANDESCENCE
            | TAG_MAT_SPECULAR_COLOR
            | TAG_MAT_REFLECTIVE_COLOR => {
                let _ = reader.read_u16()?;
                reader.skip(16)?;
            }
            TAG_MAT_COEFFS
            | TAG_MAT_GLOW
            | TAG_MAT_REFRACTIVE
            | TAG_MAT_REFLECTIVE
            | TAG_MAT_BLINN => {
                let _ = reader.read_u16()?;
                reader.skip(8)?;
            }
            TAG_MAT_PHONG => {
                let _ = reader.read_u16()?;
                reader.skip(4)?;
            }
            TAG_T7_EXT_U16_A | TAG_T7_EXT_U16_B => {
                let _ = reader.read_u16()?;
            }
            TAG_T7_EXT_VEC3 => {
                let _ = reader.read_u16()?;
                reader.skip(12)?;
            }
            0x0000 => {
                // Trailing zero padding at EOF.
            }
            unknown => {
                return Err(AfError::parse(format!(
                    "unknown xmodel_bin tag 0x{unknown:04X} at offset 0x{tag_offset:X} (mode={mode:?})"
                )));
            }
        }
    }

    flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;

    if !saw_model_tag && bones.is_empty() && positions.is_empty() && faces.is_empty() {
        return Err(AfError::parse(
            "invalid xmodel_bin stream: missing MODEL header and geometry data",
        ));
    }

    let skeleton = AfSkeleton::new(
        bones
            .into_iter()
            .enumerate()
            .map(|(i, b)| AfBone {
                name: if b.name.is_empty() {
                    format!("bone_{i}")
                } else {
                    b.name
                },
                parent: b.parent,
                global_pos: b.offset,
                global_rot: Mat3::from_axes(b.axis_x, b.axis_y, b.axis_z).orthonormalize(),
                scale: b.scale,
            })
            .collect(),
    );

    let surfaces = build_surfaces_from_raw_faces(
        &positions,
        &weights,
        &faces,
        &object_names,
        materials.len(),
    )?;

    if materials.is_empty() && !surfaces.is_empty() {
        let max_mat = surfaces
            .iter()
            .map(|s| s.material_index)
            .max()
            .unwrap_or(0);
        materials = (0..=max_mat)
            .map(|i| AfMaterialRef {
                name: format!("mat_{i}"),
                mat_type: String::from("Lambert"),
                ..Default::default()
            })
            .collect();
    }

    Ok(AfMesh {
        name: String::new(),
        skeleton,
        surfaces,
        materials,
        lod_distance: 0.0,
    })
}

fn build_surfaces_from_raw_faces(
    positions: &[Vec3],
    weights: &[Vec<BoneWeight>],
    faces: &[RawFace],
    object_names: &[String],
    material_count: usize,
) -> AfResult<Vec<AfSurface>> {
    type CornerKey = (u32, [u32; 3], [u8; 4], [u32; 2], Option<[u32; 2]>);

    let mut grouped: BTreeMap<(u16, u16), Vec<RawFace>> = BTreeMap::new();
    for &face in faces {
        grouped
            .entry((face.obj_idx, face.mat_idx))
            .or_default()
            .push(face);
    }

    let mut surfaces = Vec::with_capacity(grouped.len());
    for ((obj_idx, mat_idx), group_faces) in grouped {
        let mut vert_map: HashMap<CornerKey, u32> = HashMap::new();
        let mut surf_verts: Vec<AfVertex> = Vec::new();
        let mut surf_tris: Vec<[u32; 3]> = Vec::with_capacity(group_faces.len());

        for face in group_faces {
            let mut tri = [0u32; 3];
            for (ci, corner) in face.corners.iter().enumerate() {
                let vi = corner.vert_idx as usize;
                if vi >= positions.len() {
                    return Err(AfError::parse(format!(
                        "face corner references vertex {} out of {}",
                        corner.vert_idx,
                        positions.len()
                    )));
                }
                let key: CornerKey = (
                    corner.vert_idx,
                    [
                        corner.normal.x.to_bits(),
                        corner.normal.y.to_bits(),
                        corner.normal.z.to_bits(),
                    ],
                    corner.color,
                    [corner.uv.x.to_bits(), corner.uv.y.to_bits()],
                    corner.uv2.map(|u2| [u2.x.to_bits(), u2.y.to_bits()]),
                );
                let out_idx = if let Some(&existing) = vert_map.get(&key) {
                    existing
                } else {
                    let idx = surf_verts.len() as u32;
                    vert_map.insert(key, idx);
                    surf_verts.push(AfVertex {
                        pos: positions[vi],
                        normal: corner.normal,
                        uv: corner.uv,
                        uv2: corner.uv2,
                        color: corner.color,
                        weights: weights.get(vi).cloned().unwrap_or_default(),
                    });
                    idx
                };
                tri[ci] = out_idx;
            }
            surf_tris.push(tri);
        }

        let name = object_names
            .get(obj_idx as usize)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("surf_{}", surfaces.len()));

        let mat_index = if material_count > 0 {
            (mat_idx as usize).min(material_count - 1)
        } else {
            mat_idx as usize
        };

        surfaces.push(AfSurface {
            name,
            material_index: mat_index,
            vertices: surf_verts,
            triangles: surf_tris,
            hideable_sight: false,
        });
    }

    Ok(surfaces)
}

/// Write an `AfMesh` to CoD `.xmodel_bin` v7 binary TLV format.
/// When `compress` is `true`, wraps the payload in a `*LZ4*` container.
pub fn write_xmodel_bin(mesh: &AfMesh, compress: bool) -> AfResult<Vec<u8>> {
    if mesh.skeleton.bones.len() > u16::MAX as usize {
        return Err(AfError::format(format!(
            "xmodel_bin supports at most {} bones, got {}",
            u16::MAX,
            mesh.skeleton.bones.len()
        )));
    }

    let mut out = Vec::with_capacity(4096);

    // Header
    out.extend_from_slice(&(TAG_COMMENT as u32).to_le_bytes());
    write_aligned_cstr(&mut out, "CoD-AssetForge XMODEL_BIN v7");
    out.extend_from_slice(&(TAG_MODEL as u32).to_le_bytes());
    out.extend_from_slice(&TAG_VERSION.to_le_bytes());
    out.extend_from_slice(&7u16.to_le_bytes());

    // Bones
    let bone_count = mesh.skeleton.bones.len() as u16;
    out.extend_from_slice(&TAG_BONE_COUNT.to_le_bytes());
    out.extend_from_slice(&bone_count.to_le_bytes());

    for (idx, bone) in mesh.skeleton.bones.iter().enumerate() {
        out.extend_from_slice(&(TAG_BONE as u32).to_le_bytes());
        out.extend_from_slice(&(idx as u32).to_le_bytes());
        out.extend_from_slice(&bone.parent.to_le_bytes());
        write_aligned_cstr(&mut out, &bone.name);
    }

    for (idx, bone) in mesh.skeleton.bones.iter().enumerate() {
        out.extend_from_slice(&TAG_BONE_INDEX.to_le_bytes());
        out.extend_from_slice(&(idx as u16).to_le_bytes());

        out.extend_from_slice(&(TAG_OFFSET as u32).to_le_bytes());
        out.extend_from_slice(&bone.global_pos.x.to_le_bytes());
        out.extend_from_slice(&bone.global_pos.y.to_le_bytes());
        out.extend_from_slice(&bone.global_pos.z.to_le_bytes());

        out.extend_from_slice(&(TAG_BONE_SCALE as u32).to_le_bytes());
        out.extend_from_slice(&bone.scale.x.to_le_bytes());
        out.extend_from_slice(&bone.scale.y.to_le_bytes());
        out.extend_from_slice(&bone.scale.z.to_le_bytes());

        let rot = bone.global_rot.orthonormalize();
        let ax = rot.col(0);
        let ay = rot.col(1);
        let az = rot.col(2);

        out.extend_from_slice(&TAG_BONE_MATRIX_X.to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(ax.x).to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(ax.y).to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(ax.z).to_le_bytes());

        out.extend_from_slice(&TAG_BONE_MATRIX_Y.to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(ay.x).to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(ay.y).to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(ay.z).to_le_bytes());

        out.extend_from_slice(&TAG_BONE_MATRIX_Z.to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(az.x).to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(az.y).to_le_bytes());
        out.extend_from_slice(&clamp_f32_to_i16(az.z).to_le_bytes());
    }

    // Deduplicate global (position, weights) vertices across all surfaces.
    type GlobalVertKey = ([u32; 3], Vec<(u16, u32)>);
    let mut global_verts: Vec<(Vec3, Vec<BoneWeight>)> = Vec::new();
    let mut global_vert_map: HashMap<GlobalVertKey, u32> = HashMap::new();
    let mut surface_vert_remap: Vec<Vec<u32>> = Vec::with_capacity(mesh.surfaces.len());

    for surf in &mesh.surfaces {
        let mut remap = Vec::with_capacity(surf.vertices.len());
        for v in &surf.vertices {
            let wkey: Vec<(u16, u32)> = v
                .weights
                .iter()
                .map(|w| (w.bone_index, w.weight.to_bits()))
                .collect();
            let key = ([v.pos.x.to_bits(), v.pos.y.to_bits(), v.pos.z.to_bits()], wkey);
            let gidx = if let Some(&existing) = global_vert_map.get(&key) {
                existing
            } else {
                let idx = global_verts.len() as u32;
                global_vert_map.insert(key, idx);
                global_verts.push((v.pos, v.weights.clone()));
                idx
            };
            remap.push(gidx);
        }
        surface_vert_remap.push(remap);
    }

    let use_vert32 = global_verts.len() > u16::MAX as usize;
    if use_vert32 {
        out.extend_from_slice(&(TAG_VERT32_COUNT as u32).to_le_bytes());
        out.extend_from_slice(&(global_verts.len() as u32).to_le_bytes());
    } else {
        out.extend_from_slice(&TAG_VERT16_COUNT.to_le_bytes());
        out.extend_from_slice(&(global_verts.len() as u16).to_le_bytes());
    }

    for (vi, (pos, wlist)) in global_verts.iter().enumerate() {
        if vi > u16::MAX as usize {
            out.extend_from_slice(&(TAG_VERT32 as u32).to_le_bytes());
            out.extend_from_slice(&(vi as u32).to_le_bytes());
        } else {
            out.extend_from_slice(&TAG_VERT16.to_le_bytes());
            out.extend_from_slice(&(vi as u16).to_le_bytes());
        }

        out.extend_from_slice(&(TAG_OFFSET as u32).to_le_bytes());
        out.extend_from_slice(&pos.x.to_le_bytes());
        out.extend_from_slice(&pos.y.to_le_bytes());
        out.extend_from_slice(&pos.z.to_le_bytes());

        let wcount = wlist.len().min(u16::MAX as usize) as u16;
        out.extend_from_slice(&TAG_VERT_WEIGHT_COUNT.to_le_bytes());
        out.extend_from_slice(&wcount.to_le_bytes());
        for w in wlist.iter().take(wcount as usize) {
            out.extend_from_slice(&TAG_VERT_WEIGHT.to_le_bytes());
            out.extend_from_slice(&w.bone_index.to_le_bytes());
            out.extend_from_slice(&w.weight.to_le_bytes());
        }
    }

    // Faces
    let total_faces: usize = mesh.surfaces.iter().map(|s| s.triangles.len()).sum();
    out.extend_from_slice(&(TAG_FACE_COUNT as u32).to_le_bytes());
    out.extend_from_slice(&(total_faces as u32).to_le_bytes());

    for (obj_idx, surf) in mesh.surfaces.iter().enumerate() {
        let remap = &surface_vert_remap[obj_idx];
        let mat_idx = surf.material_index;
        let need_ext = obj_idx > u8::MAX as usize || mat_idx > u8::MAX as usize;

        for tri in &surf.triangles {
            for &local_vi in tri {
                if (local_vi as usize) >= surf.vertices.len() {
                    return Err(AfError::format(format!(
                        "surface '{}' triangle index {} out of range ({})",
                        surf.name,
                        local_vi,
                        surf.vertices.len()
                    )));
                }
            }

            if need_ext {
                out.extend_from_slice(&TAG_TRIANGLE_EXT.to_le_bytes());
                out.extend_from_slice(&(obj_idx as u16).to_le_bytes());
                out.extend_from_slice(&(mat_idx as u16).to_le_bytes());
            } else {
                out.extend_from_slice(&TAG_TRIANGLE32.to_le_bytes());
                out.push(obj_idx as u8);
                out.push(mat_idx as u8);
            }

            for &local_vi in tri {
                let gvi = remap[local_vi as usize];
                let v = &surf.vertices[local_vi as usize];

                if use_vert32 {
                    out.extend_from_slice(&(TAG_VERT32 as u32).to_le_bytes());
                    out.extend_from_slice(&gvi.to_le_bytes());
                } else {
                    out.extend_from_slice(&TAG_VERT16.to_le_bytes());
                    out.extend_from_slice(&(gvi as u16).to_le_bytes());
                }

                out.extend_from_slice(&TAG_NORMAL.to_le_bytes());
                out.extend_from_slice(&clamp_f32_to_i16(v.normal.x).to_le_bytes());
                out.extend_from_slice(&clamp_f32_to_i16(v.normal.y).to_le_bytes());
                out.extend_from_slice(&clamp_f32_to_i16(v.normal.z).to_le_bytes());

                out.extend_from_slice(&(TAG_COLOR as u32).to_le_bytes());
                out.extend_from_slice(&v.color);

                out.extend_from_slice(&TAG_UV.to_le_bytes());
                if let Some(uv2) = v.uv2 {
                    out.extend_from_slice(&2u16.to_le_bytes());
                    out.extend_from_slice(&v.uv.x.to_le_bytes());
                    out.extend_from_slice(&v.uv.y.to_le_bytes());
                    out.extend_from_slice(&uv2.x.to_le_bytes());
                    out.extend_from_slice(&uv2.y.to_le_bytes());
                } else {
                    out.extend_from_slice(&1u16.to_le_bytes());
                    out.extend_from_slice(&v.uv.x.to_le_bytes());
                    out.extend_from_slice(&v.uv.y.to_le_bytes());
                }
            }
        }
    }

    // Objects
    out.extend_from_slice(&TAG_OBJECT_COUNT.to_le_bytes());
    out.extend_from_slice(&(mesh.surfaces.len() as u16).to_le_bytes());
    for (idx, surf) in mesh.surfaces.iter().enumerate() {
        out.extend_from_slice(&TAG_OBJECT.to_le_bytes());
        out.extend_from_slice(&(idx as u16).to_le_bytes());
        write_aligned_cstr(&mut out, &surf.name);
    }

    // Materials
    let materials: Vec<AfMaterialRef> = if mesh.materials.is_empty() && !mesh.surfaces.is_empty() {
        let max_mat = mesh
            .surfaces
            .iter()
            .map(|s| s.material_index)
            .max()
            .unwrap_or(0);
        (0..=max_mat)
            .map(|i| AfMaterialRef {
                name: format!("mat_{i}"),
                mat_type: String::from("Lambert"),
                ..Default::default()
            })
            .collect()
    } else {
        mesh.materials.clone()
    };

    out.extend_from_slice(&TAG_MATERIAL_COUNT.to_le_bytes());
    out.extend_from_slice(&(materials.len() as u16).to_le_bytes());
    for (idx, mat) in materials.iter().enumerate() {
        out.extend_from_slice(&TAG_MATERIAL.to_le_bytes());
        out.extend_from_slice(&(idx as u16).to_le_bytes());
        write_aligned_cstr(&mut out, &mat.name);
        let mtype = if mat.mat_type.is_empty() {
            "Lambert"
        } else {
            &mat.mat_type
        };
        write_aligned_cstr(&mut out, mtype);
        write_aligned_cstr(&mut out, &mat.color_map);

        // Standard OAT v7 material property tags
        out.extend_from_slice(&(TAG_COLOR as u32).to_le_bytes());
        out.extend_from_slice(&[255u8, 255, 255, 255]);

        out.extend_from_slice(&(TAG_MAT_TRANSPARENCY as u32).to_le_bytes());
        for v in [0.0f32, 0.0, 0.0, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_AMBIENT_COLOR as u32).to_le_bytes());
        for v in [0.0f32, 0.0, 0.0, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_INCANDESCENCE as u32).to_le_bytes());
        for v in [0.0f32, 0.0, 0.0, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_COEFFS as u32).to_le_bytes());
        for v in [0.8f32, 0.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_GLOW as u32).to_le_bytes());
        for v in [0.0f32, 0.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_REFRACTIVE as u32).to_le_bytes());
        for v in [6.0f32, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_SPECULAR_COLOR as u32).to_le_bytes());
        for v in [0.5f32, 0.5, 0.5, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_REFLECTIVE_COLOR as u32).to_le_bytes());
        for v in [0.0f32, 0.0, 0.0, 1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_REFLECTIVE as u32).to_le_bytes());
        for v in [1.0f32, 0.5] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_BLINN as u32).to_le_bytes());
        for v in [-1.0f32, -1.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(TAG_MAT_PHONG as u32).to_le_bytes());
        out.extend_from_slice(&(-1.0f32).to_le_bytes());
    }

    if compress {
        Ok(compress_cod_lz4(&out))
    } else {
        Ok(out)
    }
}
