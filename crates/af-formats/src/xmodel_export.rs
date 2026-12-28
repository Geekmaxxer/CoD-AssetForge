use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use af_core::{
    AfBone, AfError, AfMaterialRef, AfMesh, AfResult, AfSkeleton, AfSurface, AfVertex, BoneWeight,
    Mat3, Vec2, Vec3,
};

use crate::io_util::{
    check_cap, clamp_f32_to_u8, finite_or, MAX_BONES, MAX_FACES, MAX_MATERIALS, MAX_OBJECTS,
    MAX_VERTS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Header,
    Bones,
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
    obj_idx: usize,
    mat_idx: usize,
    corners: [FaceCorner; 3],
}

fn split_nums(rest: &str) -> Vec<&str> {
    rest.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect()
}

fn parse_f32_tok(tok: &str, ctx: &str) -> AfResult<f32> {
    tok.parse::<f32>()
        .map(|v| finite_or(v, 0.0))
        .map_err(|_| AfError::parse(format!("invalid float '{tok}' in {ctx}")))
}

fn parse_quoted_strings(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut buf = String::new();
            for nc in chars.by_ref() {
                if nc == '"' {
                    break;
                }
                buf.push(nc);
            }
            out.push(buf);
        }
    }
    out
}

/// Read an ASCII Call of Duty `.xmodel_export` v6 file into `AfMesh`.
/// Supports `NUMBONES`, `NUMVERTS`/`NUMVERTS32`, `VERT`/`VERT32`, `NUMFACES`,
/// `TRI`/`TRI16`, `NUMOBJECTS`, `NUMMATERIALS`, and optional commas.
pub fn read_xmodel_export(text: &str) -> AfResult<AfMesh> {
    let mut section = Section::Header;
    let mut saw_model = false;

    let mut bones: Vec<RawBone> = Vec::new();
    let mut cur_bone_idx: Option<usize> = None;

    let mut positions: Vec<Vec3> = Vec::new();
    let mut weights: Vec<Vec<BoneWeight>> = Vec::new();
    let mut cur_vert_idx: Option<usize> = None;

    let mut faces: Vec<RawFace> = Vec::new();
    let mut cur_tri_obj: usize = 0;
    let mut cur_tri_mat: usize = 0;
    let mut cur_corner_v: u32 = 0;
    let mut cur_corner_n = Vec3::Z;
    let mut cur_corner_col: [u8; 4] = [255, 255, 255, 255];
    let mut tri_corners: Vec<FaceCorner> = Vec::with_capacity(3);

    let mut object_names: Vec<String> = Vec::new();
    let mut materials: Vec<AfMaterialRef> = Vec::new();

    let flush_tri = |faces: &mut Vec<RawFace>,
                     tri_corners: &mut Vec<FaceCorner>,
                     obj_idx: usize,
                     mat_idx: usize|
     -> AfResult<()> {
        if tri_corners.len() == 3 {
            check_cap("xmodel_export faces", faces.len() + 1, MAX_FACES)?;
            faces.push(RawFace {
                obj_idx,
                mat_idx,
                corners: [tri_corners[0], tri_corners[1], tri_corners[2]],
            });
        }
        tri_corners.clear();
        Ok(())
    };

    for (line_no, raw_line) in text.lines().enumerate() {
        let s = raw_line.trim();
        if s.is_empty() || s.starts_with("//") {
            continue;
        }

        if s == "MODEL" {
            saw_model = true;
            continue;
        }
        if s.starts_with("VERSION ") {
            continue;
        }

        if let Some(rest) = s.strip_prefix("NUMBONES ") {
            let count = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| AfError::parse(format!("line {}: invalid NUMBONES", line_no + 1)))?;
            check_cap("xmodel_export bones", count, MAX_BONES)?;
            bones = (0..count)
                .map(|i| RawBone {
                    name: format!("bone_{i}"),
                    ..Default::default()
                })
                .collect();
            section = Section::Bones;
            continue;
        }

        if let Some(rest) = s
            .strip_prefix("NUMVERTS32 ")
            .or_else(|| s.strip_prefix("NUMVERTS "))
        {
            let count = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| AfError::parse(format!("line {}: invalid NUMVERTS", line_no + 1)))?;
            check_cap("xmodel_export vertices", count, MAX_VERTS)?;
            positions = vec![Vec3::ZERO; count];
            weights = vec![Vec::new(); count];
            section = Section::Verts;
            continue;
        }

        if let Some(rest) = s.strip_prefix("NUMFACES ") {
            let count = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| AfError::parse(format!("line {}: invalid NUMFACES", line_no + 1)))?;
            check_cap("xmodel_export faces", count, MAX_FACES)?;
            faces.reserve(count.min(65_536));
            section = Section::Faces;
            continue;
        }

        if let Some(rest) = s.strip_prefix("NUMOBJECTS ") {
            if section == Section::Faces {
                flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
            }
            let count = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| AfError::parse(format!("line {}: invalid NUMOBJECTS", line_no + 1)))?;
            check_cap("xmodel_export objects", count, MAX_OBJECTS)?;
            object_names = (0..count).map(|i| format!("object_{i}")).collect();
            section = Section::Objects;
            continue;
        }

        if let Some(rest) = s.strip_prefix("NUMMATERIALS ") {
            if section == Section::Faces {
                flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
            }
            let count = rest.trim().parse::<usize>().map_err(|_| {
                AfError::parse(format!("line {}: invalid NUMMATERIALS", line_no + 1))
            })?;
            check_cap("xmodel_export materials", count, MAX_MATERIALS)?;
            materials = (0..count)
                .map(|i| AfMaterialRef {
                    name: format!("mat_{i}"),
                    mat_type: String::from("Lambert"),
                    ..Default::default()
                })
                .collect();
            section = Section::Materials;
            continue;
        }

        match section {
            Section::Bones => {
                if let Some(rest) = s.strip_prefix("BONE ") {
                    let quoted = parse_quoted_strings(rest);
                    if !quoted.is_empty() {
                        let pre_quote = rest.split('"').next().unwrap_or("");
                        let toks = split_nums(pre_quote);
                        if toks.len() >= 2 {
                            let idx = toks[0].parse::<usize>().map_err(|_| {
                                AfError::parse(format!("line {}: invalid BONE index", line_no + 1))
                            })?;
                            let parent = toks[1].parse::<i32>().map_err(|_| {
                                AfError::parse(format!("line {}: invalid BONE parent", line_no + 1))
                            })?;
                            check_cap("xmodel_export bone index", idx + 1, MAX_BONES)?;
                            if bones.len() <= idx {
                                bones.resize_with(idx + 1, RawBone::default);
                            }
                            bones[idx].name = quoted[0].clone();
                            bones[idx].parent = parent;
                        }
                    } else {
                        let toks = split_nums(rest);
                        if let Some(first) = toks.first() {
                            if let Ok(idx) = first.parse::<usize>() {
                                check_cap("xmodel_export bone index", idx + 1, MAX_BONES)?;
                                if bones.len() <= idx {
                                    bones.resize_with(idx + 1, RawBone::default);
                                }
                                cur_bone_idx = Some(idx);
                            }
                        }
                    }
                } else if let Some(bi) = cur_bone_idx {
                    if let Some(rest) = s.strip_prefix("OFFSET ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 3 {
                            bones[bi].offset = Vec3::new(
                                parse_f32_tok(nums[0], "bone OFFSET")?,
                                parse_f32_tok(nums[1], "bone OFFSET")?,
                                parse_f32_tok(nums[2], "bone OFFSET")?,
                            );
                        }
                    } else if let Some(rest) = s.strip_prefix("SCALE ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 3 {
                            bones[bi].scale = Vec3::new(
                                parse_f32_tok(nums[0], "bone SCALE")?,
                                parse_f32_tok(nums[1], "bone SCALE")?,
                                parse_f32_tok(nums[2], "bone SCALE")?,
                            );
                        }
                    } else if let Some(rest) = s.strip_prefix("X ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 3 {
                            bones[bi].axis_x = Vec3::new(
                                parse_f32_tok(nums[0], "bone X")?,
                                parse_f32_tok(nums[1], "bone X")?,
                                parse_f32_tok(nums[2], "bone X")?,
                            );
                        }
                    } else if let Some(rest) = s.strip_prefix("Y ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 3 {
                            bones[bi].axis_y = Vec3::new(
                                parse_f32_tok(nums[0], "bone Y")?,
                                parse_f32_tok(nums[1], "bone Y")?,
                                parse_f32_tok(nums[2], "bone Y")?,
                            );
                        }
                    } else if let Some(rest) = s.strip_prefix("Z ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 3 {
                            bones[bi].axis_z = Vec3::new(
                                parse_f32_tok(nums[0], "bone Z")?,
                                parse_f32_tok(nums[1], "bone Z")?,
                                parse_f32_tok(nums[2], "bone Z")?,
                            );
                        }
                    }
                }
            }
            Section::Verts => {
                if let Some(rest) = s.strip_prefix("VERT32 ").or_else(|| s.strip_prefix("VERT ")) {
                    let toks = split_nums(rest);
                    if let Some(first) = toks.first() {
                        let idx = first.parse::<usize>().map_err(|_| {
                            AfError::parse(format!("line {}: invalid VERT index", line_no + 1))
                        })?;
                        check_cap("xmodel_export vertex index", idx + 1, MAX_VERTS)?;
                        if positions.len() <= idx {
                            positions.resize(idx + 1, Vec3::ZERO);
                            weights.resize_with(idx + 1, Vec::new);
                        }
                        cur_vert_idx = Some(idx);
                    }
                } else if let Some(vi) = cur_vert_idx {
                    if let Some(rest) = s.strip_prefix("OFFSET ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 3 {
                            positions[vi] = Vec3::new(
                                parse_f32_tok(nums[0], "vert OFFSET")?,
                                parse_f32_tok(nums[1], "vert OFFSET")?,
                                parse_f32_tok(nums[2], "vert OFFSET")?,
                            );
                        }
                    } else if let Some(rest) = s.strip_prefix("BONE ") {
                        let nums = split_nums(rest);
                        if nums.len() >= 2 {
                            let bidx = nums[0].parse::<u16>().map_err(|_| {
                                AfError::parse(format!(
                                    "line {}: invalid weight bone index",
                                    line_no + 1
                                ))
                            })?;
                            let w = parse_f32_tok(nums[1], "vert BONE weight")?;
                            if w > 0.0 {
                                weights[vi].push(BoneWeight {
                                    bone_index: bidx,
                                    weight: w,
                                });
                            }
                        }
                    }
                }
            }
            Section::Faces => {
                if let Some(rest) = s.strip_prefix("TRI16 ").or_else(|| s.strip_prefix("TRI ")) {
                    flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
                    let nums = split_nums(rest);
                    cur_tri_obj = nums
                        .first()
                        .and_then(|t| t.parse::<usize>().ok())
                        .unwrap_or(0);
                    cur_tri_mat = nums
                        .get(1)
                        .and_then(|t| t.parse::<usize>().ok())
                        .unwrap_or(0);
                } else if let Some(rest) =
                    s.strip_prefix("VERT32 ").or_else(|| s.strip_prefix("VERT "))
                {
                    let nums = split_nums(rest);
                    if let Some(first) = nums.first() {
                        cur_corner_v = first.parse::<u32>().map_err(|_| {
                            AfError::parse(format!("line {}: invalid face VERT index", line_no + 1))
                        })?;
                    }
                    cur_corner_n = Vec3::Z;
                    cur_corner_col = [255, 255, 255, 255];
                } else if let Some(rest) = s.strip_prefix("NORMAL ") {
                    let nums = split_nums(rest);
                    if nums.len() >= 3 {
                        cur_corner_n = Vec3::new(
                            parse_f32_tok(nums[0], "face NORMAL")?,
                            parse_f32_tok(nums[1], "face NORMAL")?,
                            parse_f32_tok(nums[2], "face NORMAL")?,
                        )
                        .normalize();
                    }
                } else if let Some(rest) = s.strip_prefix("COLOR ") {
                    let nums = split_nums(rest);
                    if nums.len() >= 4 {
                        let r = parse_f32_tok(nums[0], "face COLOR")?;
                        let g = parse_f32_tok(nums[1], "face COLOR")?;
                        let b = parse_f32_tok(nums[2], "face COLOR")?;
                        let a = parse_f32_tok(nums[3], "face COLOR")?;
                        cur_corner_col = [
                            clamp_f32_to_u8(r),
                            clamp_f32_to_u8(g),
                            clamp_f32_to_u8(b),
                            clamp_f32_to_u8(a),
                        ];
                    }
                } else if let Some(rest) = s.strip_prefix("UV ") {
                    let nums = split_nums(rest);
                    let mut uv = Vec2::ZERO;
                    let mut uv2 = None;
                    if nums.len() >= 3 {
                        let layers = nums[0].parse::<usize>().unwrap_or(1);
                        uv = Vec2::new(
                            parse_f32_tok(nums[1], "face UV")?,
                            parse_f32_tok(nums[2], "face UV")?,
                        );
                        if layers >= 2 && nums.len() >= 5 {
                            uv2 = Some(Vec2::new(
                                parse_f32_tok(nums[3], "face UV2")?,
                                parse_f32_tok(nums[4], "face UV2")?,
                            ));
                        }
                    }
                    tri_corners.push(FaceCorner {
                        vert_idx: cur_corner_v,
                        normal: cur_corner_n,
                        color: cur_corner_col,
                        uv,
                        uv2,
                    });
                }
            }
            Section::Objects => {
                if let Some(rest) = s.strip_prefix("OBJECT ") {
                    let quoted = parse_quoted_strings(rest);
                    let pre = rest.split('"').next().unwrap_or("");
                    let toks = split_nums(pre);
                    if let (Some(idx_tok), Some(name)) = (toks.first(), quoted.first()) {
                        let idx = idx_tok.parse::<usize>().map_err(|_| {
                            AfError::parse(format!("line {}: invalid OBJECT index", line_no + 1))
                        })?;
                        check_cap("xmodel_export object index", idx + 1, MAX_OBJECTS)?;
                        if object_names.len() <= idx {
                            object_names.resize_with(idx + 1, String::new);
                        }
                        object_names[idx] = name.clone();
                    }
                }
            }
            Section::Materials => {
                if let Some(rest) = s.strip_prefix("MATERIAL ") {
                    let quoted = parse_quoted_strings(rest);
                    let pre = rest.split('"').next().unwrap_or("");
                    let toks = split_nums(pre);
                    if let (Some(idx_tok), Some(name)) = (toks.first(), quoted.first()) {
                        let idx = idx_tok.parse::<usize>().map_err(|_| {
                            AfError::parse(format!("line {}: invalid MATERIAL index", line_no + 1))
                        })?;
                        check_cap("xmodel_export material index", idx + 1, MAX_MATERIALS)?;
                        if materials.len() <= idx {
                            materials.resize_with(idx + 1, AfMaterialRef::default);
                        }
                        materials[idx] = AfMaterialRef {
                            name: name.clone(),
                            mat_type: quoted
                                .get(1)
                                .cloned()
                                .unwrap_or_else(|| String::from("Lambert")),
                            color_map: quoted.get(2).cloned().unwrap_or_default(),
                            ..Default::default()
                        };
                    }
                }
            }
            Section::Header => {}
        }
    }

    if section == Section::Faces {
        flush_tri(&mut faces, &mut tri_corners, cur_tri_obj, cur_tri_mat)?;
    }

    if !saw_model && bones.is_empty() && positions.is_empty() && faces.is_empty() {
        return Err(AfError::parse(
            "invalid xmodel_export text: missing MODEL header and geometry data",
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

    type CornerKey = (u32, [u32; 3], [u8; 4], [u32; 2], Option<[u32; 2]>);
    let mut grouped: BTreeMap<(usize, usize), Vec<RawFace>> = BTreeMap::new();
    for face in faces {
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
                        "face references vertex {} out of {}",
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
            .get(obj_idx)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("surf_{}", surfaces.len()));

        let mat_index = if !materials.is_empty() {
            mat_idx.min(materials.len() - 1)
        } else {
            mat_idx
        };

        surfaces.push(AfSurface {
            name,
            material_index: mat_index,
            vertices: surf_verts,
            triangles: surf_tris,
            hideable_sight: false,
        });
    }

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

/// Serialize an `AfMesh` to ASCII Call of Duty `.xmodel_export` v6 format.
pub fn write_xmodel_export(mesh: &AfMesh) -> String {
    let mut out = String::with_capacity(4096);
    let _ = writeln!(out, "// Exported by CoD-AssetForge");
    let _ = writeln!(out, "MODEL");
    let _ = writeln!(out, "VERSION 6");
    let _ = writeln!(out);

    let _ = writeln!(out, "NUMBONES {}", mesh.skeleton.bones.len());
    for (idx, bone) in mesh.skeleton.bones.iter().enumerate() {
        let _ = writeln!(out, "BONE {} {} \"{}\"", idx, bone.parent, bone.name);
    }
    let _ = writeln!(out);

    for (idx, bone) in mesh.skeleton.bones.iter().enumerate() {
        let rot = bone.global_rot.orthonormalize();
        let ax = rot.col(0);
        let ay = rot.col(1);
        let az = rot.col(2);
        let _ = writeln!(out, "BONE {idx}");
        let _ = writeln!(
            out,
            "OFFSET {:.6}, {:.6}, {:.6}",
            bone.global_pos.x, bone.global_pos.y, bone.global_pos.z
        );
        let _ = writeln!(
            out,
            "SCALE {:.6}, {:.6}, {:.6}",
            bone.scale.x, bone.scale.y, bone.scale.z
        );
        let _ = writeln!(out, "X {:.6}, {:.6}, {:.6}", ax.x, ax.y, ax.z);
        let _ = writeln!(out, "Y {:.6}, {:.6}, {:.6}", ay.x, ay.y, ay.z);
        let _ = writeln!(out, "Z {:.6}, {:.6}, {:.6}", az.x, az.y, az.z);
        let _ = writeln!(out);
    }

    // Deduplicate global vertices by (position, weights).
    type GlobalVertKey = ([u32; 3], Vec<(u16, u32)>);
    let mut global_verts: Vec<(Vec3, Vec<BoneWeight>)> = Vec::new();
    let mut global_map: HashMap<GlobalVertKey, u32> = HashMap::new();
    let mut surf_remaps: Vec<Vec<u32>> = Vec::with_capacity(mesh.surfaces.len());

    for surf in &mesh.surfaces {
        let mut remap = Vec::with_capacity(surf.vertices.len());
        for v in &surf.vertices {
            let wkey: Vec<(u16, u32)> = v
                .weights
                .iter()
                .map(|w| (w.bone_index, w.weight.to_bits()))
                .collect();
            let key = ([v.pos.x.to_bits(), v.pos.y.to_bits(), v.pos.z.to_bits()], wkey);
            let gidx = if let Some(&existing) = global_map.get(&key) {
                existing
            } else {
                let idx = global_verts.len() as u32;
                global_map.insert(key, idx);
                global_verts.push((v.pos, v.weights.clone()));
                idx
            };
            remap.push(gidx);
        }
        surf_remaps.push(remap);
    }

    let use_v32 = global_verts.len() > u16::MAX as usize;
    if use_v32 {
        let _ = writeln!(out, "NUMVERTS32 {}", global_verts.len());
    } else {
        let _ = writeln!(out, "NUMVERTS {}", global_verts.len());
    }
    let vert_kw = if use_v32 { "VERT32" } else { "VERT" };

    for (vi, (pos, wlist)) in global_verts.iter().enumerate() {
        let _ = writeln!(out, "{vert_kw} {vi}");
        let _ = writeln!(out, "OFFSET {:.6}, {:.6}, {:.6}", pos.x, pos.y, pos.z);
        let _ = writeln!(out, "BONES {}", wlist.len());
        for w in wlist {
            let _ = writeln!(out, "BONE {} {:.6}", w.bone_index, w.weight);
        }
        let _ = writeln!(out);
    }

    let total_faces: usize = mesh.surfaces.iter().map(|s| s.triangles.len()).sum();
    let _ = writeln!(out, "NUMFACES {total_faces}");

    for (obj_idx, surf) in mesh.surfaces.iter().enumerate() {
        let remap = &surf_remaps[obj_idx];
        for tri in &surf.triangles {
            if tri.iter().any(|&idx| (idx as usize) >= surf.vertices.len()) {
                continue;
            }
            let _ = writeln!(out, "TRI {} {} 0 0", obj_idx, surf.material_index);
            for &local_vi in tri {
                let gvi = remap[local_vi as usize];
                let v = &surf.vertices[local_vi as usize];
                let _ = writeln!(out, "{vert_kw} {gvi}");
                let _ = writeln!(
                    out,
                    "NORMAL {:.6} {:.6} {:.6}",
                    v.normal.x, v.normal.y, v.normal.z
                );
                let _ = writeln!(
                    out,
                    "COLOR {:.6} {:.6} {:.6} {:.6}",
                    v.color[0] as f32 / 255.0,
                    v.color[1] as f32 / 255.0,
                    v.color[2] as f32 / 255.0,
                    v.color[3] as f32 / 255.0
                );
                if let Some(uv2) = v.uv2 {
                    let _ = writeln!(
                        out,
                        "UV 2 {:.6} {:.6} {:.6} {:.6}",
                        v.uv.x, v.uv.y, uv2.x, uv2.y
                    );
                } else {
                    let _ = writeln!(out, "UV 1 {:.6} {:.6}", v.uv.x, v.uv.y);
                }
            }
            let _ = writeln!(out);
        }
    }

    let _ = writeln!(out, "NUMOBJECTS {}", mesh.surfaces.len());
    for (idx, surf) in mesh.surfaces.iter().enumerate() {
        let _ = writeln!(out, "OBJECT {idx} \"{}\"", surf.name);
    }
    let _ = writeln!(out);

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

    let _ = writeln!(out, "NUMMATERIALS {}", materials.len());
    for (idx, mat) in materials.iter().enumerate() {
        let mtype = if mat.mat_type.is_empty() {
            "Lambert"
        } else {
            &mat.mat_type
        };
        let _ = writeln!(
            out,
            "MATERIAL {idx} \"{}\" \"{}\" \"{}\"",
            mat.name, mtype, mat.color_map
        );
        let _ = writeln!(out, "COLOR 1.000000 1.000000 1.000000 1.000000");
        let _ = writeln!(out, "TRANSPARENCY 0.000000 0.000000 0.000000 1.000000");
        let _ = writeln!(out, "AMBIENTCOLOR 0.000000 0.000000 0.000000 1.000000");
        let _ = writeln!(out, "INCANDESCENCE 0.000000 0.000000 0.000000 1.000000");
        let _ = writeln!(out, "COEFFS 0.800000 0.000000");
        let _ = writeln!(out, "GLOW 0.000000 0");
        let _ = writeln!(out, "REFRACTIVE 6 1.000000");
        let _ = writeln!(out, "SPECULARCOLOR 0.500000 0.500000 0.500000 1.000000");
        let _ = writeln!(out, "REFLECTIVECOLOR 0.000000 0.000000 0.000000 1.000000");
        let _ = writeln!(out, "REFLECTIVE 1 0.500000");
        let _ = writeln!(out, "BLINN -1.000000 -1.000000");
        let _ = writeln!(out, "PHONG -1.000000");
        let _ = writeln!(out);
    }

    out
}
