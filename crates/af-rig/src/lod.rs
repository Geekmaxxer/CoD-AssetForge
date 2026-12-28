//! Pure-Rust Quadric Error Metric (QEM) skinned mesh simplifier and headless Blender 5.3 decimation runner.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::path::Path;
use std::process::Command;

use af_core::error::{AfError, AfResult};
use af_core::ir::{AfLod, AfMesh, AfSurface, AfVertex, BoneWeight, MAX_COD_WEIGHTS_PER_VERTEX};
use af_core::math::Vec3;

/// Compact symmetric 4x4 Garland-Heckbert quadric error matrix (10 unique upper-triangular entries).
#[derive(Debug, Clone, Copy, Default)]
struct Quadric {
    // [a00, a01, a02, a03, a11, a12, a13, a22, a23, a33]
    q: [f64; 10],
}

impl Quadric {
    fn from_plane(a: f64, b: f64, c: f64, d: f64, weight: f64) -> Self {
        Self {
            q: [
                a * a * weight,
                a * b * weight,
                a * c * weight,
                a * d * weight,
                b * b * weight,
                b * c * weight,
                b * d * weight,
                c * c * weight,
                c * d * weight,
                d * d * weight,
            ],
        }
    }

    fn add(&self, rhs: &Self) -> Self {
        let mut out = [0.0_f64; 10];
        for (o, (&a, &b)) in out.iter_mut().zip(self.q.iter().zip(rhs.q.iter())) {
            *o = a + b;
        }
        Self { q: out }
    }

    fn add_assign(&mut self, rhs: &Self) {
        for (a, &b) in self.q.iter_mut().zip(rhs.q.iter()) {
            *a += b;
        }
    }

    /// Evaluate `v^T * Q * v` for homogeneous point `[x, y, z, 1]`.
    fn evaluate(&self, p: Vec3) -> f64 {
        let x = p.x as f64;
        let y = p.y as f64;
        let z = p.z as f64;
        let q = &self.q;
        let err = q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9];
        err.max(0.0)
    }

    /// Attempt to solve the 3x3 normal equation `A * p = -b` for the quadric minimum.
    fn solve_optimal(&self) -> Option<Vec3> {
        let q = &self.q;
        let a00 = q[0];
        let a01 = q[1];
        let a02 = q[2];
        let a11 = q[4];
        let a12 = q[5];
        let a22 = q[7];

        let det = a00 * (a11 * a22 - a12 * a12)
            - a01 * (a01 * a22 - a12 * a02)
            + a02 * (a01 * a12 - a11 * a02);
        if !det.is_finite() || det.abs() < 1e-8 {
            return None;
        }

        let b0 = -q[3];
        let b1 = -q[6];
        let b2 = -q[8];

        let det_x = b0 * (a11 * a22 - a12 * a12)
            - a01 * (b1 * a22 - a12 * b2)
            + a02 * (b1 * a12 - a11 * b2);
        let det_y = a00 * (b1 * a22 - a12 * b2)
            - b0 * (a01 * a22 - a12 * a02)
            + a02 * (a01 * b2 - b1 * a02);
        let det_z = a00 * (a11 * b2 - b1 * a12)
            - a01 * (a01 * b2 - b1 * a02)
            + b0 * (a01 * a12 - a11 * a02);

        let p = Vec3::new((det_x / det) as f32, (det_y / det) as f32, (det_z / det) as f32);
        p.is_finite().then_some(p)
    }
}

#[derive(Debug, Clone, Copy)]
struct CollapseCandidate {
    cost: f64,
    v0: usize,
    v1: usize,
    ver0: u32,
    ver1: u32,
    opt_pos: Vec3,
    t: f32,
}

impl PartialEq for CollapseCandidate {
    fn eq(&self, other: &Self) -> bool {
        self.cost == other.cost && self.v0 == other.v0 && self.v1 == other.v1
    }
}

impl Eq for CollapseCandidate {}

impl PartialOrd for CollapseCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CollapseCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // Min-heap ordering: smaller cost has higher priority.
        other
            .cost
            .partial_cmp(&self.cost)
            .unwrap_or(Ordering::Equal)
            .then_with(|| other.v0.cmp(&self.v0))
            .then_with(|| other.v1.cmp(&self.v1))
    }
}

/// Pure-Rust Quadric Error Metric (QEM) mesh simplifier targeting `target_ratio` of original triangles.
///
/// Preserves:
/// - Material boundaries (each `AfSurface` simplifies independently).
/// - Open mesh boundaries and UV seams (penalized via boundary constraint planes).
/// - Skinned bone weights (blended across collapsed edges, capped at 4 influences, renormalized to `1.0`).
pub fn generate_lod_qem(mesh: &AfMesh, target_ratio: f32) -> AfResult<AfMesh> {
    if !target_ratio.is_finite() || target_ratio <= 0.0 || target_ratio > 1.0 {
        return Err(AfError::invalid_input(format!(
            "target_ratio must be finite and in (0.0, 1.0], got {target_ratio}"
        )));
    }
    if target_ratio >= 0.999 {
        return Ok(mesh.clone());
    }

    let mut out = mesh.clone();
    for surf in &mut out.surfaces {
        simplify_surface_qem(surf, target_ratio);
    }
    Ok(out)
}

/// Generate a complete LOD chain (`Vec<AfLod>`) for a mesh given descending target ratios
/// (for example `&[1.0, 0.5, 0.25]`).
pub fn generate_lod_chain(mesh: &AfMesh, ratios: &[f32]) -> AfResult<Vec<AfLod>> {
    if ratios.is_empty() {
        return Err(AfError::invalid_input(
            "generate_lod_chain requires at least one target ratio",
        ));
    }
    let mut lods = Vec::with_capacity(ratios.len());
    for (idx, &ratio) in ratios.iter().enumerate() {
        let mut lod_mesh = generate_lod_qem(mesh, ratio)?;
        let distance = match idx {
            0 => 0.0,
            1 => 400.0,
            2 => 900.0,
            3 => 1800.0,
            k => 1800.0 + (k as f32 - 3.0) * 1000.0,
        };
        lod_mesh.lod_distance = distance;
        lods.push(AfLod {
            distance,
            mesh: lod_mesh,
        });
    }
    Ok(lods)
}

/// Invoke headless Blender 5.3 with `presets/blender/blender_decimate_skinned.py`
/// to apply armature-safe `COLLAPSE` decimation to a skinned glTF 2.0 `.glb`.
pub fn run_blender_decimate_glb(
    blender_exe: &Path,
    script_path: &Path,
    in_glb: &Path,
    out_glb: &Path,
    target_verts: usize,
) -> AfResult<()> {
    if !blender_exe.is_file() {
        return Err(AfError::external_tool(
            "blender",
            format!("Blender executable not found at '{}'", blender_exe.display()),
        ));
    }
    if !script_path.is_file() {
        return Err(AfError::invalid_input(format!(
            "Blender decimate script not found at '{}'",
            script_path.display()
        )));
    }
    if !in_glb.is_file() {
        return Err(AfError::invalid_input(format!(
            "input GLB not found at '{}'",
            in_glb.display()
        )));
    }
    if target_verts == 0 {
        return Err(AfError::invalid_input("target_verts must be > 0"));
    }

    if let Some(parent) = out_glb.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let output = Command::new(blender_exe)
        .arg("--background")
        .arg("--factory-startup")
        .arg("--python")
        .arg(script_path)
        .arg("--")
        .arg(in_glb)
        .arg(out_glb)
        .arg(target_verts.to_string())
        .output()
        .map_err(|e| {
            AfError::external_tool("blender", format!("failed to launch Blender: {e}"))
        })?;

    if !output.status.success() || !out_glb.is_file() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let combined = format!("{stdout}\n{stderr}");
        let tail: String = combined
            .chars()
            .rev()
            .take(500)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return Err(AfError::external_tool(
            "blender",
            format!(
                "skinned decimation failed (exit={:?}): {}",
                output.status.code(),
                tail.trim()
            ),
        ));
    }

    Ok(())
}

fn simplify_surface_qem(surf: &mut AfSurface, target_ratio: f32) {
    let orig_tris = surf.triangles.len();
    let vcount = surf.vertices.len();
    if orig_tris <= 4 || vcount <= 4 {
        return;
    }

    let target_tris = ((orig_tris as f32 * target_ratio).round() as usize)
        .max(2)
        .min(orig_tris);
    if target_tris >= orig_tris {
        return;
    }

    let mut verts = surf.vertices.clone();
    let mut tris: Vec<Option<[usize; 3]>> = surf
        .triangles
        .iter()
        .map(|t| {
            let a = t[0] as usize;
            let b = t[1] as usize;
            let c = t[2] as usize;
            if a < vcount && b < vcount && c < vcount && a != b && b != c && c != a {
                Some([a, b, c])
            } else {
                None
            }
        })
        .collect();

    let mut active_tris = tris.iter().filter(|t| t.is_some()).count();
    if active_tris <= target_tris {
        return;
    }

    // Track incident triangles per vertex and edge adjacency counts for boundary/UV seam penalties.
    let mut vert_tris: Vec<Vec<usize>> = vec![Vec::new(); vcount];
    let mut edge_tri_count: HashMap<(usize, usize), u32> = HashMap::new();
    let mut quadrics: Vec<Quadric> = vec![Quadric::default(); vcount];

    for (ti, maybe_tri) in tris.iter().enumerate() {
        let Some([a, b, c]) = *maybe_tri else {
            continue;
        };
        vert_tris[a].push(ti);
        vert_tris[b].push(ti);
        vert_tris[c].push(ti);

        for (u, v) in [(a, b), (b, c), (c, a)] {
            let key = if u < v { (u, v) } else { (v, u) };
            *edge_tri_count.entry(key).or_insert(0) += 1;
        }

        let p0 = verts[a].pos;
        let p1 = verts[b].pos;
        let p2 = verts[c].pos;
        let cross = (p1 - p0).cross(p2 - p0);
        let area2 = cross.length();
        if area2 > 1e-8 && area2.is_finite() {
            let n = cross / area2;
            let d = -(n.dot(p0) as f64);
            let q = Quadric::from_plane(n.x as f64, n.y as f64, n.z as f64, d, 1.0);
            quadrics[a].add_assign(&q);
            quadrics[b].add_assign(&q);
            quadrics[c].add_assign(&q);
        }
    }

    // Identify boundary vertices and UV seam vertices (coincident positions with distinct UVs).
    let mut pos_buckets: HashMap<[i64; 3], Vec<usize>> = HashMap::with_capacity(vcount);
    for (vi, v) in verts.iter().enumerate() {
        let key = [
            (v.pos.x * 1000.0).round() as i64,
            (v.pos.y * 1000.0).round() as i64,
            (v.pos.z * 1000.0).round() as i64,
        ];
        pos_buckets.entry(key).or_default().push(vi);
    }

    let mut uv_seam_verts: HashSet<usize> = HashSet::new();
    for group in pos_buckets.values() {
        if group.len() > 1 {
            let first_uv = verts[group[0]].uv;
            if group
                .iter()
                .skip(1)
                .any(|&vi| (verts[vi].uv - first_uv).length_sq() > 1e-5)
            {
                for &vi in group {
                    uv_seam_verts.insert(vi);
                }
            }
        }
    }

    let mut boundary_verts: HashSet<usize> = HashSet::new();
    for (&(u, v), &cnt) in &edge_tri_count {
        if cnt == 1 {
            boundary_verts.insert(u);
            boundary_verts.insert(v);
            // Add Garland-Heckbert perpendicular boundary penalty plane so open borders hold shape.
            if let Some(ti) = vert_tris[u]
                .iter()
                .copied()
                .find(|&ti| tris[ti].is_some_and(|t| t.contains(&v)))
            {
                if let Some([a, b, c]) = tris[ti] {
                    let face_n = (verts[b].pos - verts[a].pos)
                        .cross(verts[c].pos - verts[a].pos)
                        .normalize_or_zero();
                    let edge_dir = (verts[v].pos - verts[u].pos).normalize_or_zero();
                    let bp_n = edge_dir.cross(face_n).normalize_or_zero();
                    if bp_n.length_sq() > 0.5 {
                        let d = -(bp_n.dot(verts[u].pos) as f64);
                        let penalty = if uv_seam_verts.contains(&u) || uv_seam_verts.contains(&v) {
                            25.0
                        } else {
                            100.0
                        };
                        let q = Quadric::from_plane(
                            bp_n.x as f64,
                            bp_n.y as f64,
                            bp_n.z as f64,
                            d,
                            penalty,
                        );
                        quadrics[u].add_assign(&q);
                        quadrics[v].add_assign(&q);
                    }
                }
            }
        }
    }

    let mut removed = vec![false; vcount];
    let mut versions = vec![0_u32; vcount];
    let mut heap: BinaryHeap<CollapseCandidate> = BinaryHeap::with_capacity(edge_tri_count.len());

    let evaluate_edge = |u: usize,
                         v: usize,
                         verts: &[AfVertex],
                         quadrics: &[Quadric],
                         versions: &[u32],
                         boundary_verts: &HashSet<usize>,
                         uv_seam_verts: &HashSet<usize>|
     -> CollapseCandidate {
        let q_sum = quadrics[u].add(&quadrics[v]);
        let p0 = verts[u].pos;
        let p1 = verts[v].pos;
        let edge_len = (p1 - p0).length();

        let mut best_pos = p0;
        let mut best_cost = q_sum.evaluate(p0);
        let c1 = q_sum.evaluate(p1);
        if c1 < best_cost {
            best_cost = c1;
            best_pos = p1;
        }
        let mid = (p0 + p1) * 0.5;
        let cm = q_sum.evaluate(mid);
        if cm < best_cost {
            best_cost = cm;
            best_pos = mid;
        }
        if let Some(opt) = q_sum.solve_optimal() {
            // Only accept analytic minimum if it stays close to the collapsed edge segment.
            let max_drift = (edge_len * 1.5).max(1e-3);
            if (opt - mid).length() <= max_drift {
                let co = q_sum.evaluate(opt);
                if co < best_cost {
                    best_cost = co;
                    best_pos = opt;
                }
            }
        }

        // Strongly penalize collapsing across UV seam boundaries or mixing boundary/interior.
        let uv_diff = (verts[u].uv - verts[v].uv).length_sq() as f64;
        if uv_seam_verts.contains(&u) != uv_seam_verts.contains(&v) {
            best_cost += 10.0 + uv_diff * 50.0;
        } else if uv_seam_verts.contains(&u) && uv_seam_verts.contains(&v) {
            best_cost += uv_diff * 2.0;
        }
        if boundary_verts.contains(&u) != boundary_verts.contains(&v) {
            best_cost += 20.0;
        }

        let seg = p1 - p0;
        let seg_sq = seg.length_sq();
        let t = if seg_sq > 1e-10 {
            ((best_pos - p0).dot(seg) / seg_sq).clamp(0.0, 1.0)
        } else {
            0.5
        };

        CollapseCandidate {
            cost: best_cost,
            v0: u,
            v1: v,
            ver0: versions[u],
            ver1: versions[v],
            opt_pos: best_pos,
            t,
        }
    };

    for &(u, v) in edge_tri_count.keys() {
        heap.push(evaluate_edge(
            u,
            v,
            &verts,
            &quadrics,
            &versions,
            &boundary_verts,
            &uv_seam_verts,
        ));
    }

    while active_tris > target_tris {
        let Some(cand) = heap.pop() else {
            break;
        };
        if removed[cand.v0]
            || removed[cand.v1]
            || versions[cand.v0] != cand.ver0
            || versions[cand.v1] != cand.ver1
        {
            continue;
        }

        // Reject collapses that invert any surviving adjacent triangle normal.
        if would_flip_normals(cand.v0, cand.v1, cand.opt_pos, &verts, &tris, &vert_tris) {
            continue;
        }

        let v0 = cand.v0;
        let v1 = cand.v1;
        let t = cand.t;

        // Blend vertex attributes and renormalize skin weights onto v0.
        verts[v0].pos = cand.opt_pos;
        verts[v0].uv = verts[v0].uv.lerp(verts[v1].uv, t);
        if let (Some(u0), Some(u1)) = (verts[v0].uv2, verts[v1].uv2) {
            verts[v0].uv2 = Some(u0.lerp(u1, t));
        }
        let blended_n = verts[v0].normal * (1.0 - t) + verts[v1].normal * t;
        if blended_n.length_sq() > 1e-8 && blended_n.is_finite() {
            verts[v0].normal = blended_n.normalize();
        }
        verts[v0].color = blend_rgba(verts[v0].color, verts[v1].color, t);
        verts[v0].weights = blend_skin_weights(&verts[v0].weights, &verts[v1].weights, t);

        quadrics[v0] = quadrics[v0].add(&quadrics[v1]);
        removed[v1] = true;
        versions[v0] = versions[v0].wrapping_add(1);

        // Redirect all triangles incident to v1 -> v0 and drop degenerate triangles.
        let v1_tris = std::mem::take(&mut vert_tris[v1]);
        let mut seen_tris: HashSet<usize> = vert_tris[v0].iter().copied().collect();

        for ti in v1_tris {
            let Some(mut tri) = tris[ti] else {
                continue;
            };
            for idx in &mut tri {
                if *idx == v1 {
                    *idx = v0;
                }
            }
            if tri[0] == tri[1] || tri[1] == tri[2] || tri[2] == tri[0] {
                tris[ti] = None;
                active_tris = active_tris.saturating_sub(1);
            } else {
                tris[ti] = Some(tri);
                if seen_tris.insert(ti) {
                    vert_tris[v0].push(ti);
                }
            }
        }

        // Prune dead triangles from vert_tris[v0] and re-evaluate neighbor edges.
        vert_tris[v0].retain(|&ti| tris[ti].is_some());
        let mut neighbors: HashSet<usize> = HashSet::new();
        for &ti in &vert_tris[v0] {
            if let Some(tri) = tris[ti] {
                for &nv in &tri {
                    if nv != v0 && !removed[nv] {
                        neighbors.insert(nv);
                    }
                }
            }
        }
        for nv in neighbors {
            let (a, b) = if v0 < nv { (v0, nv) } else { (nv, v0) };
            heap.push(evaluate_edge(
                a,
                b,
                &verts,
                &quadrics,
                &versions,
                &boundary_verts,
                &uv_seam_verts,
            ));
        }
    }

    // Compact surviving vertices and re-index triangles cleanly.
    let mut old_to_new: HashMap<usize, u32> = HashMap::new();
    let mut compact_verts: Vec<AfVertex> = Vec::new();
    let mut compact_tris: Vec<[u32; 3]> = Vec::with_capacity(active_tris);

    for maybe_tri in tris {
        let Some([a, b, c]) = maybe_tri else {
            continue;
        };
        if a == b || b == c || c == a || removed[a] || removed[b] || removed[c] {
            continue;
        }
        let mut mapped = [0_u32; 3];
        for (slot, old_vi) in mapped.iter_mut().zip([a, b, c]) {
            *slot = *old_to_new.entry(old_vi).or_insert_with(|| {
                let ni = compact_verts.len() as u32;
                compact_verts.push(verts[old_vi].clone());
                ni
            });
        }
        compact_tris.push(mapped);
    }

    if !compact_tris.is_empty() {
        surf.vertices = compact_verts;
        surf.triangles = compact_tris;
    }
}

fn would_flip_normals(
    v0: usize,
    v1: usize,
    new_pos: Vec3,
    verts: &[AfVertex],
    tris: &[Option<[usize; 3]>],
    vert_tris: &[Vec<usize>],
) -> bool {
    for &center in &[v0, v1] {
        for &ti in &vert_tris[center] {
            let Some([a, b, c]) = tris[ti] else {
                continue;
            };
            // Triangles containing both v0 and v1 will collapse away cleanly.
            if (a == v0 || b == v0 || c == v0) && (a == v1 || b == v1 || c == v1) {
                continue;
            }
            let old_n = (verts[b].pos - verts[a].pos).cross(verts[c].pos - verts[a].pos);
            let old_len = old_n.length();
            if old_len < 1e-8 {
                continue;
            }
            let pa = if a == v0 || a == v1 { new_pos } else { verts[a].pos };
            let pb = if b == v0 || b == v1 { new_pos } else { verts[b].pos };
            let pc = if c == v0 || c == v1 { new_pos } else { verts[c].pos };
            let new_n = (pb - pa).cross(pc - pa);
            let new_len = new_n.length();
            if new_len < 1e-8 {
                return true;
            }
            if old_n.dot(new_n) / (old_len * new_len) < 0.1 {
                return true;
            }
        }
    }
    false
}

fn blend_rgba(c0: [u8; 4], c1: [u8; 4], t: f32) -> [u8; 4] {
    let mut out = [255_u8; 4];
    for i in 0..4 {
        let v = c0[i] as f32 * (1.0 - t) + c1[i] as f32 * t;
        out[i] = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn blend_skin_weights(w0: &[BoneWeight], w1: &[BoneWeight], t: f32) -> Vec<BoneWeight> {
    if w0.is_empty() && w1.is_empty() {
        return Vec::new();
    }
    let mut acc: HashMap<u16, f32> = HashMap::new();
    let a0 = (1.0 - t).clamp(0.0, 1.0);
    let a1 = t.clamp(0.0, 1.0);
    for bw in w0 {
        if bw.weight.is_finite() && bw.weight > 0.0 {
            *acc.entry(bw.bone_index).or_insert(0.0) += bw.weight * a0;
        }
    }
    for bw in w1 {
        if bw.weight.is_finite() && bw.weight > 0.0 {
            *acc.entry(bw.bone_index).or_insert(0.0) += bw.weight * a1;
        }
    }
    let mut pairs: Vec<(u16, f32)> = acc.into_iter().filter(|&(_, w)| w > 1e-6).collect();
    pairs.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
    pairs.truncate(MAX_COD_WEIGHTS_PER_VERTEX);
    let sum: f32 = pairs.iter().map(|(_, w)| *w).sum();
    if sum > 1e-8 && sum.is_finite() {
        pairs
            .into_iter()
            .map(|(bone_index, w)| BoneWeight {
                bone_index,
                weight: w / sum,
            })
            .collect()
    } else if let Some(first) = w0.first().or_else(|| w1.first()) {
        vec![BoneWeight {
            bone_index: first.bone_index,
            weight: 1.0,
        }]
    } else {
        Vec::new()
    }
}

