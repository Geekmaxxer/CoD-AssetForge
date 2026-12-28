use af_core::{
    compute_fk_transforms, compute_local_transforms, AfBone, AfError, AfMaterialRef, AfMesh,
    AfResult, AfSkeleton, AfSurface, AfVertex, BoneWeight, Mat3, Quat, Vec2, Vec3, CM_TO_INCH,
    INCH_TO_CM,
};

use crate::io_util::{
    check_cap, finite_or, write_cstr, write_var_index, BinReader, MAX_BONES, MAX_FACES,
    MAX_MATERIALS, MAX_OBJECTS, MAX_VERTS,
};

pub const SEMODEL_MAGIC: &[u8; 7] = b"SEModel";
const SEMODEL_VERSION: u16 = 1;
const SEMODEL_HEADER_SIZE: u16 = 20;

const DATA_PRES_BONES: u8 = 0x01;
const DATA_PRES_MESHES: u8 = 0x02;
const DATA_PRES_MATERIALS: u8 = 0x04;

const BONE_PRES_GLOBAL: u8 = 0x01;
const BONE_PRES_LOCAL: u8 = 0x02;
const BONE_PRES_SCALE: u8 = 0x04;

const MESH_PRES_UVS: u8 = 0x01;
const MESH_PRES_NORMALS: u8 = 0x02;
const MESH_PRES_COLORS: u8 = 0x04;
const MESH_PRES_WEIGHTS: u8 = 0x08;

/// Read a DTZxPorter SEModel v1 binary file into `AfMesh`.
/// Converts centimeter coordinates to CoD inches (`CM_TO_INCH = 1.0 / 2.54`) and
/// cleanly ignores any trailing `SEBlend` block.
pub fn read_semodel(bytes: &[u8]) -> AfResult<AfMesh> {
    if bytes.len() < 29 {
        return Err(AfError::parse(format!(
            "truncated SEModel header: need 29 bytes, got {}",
            bytes.len()
        )));
    }
    let mut reader = BinReader::new(bytes);
    let magic = reader.read_bytes(7)?;
    if magic != SEMODEL_MAGIC {
        return Err(AfError::parse("invalid SEModel magic header"));
    }

    let version = reader.read_u16()?;
    if version != SEMODEL_VERSION {
        return Err(AfError::parse(format!(
            "unsupported SEModel version {version} (expected {SEMODEL_VERSION})"
        )));
    }

    let header_size = reader.read_u16()?;
    if header_size < SEMODEL_HEADER_SIZE {
        return Err(AfError::parse(format!(
            "invalid SEModel headerSize {header_size} (expected >= {SEMODEL_HEADER_SIZE})"
        )));
    }

    let data_presence = reader.read_u8()?;
    let bone_data_presence = reader.read_u8()?;
    let mesh_data_presence = reader.read_u8()?;
    let bone_count = reader.read_u32()? as usize;
    let mesh_count = reader.read_u32()? as usize;
    let material_count = reader.read_u32()? as usize;
    let _reserved = reader.read_bytes(3)?;

    // Skip any future extended header bytes beyond the standard 29-byte header.
    let body_start = 9usize
        .checked_add(header_size as usize)
        .ok_or_else(|| AfError::parse("SEModel headerSize overflow"))?;
    if body_start > reader.pos() {
        reader.set_pos(body_start)?;
    }

    check_cap("SEModel bones", bone_count, MAX_BONES)?;
    check_cap("SEModel meshes", mesh_count, MAX_OBJECTS)?;
    check_cap("SEModel materials", material_count, MAX_MATERIALS)?;

    // 1. Bone names
    let mut bone_names = Vec::with_capacity(bone_count);
    for _ in 0..bone_count {
        bone_names.push(reader.read_cstr()?);
    }

    // 2. Bone transforms
    let mut bones = Vec::with_capacity(bone_count);
    let mut local_positions: Vec<Vec3> = Vec::with_capacity(bone_count);
    let mut local_rotations: Vec<Mat3> = Vec::with_capacity(bone_count);
    let has_global = (bone_data_presence & BONE_PRES_GLOBAL) != 0;
    let has_local = (bone_data_presence & BONE_PRES_LOCAL) != 0;
    let has_scale = (bone_data_presence & BONE_PRES_SCALE) != 0;

    if (data_presence & DATA_PRES_BONES) != 0 || bone_count > 0 {
        for (i, bname) in bone_names.into_iter().enumerate() {
            let _flags = reader.read_u8()?;
            let parent = reader.read_i32()?;

            let mut global_pos = Vec3::ZERO;
            let mut global_rot = Mat3::IDENTITY;
            let mut local_pos = Vec3::ZERO;
            let mut local_rot = Mat3::IDENTITY;
            let mut scale = Vec3::ONE;

            if has_global {
                let p = reader.read_f32x3()?;
                let q = reader.read_f32x4()?;
                global_pos = Vec3::new(
                    finite_or(p[0], 0.0) * CM_TO_INCH,
                    finite_or(p[1], 0.0) * CM_TO_INCH,
                    finite_or(p[2], 0.0) * CM_TO_INCH,
                );
                global_rot = Quat::new(
                    finite_or(q[0], 0.0),
                    finite_or(q[1], 0.0),
                    finite_or(q[2], 0.0),
                    finite_or(q[3], 1.0),
                )
                .normalize()
                .to_mat3();
            }

            if has_local {
                let p = reader.read_f32x3()?;
                let q = reader.read_f32x4()?;
                local_pos = Vec3::new(
                    finite_or(p[0], 0.0) * CM_TO_INCH,
                    finite_or(p[1], 0.0) * CM_TO_INCH,
                    finite_or(p[2], 0.0) * CM_TO_INCH,
                );
                local_rot = Quat::new(
                    finite_or(q[0], 0.0),
                    finite_or(q[1], 0.0),
                    finite_or(q[2], 0.0),
                    finite_or(q[3], 1.0),
                )
                .normalize()
                .to_mat3();
            }

            if has_scale {
                let s = reader.read_f32x3()?;
                scale = Vec3::new(finite_or(s[0], 1.0), finite_or(s[1], 1.0), finite_or(s[2], 1.0));
            }

            local_positions.push(local_pos);
            local_rotations.push(local_rot);
            bones.push(AfBone {
                name: if bname.is_empty() {
                    format!("bone_{i}")
                } else {
                    bname
                },
                parent,
                global_pos,
                global_rot,
                scale,
            });
        }

        // If the file stored only local bone transforms, reconstruct global transforms via FK.
        if !has_global && has_local && !bones.is_empty() {
            let parents: Vec<i32> = bones.iter().map(|b| b.parent).collect();
            if let Ok(globals) = compute_fk_transforms(&parents, &local_positions, &local_rotations) {
                for (b, g) in bones.iter_mut().zip(globals) {
                    b.global_pos = g.pos;
                    b.global_rot = g.rot;
                }
            }
        }
    }

    // 3. Meshes
    let mut surfaces = Vec::with_capacity(mesh_count);
    if (data_presence & DATA_PRES_MESHES) != 0 || mesh_count > 0 {
        for mesh_idx in 0..mesh_count {
            let _mesh_flags = reader.read_u8()?;
            let mat_ref_count = reader.read_u8()? as usize;
            let max_skin_inf = reader.read_u8()? as usize;
            let vert_count = reader.read_u32()? as usize;
            let face_count = reader.read_u32()? as usize;

            check_cap("SEModel vertices", vert_count, MAX_VERTS)?;
            check_cap("SEModel faces", face_count, MAX_FACES)?;

            let mut verts: Vec<AfVertex> = Vec::with_capacity(vert_count);
            for _ in 0..vert_count {
                let p = reader.read_f32x3()?;
                verts.push(AfVertex {
                    pos: Vec3::new(
                        finite_or(p[0], 0.0) * CM_TO_INCH,
                        finite_or(p[1], 0.0) * CM_TO_INCH,
                        finite_or(p[2], 0.0) * CM_TO_INCH,
                    ),
                    ..Default::default()
                });
            }

            if (mesh_data_presence & MESH_PRES_UVS) != 0 && mat_ref_count > 0 {
                for v in &mut verts {
                    for layer in 0..mat_ref_count {
                        let u = finite_or(reader.read_f32()?, 0.0);
                        let vt = finite_or(reader.read_f32()?, 0.0);
                        if layer == 0 {
                            v.uv = Vec2::new(u, vt);
                        } else if layer == 1 {
                            v.uv2 = Some(Vec2::new(u, vt));
                        }
                    }
                }
            }

            if (mesh_data_presence & MESH_PRES_NORMALS) != 0 {
                for v in &mut verts {
                    let n = reader.read_f32x3()?;
                    v.normal = Vec3::new(
                        finite_or(n[0], 0.0),
                        finite_or(n[1], 0.0),
                        finite_or(n[2], 1.0),
                    )
                    .normalize();
                }
            }

            if (mesh_data_presence & MESH_PRES_COLORS) != 0 {
                for v in &mut verts {
                    let c = reader.read_bytes(4)?;
                    v.color = [c[0], c[1], c[2], c[3]];
                }
            }

            if (mesh_data_presence & MESH_PRES_WEIGHTS) != 0 && max_skin_inf > 0 {
                for v in &mut verts {
                    let mut wlist = Vec::new();
                    for _ in 0..max_skin_inf {
                        let bi = reader.read_var_index(bone_count)?;
                        let w = finite_or(reader.read_f32()?, 0.0);
                        if w > 0.0 {
                            wlist.push(BoneWeight {
                                bone_index: bi.min(u16::MAX as u32) as u16,
                                weight: w,
                            });
                        }
                    }
                    v.weights = wlist;
                }
            }

            let mut tris = Vec::with_capacity(face_count);
            for _ in 0..face_count {
                let i0 = reader.read_var_index(vert_count)?;
                let i1 = reader.read_var_index(vert_count)?;
                let i2 = reader.read_var_index(vert_count)?;
                if (i0 as usize) >= vert_count
                    || (i1 as usize) >= vert_count
                    || (i2 as usize) >= vert_count
                {
                    return Err(AfError::parse(format!(
                        "SEModel mesh {mesh_idx} face index ({i0}, {i1}, {i2}) out of range ({vert_count})"
                    )));
                }
                tris.push([i0, i1, i2]);
            }

            let mut primary_mat = 0usize;
            for r in 0..mat_ref_count {
                let mref = reader.read_i32()?;
                if r == 0 && mref >= 0 {
                    primary_mat = mref as usize;
                }
            }

            surfaces.push(AfSurface {
                name: format!("surf_{mesh_idx}"),
                material_index: primary_mat,
                vertices: verts,
                triangles: tris,
                hideable_sight: false,
            });
        }
    }

    // 4. Materials
    let mut materials = Vec::with_capacity(material_count);
    if (data_presence & DATA_PRES_MATERIALS) != 0 || material_count > 0 {
        for _ in 0..material_count {
            let name = reader.read_cstr()?;
            let is_simple = reader.read_u8()?;
            let mut color_map = String::new();
            let mut normal_map = String::new();
            let mut specular_map = String::new();
            if is_simple != 0 {
                color_map = reader.read_cstr()?;
                normal_map = reader.read_cstr()?;
                specular_map = reader.read_cstr()?;
            }
            materials.push(AfMaterialRef {
                name,
                mat_type: String::from("Lambert"),
                color_map,
                normal_map,
                specular_map,
                emissive_map: String::new(),
            });
        }
    }

    // Any trailing `SEBlend` block or padding bytes are intentionally ignored.

    Ok(AfMesh {
        name: String::new(),
        skeleton: AfSkeleton::new(bones),
        surfaces,
        materials,
        lod_distance: 0.0,
    })
}

/// Write an `AfMesh` to DTZxPorter SEModel v1 binary format.
/// Converts CoD inch coordinates to centimeters (`* 2.54`).
pub fn write_semodel(mesh: &AfMesh) -> AfResult<Vec<u8>> {
    let bone_count = mesh.skeleton.bones.len();
    let mesh_count = mesh.surfaces.len();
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
    let material_count = materials.len();

    let mut data_presence = 0u8;
    if bone_count > 0 {
        data_presence |= DATA_PRES_BONES;
    }
    if mesh_count > 0 {
        data_presence |= DATA_PRES_MESHES;
    }
    if material_count > 0 {
        data_presence |= DATA_PRES_MATERIALS;
    }

    let bone_data_presence = BONE_PRES_GLOBAL | BONE_PRES_LOCAL | BONE_PRES_SCALE;
    let has_any_weights = mesh
        .surfaces
        .iter()
        .any(|s| s.vertices.iter().any(|v| !v.weights.is_empty()));
    let mut mesh_data_presence = MESH_PRES_UVS | MESH_PRES_NORMALS | MESH_PRES_COLORS;
    if has_any_weights {
        mesh_data_presence |= MESH_PRES_WEIGHTS;
    }

    let mut out = Vec::with_capacity(4096);

    // 29-byte header
    out.extend_from_slice(SEMODEL_MAGIC);
    out.extend_from_slice(&SEMODEL_VERSION.to_le_bytes());
    out.extend_from_slice(&SEMODEL_HEADER_SIZE.to_le_bytes());
    out.push(data_presence);
    out.push(bone_data_presence);
    out.push(mesh_data_presence);
    out.extend_from_slice(&(bone_count as u32).to_le_bytes());
    out.extend_from_slice(&(mesh_count as u32).to_le_bytes());
    out.extend_from_slice(&(material_count as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 3]);

    // 1. Bone names
    for bone in &mesh.skeleton.bones {
        write_cstr(&mut out, &bone.name);
    }

    // 2. Bone transforms
    if bone_count > 0 {
        let parents: Vec<i32> = mesh.skeleton.bones.iter().map(|b| b.parent).collect();
        let gpos: Vec<Vec3> = mesh.skeleton.bones.iter().map(|b| b.global_pos).collect();
        let grot: Vec<Mat3> = mesh.skeleton.bones.iter().map(|b| b.global_rot).collect();
        let locals = compute_local_transforms(&parents, &gpos, &grot).unwrap_or_else(|_| {
            gpos.iter()
                .zip(grot.iter())
                .map(|(&pos, &rot)| af_core::FkTransform { pos, rot })
                .collect()
        });

        for (bone, local) in mesh.skeleton.bones.iter().zip(locals.iter()) {
            out.push(0u8); // flags
            out.extend_from_slice(&bone.parent.to_le_bytes());

            // Global pos (cm) + quat (xyzw)
            let gp = bone.global_pos * INCH_TO_CM;
            let gq = Quat::from_mat3(&bone.global_rot);
            for v in [gp.x, gp.y, gp.z, gq.x, gq.y, gq.z, gq.w] {
                out.extend_from_slice(&v.to_le_bytes());
            }

            // Local pos (cm) + quat (xyzw)
            let lp = local.pos * INCH_TO_CM;
            let lq = Quat::from_mat3(&local.rot);
            for v in [lp.x, lp.y, lp.z, lq.x, lq.y, lq.z, lq.w] {
                out.extend_from_slice(&v.to_le_bytes());
            }

            // Scale
            for v in [bone.scale.x, bone.scale.y, bone.scale.z] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
    }

    // 3. Meshes
    for surf in &mesh.surfaces {
        let has_uv2 = surf.vertices.iter().any(|v| v.uv2.is_some());
        let mat_ref_count: u8 = if has_uv2 { 2 } else { 1 };
        let max_skin_inf: u8 = if has_any_weights {
            surf.vertices
                .iter()
                .map(|v| v.weights.len())
                .max()
                .unwrap_or(0)
                .clamp(1, 255) as u8
        } else {
            0
        };

        out.push(0u8); // mesh flags
        out.push(mat_ref_count);
        out.push(max_skin_inf);
        out.extend_from_slice(&(surf.vertices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(surf.triangles.len() as u32).to_le_bytes());

        // Positions (cm)
        for v in &surf.vertices {
            let p = v.pos * INCH_TO_CM;
            out.extend_from_slice(&p.x.to_le_bytes());
            out.extend_from_slice(&p.y.to_le_bytes());
            out.extend_from_slice(&p.z.to_le_bytes());
        }

        // UVs
        for v in &surf.vertices {
            out.extend_from_slice(&v.uv.x.to_le_bytes());
            out.extend_from_slice(&v.uv.y.to_le_bytes());
            if mat_ref_count >= 2 {
                let uv2 = v.uv2.unwrap_or(Vec2::ZERO);
                out.extend_from_slice(&uv2.x.to_le_bytes());
                out.extend_from_slice(&uv2.y.to_le_bytes());
            }
        }

        // Normals
        for v in &surf.vertices {
            out.extend_from_slice(&v.normal.x.to_le_bytes());
            out.extend_from_slice(&v.normal.y.to_le_bytes());
            out.extend_from_slice(&v.normal.z.to_le_bytes());
        }

        // Colors
        for v in &surf.vertices {
            out.extend_from_slice(&v.color);
        }

        // Weights
        if (mesh_data_presence & MESH_PRES_WEIGHTS) != 0 && max_skin_inf > 0 {
            for v in &surf.vertices {
                for slot in 0..(max_skin_inf as usize) {
                    if let Some(bw) = v.weights.get(slot) {
                        write_var_index(&mut out, bw.bone_index as u32, bone_count);
                        out.extend_from_slice(&bw.weight.to_le_bytes());
                    } else {
                        write_var_index(&mut out, 0, bone_count);
                        out.extend_from_slice(&0.0f32.to_le_bytes());
                    }
                }
            }
        }

        // Faces
        let vcount = surf.vertices.len();
        for tri in &surf.triangles {
            for &idx in tri {
                if (idx as usize) >= vcount {
                    return Err(AfError::format(format!(
                        "SEModel surface '{}' face index {} out of range ({})",
                        surf.name, idx, vcount
                    )));
                }
                write_var_index(&mut out, idx, vcount);
            }
        }

        // Material refs
        out.extend_from_slice(&(surf.material_index as i32).to_le_bytes());
        if mat_ref_count >= 2 {
            out.extend_from_slice(&(-1i32).to_le_bytes());
        }
    }

    // 4. Materials
    for mat in &materials {
        write_cstr(&mut out, &mat.name);
        out.push(1u8); // simple material payload
        write_cstr(&mut out, &mat.color_map);
        write_cstr(&mut out, &mat.normal_map);
        write_cstr(&mut out, &mat.specular_map);
    }

    Ok(out)
}
