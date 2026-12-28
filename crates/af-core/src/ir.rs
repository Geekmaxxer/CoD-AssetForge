use std::collections::{BTreeMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{AfError, AfResult};
use crate::math::{compute_local_transforms, topological_bone_order, Aabb, FkTransform, Mat3, Quat, Vec2, Vec3};

/// Hard bone ceiling enforced by retail Call of Duty T4 (WaW) and T5 (BO1).
pub const MAX_COD_BONES: usize = 128;
/// Maximum vertex skin weight influences supported by T4/T5 XModels.
pub const MAX_COD_WEIGHTS_PER_VERTEX: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TargetGame {
    T4,
    #[default]
    T5,
}

impl TargetGame {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::T4 => "t4",
            Self::T5 => "t5",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::T4 => "Call of Duty: World at War (T4)",
            Self::T5 => "Call of Duty: Black Ops (T5)",
        }
    }

    pub const fn iwi_version(self) -> u8 {
        match self {
            Self::T4 => 6,
            Self::T5 => 13,
        }
    }
}

impl fmt::Display for TargetGame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetProfile {
    T4Stock,
    #[default]
    T5Stock,
    T5LinkerModSe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RigProfile {
    #[default]
    Humanoid,
    Quadruped,
    Viewmodel,
    ArticulatedWeapon,
    RigidProp,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoneWeight {
    pub bone_index: u16,
    pub weight: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfVertex {
    pub pos: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv2: Option<Vec2>,
    #[serde(default = "default_vertex_color")]
    pub color: [u8; 4],
    #[serde(default)]
    pub weights: Vec<BoneWeight>,
}

const fn default_vertex_color() -> [u8; 4] {
    [255, 255, 255, 255]
}

impl Default for AfVertex {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            normal: Vec3::Z,
            uv: Vec2::ZERO,
            uv2: None,
            color: default_vertex_color(),
            weights: Vec::new(),
        }
    }
}

impl AfVertex {
    /// Merge duplicate bone influences, discard non-positive or non-finite weights,
    /// keep top `max_influences`, and renormalize so weights sum to `1.0`.
    pub fn normalize_weights(&mut self, max_influences: usize) {
        let mut merged: Vec<BoneWeight> = Vec::with_capacity(self.weights.len());
        for w in &self.weights {
            if !w.weight.is_finite() || w.weight <= 0.0 {
                continue;
            }
            if let Some(existing) = merged.iter_mut().find(|m| m.bone_index == w.bone_index) {
                existing.weight += w.weight;
            } else {
                merged.push(*w);
            }
        }
        merged.sort_by(|a, b| {
            b.weight
                .partial_cmp(&a.weight)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.bone_index.cmp(&b.bone_index))
        });
        if max_influences > 0 && merged.len() > max_influences {
            merged.truncate(max_influences);
        }
        let sum: f32 = merged.iter().map(|w| w.weight).sum();
        if sum > 1e-8 && sum.is_finite() {
            for w in &mut merged {
                w.weight /= sum;
            }
        } else {
            merged.clear();
        }
        self.weights = merged;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfSurface {
    pub name: String,
    pub material_index: usize,
    pub vertices: Vec<AfVertex>,
    pub triangles: Vec<[u32; 3]>,
    #[serde(default)]
    pub hideable_sight: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfBone {
    pub name: String,
    pub parent: i32,
    pub global_pos: Vec3,
    pub global_rot: Mat3,
    #[serde(default = "default_scale")]
    pub scale: Vec3,
}

const fn default_scale() -> Vec3 {
    Vec3::ONE
}

impl Default for AfBone {
    fn default() -> Self {
        Self {
            name: String::from("tag_origin"),
            parent: -1,
            global_pos: Vec3::ZERO,
            global_rot: Mat3::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfSkeleton {
    pub bones: Vec<AfBone>,
}

impl AfSkeleton {
    pub fn new(bones: Vec<AfBone>) -> Self {
        Self { bones }
    }

    pub fn len(&self) -> usize {
        self.bones.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bones.is_empty()
    }

    /// Case-insensitive lookup for a bone index (caller may pass lowercase or any case).
    pub fn bone_index(&self, name_lower: &str) -> Option<usize> {
        let needle = name_lower.to_ascii_lowercase();
        self.bones
            .iter()
            .position(|b| b.name.to_ascii_lowercase() == needle)
    }

    /// Return parent-before-child bone indices, returning `AfError::Validation` on cycles or invalid parents.
    pub fn topological_order(&self) -> AfResult<Vec<usize>> {
        let parents: Vec<i32> = self.bones.iter().map(|b| b.parent).collect();
        topological_bone_order(&parents)
    }

    /// Validate bone names, finite transforms, parent bounds, and acyclicity.
    pub fn validate_hierarchy(&self) -> AfResult<()> {
        let mut seen = HashSet::with_capacity(self.bones.len());
        for (idx, bone) in self.bones.iter().enumerate() {
            if bone.name.trim().is_empty() {
                return Err(AfError::validation(format!(
                    "bone at index {idx} has an empty name"
                )));
            }
            let lower = bone.name.to_ascii_lowercase();
            if !seen.insert(lower) {
                return Err(AfError::validation(format!(
                    "duplicate bone name '{}' at index {idx}",
                    bone.name
                )));
            }
            if !bone.global_pos.is_finite()
                || !bone.global_rot.is_finite()
                || !bone.scale.is_finite()
            {
                return Err(AfError::validation(format!(
                    "bone '{}' at index {idx} contains non-finite transform values",
                    bone.name
                )));
            }
        }
        let _ = self.topological_order()?;
        Ok(())
    }

    /// Derive parent-relative local transforms from each bone's global position and rotation.
    pub fn local_transforms(&self) -> AfResult<Vec<FkTransform>> {
        let parents: Vec<i32> = self.bones.iter().map(|b| b.parent).collect();
        let positions: Vec<Vec3> = self.bones.iter().map(|b| b.global_pos).collect();
        let rotations: Vec<Mat3> = self.bones.iter().map(|b| b.global_rot).collect();
        compute_local_transforms(&parents, &positions, &rotations)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfMaterialRef {
    pub name: String,
    #[serde(default)]
    pub mat_type: String,
    #[serde(default)]
    pub color_map: String,
    #[serde(default)]
    pub normal_map: String,
    #[serde(default)]
    pub specular_map: String,
    #[serde(default)]
    pub emissive_map: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfMesh {
    pub name: String,
    pub skeleton: AfSkeleton,
    pub surfaces: Vec<AfSurface>,
    pub materials: Vec<AfMaterialRef>,
    #[serde(default)]
    pub lod_distance: f32,
}

impl AfMesh {
    pub fn total_verts(&self) -> usize {
        self.surfaces.iter().map(|s| s.vertices.len()).sum()
    }

    pub fn total_tris(&self) -> usize {
        self.surfaces.iter().map(|s| s.triangles.len()).sum()
    }

    pub fn compute_aabb(&self) -> Aabb {
        let mut aabb = Aabb::empty();
        for surface in &self.surfaces {
            for v in &surface.vertices {
                aabb.expand(v.pos);
            }
        }
        aabb
    }

    pub fn max_bone_count(&self) -> usize {
        self.skeleton.bones.len()
    }

    /// Validate skeleton, surface triangle indices, and bone-weight bounds.
    pub fn validate(&self) -> AfResult<()> {
        self.skeleton.validate_hierarchy()?;
        let bone_count = self.skeleton.bones.len();
        for (si, surface) in self.surfaces.iter().enumerate() {
            let vcount = surface.vertices.len();
            for (ti, tri) in surface.triangles.iter().enumerate() {
                for &idx in tri {
                    if (idx as usize) >= vcount {
                        return Err(AfError::validation(format!(
                            "surface {} ('{}') triangle {} references vertex {} out of {}",
                            si, surface.name, ti, idx, vcount
                        )));
                    }
                }
            }
            for (vi, v) in surface.vertices.iter().enumerate() {
                if !v.pos.is_finite() || !v.normal.is_finite() || !v.uv.is_finite() {
                    return Err(AfError::validation(format!(
                        "surface {} ('{}') vertex {} contains non-finite geometry values",
                        si, surface.name, vi
                    )));
                }
                for bw in &v.weights {
                    if bone_count > 0 && (bw.bone_index as usize) >= bone_count {
                        return Err(AfError::validation(format!(
                            "surface {} ('{}') vertex {} references bone {} out of {}",
                            si, surface.name, vi, bw.bone_index, bone_count
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfLod {
    pub distance: f32,
    pub mesh: AfMesh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AfAnimType {
    #[default]
    Absolute,
    Relative,
    Additive,
    Delta,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfAnimBoneTrack {
    pub bone_name: String,
    #[serde(default)]
    pub rotations: Vec<(u32, Quat)>,
    #[serde(default)]
    pub translations: Vec<(u32, Vec3)>,
    #[serde(default)]
    pub scales: Vec<(u32, Vec3)>,
    #[serde(default)]
    pub world_space: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfNotetrack {
    pub frame: u32,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfAnim {
    pub name: String,
    pub fps: f32,
    pub frame_count: u32,
    #[serde(default)]
    pub looped: bool,
    #[serde(default)]
    pub delta: bool,
    #[serde(default)]
    pub left_hand_grip_ik: bool,
    #[serde(default)]
    pub streamable: bool,
    #[serde(default)]
    pub anim_type: AfAnimType,
    #[serde(default)]
    pub tracks: Vec<AfAnimBoneTrack>,
    #[serde(default)]
    pub notetracks: Vec<AfNotetrack>,
}

impl Default for AfAnim {
    fn default() -> Self {
        Self {
            name: String::new(),
            fps: 30.0,
            frame_count: 1,
            looped: false,
            delta: false,
            left_hand_grip_ik: false,
            streamable: false,
            anim_type: AfAnimType::Absolute,
            tracks: Vec::new(),
            notetracks: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfMaterialClass {
    WeaponHero,
    #[default]
    LitOpaque,
    AlphaCutout,
    AlphaBlend,
    ReflexSight,
    EmissiveReplace,
    EmissiveAdd,
    AnimatedCamo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AfPixelFormat {
    #[default]
    Bgra8,
    Bgr8,
    La8,
    L8,
    A8,
    Dxt1,
    Dxt3,
    Dxt5,
    Bc5,
    Rgba16F,
}

impl AfPixelFormat {
    /// Returns the shared T4/T5 IWI binary format identifier.
    pub const fn iwi_format_id(self) -> i8 {
        match self {
            Self::Bgra8 => 0x01,
            Self::Bgr8 => 0x02,
            Self::La8 => 0x03,
            Self::L8 => 0x04,
            Self::A8 => 0x05,
            Self::Dxt1 => 0x0B,
            Self::Dxt3 => 0x0C,
            Self::Dxt5 => 0x0D,
            Self::Bc5 => 0x0E,
            Self::Rgba16F => 0x13,
        }
    }

    pub const fn from_iwi_format_id(id: i8) -> Option<Self> {
        match id {
            0x01 => Some(Self::Bgra8),
            0x02 => Some(Self::Bgr8),
            0x03 => Some(Self::La8),
            0x04 => Some(Self::L8),
            0x05 => Some(Self::A8),
            0x0B => Some(Self::Dxt1),
            0x0C => Some(Self::Dxt3),
            0x0D => Some(Self::Dxt5),
            0x0E => Some(Self::Bc5),
            0x13 => Some(Self::Rgba16F),
            _ => None,
        }
    }

    pub const fn is_block_compressed(self) -> bool {
        matches!(self, Self::Dxt1 | Self::Dxt3 | Self::Dxt5 | Self::Bc5)
    }

    /// Exact byte size for a single 2D mip level of size `(width, height)`.
    pub const fn mip_byte_size(self, width: u32, height: u32) -> usize {
        let w = if width == 0 { 1 } else { width } as usize;
        let h = if height == 0 { 1 } else { height } as usize;
        match self {
            Self::Bgra8 => w * h * 4,
            Self::Bgr8 => w * h * 3,
            Self::La8 => w * h * 2,
            Self::L8 | Self::A8 => w * h,
            Self::Rgba16F => w * h * 8,
            Self::Dxt1 => w.div_ceil(4) * h.div_ceil(4) * 8,
            Self::Dxt3 | Self::Dxt5 | Self::Bc5 => w.div_ceil(4) * h.div_ceil(4) * 16,
        }
    }
}

/// Bitflag constants matching Call of Duty T4 IWI v6 and T5 IWI v13 header flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AfIwiFlags(pub u8);

impl AfIwiFlags {
    pub const NONE: u8 = 0x00;
    pub const NOPICMIP: u8 = 0x01;
    pub const NOMIPMAPS: u8 = 0x02;
    pub const CUBEMAP: u8 = 0x04;
    pub const VOLMAP: u8 = 0x08;
    pub const STREAMING: u8 = 0x10;
    pub const LEGACY_NORMALS: u8 = 0x20;
    pub const CLAMP_U: u8 = 0x40;
    pub const CLAMP_V: u8 = 0x80;

    #[inline]
    pub const fn empty() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn contains(self, flag: u8) -> bool {
        (self.0 & flag) == flag
    }

    #[inline]
    pub fn insert(&mut self, flag: u8) {
        self.0 |= flag;
    }

    #[inline]
    pub fn remove(&mut self, flag: u8) {
        self.0 &= !flag;
    }
}

/// Texture asset with mipmaps stored largest-first (`mipmaps[0]` is mip 0 / full resolution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfTexture {
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub depth: u16,
    pub format: AfPixelFormat,
    pub flags: u8,
    pub gamma: f32,
    pub mipmaps: Vec<Vec<u8>>,
}

impl Default for AfTexture {
    fn default() -> Self {
        Self {
            name: String::new(),
            width: 0,
            height: 0,
            depth: 1,
            format: AfPixelFormat::Bgra8,
            flags: 0,
            gamma: 2.2,
            mipmaps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfPbrInputs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metallic: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ao: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<String>,
    #[serde(default)]
    pub normal_is_opengl: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfMaterial {
    pub name: String,
    pub class: AfMaterialClass,
    pub target: TargetGame,
    pub techset: String,
    pub color_map: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specular_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_map: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_test: Option<String>,
    #[serde(default)]
    pub two_sided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uv_scroll: Option<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atlas_grid: Option<[u32; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AfAudioFormat {
    #[default]
    Wav16Pcm,
    OggVorbis,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfAudioSpec {
    pub name: String,
    pub source_path: String,
    pub output_rel_path: String,
    pub format: AfAudioFormat,
    pub sample_rate: u32,
    pub channels: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalize_lufs: Option<f32>,
    #[serde(default)]
    pub trim_silence: bool,
    #[serde(default)]
    pub looping: bool,
    #[serde(default)]
    pub target: TargetGame,
}

impl Default for AfAudioSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            source_path: String::new(),
            output_rel_path: String::new(),
            format: AfAudioFormat::Wav16Pcm,
            sample_rate: 44100,
            channels: 1,
            normalize_lufs: None,
            trim_silence: false,
            looping: false,
            target: TargetGame::T5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfSoundAlias {
    pub name: String,
    pub file_spec: String,
    pub vol_min: f32,
    pub vol_max: f32,
    pub pitch_min: f32,
    pub pitch_max: f32,
    pub dist_min: f32,
    pub dist_max: f32,
    pub channel: String,
    pub bus: String,
    #[serde(default)]
    pub looping: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub target: TargetGame,
}

impl Default for AfSoundAlias {
    fn default() -> Self {
        Self {
            name: String::new(),
            file_spec: String::new(),
            vol_min: 0.85,
            vol_max: 0.95,
            pitch_min: 0.98,
            pitch_max: 1.02,
            dist_min: 100.0,
            dist_max: 2400.0,
            channel: String::from("auto"),
            bus: String::from("wpn_plr"),
            looping: false,
            secondary_alias: None,
            subtitle: None,
            target: TargetGame::T5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfWeaponDef {
    pub name: String,
    pub display_name: String,
    #[serde(default)]
    pub target: TargetGame,
    pub weapon_class: String,
    pub inventory_type: String,
    pub fire_type: String,
    pub view_model: String,
    pub world_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dual_wield_view_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dual_wield_world_model: Option<String>,
    #[serde(default)]
    pub is_dual_wield: bool,
    #[serde(default)]
    pub is_pap_variant: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pap_weapon_name: Option<String>,
    #[serde(default)]
    pub hide_tags: Vec<String>,
    #[serde(default)]
    pub anims: BTreeMap<String, String>,
    #[serde(default)]
    pub sounds: BTreeMap<String, String>,
    pub damage: u32,
    pub min_damage: u32,
    pub max_damage_range: f32,
    pub min_damage_range: f32,
    pub fire_time_ms: u32,
    pub clip_size: u32,
    pub max_ammo: u32,
    pub start_ammo: u32,
    pub ads_zoom_fov: f32,
    #[serde(default)]
    pub extra_fields: BTreeMap<String, String>,
}

impl Default for AfWeaponDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            display_name: String::new(),
            target: TargetGame::T5,
            weapon_class: String::from("rifle"),
            inventory_type: String::from("primary"),
            fire_type: String::from("Full Auto"),
            view_model: String::new(),
            world_model: String::new(),
            dual_wield_view_model: None,
            dual_wield_world_model: None,
            is_dual_wield: false,
            is_pap_variant: false,
            pap_weapon_name: None,
            hide_tags: Vec::new(),
            anims: BTreeMap::new(),
            sounds: BTreeMap::new(),
            damage: 40,
            min_damage: 30,
            max_damage_range: 1500.0,
            min_damage_range: 2500.0,
            fire_time_ms: 80,
            clip_size: 30,
            max_ammo: 240,
            start_ammo: 120,
            ads_zoom_fov: 45.0,
            extra_fields: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolCounts {
    pub weapon: u32,
    pub material: u32,
    pub image: u32,
    pub xmodel: u32,
    pub xanim: u32,
    pub sound_alias: u32,
    pub rawfile: u32,
    pub fx: u32,
}

impl PoolCounts {
    pub fn add(&mut self, other: &Self) {
        self.weapon = self.weapon.saturating_add(other.weapon);
        self.material = self.material.saturating_add(other.material);
        self.image = self.image.saturating_add(other.image);
        self.xmodel = self.xmodel.saturating_add(other.xmodel);
        self.xanim = self.xanim.saturating_add(other.xanim);
        self.sound_alias = self.sound_alias.saturating_add(other.sound_alias);
        self.rawfile = self.rawfile.saturating_add(other.rawfile);
        self.fx = self.fx.saturating_add(other.fx);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfPackManifest {
    pub pack_name: String,
    pub version: String,
    pub target: TargetGame,
    pub budget_profile: BudgetProfile,
    pub fastfile_name: String,
    pub iwd_name: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub anims: Vec<String>,
    #[serde(default)]
    pub materials: Vec<String>,
    #[serde(default)]
    pub textures: Vec<String>,
    #[serde(default)]
    pub weapons: Vec<String>,
    #[serde(default)]
    pub sound_aliases: Vec<String>,
    #[serde(default)]
    pub rawfiles: Vec<String>,
    #[serde(default)]
    pub load_zones: Vec<String>,
    #[serde(default)]
    pub pool_counts: PoolCounts,
    #[serde(default)]
    pub sha256_receipts: BTreeMap<String, String>,
}
