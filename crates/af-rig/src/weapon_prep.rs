//! Articulated weapon preparation: off-camera swap stripping, hideable sight marking,
//! skeleton compaction, and functional tag synthesis.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use af_core::error::{AfError, AfResult};
use af_core::ir::{
    AfBone, AfMesh, BoneWeight, MAX_COD_BONES, MAX_COD_WEIGHTS_PER_VERTEX,
};
use af_core::math::{Mat3, Vec3};

use crate::collapse::MAX_PARENT_CLIMB_HOPS;

/// Hard upper bound for prepared weapon bone count (leaves safety margin below 128).
pub const WEAPON_HARD_MAX_BONES: usize = 125;

/// Default BO3/CW off-camera swap bones stripped when `strip_offcamera` is enabled.
pub const WEAPON_OFFCAMERA_SWAP_BONES: &[&str] = &[
    "tag_clip1",
    "tag_bullets1",
    "tag_bullet_animate1",
    "tag_clip_empty",
    "tag_ammo_01_animate",
    "tag_ammo_02_animate",
    "tag_ammo_03_animate",
    "tag_ammo_04_animate",
    "tag_ammo_05_animate",
    "tag_ammo_06_animate",
    "tag_bullet_deplete_00_animate1",
    "tag_bullet_deplete_01_animate1",
    "tag_bullet_deplete_02_animate1",
    "tag_bullet_deplete_03_animate1",
    "tag_bullet_deplete_04_animate1",
    "tag_bullet_deplete_05_animate1",
    "tag_bullet_deplete_06_animate1",
    "tag_bullet_deplete_07_animate1",
    "tag_bullet_deplete_08_animate1",
    "tag_bullet_deplete_09_animate1",
    "tag_sights_off",
    "tag_front_sight_off",
    "tag_rear_sight_off",
    "tag_sight_off",
    "tag_slide_mixbarrel_attach_animate",
    "tag_slide_barrel_attach_animate",
    "tag_pump_attach",
    "tag_barrel_ext",
    "tag_barrel_long",
    "tag_barrel_short",
    "tag_stock_folded",
    "tag_stock_heavy",
    "tag_mag_ext",
    "tag_mag_fast",
];

/// Iron-sight bones kept intact and flagged as hideable when optics are mounted.
pub const WEAPON_KEEP_HIDEABLE_SIGHTS: &[&str] = &[
    "tag_sights_on",
    "tag_front_sight_on",
    "tag_rear_sight_on",
    "tag_sight_on",
    "tag_iron_sight",
    "tag_iron_sights",
];

/// Core articulated weapon bones and functional attachment tags always preserved.
pub const WEAPON_FUNCTIONAL_TAGS: &[&str] = &[
    "j_gun",
    "j_gun1",
    "tag_weapon",
    "tag_weapon_right",
    "tag_weapon_left",
    "tag_flash",
    "tag_brass",
    "tag_clip",
    "tag_optic",
    "tag_muzzle",
    "tag_foregrip",
    "tag_laser",
    "tag_barrel",
    "tag_ads",
    "tag_view",
    "tag_bolt_animate",
    "tag_slide_animate",
    "tag_pump_animate",
    "tag_pump_base_animate",
    "tag_slide_base_animate",
    "tag_trigger_animate",
    "tag_hammer_animate",
    "tag_charging_handle_animate",
    "tag_cylinder_animate",
    "tag_drum_animate",
    "tag_mag_release_animate",
    "tag_sights_on",
    "tag_front_sight_on",
    "tag_rear_sight_on",
    "tag_sight_on",
    "tag_iron_sight",
    "tag_iron_sights",
];

/// Configuration for `prepare_articulated_weapon`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponPrepOptions {
    /// Target root bone name (`"j_gun"` for standard/RH, `"j_gun1"` for dual-wield LH).
    pub root_bone: String,
    /// Enable off-camera swap-geometry stripping (`X < -18.5`, `tag_clip1`, `tag_ammo_*`, etc.).
    pub strip_offcamera: bool,
    /// Optional GDT `hideTags` to strip (unless listed in `WEAPON_FUNCTIONAL_TAGS`).
    #[serde(default)]
    pub gdt_hide_tags: HashSet<String>,
    /// Extra custom off-camera swap bone names to strip.
    #[serde(default)]
    pub extra_offcamera_swap_bones: HashSet<String>,
    /// Synthesize missing Gunsmith/functional attachment tags (`tag_optic`, `tag_muzzle`, etc.).
    pub add_gunsmith_tags: bool,
    /// Whether this weapon mesh is a first-person viewmodel (vs worldmodel).
    pub is_viewmodel: bool,
    /// Maximum bone budget after compaction (default `96`, hard cap `< 126`).
    pub max_bones: usize,
    /// Minimum surviving face ratio required before off-camera strip is committed (default `0.15`).
    pub min_surviving_face_ratio: f32,
}

impl Default for WeaponPrepOptions {
    fn default() -> Self {
        Self {
            root_bone: String::from("j_gun"),
            strip_offcamera: true,
            gdt_hide_tags: HashSet::new(),
            extra_offcamera_swap_bones: HashSet::new(),
            add_gunsmith_tags: true,
            is_viewmodel: true,
            max_bones: 96,
            min_surviving_face_ratio: 0.15,
        }
    }
}

/// Diagnostic summary returned by `prepare_articulated_weapon`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponPrepReport {
    pub original_bone_count: usize,
    pub final_bone_count: usize,
    pub stripped_bones: Vec<String>,
    pub original_face_count: usize,
    pub final_face_count: usize,
    pub stripped_face_count: usize,
    pub safety_guard_triggered: bool,
    pub hideable_sight_surfaces: usize,
    pub synthesized_tags: Vec<String>,
}

/// Clean, strip, compact, and tag-synthesize an articulated weapon mesh while preserving
/// real moving weapon bones (`j_gun`/`j_gun1`, `tag_clip`, `tag_bolt_animate`, `tag_slide_animate`,
/// `tag_pump_animate`, `tag_trigger_animate`, `tag_sights_on`, Wonder Weapon parts).
pub fn prepare_articulated_weapon(
    mesh: &mut AfMesh,
    opts: &WeaponPrepOptions,
) -> AfResult<WeaponPrepReport> {
    if opts.max_bones == 0 {
        return Err(AfError::invalid_input("weapon max_bones must be at least 1"));
    }
    if opts.max_bones > MAX_COD_BONES {
        return Err(AfError::BoneLimitExceeded {
            asset: mesh.name.clone(),
            count: opts.max_bones,
            limit: MAX_COD_BONES,
        });
    }
    let root_bone = if opts.root_bone.trim().is_empty() {
        String::from("j_gun")
    } else {
        opts.root_bone.clone()
    };
    let effective_max_bones = opts.max_bones.min(WEAPON_HARD_MAX_BONES);

    let mut orig_bones = mesh.skeleton.bones.clone();
    if orig_bones.is_empty() {
        orig_bones.push(AfBone {
            name: root_bone.clone(),
            parent: -1,
            global_pos: Vec3::ZERO,
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        });
    }
    let original_bone_count = orig_bones.len();

    let keep_sights: HashSet<&str> = WEAPON_KEEP_HIDEABLE_SIGHTS.iter().copied().collect();
    let functional_tags: HashSet<&str> = WEAPON_FUNCTIONAL_TAGS.iter().copied().collect();
    let mut swap_bones: HashSet<String> = WEAPON_OFFCAMERA_SWAP_BONES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    for extra in &opts.extra_offcamera_swap_bones {
        swap_bones.insert(extra.to_ascii_lowercase());
    }
    let hide_set: HashSet<String> = opts
        .gdt_hide_tags
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let bone_names_low: Vec<String> = orig_bones
        .iter()
        .map(|b| b.name.to_ascii_lowercase())
        .collect();
    let has_pump_base = bone_names_low.iter().any(|n| n == "tag_pump_base_animate");

    // 1. Identify off-camera swap bones to strip.
    let mut strip_bidxs: HashSet<usize> = HashSet::new();
    if opts.strip_offcamera {
        for (bi, b) in orig_bones.iter().enumerate() {
            let bn = &bone_names_low[bi];
            if bi == 0 || keep_sights.contains(bn.as_str()) {
                continue;
            }
            if swap_bones.contains(bn) {
                strip_bidxs.insert(bi);
                continue;
            }
            if has_pump_base && bn == "tag_pump_animate" {
                strip_bidxs.insert(bi);
                continue;
            }
            if hide_set.contains(bn) && !functional_tags.contains(bn.as_str()) {
                strip_bidxs.insert(bi);
                continue;
            }
            if bn.ends_with('1')
                && ["clip", "bullet", "ammo", "shell", "mag"]
                    .iter()
                    .any(|k| bn.contains(k))
            {
                strip_bidxs.insert(bi);
                continue;
            }
            let x = b.global_pos.x;
            if (x < -18.0 || x > 46.0)
                && !matches!(bn.as_str(), "tag_flash" | "tag_muzzle" | "tag_barrel")
            {
                strip_bidxs.insert(bi);
            }
        }

        // Propagate strip down child hierarchy (fixed-point, bounded to prevent infinite loops).
        for _ in 0..original_bone_count {
            let mut changed = false;
            for (bi, b) in orig_bones.iter().enumerate() {
                if !strip_bidxs.contains(&bi) && b.parent >= 0 {
                    let pi = b.parent as usize;
                    if pi < original_bone_count && strip_bidxs.contains(&pi) {
                        strip_bidxs.insert(bi);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    // 2. Evaluate surviving faces with 15% safety guard.
    let original_face_count: usize = mesh.surfaces.iter().map(|s| s.triangles.len()).sum();
    let mut per_surface_bad: Vec<HashSet<usize>> = Vec::with_capacity(mesh.surfaces.len());
    let mut surviving_total = 0usize;

    for surf in &mesh.surfaces {
        let mut bad_verts = HashSet::new();
        for (vi, v) in surf.vertices.iter().enumerate() {
            if let Some(top_bw) = v.weights.iter().max_by(|a, b| {
                a.weight
                    .partial_cmp(&b.weight)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }) {
                if top_bw.weight > 1e-6 && strip_bidxs.contains(&(top_bw.bone_index as usize)) {
                    bad_verts.insert(vi);
                    continue;
                }
            }
            if opts.strip_offcamera && v.pos.x < -18.5 {
                bad_verts.insert(vi);
            }
        }
        let kept_here = surf
            .triangles
            .iter()
            .filter(|t| {
                !bad_verts.contains(&(t[0] as usize))
                    && !bad_verts.contains(&(t[1] as usize))
                    && !bad_verts.contains(&(t[2] as usize))
            })
            .count();
        surviving_total += kept_here;
        per_surface_bad.push(bad_verts);
    }

    let min_required = if original_face_count == 0 {
        0
    } else {
        let ratio_min = (original_face_count as f32 * opts.min_surviving_face_ratio.clamp(0.0, 1.0)) as usize;
        ratio_min.max(12.min(original_face_count))
    };

    let mut safety_guard_triggered = false;
    if opts.strip_offcamera && original_face_count > 0 && surviving_total < min_required {
        safety_guard_triggered = true;
        strip_bidxs.clear();
        for b in &mut per_surface_bad {
            b.clear();
        }
    }

    let mut stripped_bones: Vec<String> = strip_bidxs
        .iter()
        .map(|&bi| orig_bones[bi].name.clone())
        .collect();
    stripped_bones.sort();

    // 3. Filter triangles, compact vertices per surface, and mark hideable sight surfaces.
    let sight_bone_indices: HashSet<usize> = orig_bones
        .iter()
        .enumerate()
        .filter_map(|(bi, _)| keep_sights.contains(bone_names_low[bi].as_str()).then_some(bi))
        .collect();

    let mut weighted_old_bones: HashSet<usize> = HashSet::new();
    let mut hideable_sight_surfaces = 0usize;

    for (si, surf) in mesh.surfaces.iter_mut().enumerate() {
        let bad = &per_surface_bad[si];
        let kept_tris: Vec<[u32; 3]> = surf
            .triangles
            .iter()
            .copied()
            .filter(|t| {
                !bad.contains(&(t[0] as usize))
                    && !bad.contains(&(t[1] as usize))
                    && !bad.contains(&(t[2] as usize))
            })
            .collect();

        let mut used_verts: Vec<usize> = Vec::new();
        let mut used_set: HashSet<usize> = HashSet::new();
        for t in &kept_tris {
            for &vi in t {
                let u = vi as usize;
                if u < surf.vertices.len() && used_set.insert(u) {
                    used_verts.push(u);
                }
            }
        }
        used_verts.sort_unstable();

        let mut v_remap: HashMap<usize, u32> = HashMap::with_capacity(used_verts.len());
        let mut new_verts = Vec::with_capacity(used_verts.len());
        let mut sight_weighted_verts = 0usize;

        for old_vi in used_verts {
            let new_vi = new_verts.len() as u32;
            v_remap.insert(old_vi, new_vi);
            let mut v = surf.vertices[old_vi].clone();
            v.weights.retain(|bw| {
                let bi = bw.bone_index as usize;
                bi < original_bone_count
                    && !strip_bidxs.contains(&bi)
                    && bw.weight.is_finite()
                    && bw.weight > 1e-5
            });
            if v.weights.is_empty() {
                v.weights.push(BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                });
            }
            if let Some(top_bw) = v.weights.iter().max_by(|a, b| {
                a.weight
                    .partial_cmp(&b.weight)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }) {
                if sight_bone_indices.contains(&(top_bw.bone_index as usize)) {
                    sight_weighted_verts += 1;
                }
            }
            for bw in &v.weights {
                if bw.weight > 1e-4 {
                    weighted_old_bones.insert(bw.bone_index as usize);
                }
            }
            new_verts.push(v);
        }

        let new_tris: Vec<[u32; 3]> = kept_tris
            .into_iter()
            .filter_map(|t| {
                let a = *v_remap.get(&(t[0] as usize))?;
                let b = *v_remap.get(&(t[1] as usize))?;
                let c = *v_remap.get(&(t[2] as usize))?;
                Some([a, b, c])
            })
            .collect();

        let surf_name_low = surf.name.to_ascii_lowercase();
        let name_is_sight = WEAPON_KEEP_HIDEABLE_SIGHTS
            .iter()
            .any(|s| surf_name_low.contains(s));
        let weights_are_sight =
            !new_verts.is_empty() && sight_weighted_verts * 2 >= new_verts.len();
        if name_is_sight || weights_are_sight {
            surf.hideable_sight = true;
            hideable_sight_surfaces += 1;
        }

        surf.vertices = new_verts;
        surf.triangles = new_tris;
    }

    // Remove surfaces left completely empty by stripping.
    mesh.surfaces.retain(|s| !s.triangles.is_empty());

    // 4. Compact skeleton under effective_max_bones (leaving headroom for synthetic tags).
    let mut kept_old: Vec<usize> = (0..original_bone_count)
        .filter(|bi| !strip_bidxs.contains(bi))
        .collect();
    if !kept_old.contains(&0) {
        kept_old.insert(0, 0);
    }

    let mut must_keep: HashSet<usize> = HashSet::new();
    must_keep.insert(0);
    for &bi in &weighted_old_bones {
        if !strip_bidxs.contains(&bi) {
            must_keep.insert(bi);
        }
    }
    for &bi in &kept_old {
        if functional_tags.contains(bone_names_low[bi].as_str()) {
            must_keep.insert(bi);
        }
    }

    // Include ancestors of every must_keep bone.
    let seed_must: Vec<usize> = must_keep.iter().copied().collect();
    for bi in seed_must {
        let mut cur = orig_bones[bi].parent;
        let mut hops = 0usize;
        while cur >= 0 && (cur as usize) < original_bone_count && hops < MAX_PARENT_CLIMB_HOPS {
            let ci = cur as usize;
            if strip_bidxs.contains(&ci) {
                break;
            }
            must_keep.insert(ci);
            let next_p = orig_bones[ci].parent;
            if next_p == cur {
                break;
            }
            cur = next_p;
            hops += 1;
        }
    }

    // Compute per-bone total vertex weight so if must_keep exceeds budget we keep highest-value bones.
    let mut bone_weight_score = vec![0.0_f64; original_bone_count];
    for surf in &mesh.surfaces {
        for v in &surf.vertices {
            for bw in &v.weights {
                let bi = bw.bone_index as usize;
                if bi < original_bone_count {
                    bone_weight_score[bi] += bw.weight as f64;
                }
            }
        }
    }

    let tag_reserve = if opts.add_gunsmith_tags { 7 } else { 2 };
    let compact_cap = effective_max_bones.saturating_sub(tag_reserve).max(16).min(effective_max_bones);

    let mut final_old_idxs: Vec<usize> = kept_old
        .iter()
        .copied()
        .filter(|bi| must_keep.contains(bi))
        .collect();

    if final_old_idxs.len() > effective_max_bones {
        // Prioritize bone 0, functional tags, then highest total vertex weight.
        final_old_idxs.sort_by(|&a, &b| {
            let pa = priority_tier(a, &bone_names_low, &functional_tags);
            let pb = priority_tier(b, &bone_names_low, &functional_tags);
            pb.cmp(&pa)
                .then_with(|| {
                    bone_weight_score[b]
                        .partial_cmp(&bone_weight_score[a])
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.cmp(&b))
        });
        final_old_idxs.truncate(effective_max_bones);
        if !final_old_idxs.contains(&0) {
            final_old_idxs.pop();
            final_old_idxs.push(0);
        }
    } else {
        for &bi in &kept_old {
            if final_old_idxs.len() >= compact_cap {
                break;
            }
            if !final_old_idxs.contains(&bi) {
                final_old_idxs.push(bi);
            }
        }
    }
    final_old_idxs.sort_unstable();

    let mut old_to_new: HashMap<usize, usize> = HashMap::with_capacity(final_old_idxs.len());
    for (new_i, &old_i) in final_old_idxs.iter().enumerate() {
        old_to_new.insert(old_i, new_i);
    }

    let mut new_bones: Vec<AfBone> = Vec::with_capacity(final_old_idxs.len() + 8);
    let mut used_names_low: HashSet<String> = HashSet::new();

    for (new_i, &old_i) in final_old_idxs.iter().enumerate() {
        let ob = &orig_bones[old_i];
        let new_par = if new_i == 0 {
            -1
        } else {
            find_kept_parent(old_i, &orig_bones, &old_to_new).unwrap_or(0) as i32
        };
        let mut bname = if new_i == 0 {
            root_bone.clone()
        } else {
            ob.name.clone()
        };
        if new_i > 0 && bname.eq_ignore_ascii_case(&root_bone) {
            bname = format!("{bname}_sub");
        }
        while !used_names_low.insert(bname.to_ascii_lowercase()) {
            bname.push_str("_1");
        }
        new_bones.push(AfBone {
            name: bname,
            parent: new_par,
            global_pos: if new_i == 0 { Vec3::ZERO } else { ob.global_pos },
            global_rot: if new_i == 0 {
                Mat3::IDENTITY
            } else {
                ob.global_rot.orthonormalize()
            },
            scale: Vec3::ONE,
        });
    }

    // Re-index vertex weights onto compacted skeleton (walking ancestors for dropped bones).
    for surf in &mut mesh.surfaces {
        for v in &mut surf.vertices {
            let mut acc: HashMap<usize, f32> = HashMap::new();
            for bw in &v.weights {
                let old_bi = bw.bone_index as usize;
                let nbi = old_to_new
                    .get(&old_bi)
                    .copied()
                    .or_else(|| find_kept_parent(old_bi, &orig_bones, &old_to_new))
                    .unwrap_or(0);
                *acc.entry(nbi).or_insert(0.0) += bw.weight;
            }
            let mut pairs: Vec<(usize, f32)> = acc.into_iter().collect();
            pairs.sort_by(|a, b| {
                b.1.partial_cmp(&a.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.0.cmp(&b.0))
            });
            pairs.truncate(MAX_COD_WEIGHTS_PER_VERTEX);
            let sum: f32 = pairs.iter().map(|(_, w)| *w).sum();
            if sum > 1e-6 && sum.is_finite() {
                v.weights = pairs
                    .into_iter()
                    .map(|(bi, w)| BoneWeight {
                        bone_index: bi as u16,
                        weight: w / sum,
                    })
                    .collect();
            } else {
                v.weights = vec![BoneWeight {
                    bone_index: 0,
                    weight: 1.0,
                }];
            }
        }
    }

    // 5. Synthesize missing functional tags from post-strip bounds.
    let aabb = mesh.compute_aabb();
    let (min_x, max_x, min_y, min_z, max_z) = if aabb.is_empty() {
        (0.0_f32, 16.0_f32, -1.5_f32, -2.0_f32, 4.0_f32)
    } else {
        (aabb.min.x, aabb.max.x, aabb.min.y, aabb.min.z, aabb.max.z)
    };
    let span_x = (max_x - min_x).max(1.0);

    let mut bone_pos_by_low: HashMap<String, Vec3> = new_bones
        .iter()
        .map(|b| (b.name.to_ascii_lowercase(), b.global_pos))
        .collect();

    let get_bone_pos = |map: &HashMap<String, Vec3>, cands: &[&str]| -> Option<Vec3> {
        for &c in cands {
            if let Some(&pos) = map.get(c) {
                if pos.x >= -15.0 && pos.x <= 44.0 {
                    return Some(pos);
                }
            }
        }
        None
    };

    let mut synthesized_tags: Vec<String> = Vec::new();
    let tag_hard_cap = WEAPON_HARD_MAX_BONES.min(effective_max_bones.max(new_bones.len()));
    let ensure_tag = |tag_name: &str,
                      default_pos: Vec3,
                      bones_out: &mut Vec<AfBone>,
                      pos_map: &mut HashMap<String, Vec3>,
                      added: &mut Vec<String>| {
        let low = tag_name.to_ascii_lowercase();
        if pos_map.contains_key(&low) || bones_out.len() >= tag_hard_cap {
            return;
        }
        bones_out.push(AfBone {
            name: tag_name.to_string(),
            parent: 0,
            global_pos: default_pos,
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        });
        pos_map.insert(low, default_pos);
        added.push(tag_name.to_string());
    };

    let muzzle_pos = get_bone_pos(&bone_pos_by_low, &["tag_muzzle", "tag_flash", "tag_barrel"]);
    let barrel_z = muzzle_pos
        .map(|p| p.z)
        .unwrap_or_else(|| min_z + 0.62 * (max_z - min_z));
    let flash_pos =
        get_bone_pos(&bone_pos_by_low, &["tag_flash"]).unwrap_or(Vec3::new(max_x, 0.0, barrel_z));
    ensure_tag(
        "tag_flash",
        flash_pos,
        &mut new_bones,
        &mut bone_pos_by_low,
        &mut synthesized_tags,
    );

    let brass_pos = get_bone_pos(
        &bone_pos_by_low,
        &["tag_brass", "tag_bolt_animate", "tag_slide_base_animate"],
    )
    .unwrap_or(Vec3::new(min_x + 0.42 * span_x, -0.6, barrel_z + 0.3));
    ensure_tag(
        "tag_brass",
        brass_pos,
        &mut new_bones,
        &mut bone_pos_by_low,
        &mut synthesized_tags,
    );

    if opts.add_gunsmith_tags {
        let optic_pos = if let Some(sp) = get_bone_pos(
            &bone_pos_by_low,
            &[
                "tag_optic",
                "tag_scope",
                "tag_reflex",
                "tag_acog_2",
                "tag_sights_on",
                "tag_sight_on",
            ],
        ) {
            Vec3::new(
                (sp.x + 1.4).clamp(0.5, 6.5),
                0.0,
                (barrel_z + 0.6).max(sp.z - 1.05),
            )
        } else {
            Vec3::new((min_x + 0.38 * span_x).max(0.5), 0.0, max_z - 0.55)
        };
        ensure_tag(
            "tag_optic",
            optic_pos,
            &mut new_bones,
            &mut bone_pos_by_low,
            &mut synthesized_tags,
        );

        ensure_tag(
            "tag_muzzle",
            muzzle_pos.unwrap_or(Vec3::new(max_x - 0.4, 0.0, barrel_z)),
            &mut new_bones,
            &mut bone_pos_by_low,
            &mut synthesized_tags,
        );

        let fg_pos = get_bone_pos(
            &bone_pos_by_low,
            &[
                "tag_foregrip",
                "tag_folding_grip",
                "tag_grip_attach",
                "tag_pump_base_animate",
            ],
        )
        .unwrap_or(Vec3::new(
            min_x + 0.66 * span_x,
            0.0,
            (min_z + 0.8).max(barrel_z - 1.55),
        ));
        ensure_tag(
            "tag_foregrip",
            fg_pos,
            &mut new_bones,
            &mut bone_pos_by_low,
            &mut synthesized_tags,
        );

        let ls_pos = get_bone_pos(
            &bone_pos_by_low,
            &["tag_laser", "tag_lasersight", "tag_flashlight_mount"],
        )
        .unwrap_or(Vec3::new(
            min_x + 0.72 * span_x,
            -(min_y.abs() * 0.85).max(0.75),
            barrel_z,
        ));
        ensure_tag(
            "tag_laser",
            ls_pos,
            &mut new_bones,
            &mut bone_pos_by_low,
            &mut synthesized_tags,
        );

        let clip_pos = get_bone_pos(
            &bone_pos_by_low,
            &["tag_clip", "tag_mag_release_animate"],
        )
        .unwrap_or(Vec3::new(min_x + 0.45 * span_x, 0.0, min_z + 1.0));
        ensure_tag(
            "tag_clip",
            clip_pos,
            &mut new_bones,
            &mut bone_pos_by_low,
            &mut synthesized_tags,
        );
    }

    let final_bone_count = new_bones.len();
    mesh.skeleton.bones = new_bones;

    let final_face_count: usize = mesh.surfaces.iter().map(|s| s.triangles.len()).sum();

    Ok(WeaponPrepReport {
        original_bone_count,
        final_bone_count,
        stripped_bones,
        original_face_count,
        final_face_count,
        stripped_face_count: original_face_count.saturating_sub(final_face_count),
        safety_guard_triggered,
        hideable_sight_surfaces,
        synthesized_tags,
    })
}

fn priority_tier(bi: usize, names_low: &[String], functional_tags: &HashSet<&str>) -> u8 {
    if bi == 0 {
        3
    } else if functional_tags.contains(names_low[bi].as_str()) {
        2
    } else {
        1
    }
}

fn find_kept_parent(
    old_idx: usize,
    orig_bones: &[AfBone],
    old_to_new: &HashMap<usize, usize>,
) -> Option<usize> {
    if old_idx >= orig_bones.len() {
        return None;
    }
    let mut cur = orig_bones[old_idx].parent;
    let mut hops = 0usize;
    let mut visited = HashSet::new();
    visited.insert(old_idx);
    while cur >= 0 && (cur as usize) < orig_bones.len() && hops < MAX_PARENT_CLIMB_HOPS {
        let ci = cur as usize;
        if !visited.insert(ci) {
            break;
        }
        if let Some(&ni) = old_to_new.get(&ci) {
            return Some(ni);
        }
        cur = orig_bones[ci].parent;
        hops += 1;
    }
    None
}
