use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use af_core::{
    flip_winding, lhc_to_rhc, rhc_to_lhc, AfBone, AfError, AfMaterialRef, AfMesh, AfResult,
    AfSkeleton, AfSurface, AfVertex, BoneWeight, Mat3, Mat4, Quat, Vec2, Vec3, LHC_TO_RHC_BASIS,
    MAX_COD_WEIGHTS_PER_VERTEX,
};
use base64::Engine as _;
use serde_json::{json, Value};

use crate::io_util::{
    check_cap, clamp_f32_to_u8, finite_or, strip_blender_suffix, BinReader, MAX_BONES, MAX_FACES,
    MAX_MATERIALS, MAX_VERTS,
};

pub const GLB_MAGIC: &[u8; 4] = b"glTF";
const GLB_VERSION: u32 = 2;
const CHUNK_JSON: u32 = 0x4E4F534A;
const CHUNK_BIN: u32 = 0x004E4942;

const COMP_I8: u32 = 5120;
const COMP_U8: u32 = 5121;
const COMP_I16: u32 = 5122;
const COMP_U16: u32 = 5123;
const COMP_U32: u32 = 5125;
const COMP_F32: u32 = 5126;

const TARGET_ARRAY_BUFFER: u32 = 34962;
const TARGET_ELEMENT_ARRAY_BUFFER: u32 = 34963;

const SIGHT_BONE_NAMES: &[&str] = &[
    "tag_sights_on",
    "tag_front_sight_on",
    "tag_rear_sight_on",
    "tag_sight_on",
    "tag_sights_rear_on",
    "tag_sights_front_on",
];

#[derive(Debug, Clone)]
pub struct GltfWriteOptions {
    /// Separate iron-sight faces into dedicated primitives so BO1 hide-part bits isolate sights.
    pub isolate_hideable_sights: bool,
    /// Maximum vertices per glTF primitive before chunking (must be <= 65535 for u16 indices).
    pub max_verts_per_primitive: usize,
    /// Generator string written into `asset.generator`.
    pub generator: String,
}

impl Default for GltfWriteOptions {
    fn default() -> Self {
        Self {
            isolate_hideable_sights: true,
            max_verts_per_primitive: 65_500,
            generator: String::from("CoD-AssetForge"),
        }
    }
}

/// Read a binary glTF 2.0 `.glb` byte slice into a CoD Z-up LHC `AfMesh`.
pub fn read_glb(bytes: &[u8]) -> AfResult<AfMesh> {
    if bytes.len() < 20 {
        return Err(AfError::parse(format!(
            "truncated GLB file: need at least 20 bytes, got {}",
            bytes.len()
        )));
    }
    let mut reader = BinReader::new(bytes);
    let magic = reader.read_bytes(4)?;
    if magic != GLB_MAGIC {
        return Err(AfError::parse("invalid GLB magic header"));
    }
    let version = reader.read_u32()?;
    if version != GLB_VERSION {
        return Err(AfError::parse(format!(
            "unsupported GLB version {version} (expected 2)"
        )));
    }
    let total_len = reader.read_u32()? as usize;
    if total_len > bytes.len() {
        return Err(AfError::parse(format!(
            "GLB declared length {total_len} exceeds actual buffer length {}",
            bytes.len()
        )));
    }

    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: Option<&[u8]> = None;

    while reader.pos() + 8 <= total_len {
        let chunk_len = reader.read_u32()? as usize;
        let chunk_type = reader.read_u32()?;
        if reader.pos().saturating_add(chunk_len) > total_len {
            return Err(AfError::parse(format!(
                "GLB chunk type 0x{chunk_type:08X} overflows file length"
            )));
        }
        let chunk_data = reader.read_bytes(chunk_len)?;
        match chunk_type {
            CHUNK_JSON if json_chunk.is_none() => json_chunk = Some(chunk_data),
            CHUNK_BIN if bin_chunk.is_none() => bin_chunk = Some(chunk_data),
            _ => {}
        }
    }

    let json_bytes =
        json_chunk.ok_or_else(|| AfError::parse("GLB file missing JSON chunk"))?;
    let root: Value = serde_json::from_slice(json_bytes)
        .map_err(|e| AfError::parse(format!("invalid GLB JSON chunk: {e}")))?;

    let mut buffers = Vec::new();
    if let Some(bin) = bin_chunk {
        buffers.push(bin.to_vec());
    }
    parse_gltf_document(&root, buffers, None)
}

/// Read either a binary `.glb` or JSON `.gltf` file (supporting embedded base64 data URIs
/// and external relative `.bin` buffers) into a CoD Z-up LHC `AfMesh`.
pub fn read_gltf(path: &Path) -> AfResult<AfMesh> {
    let raw = fs::read(path)?;
    let mut mesh = if raw.len() >= 4 && &raw[0..4] == GLB_MAGIC {
        read_glb(&raw)?
    } else {
        let root: Value = serde_json::from_slice(&raw)
            .map_err(|e| AfError::parse(format!("invalid glTF JSON in '{}': {e}", path.display())))?;
        parse_gltf_document(&root, Vec::new(), path.parent())?
    };

    if mesh.name.is_empty() {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            mesh.name = stem.to_string();
        }
    }
    Ok(mesh)
}

fn load_gltf_buffers(
    root: &Value,
    mut initial_buffers: Vec<Vec<u8>>,
    base_dir: Option<&Path>,
) -> AfResult<Vec<Vec<u8>>> {
    let Some(buf_arr) = root.get("buffers").and_then(Value::as_array) else {
        return Ok(initial_buffers);
    };

    let mut out = Vec::with_capacity(buf_arr.len());
    for (idx, buf_val) in buf_arr.iter().enumerate() {
        if let Some(uri) = buf_val.get("uri").and_then(Value::as_str) {
            if let Some(rest) = uri.strip_prefix("data:") {
                let (_, b64) = rest
                    .split_once(";base64,")
                    .ok_or_else(|| AfError::parse("unsupported non-base64 glTF data URI"))?;
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .map_err(|e| AfError::parse(format!("invalid glTF base64 buffer: {e}")))?;
                out.push(decoded);
            } else {
                let dir = base_dir.ok_or_else(|| {
                    AfError::parse(format!(
                        "external glTF buffer URI '{uri}' requires a base directory"
                    ))
                })?;
                let uri_path = Path::new(uri);
                if uri_path.is_absolute() {
                    return Err(AfError::parse(format!(
                        "refusing absolute external glTF buffer URI '{uri}'"
                    )));
                }
                let full_path = dir.join(uri_path);
                let data = fs::read(&full_path).map_err(|e| {
                    AfError::parse(format!(
                        "failed to read external glTF buffer '{}': {e}",
                        full_path.display()
                    ))
                })?;
                out.push(data);
            }
        } else if idx < initial_buffers.len() {
            out.push(std::mem::take(&mut initial_buffers[idx]));
        } else {
            return Err(AfError::parse(format!(
                "glTF buffer {idx} has no URI and no GLB BIN chunk"
            )));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct AccessorView<'a> {
    data: &'a [u8],
    offset: usize,
    stride: usize,
    count: usize,
    comp_type: u32,
    num_comps: usize,
    normalized: bool,
}

impl<'a> AccessorView<'a> {
    fn from_gltf(
        root: &Value,
        buffers: &'a [Vec<u8>],
        acc_idx: usize,
    ) -> AfResult<Self> {
        let acc = root
            .get("accessors")
            .and_then(Value::as_array)
            .and_then(|a| a.get(acc_idx))
            .ok_or_else(|| AfError::parse(format!("glTF accessor {acc_idx} out of bounds")))?;

        let bv_idx = acc
            .get("bufferView")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                AfError::parse(format!("glTF accessor {acc_idx} missing bufferView"))
            })? as usize;
        let bv = root
            .get("bufferViews")
            .and_then(Value::as_array)
            .and_then(|a| a.get(bv_idx))
            .ok_or_else(|| AfError::parse(format!("glTF bufferView {bv_idx} out of bounds")))?;

        let buf_idx = bv
            .get("buffer")
            .and_then(Value::as_u64)
            .ok_or_else(|| AfError::parse(format!("glTF bufferView {bv_idx} missing buffer")))?
            as usize;
        let buf = buffers
            .get(buf_idx)
            .ok_or_else(|| AfError::parse(format!("glTF buffer {buf_idx} out of bounds")))?;

        let bv_offset = bv.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let bv_len = bv
            .get("byteLength")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                AfError::parse(format!("glTF bufferView {bv_idx} missing byteLength"))
            })? as usize;
        let bv_end = bv_offset
            .checked_add(bv_len)
            .ok_or_else(|| AfError::parse("glTF bufferView offset overflow"))?;
        if bv_end > buf.len() {
            return Err(AfError::parse(format!(
                "glTF bufferView {bv_idx} exceeds buffer {buf_idx} length ({bv_end} > {})",
                buf.len()
            )));
        }

        let acc_offset = acc.get("byteOffset").and_then(Value::as_u64).unwrap_or(0) as usize;
        let count = acc
            .get("count")
            .and_then(Value::as_u64)
            .ok_or_else(|| AfError::parse(format!("glTF accessor {acc_idx} missing count")))?
            as usize;
        let comp_type = acc
            .get("componentType")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                AfError::parse(format!("glTF accessor {acc_idx} missing componentType"))
            })? as u32;
        let type_str = acc
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| AfError::parse(format!("glTF accessor {acc_idx} missing type")))?;
        let normalized = acc
            .get("normalized")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let num_comps = match type_str {
            "SCALAR" => 1,
            "VEC2" => 2,
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT2" => 4,
            "MAT3" => 9,
            "MAT4" => 16,
            other => {
                return Err(AfError::parse(format!(
                    "unsupported glTF accessor type '{other}'"
                )));
            }
        };
        let comp_size = match comp_type {
            COMP_I8 | COMP_U8 => 1,
            COMP_I16 | COMP_U16 => 2,
            COMP_U32 | COMP_F32 => 4,
            other => {
                return Err(AfError::parse(format!(
                    "unsupported glTF componentType {other}"
                )));
            }
        };
        let elem_size = comp_size * num_comps;
        let stride = bv
            .get("byteStride")
            .and_then(Value::as_u64)
            .map(|s| s as usize)
            .unwrap_or(elem_size);
        if stride < elem_size {
            return Err(AfError::parse(format!(
                "glTF bufferView {bv_idx} byteStride {stride} < element size {elem_size}"
            )));
        }

        let offset = bv_offset
            .checked_add(acc_offset)
            .ok_or_else(|| AfError::parse("glTF accessor offset overflow"))?;
        if count > 0 {
            let last_end = offset
                .checked_add((count - 1).saturating_mul(stride))
                .and_then(|v| v.checked_add(elem_size))
                .ok_or_else(|| AfError::parse("glTF accessor bounds overflow"))?;
            if last_end > bv_end {
                return Err(AfError::parse(format!(
                    "glTF accessor {acc_idx} overflows bufferView ({last_end} > {bv_end})"
                )));
            }
        }

        Ok(Self {
            data: buf,
            offset,
            stride,
            count,
            comp_type,
            num_comps,
            normalized,
        })
    }

    #[inline]
    fn read_comp_f32(&self, elem_idx: usize, comp_idx: usize) -> f32 {
        let comp_size = match self.comp_type {
            COMP_I8 | COMP_U8 => 1,
            COMP_I16 | COMP_U16 => 2,
            _ => 4,
        };
        let p = self.offset + elem_idx * self.stride + comp_idx * comp_size;
        match self.comp_type {
            COMP_F32 => f32::from_le_bytes([
                self.data[p],
                self.data[p + 1],
                self.data[p + 2],
                self.data[p + 3],
            ]),
            COMP_U8 => {
                let v = self.data[p] as f32;
                if self.normalized {
                    v / 255.0
                } else {
                    v
                }
            }
            COMP_I8 => {
                let v = (self.data[p] as i8) as f32;
                if self.normalized {
                    (v / 127.0).max(-1.0)
                } else {
                    v
                }
            }
            COMP_U16 => {
                let v = u16::from_le_bytes([self.data[p], self.data[p + 1]]) as f32;
                if self.normalized {
                    v / 65535.0
                } else {
                    v
                }
            }
            COMP_I16 => {
                let v = i16::from_le_bytes([self.data[p], self.data[p + 1]]) as f32;
                if self.normalized {
                    (v / 32767.0).max(-1.0)
                } else {
                    v
                }
            }
            COMP_U32 => u32::from_le_bytes([
                self.data[p],
                self.data[p + 1],
                self.data[p + 2],
                self.data[p + 3],
            ]) as f32,
            _ => 0.0,
        }
    }

    #[inline]
    fn read_comp_u32(&self, elem_idx: usize, comp_idx: usize) -> u32 {
        let comp_size = match self.comp_type {
            COMP_I8 | COMP_U8 => 1,
            COMP_I16 | COMP_U16 => 2,
            _ => 4,
        };
        let p = self.offset + elem_idx * self.stride + comp_idx * comp_size;
        match self.comp_type {
            COMP_U8 => self.data[p] as u32,
            COMP_U16 => u16::from_le_bytes([self.data[p], self.data[p + 1]]) as u32,
            COMP_U32 => u32::from_le_bytes([
                self.data[p],
                self.data[p + 1],
                self.data[p + 2],
                self.data[p + 3],
            ]),
            _ => self.read_comp_f32(elem_idx, comp_idx).max(0.0) as u32,
        }
    }
}

fn node_local_trs(node: &Value) -> (Vec3, Quat, Vec3) {
    if let Some(mat_arr) = node.get("matrix").and_then(Value::as_array) {
        if mat_arr.len() == 16 {
            let mut m = [0.0f32; 16];
            for (i, v) in mat_arr.iter().enumerate() {
                m[i] = finite_or(v.as_f64().unwrap_or(0.0) as f32, 0.0);
            }
            let c0 = Vec3::new(m[0], m[1], m[2]);
            let c1 = Vec3::new(m[4], m[5], m[6]);
            let c2 = Vec3::new(m[8], m[9], m[10]);
            let sx = c0.length().max(1e-6);
            let sy = c1.length().max(1e-6);
            let sz = c2.length().max(1e-6);
            let rot = Mat3::from_axes(c0 / sx, c1 / sy, c2 / sz).orthonormalize();
            let trans = Vec3::new(m[12], m[13], m[14]);
            return (trans, Quat::from_mat3(&rot), Vec3::new(sx, sy, sz));
        }
    }

    let trans = node
        .get("translation")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 3)
        .map(|a| {
            Vec3::new(
                finite_or(a[0].as_f64().unwrap_or(0.0) as f32, 0.0),
                finite_or(a[1].as_f64().unwrap_or(0.0) as f32, 0.0),
                finite_or(a[2].as_f64().unwrap_or(0.0) as f32, 0.0),
            )
        })
        .unwrap_or(Vec3::ZERO);

    let rot = node
        .get("rotation")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 4)
        .map(|a| {
            Quat::new(
                finite_or(a[0].as_f64().unwrap_or(0.0) as f32, 0.0),
                finite_or(a[1].as_f64().unwrap_or(0.0) as f32, 0.0),
                finite_or(a[2].as_f64().unwrap_or(0.0) as f32, 0.0),
                finite_or(a[3].as_f64().unwrap_or(1.0) as f32, 1.0),
            )
            .normalize()
        })
        .unwrap_or(Quat::IDENTITY);

    let scale = node
        .get("scale")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 3)
        .map(|a| {
            Vec3::new(
                finite_or(a[0].as_f64().unwrap_or(1.0) as f32, 1.0),
                finite_or(a[1].as_f64().unwrap_or(1.0) as f32, 1.0),
                finite_or(a[2].as_f64().unwrap_or(1.0) as f32, 1.0),
            )
        })
        .unwrap_or(Vec3::ONE);

    (trans, rot, scale)
}

fn parse_gltf_document(
    root: &Value,
    initial_buffers: Vec<Vec<u8>>,
    base_dir: Option<&Path>,
) -> AfResult<AfMesh> {
    let buffers = load_gltf_buffers(root, initial_buffers, base_dir)?;
    let nodes = root
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // Materials
    let mut materials = Vec::new();
    if let Some(mats_arr) = root.get("materials").and_then(Value::as_array) {
        check_cap("glTF materials", mats_arr.len(), MAX_MATERIALS)?;
        let textures = root.get("textures").and_then(Value::as_array);
        let images = root.get("images").and_then(Value::as_array);

        let resolve_tex_uri = |tex_idx: usize| -> String {
            textures
                .and_then(|t| t.get(tex_idx))
                .and_then(|t| t.get("source"))
                .and_then(Value::as_u64)
                .and_then(|src| images.and_then(|im| im.get(src as usize)))
                .and_then(|im| im.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };

        for (i, mat) in mats_arr.iter().enumerate() {
            let name = mat
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("mat_{i}"));
            let color_map = mat
                .get("pbrMetallicRoughness")
                .and_then(|p| p.get("baseColorTexture"))
                .and_then(|t| t.get("index"))
                .and_then(Value::as_u64)
                .map(|idx| resolve_tex_uri(idx as usize))
                .unwrap_or_default();
            let normal_map = mat
                .get("normalTexture")
                .and_then(|t| t.get("index"))
                .and_then(Value::as_u64)
                .map(|idx| resolve_tex_uri(idx as usize))
                .unwrap_or_default();
            let emissive_map = mat
                .get("emissiveTexture")
                .and_then(|t| t.get("index"))
                .and_then(Value::as_u64)
                .map(|idx| resolve_tex_uri(idx as usize))
                .unwrap_or_default();

            materials.push(AfMaterialRef {
                name,
                mat_type: String::from("Lambert"),
                color_map,
                normal_map,
                specular_map: String::new(),
                emissive_map,
            });
        }
    }

    // Skeleton from first skin (if present)
    let mut bones: Vec<AfBone> = Vec::new();
    let mut skin_joint_remap: Vec<u16> = Vec::new();
    if let Some(skins) = root.get("skins").and_then(Value::as_array) {
        if let Some(skin) = skins.first() {
            let joints = skin
                .get("joints")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            check_cap("glTF skin joints", joints.len(), MAX_BONES)?;

            let mut node_to_joint: HashMap<usize, usize> = HashMap::with_capacity(joints.len());
            let mut joint_nodes: Vec<usize> = Vec::with_capacity(joints.len());
            for (ji, jv) in joints.iter().enumerate() {
                let nidx = jv
                    .as_u64()
                    .ok_or_else(|| AfError::parse("invalid glTF skin joint node index"))?
                    as usize;
                if nidx >= nodes.len() {
                    return Err(AfError::parse(format!(
                        "glTF skin joint node {nidx} out of bounds ({})",
                        nodes.len()
                    )));
                }
                node_to_joint.insert(nidx, ji);
                joint_nodes.push(nidx);
            }

            // Build parent relationships among skin joints by scanning node.children.
            let mut parent_of_joint: Vec<i32> = vec![-1; joints.len()];
            for (ji, &nidx) in joint_nodes.iter().enumerate() {
                if let Some(children) = nodes[nidx].get("children").and_then(Value::as_array) {
                    for cv in children {
                        if let Some(cidx) = cv.as_u64().map(|x| x as usize) {
                            if let Some(&child_ji) = node_to_joint.get(&cidx) {
                                if child_ji != ji && parent_of_joint[child_ji] == -1 {
                                    parent_of_joint[child_ji] = ji as i32;
                                }
                            }
                        }
                    }
                }
            }

            // Compute topological order over skin joints so parents always precede children.
            let topo = af_core::topological_bone_order(&parent_of_joint).unwrap_or_else(|_| {
                (0..joints.len()).collect()
            });

            // Compute global RHC transforms via FK in glTF space, then convert to CoD LHC.
            let mut global_pos_rhc = vec![Vec3::ZERO; joints.len()];
            let mut global_rot_rhc = vec![Mat3::IDENTITY; joints.len()];
            let mut global_scale_rhc = vec![Vec3::ONE; joints.len()];

            for &ji in &topo {
                let (lt, lq, ls) = node_local_trs(&nodes[joint_nodes[ji]]);
                let lr = lq.to_mat3();
                let p = parent_of_joint[ji];
                if p < 0 {
                    global_pos_rhc[ji] = lt;
                    global_rot_rhc[ji] = lr;
                    global_scale_rhc[ji] = ls;
                } else {
                    let pi = p as usize;
                    global_pos_rhc[ji] = global_pos_rhc[pi] + global_rot_rhc[pi].mul_vec3(lt);
                    global_rot_rhc[ji] = global_rot_rhc[pi].mul_mat3(&lr).orthonormalize();
                    global_scale_rhc[ji] = global_scale_rhc[pi].component_mul(ls);
                }
            }

            // R_+90x = LHC_TO_RHC_BASIS^T matches OAT GltfLoader RhcToLhcQuaternion.
            let r_pos90x = LHC_TO_RHC_BASIS.transpose();

            // Reorder bones in topological order and remap skin joints.
            let mut old_to_new = vec![0usize; joints.len()];
            for (new_idx, &old_idx) in topo.iter().enumerate() {
                old_to_new[old_idx] = new_idx;
            }
            skin_joint_remap = old_to_new.iter().map(|&idx| idx as u16).collect();

            let mut used_names: HashSet<String> = HashSet::with_capacity(joints.len());
            bones = Vec::with_capacity(joints.len());
            for (new_idx, &old_idx) in topo.iter().enumerate() {
                let raw_name = nodes[joint_nodes[old_idx]]
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let stripped = strip_blender_suffix(raw_name);
                let final_name = if stripped.is_empty() {
                    format!("bone_{new_idx}")
                } else if used_names.insert(stripped.to_ascii_lowercase()) {
                    stripped.to_string()
                } else if used_names.insert(raw_name.to_ascii_lowercase()) {
                    raw_name.to_string()
                } else {
                    let unique = format!("{stripped}_{new_idx}");
                    used_names.insert(unique.to_ascii_lowercase());
                    unique
                };

                let new_parent = if parent_of_joint[old_idx] < 0 {
                    -1
                } else {
                    old_to_new[parent_of_joint[old_idx] as usize] as i32
                };

                let gp_cod = rhc_to_lhc(global_pos_rhc[old_idx]);
                let gr_cod = r_pos90x.mul_mat3(&global_rot_rhc[old_idx]).orthonormalize();
                let sc_rhc = global_scale_rhc[old_idx];
                let sc_cod = Vec3::new(sc_rhc.x, sc_rhc.z, sc_rhc.y);

                bones.push(AfBone {
                    name: final_name,
                    parent: new_parent,
                    global_pos: gp_cod,
                    global_rot: gr_cod,
                    scale: sc_cod,
                });
            }
        }
    }

    // Collect meshes (preserve node names when available).
    let mut mesh_node_names: HashMap<usize, String> = HashMap::new();
    for node in nodes {
        if let Some(m_idx) = node.get("mesh").and_then(Value::as_u64) {
            if let Some(nname) = node.get("name").and_then(Value::as_str) {
                mesh_node_names
                    .entry(m_idx as usize)
                    .or_insert_with(|| nname.to_string());
            }
        }
    }

    let mut surfaces: Vec<AfSurface> = Vec::new();
    if let Some(meshes_arr) = root.get("meshes").and_then(Value::as_array) {
        for (m_idx, gmesh) in meshes_arr.iter().enumerate() {
            let mesh_name = gmesh
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| mesh_node_names.get(&m_idx).cloned())
                .unwrap_or_else(|| format!("surf_{m_idx}"));

            let Some(prims) = gmesh.get("primitives").and_then(Value::as_array) else {
                continue;
            };

            for (p_idx, prim) in prims.iter().enumerate() {
                let mode = prim.get("mode").and_then(Value::as_u64).unwrap_or(4);
                if mode != 4 {
                    continue; // Only triangle lists supported
                }
                let attrs = prim
                    .get("attributes")
                    .and_then(Value::as_object)
                    .ok_or_else(|| AfError::parse("glTF primitive missing attributes"))?;
                let pos_acc_idx = attrs
                    .get("POSITION")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| AfError::parse("glTF primitive missing POSITION attribute"))?
                    as usize;

                let pos_acc = AccessorView::from_gltf(root, &buffers, pos_acc_idx)?;
                if pos_acc.num_comps < 3 {
                    return Err(AfError::parse("glTF POSITION accessor must be VEC3"));
                }
                check_cap("glTF vertices", pos_acc.count, MAX_VERTS)?;

                let nrm_acc = match attrs.get("NORMAL").and_then(Value::as_u64) {
                    Some(i) => Some(AccessorView::from_gltf(root, &buffers, i as usize)?),
                    None => None,
                };
                let uv0_acc = match attrs.get("TEXCOORD_0").and_then(Value::as_u64) {
                    Some(i) => Some(AccessorView::from_gltf(root, &buffers, i as usize)?),
                    None => None,
                };
                let uv1_acc = match attrs.get("TEXCOORD_1").and_then(Value::as_u64) {
                    Some(i) => Some(AccessorView::from_gltf(root, &buffers, i as usize)?),
                    None => None,
                };
                let col_acc = match attrs.get("COLOR_0").and_then(Value::as_u64) {
                    Some(i) => Some(AccessorView::from_gltf(root, &buffers, i as usize)?),
                    None => None,
                };
                let jnt_acc = match attrs.get("JOINTS_0").and_then(Value::as_u64) {
                    Some(i) => Some(AccessorView::from_gltf(root, &buffers, i as usize)?),
                    None => None,
                };
                let wgt_acc = match attrs.get("WEIGHTS_0").and_then(Value::as_u64) {
                    Some(i) => Some(AccessorView::from_gltf(root, &buffers, i as usize)?),
                    None => None,
                };

                let mut verts = Vec::with_capacity(pos_acc.count);
                for vi in 0..pos_acc.count {
                    let gx = finite_or(pos_acc.read_comp_f32(vi, 0), 0.0);
                    let gy = finite_or(pos_acc.read_comp_f32(vi, 1), 0.0);
                    let gz = finite_or(pos_acc.read_comp_f32(vi, 2), 0.0);
                    let pos = rhc_to_lhc(Vec3::new(gx, gy, gz));

                    let normal = if let Some(ref na) = nrm_acc {
                        if vi < na.count && na.num_comps >= 3 {
                            let nx = finite_or(na.read_comp_f32(vi, 0), 0.0);
                            let ny = finite_or(na.read_comp_f32(vi, 1), 1.0);
                            let nz = finite_or(na.read_comp_f32(vi, 2), 0.0);
                            rhc_to_lhc(Vec3::new(nx, ny, nz)).normalize()
                        } else {
                            Vec3::Z
                        }
                    } else {
                        Vec3::Z
                    };

                    let uv = if let Some(ref ua) = uv0_acc {
                        if vi < ua.count && ua.num_comps >= 2 {
                            Vec2::new(
                                finite_or(ua.read_comp_f32(vi, 0), 0.0),
                                finite_or(ua.read_comp_f32(vi, 1), 0.0),
                            )
                        } else {
                            Vec2::ZERO
                        }
                    } else {
                        Vec2::ZERO
                    };

                    let uv2 = if let Some(ref ua2) = uv1_acc {
                        if vi < ua2.count && ua2.num_comps >= 2 {
                            Some(Vec2::new(
                                finite_or(ua2.read_comp_f32(vi, 0), 0.0),
                                finite_or(ua2.read_comp_f32(vi, 1), 0.0),
                            ))
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let color = if let Some(ref ca) = col_acc {
                        if vi < ca.count && ca.num_comps >= 3 {
                            let r = clamp_f32_to_u8(ca.read_comp_f32(vi, 0));
                            let g = clamp_f32_to_u8(ca.read_comp_f32(vi, 1));
                            let b = clamp_f32_to_u8(ca.read_comp_f32(vi, 2));
                            let a = if ca.num_comps >= 4 {
                                clamp_f32_to_u8(ca.read_comp_f32(vi, 3))
                            } else {
                                255
                            };
                            [r, g, b, a]
                        } else {
                            [255, 255, 255, 255]
                        }
                    } else {
                        [255, 255, 255, 255]
                    };

                    let mut weights = Vec::new();
                    if let (Some(ref ja), Some(ref wa)) = (&jnt_acc, &wgt_acc) {
                        if vi < ja.count && vi < wa.count && ja.num_comps >= 4 && wa.num_comps >= 4
                        {
                            for k in 0..4 {
                                let w = finite_or(wa.read_comp_f32(vi, k), 0.0);
                                if w > 1e-6 {
                                    let raw_j = ja.read_comp_u32(vi, k) as usize;
                                    let mapped = skin_joint_remap
                                        .get(raw_j)
                                        .copied()
                                        .unwrap_or(raw_j.min(u16::MAX as usize) as u16);
                                    weights.push(BoneWeight {
                                        bone_index: mapped,
                                        weight: w,
                                    });
                                }
                            }
                        }
                    }

                    let mut vert = AfVertex {
                        pos,
                        normal,
                        uv,
                        uv2,
                        color,
                        weights,
                    };
                    if !vert.weights.is_empty() {
                        vert.normalize_weights(MAX_COD_WEIGHTS_PER_VERTEX);
                    }
                    verts.push(vert);
                }

                // Read triangle indices (or implicit sequential indices) and flip winding RHC -> LHC.
                let mut triangles = Vec::new();
                if let Some(idx_acc_i) = prim.get("indices").and_then(Value::as_u64) {
                    let idx_acc = AccessorView::from_gltf(root, &buffers, idx_acc_i as usize)?;
                    let tri_count = idx_acc.count / 3;
                    check_cap("glTF triangles", tri_count, MAX_FACES)?;
                    triangles.reserve(tri_count);
                    for ti in 0..tri_count {
                        let a = idx_acc.read_comp_u32(ti * 3, 0);
                        let b = idx_acc.read_comp_u32(ti * 3 + 1, 0);
                        let c = idx_acc.read_comp_u32(ti * 3 + 2, 0);
                        if (a as usize) >= verts.len()
                            || (b as usize) >= verts.len()
                            || (c as usize) >= verts.len()
                        {
                            return Err(AfError::parse(format!(
                                "glTF triangle index ({a}, {b}, {c}) out of bounds ({})",
                                verts.len()
                            )));
                        }
                        triangles.push(flip_winding([a, b, c]));
                    }
                } else {
                    let tri_count = verts.len() / 3;
                    check_cap("glTF triangles", tri_count, MAX_FACES)?;
                    triangles.reserve(tri_count);
                    for ti in 0..tri_count {
                        let base = (ti * 3) as u32;
                        triangles.push(flip_winding([base, base + 1, base + 2]));
                    }
                }

                let mat_index = prim
                    .get("material")
                    .and_then(Value::as_u64)
                    .map(|m| m as usize)
                    .unwrap_or(0);

                let surf_name = if prims.len() > 1 {
                    format!("{mesh_name}_{p_idx}")
                } else {
                    mesh_name.clone()
                };

                surfaces.push(AfSurface {
                    name: surf_name,
                    material_index: mat_index,
                    vertices: verts,
                    triangles,
                    hideable_sight: false,
                });
            }
        }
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
        skeleton: AfSkeleton::new(bones),
        surfaces,
        materials,
        lod_distance: 0.0,
    })
}

/// Write an `AfMesh` to an OAT-compliant binary glTF 2.0 `.glb` using default options.
pub fn write_glb(mesh: &AfMesh) -> AfResult<Vec<u8>> {
    write_glb_with_options(mesh, &GltfWriteOptions::default())
}

/// Write an `AfMesh` to an OAT-compliant binary glTF 2.0 `.glb` with configurable options.
///
/// Enforces all verified OAT `GltfLoader` invariants:
/// - `LhcToRhc(x, y, z) = (x, z, -y)` for positions and normals, reversed triangle winding `(i2, i1, i0)`.
/// - Interleaved skinned vertex buffer (`POSITION`, `NORMAL`, `TEXCOORD_0`, `JOINTS_0` u16x4, `WEIGHTS_0` f32x4).
/// - Column-major `inverseBindMatrices`: `R_ibm = R_world^T * R_+90x`, `t_ibm = -(R_world^T * P_world)`.
/// - Root joints carry `R_-90x * R_world` and `R_-90x * P_world`.
/// - Primitives chunked at `<= max_verts_per_primitive` (default `65500`) vertices.
/// - Hideable sight faces isolated into separate primitives when `isolate_hideable_sights` is enabled.
pub fn write_glb_with_options(mesh: &AfMesh, opts: &GltfWriteOptions) -> AfResult<Vec<u8>> {
    let max_verts = opts.max_verts_per_primitive.clamp(3, 65_535);
    let nbones = mesh.skeleton.bones.len();
    let has_skin = nbones > 0;

    // Identify sight bone indices for hideable sight primitive isolation.
    let sight_bone_idxs: HashSet<u16> = if opts.isolate_hideable_sights {
        mesh.skeleton
            .bones
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                let lower = b.name.to_ascii_lowercase();
                SIGHT_BONE_NAMES.contains(&lower.as_str())
            })
            .map(|(i, _)| i as u16)
            .collect()
    } else {
        HashSet::new()
    };

    // Build chunked primitives, splitting hideable sight faces into their own primitives.
    struct PrimChunk {
        name: String,
        material_index: usize,
        verts: Vec<AfVertex>,
        indices: Vec<u16>,
    }

    let mut prim_chunks: Vec<PrimChunk> = Vec::new();
    for (surf_idx, surf) in mesh.surfaces.iter().enumerate() {
        let mut normal_tris: Vec<[u32; 3]> = Vec::new();
        let mut sight_tris: Vec<[u32; 3]> = Vec::new();

        for &tri in &surf.triangles {
            if tri.iter().any(|&vi| (vi as usize) >= surf.vertices.len()) {
                return Err(AfError::format(format!(
                    "surface '{}' triangle index out of bounds ({})",
                    surf.name,
                    surf.vertices.len()
                )));
            }
            let is_sight = surf.hideable_sight
                || (!sight_bone_idxs.is_empty()
                    && tri.iter().any(|&vi| {
                        surf.vertices[vi as usize]
                            .weights
                            .iter()
                            .any(|w| w.weight > 0.1 && sight_bone_idxs.contains(&w.bone_index))
                    }));
            if is_sight && opts.isolate_hideable_sights {
                sight_tris.push(tri);
            } else {
                normal_tris.push(tri);
            }
        }

        let groups = [
            (false, normal_tris),
            (true, sight_tris),
        ];

        for (is_sight_group, tris) in groups {
            if tris.is_empty() {
                continue;
            }
            let mut cur_map: HashMap<u32, u16> = HashMap::new();
            let mut cur_verts: Vec<AfVertex> = Vec::new();
            let mut cur_indices: Vec<u16> = Vec::new();
            let mut part_idx = 0usize;

            let make_name = |part: usize| -> String {
                let base = if surf.name.is_empty() {
                    format!("surf{surf_idx}")
                } else {
                    surf.name.clone()
                };
                match (is_sight_group, part) {
                    (true, 0) => format!("{base}_sights"),
                    (true, p) => format!("{base}_sights_{p}"),
                    (false, 0) => base,
                    (false, p) => format!("{base}_{p}"),
                }
            };

            for tri in tris {
                let needed = tri.iter().filter(|vi| !cur_map.contains_key(vi)).count();
                if cur_verts.len() + needed > max_verts && !cur_verts.is_empty() {
                    prim_chunks.push(PrimChunk {
                        name: make_name(part_idx),
                        material_index: surf.material_index,
                        verts: std::mem::take(&mut cur_verts),
                        indices: std::mem::take(&mut cur_indices),
                    });
                    cur_map.clear();
                    part_idx += 1;
                }

                let mut mapped = [0u16; 3];
                for (ci, &vi) in tri.iter().enumerate() {
                    let local = if let Some(&existing) = cur_map.get(&vi) {
                        existing
                    } else {
                        let idx = cur_verts.len() as u16;
                        cur_map.insert(vi, idx);
                        cur_verts.push(surf.vertices[vi as usize].clone());
                        idx
                    };
                    mapped[ci] = local;
                }
                // Flip winding CoD LHC -> glTF RHC: (i2, i1, i0)
                cur_indices.push(mapped[2]);
                cur_indices.push(mapped[1]);
                cur_indices.push(mapped[0]);
            }

            if !cur_verts.is_empty() {
                prim_chunks.push(PrimChunk {
                    name: make_name(part_idx),
                    material_index: surf.material_index,
                    verts: cur_verts,
                    indices: cur_indices,
                });
            }
        }
    }

    let materials: Vec<AfMaterialRef> = if mesh.materials.is_empty() {
        let max_mat = prim_chunks
            .iter()
            .map(|c| c.material_index)
            .max()
            .unwrap_or(0);
        if prim_chunks.is_empty() {
            Vec::new()
        } else {
            (0..=max_mat)
                .map(|i| AfMaterialRef {
                    name: format!("mat_{i}"),
                    mat_type: String::from("Lambert"),
                    ..Default::default()
                })
                .collect()
        }
    } else {
        mesh.materials.clone()
    };

    let mut bin_blob: Vec<u8> = Vec::with_capacity(4096);
    let mut buffer_views: Vec<Value> = Vec::new();
    let mut accessors: Vec<Value> = Vec::new();
    let mut nodes: Vec<Value> = Vec::new();
    let mut meshes_json: Vec<Value> = Vec::new();

    let pad4 = |buf: &mut Vec<u8>| {
        let rem = buf.len() % 4;
        if rem != 0 {
            buf.resize(buf.len() + (4 - rem), 0);
        }
    };

    // Skeleton nodes + inverseBindMatrices
    let mut root_joints: Vec<usize> = Vec::new();
    let mut skin_json: Option<Value> = None;

    if has_skin {
        let r_neg90x = LHC_TO_RHC_BASIS;
        let r_pos90x = LHC_TO_RHC_BASIS.transpose();

        let mut r_world: Vec<Mat3> = Vec::with_capacity(nbones);
        let mut p_world: Vec<Vec3> = Vec::with_capacity(nbones);
        let mut children_map: Vec<Vec<usize>> = vec![Vec::new(); nbones];

        for (i, b) in mesh.skeleton.bones.iter().enumerate() {
            r_world.push(b.global_rot.orthonormalize());
            p_world.push(b.global_pos);
            if b.parent >= 0 && (b.parent as usize) < nbones && (b.parent as usize) != i {
                children_map[b.parent as usize].push(i);
            } else {
                root_joints.push(i);
            }
        }

        for (i, b) in mesh.skeleton.bones.iter().enumerate() {
            let (t_local, r_local) =
                if b.parent >= 0 && (b.parent as usize) < nbones && (b.parent as usize) != i {
                    let p = b.parent as usize;
                    let rp_t = r_world[p].transpose();
                    (
                        rp_t.mul_vec3(p_world[i] - p_world[p]),
                        rp_t.mul_mat3(&r_world[i]).orthonormalize(),
                    )
                } else {
                    (
                        r_neg90x.mul_vec3(p_world[i]),
                        r_neg90x.mul_mat3(&r_world[i]).orthonormalize(),
                    )
                };
            let q_local = Quat::from_mat3(&r_local);

            let mut node = json!({
                "name": b.name,
                "translation": [t_local.x, t_local.y, t_local.z],
                "rotation": [q_local.x, q_local.y, q_local.z, q_local.w],
            });
            if !children_map[i].is_empty() {
                node["children"] = json!(children_map[i]);
            }
            nodes.push(node);
        }

        // Write column-major inverseBindMatrices:
        // R_ibm = R_world^T * R_+90x, t_ibm = -(R_world^T * P_world)
        pad4(&mut bin_blob);
        let ibm_offset = bin_blob.len();
        for i in 0..nbones {
            let rt = r_world[i].transpose();
            let r_ibm = rt.mul_mat3(&r_pos90x);
            let t_ibm = -(rt.mul_vec3(p_world[i]));
            let mat = Mat4::from_rot_trans(r_ibm, t_ibm);
            for f in mat.to_cols_array() {
                bin_blob.extend_from_slice(&f.to_le_bytes());
            }
        }
        let ibm_len = bin_blob.len() - ibm_offset;
        let ibm_bv = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": ibm_offset,
            "byteLength": ibm_len,
        }));
        let ibm_acc = accessors.len();
        accessors.push(json!({
            "bufferView": ibm_bv,
            "componentType": COMP_F32,
            "count": nbones,
            "type": "MAT4",
        }));

        let joints_list: Vec<usize> = (0..nbones).collect();
        let skel_root = root_joints.first().copied().unwrap_or(0);
        skin_json = Some(json!({
            "joints": joints_list,
            "skeleton": skel_root,
            "inverseBindMatrices": ibm_acc,
        }));
    }

    // Mesh primitives + interleaved vertex buffers + index buffers
    let mut mesh_node_idxs: Vec<usize> = Vec::with_capacity(prim_chunks.len());
    for chunk in &prim_chunks {
        pad4(&mut bin_blob);
        let v_offset = bin_blob.len();
        let stride: usize = if has_skin { 56 } else { 32 };

        let mut min_p = [f32::INFINITY; 3];
        let mut max_p = [f32::NEG_INFINITY; 3];

        for v in &chunk.verts {
            let gp = lhc_to_rhc(v.pos);
            let gn = lhc_to_rhc(v.normal).normalize();
            let pa = [gp.x, gp.y, gp.z];
            for k in 0..3 {
                min_p[k] = min_p[k].min(pa[k]);
                max_p[k] = max_p[k].max(pa[k]);
            }

            // POSITION (12B) + NORMAL (12B) + TEXCOORD_0 (8B)
            for f in [gp.x, gp.y, gp.z, gn.x, gn.y, gn.z, v.uv.x, v.uv.y] {
                bin_blob.extend_from_slice(&f.to_le_bytes());
            }

            if has_skin {
                let mut norm_v = v.clone();
                norm_v.normalize_weights(MAX_COD_WEIGHTS_PER_VERTEX);
                let mut js = [0u16; 4];
                let mut ws = [0.0f32; 4];
                if norm_v.weights.is_empty() {
                    ws[0] = 1.0;
                } else {
                    for (k, bw) in norm_v.weights.iter().take(4).enumerate() {
                        js[k] = if (bw.bone_index as usize) < nbones {
                            bw.bone_index
                        } else {
                            0
                        };
                        ws[k] = bw.weight;
                    }
                }
                // JOINTS_0 (u16x4 = 8B) + WEIGHTS_0 (f32x4 = 16B)
                for j in js {
                    bin_blob.extend_from_slice(&j.to_le_bytes());
                }
                for w in ws {
                    bin_blob.extend_from_slice(&w.to_le_bytes());
                }
            }
        }

        let v_len = bin_blob.len() - v_offset;
        let v_bv = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": v_offset,
            "byteLength": v_len,
            "byteStride": stride,
            "target": TARGET_ARRAY_BUFFER,
        }));

        pad4(&mut bin_blob);
        let i_offset = bin_blob.len();
        for &idx in &chunk.indices {
            bin_blob.extend_from_slice(&idx.to_le_bytes());
        }
        let i_len = bin_blob.len() - i_offset;
        let i_bv = buffer_views.len();
        buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": i_offset,
            "byteLength": i_len,
            "target": TARGET_ELEMENT_ARRAY_BUFFER,
        }));

        let acc_pos = accessors.len();
        accessors.push(json!({
            "bufferView": v_bv,
            "byteOffset": 0,
            "componentType": COMP_F32,
            "count": chunk.verts.len(),
            "type": "VEC3",
            "min": [min_p[0], min_p[1], min_p[2]],
            "max": [max_p[0], max_p[1], max_p[2]],
        }));
        let acc_nrm = accessors.len();
        accessors.push(json!({
            "bufferView": v_bv,
            "byteOffset": 12,
            "componentType": COMP_F32,
            "count": chunk.verts.len(),
            "type": "VEC3",
        }));
        let acc_uv = accessors.len();
        accessors.push(json!({
            "bufferView": v_bv,
            "byteOffset": 24,
            "componentType": COMP_F32,
            "count": chunk.verts.len(),
            "type": "VEC2",
        }));

        let mut attrs = json!({
            "POSITION": acc_pos,
            "NORMAL": acc_nrm,
            "TEXCOORD_0": acc_uv,
        });

        if has_skin {
            let acc_jnt = accessors.len();
            accessors.push(json!({
                "bufferView": v_bv,
                "byteOffset": 32,
                "componentType": COMP_U16,
                "count": chunk.verts.len(),
                "type": "VEC4",
            }));
            let acc_wgt = accessors.len();
            accessors.push(json!({
                "bufferView": v_bv,
                "byteOffset": 40,
                "componentType": COMP_F32,
                "count": chunk.verts.len(),
                "type": "VEC4",
            }));
            attrs["JOINTS_0"] = json!(acc_jnt);
            attrs["WEIGHTS_0"] = json!(acc_wgt);
        }

        let acc_idx = accessors.len();
        accessors.push(json!({
            "bufferView": i_bv,
            "componentType": COMP_U16,
            "count": chunk.indices.len(),
            "type": "SCALAR",
        }));

        let mut prim = json!({
            "attributes": attrs,
            "indices": acc_idx,
            "mode": 4,
        });
        if !materials.is_empty() {
            prim["material"] = json!(chunk.material_index.min(materials.len() - 1));
        }

        let mesh_idx = meshes_json.len();
        meshes_json.push(json!({
            "name": chunk.name,
            "primitives": [prim],
        }));

        let node_idx = nodes.len();
        let mut node = json!({
            "name": chunk.name,
            "mesh": mesh_idx,
        });
        if has_skin {
            node["skin"] = json!(0);
        }
        nodes.push(node);
        mesh_node_idxs.push(node_idx);
    }

    pad4(&mut bin_blob);

    let mut root_children = Vec::with_capacity(root_joints.len() + mesh_node_idxs.len());
    root_children.extend(root_joints);
    root_children.extend(mesh_node_idxs);

    let root_node_idx = nodes.len();
    let root_name = if mesh.name.is_empty() {
        String::from("assetforge_root")
    } else {
        format!("{}_skel", mesh.name)
    };
    let mut root_node = json!({ "name": root_name });
    if !root_children.is_empty() {
        root_node["children"] = json!(root_children);
    }
    nodes.push(root_node);

    let materials_json: Vec<Value> = materials
        .iter()
        .map(|m| {
            json!({
                "name": m.name,
                "doubleSided": true,
            })
        })
        .collect();

    let mut gltf = json!({
        "asset": {
            "version": "2.0",
            "generator": opts.generator,
        },
        "scene": 0,
        "scenes": [{ "nodes": [root_node_idx] }],
        "nodes": nodes,
        "meshes": meshes_json,
        "accessors": accessors,
        "bufferViews": buffer_views,
        "buffers": [{ "byteLength": bin_blob.len() }],
    });
    if !materials_json.is_empty() {
        gltf["materials"] = Value::Array(materials_json);
    }
    if let Some(skin) = skin_json {
        gltf["skins"] = json!([skin]);
    }

    let mut json_bytes = serde_json::to_vec(&gltf)?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }

    let total_len = 12usize
        .checked_add(8 + json_bytes.len())
        .and_then(|v| v.checked_add(8 + bin_blob.len()))
        .ok_or_else(|| AfError::format("GLB output exceeds 4 GiB limit"))?;
    let total_len_u32 = u32::try_from(total_len)
        .map_err(|_| AfError::format("GLB output exceeds 4 GiB limit"))?;

    let mut glb = Vec::with_capacity(total_len);
    glb.extend_from_slice(GLB_MAGIC);
    glb.extend_from_slice(&GLB_VERSION.to_le_bytes());
    glb.extend_from_slice(&total_len_u32.to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&CHUNK_JSON.to_le_bytes());
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin_blob.len() as u32).to_le_bytes());
    glb.extend_from_slice(&CHUNK_BIN.to_le_bytes());
    glb.extend_from_slice(&bin_blob);

    Ok(glb)
}
