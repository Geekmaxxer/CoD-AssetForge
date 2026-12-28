use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use af_core::{
    flip_winding, lhc_to_rhc, rhc_to_lhc, AfError, AfMaterialRef, AfMesh, AfResult, AfSkeleton,
    AfSurface, AfVertex, Vec2, Vec3,
};

use crate::io_util::{check_cap, finite_or, MAX_FACES, MAX_VERTS};

#[derive(Debug, Clone, Copy, Default)]
pub struct ObjOptions {
    /// When `true`, converts Y-up RHC OBJ coordinates to CoD Z-up LHC on read (and back on write).
    /// Defaults to `false` (preserves Z-up LHC coordinates as-is).
    pub convert_yup_to_cod_zup: bool,
}

/// Parse a Wavefront `.mtl` library into material definitions keyed by lowercase name.
pub fn parse_mtl(text: &str) -> Vec<AfMaterialRef> {
    let mut materials: Vec<AfMaterialRef> = Vec::new();
    let mut current: Option<AfMaterialRef> = None;

    for raw_line in text.lines() {
        let s = raw_line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let mut parts = s.splitn(2, char::is_whitespace);
        let kw = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();

        match kw {
            "newmtl" => {
                if let Some(m) = current.take() {
                    materials.push(m);
                }
                current = Some(AfMaterialRef {
                    name: rest.to_string(),
                    mat_type: String::from("Lambert"),
                    ..Default::default()
                });
            }
            "map_Kd" => {
                if let Some(ref mut m) = current {
                    m.color_map = rest.to_string();
                }
            }
            "map_Bump" | "bump" | "norm" => {
                if let Some(ref mut m) = current {
                    m.normal_map = rest.to_string();
                }
            }
            "map_Ks" | "map_Ns" => {
                if let Some(ref mut m) = current {
                    m.specular_map = rest.to_string();
                }
            }
            "map_Ke" => {
                if let Some(ref mut m) = current {
                    m.emissive_map = rest.to_string();
                }
            }
            _ => {}
        }
    }

    if let Some(m) = current {
        materials.push(m);
    }
    materials
}

fn resolve_obj_index(raw: i64, len: usize) -> Option<usize> {
    if raw > 0 {
        let idx = (raw - 1) as usize;
        if idx < len {
            Some(idx)
        } else {
            None
        }
    } else if raw < 0 {
        let offset = (-raw) as usize;
        len.checked_sub(offset)
    } else {
        None
    }
}

/// Parse Wavefront `.obj` text (with optional `.mtl` text) into `AfMesh`.
pub fn read_obj(text: &str, mtl_text: Option<&str>, opts: &ObjOptions) -> AfResult<AfMesh> {
    let mut positions: Vec<Vec3> = Vec::new();
    let mut texcoords: Vec<Vec2> = Vec::new();
    let mut normals: Vec<Vec3> = Vec::new();

    let mut materials: Vec<AfMaterialRef> = mtl_text.map(parse_mtl).unwrap_or_default();
    let mut mat_lookup: HashMap<String, usize> = materials
        .iter()
        .enumerate()
        .map(|(i, m)| (m.name.clone(), i))
        .collect();

    let mut mesh_name = String::new();
    let mut cur_group = String::from("default");
    let mut cur_mat_idx: usize = 0;

    type ObjFace = [(usize, Option<usize>, Option<usize>); 3];
    let mut grouped_faces: BTreeMap<(String, usize), Vec<ObjFace>> = BTreeMap::new();
    let mut total_faces = 0usize;

    for (line_no, raw_line) in text.lines().enumerate() {
        let s = raw_line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let mut parts = s.split_whitespace();
        let Some(kw) = parts.next() else {
            continue;
        };

        match kw {
            "o" => {
                let name = s[1..].trim();
                if !name.is_empty() && mesh_name.is_empty() {
                    mesh_name = name.to_string();
                }
            }
            "g" => {
                let name = s[1..].trim();
                cur_group = if name.is_empty() {
                    String::from("default")
                } else {
                    name.to_string()
                };
            }
            "usemtl" => {
                let mname = s[6..].trim();
                if !mname.is_empty() {
                    if let Some(&idx) = mat_lookup.get(mname) {
                        cur_mat_idx = idx;
                    } else {
                        let idx = materials.len();
                        materials.push(AfMaterialRef {
                            name: mname.to_string(),
                            mat_type: String::from("Lambert"),
                            ..Default::default()
                        });
                        mat_lookup.insert(mname.to_string(), idx);
                        cur_mat_idx = idx;
                    }
                }
            }
            "v" => {
                check_cap("OBJ vertices", positions.len() + 1, MAX_VERTS)?;
                let x = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .ok_or_else(|| AfError::parse(format!("line {}: invalid OBJ v", line_no + 1)))?;
                let y = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .ok_or_else(|| AfError::parse(format!("line {}: invalid OBJ v", line_no + 1)))?;
                let z = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .ok_or_else(|| AfError::parse(format!("line {}: invalid OBJ v", line_no + 1)))?;
                let raw_v = Vec3::new(finite_or(x, 0.0), finite_or(y, 0.0), finite_or(z, 0.0));
                positions.push(if opts.convert_yup_to_cod_zup {
                    rhc_to_lhc(raw_v)
                } else {
                    raw_v
                });
            }
            "vt" => {
                let u = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let v = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .unwrap_or(0.0);
                texcoords.push(Vec2::new(finite_or(u, 0.0), finite_or(v, 0.0)));
            }
            "vn" => {
                let nx = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let ny = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .unwrap_or(0.0);
                let nz = parts
                    .next()
                    .and_then(|t| t.parse::<f32>().ok())
                    .unwrap_or(1.0);
                let raw_n = Vec3::new(finite_or(nx, 0.0), finite_or(ny, 0.0), finite_or(nz, 1.0));
                let n = if opts.convert_yup_to_cod_zup {
                    rhc_to_lhc(raw_n)
                } else {
                    raw_n
                };
                normals.push(n.normalize());
            }
            "f" => {
                let mut poly: Vec<(usize, Option<usize>, Option<usize>)> = Vec::new();
                for tok in parts {
                    let mut comps = tok.split('/');
                    let v_raw = comps
                        .next()
                        .and_then(|s| s.parse::<i64>().ok())
                        .ok_or_else(|| {
                            AfError::parse(format!(
                                "line {}: invalid OBJ face vertex '{tok}'",
                                line_no + 1
                            ))
                        })?;
                    let vi = resolve_obj_index(v_raw, positions.len()).ok_or_else(|| {
                        AfError::parse(format!(
                            "line {}: OBJ vertex index {v_raw} out of bounds ({})",
                            line_no + 1,
                            positions.len()
                        ))
                    })?;

                    let ti = comps
                        .next()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.parse::<i64>().ok())
                        .and_then(|r| resolve_obj_index(r, texcoords.len()));

                    let ni = comps
                        .next()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.parse::<i64>().ok())
                        .and_then(|r| resolve_obj_index(r, normals.len()));

                    poly.push((vi, ti, ni));
                }

                if poly.len() < 3 {
                    continue;
                }
                let bucket = grouped_faces
                    .entry((cur_group.clone(), cur_mat_idx))
                    .or_default();
                // Fan triangulation for n-gons
                for k in 1..(poly.len() - 1) {
                    total_faces += 1;
                    check_cap("OBJ faces", total_faces, MAX_FACES)?;
                    bucket.push([poly[0], poly[k], poly[k + 1]]);
                }
            }
            _ => {}
        }
    }

    let mut surfaces = Vec::with_capacity(grouped_faces.len());
    for ((gname, mat_idx), faces) in grouped_faces {
        let mut vert_map: HashMap<(usize, Option<usize>, Option<usize>), u32> = HashMap::new();
        let mut verts: Vec<AfVertex> = Vec::new();
        let mut tris: Vec<[u32; 3]> = Vec::with_capacity(faces.len());

        for face in faces {
            let mut tri = [0u32; 3];
            for (ci, key) in face.iter().enumerate() {
                let idx = if let Some(&existing) = vert_map.get(key) {
                    existing
                } else {
                    let new_idx = verts.len() as u32;
                    vert_map.insert(*key, new_idx);
                    verts.push(AfVertex {
                        pos: positions[key.0],
                        uv: key.1.map(|i| texcoords[i]).unwrap_or(Vec2::ZERO),
                        normal: key.2.map(|i| normals[i]).unwrap_or(Vec3::Z),
                        uv2: None,
                        color: [255, 255, 255, 255],
                        weights: Vec::new(),
                    });
                    new_idx
                };
                tri[ci] = idx;
            }
            if opts.convert_yup_to_cod_zup {
                tri = flip_winding(tri);
            }
            tris.push(tri);
        }

        surfaces.push(AfSurface {
            name: gname,
            material_index: mat_idx,
            vertices: verts,
            triangles: tris,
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
        name: mesh_name,
        skeleton: AfSkeleton::default(),
        surfaces,
        materials,
        lod_distance: 0.0,
    })
}

/// Read an `.obj` file from disk, automatically loading any sibling `mtllib` `.mtl` file.
pub fn read_obj_file(path: &Path, opts: &ObjOptions) -> AfResult<AfMesh> {
    let text = fs::read_to_string(path)?;
    let mut mtl_text = None;
    if let Some(parent) = path.parent() {
        for line in text.lines() {
            let s = line.trim();
            if let Some(rest) = s.strip_prefix("mtllib ") {
                let mtl_rel = rest.trim();
                let mtl_path = parent.join(mtl_rel);
                if mtl_path.is_file() {
                    mtl_text = fs::read_to_string(&mtl_path).ok();
                    break;
                }
            }
        }
    }
    let mut mesh = read_obj(&text, mtl_text.as_deref(), opts)?;
    if mesh.name.is_empty() {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            mesh.name = stem.to_string();
        }
    }
    Ok(mesh)
}

/// Serialize an `AfMesh` to Wavefront `(obj_text, mtl_text)`.
pub fn write_obj(mesh: &AfMesh, mtl_filename: Option<&str>, opts: &ObjOptions) -> (String, String) {
    let mut obj = String::with_capacity(4096);
    let mut mtl = String::with_capacity(512);

    let _ = writeln!(obj, "# Exported by CoD-AssetForge");
    if let Some(mtl_name) = mtl_filename {
        let _ = writeln!(obj, "mtllib {mtl_name}");
    }
    if !mesh.name.is_empty() {
        let _ = writeln!(obj, "o {}", mesh.name);
    }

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

    let _ = writeln!(mtl, "# Exported by CoD-AssetForge");
    for mat in &materials {
        let _ = writeln!(mtl);
        let _ = writeln!(mtl, "newmtl {}", mat.name);
        let _ = writeln!(mtl, "Kd 1.000000 1.000000 1.000000");
        let _ = writeln!(mtl, "Ks 0.250000 0.250000 0.250000");
        let _ = writeln!(mtl, "d 1.000000");
        if !mat.color_map.is_empty() {
            let _ = writeln!(mtl, "map_Kd {}", mat.color_map);
        }
        if !mat.normal_map.is_empty() {
            let _ = writeln!(mtl, "map_Bump {}", mat.normal_map);
        }
        if !mat.specular_map.is_empty() {
            let _ = writeln!(mtl, "map_Ks {}", mat.specular_map);
        }
        if !mat.emissive_map.is_empty() {
            let _ = writeln!(mtl, "map_Ke {}", mat.emissive_map);
        }
    }

    let mut base_idx: usize = 1;
    for (si, surf) in mesh.surfaces.iter().enumerate() {
        let gname = if surf.name.is_empty() {
            format!("surf_{si}")
        } else {
            surf.name.clone()
        };
        let _ = writeln!(obj, "g {gname}");
        if let Some(mat) = materials.get(surf.material_index) {
            let _ = writeln!(obj, "usemtl {}", mat.name);
        }

        for v in &surf.vertices {
            let p = if opts.convert_yup_to_cod_zup {
                lhc_to_rhc(v.pos)
            } else {
                v.pos
            };
            let _ = writeln!(obj, "v {:.6} {:.6} {:.6}", p.x, p.y, p.z);
        }
        for v in &surf.vertices {
            let _ = writeln!(obj, "vt {:.6} {:.6}", v.uv.x, v.uv.y);
        }
        for v in &surf.vertices {
            let n = if opts.convert_yup_to_cod_zup {
                lhc_to_rhc(v.normal)
            } else {
                v.normal
            };
            let _ = writeln!(obj, "vn {:.6} {:.6} {:.6}", n.x, n.y, n.z);
        }

        for &raw_tri in &surf.triangles {
            let tri = if opts.convert_yup_to_cod_zup {
                flip_winding(raw_tri)
            } else {
                raw_tri
            };
            let a = base_idx + tri[0] as usize;
            let b = base_idx + tri[1] as usize;
            let c = base_idx + tri[2] as usize;
            let _ = writeln!(obj, "f {a}/{a}/{a} {b}/{b}/{b} {c}/{c}/{c}");
        }

        base_idx += surf.vertices.len();
    }

    (obj, mtl)
}
