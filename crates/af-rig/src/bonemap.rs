//! Bone-map preset loading, validation, and target skeleton construction.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

use af_core::error::{AfError, AfResult};
use af_core::ir::{AfBone, AfSkeleton, RigProfile, TargetGame, MAX_COD_BONES, MAX_COD_WEIGHTS_PER_VERTEX};
use af_core::math::{Mat3, Vec3};

fn deserialize_target_game<'de, D>(deserializer: D) -> Result<TargetGame, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "t4" | "waw" => Ok(TargetGame::T4),
        "t5" | "bo1" => Ok(TargetGame::T5),
        other => Err(serde::de::Error::custom(format!(
            "unsupported target_game '{other}', expected 'T4' or 'T5'"
        ))),
    }
}

fn default_max_bones() -> usize {
    MAX_COD_BONES
}

fn default_max_weights() -> usize {
    MAX_COD_WEIGHTS_PER_VERTEX
}

fn default_fallback_root() -> String {
    String::from("j_mainroot")
}

fn default_schema_version() -> u32 {
    1
}

/// World-space axis-angle rotation delta applied during FK LBS rest-pose alignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FkDeltaSpec {
    pub axis: [f32; 3],
    pub angle_deg: f32,
}

impl FkDeltaSpec {
    /// Convert to `(Vec3, f32)` axis-angle representation in degrees.
    pub fn to_axis_angle(&self) -> (Vec3, f32) {
        (Vec3::from_array(self.axis), self.angle_deg)
    }

    pub fn validate(&self, bone_name: &str) -> AfResult<()> {
        let axis = Vec3::from_array(self.axis);
        if !axis.is_finite() || !self.angle_deg.is_finite() {
            return Err(AfError::validation(format!(
                "FK delta for bone '{bone_name}' contains non-finite axis or angle"
            )));
        }
        if axis.length_sq() < 1e-12 && self.angle_deg.abs() > 1e-6 {
            return Err(AfError::validation(format!(
                "FK delta for bone '{bone_name}' has zero-length rotation axis"
            )));
        }
        Ok(())
    }
}

/// Optional default and named FK LBS delta presets embedded in a bonemap JSON.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DefaultFkDeltas {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub bones: HashMap<String, FkDeltaSpec>,
    #[serde(default)]
    pub presets: HashMap<String, HashMap<String, FkDeltaSpec>>,
}

/// Target skeleton bone definition stored in `presets/bonemaps/*.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetBoneDef {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
    pub position: [f32; 3],
    pub rotation: [[f32; 3]; 3],
}

impl TargetBoneDef {
    pub fn global_pos(&self) -> Vec3 {
        Vec3::from_array(self.position)
    }

    /// Basis axes `[ax, ay, az]` converted to a proper orthonormal column-vector `Mat3`.
    pub fn global_rot(&self) -> Mat3 {
        Mat3::from_axes(
            Vec3::from_array(self.rotation[0]),
            Vec3::from_array(self.rotation[1]),
            Vec3::from_array(self.rotation[2]),
        )
        .orthonormalize()
    }
}

/// Analytical BO1 viewhands IK constants stored in `t9_to_t5_viewmodel.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewmodelIkConstants {
    pub bo1_torso_rest: [f32; 3],
    pub upper_arm_len: f32,
    pub fore_arm_len: f32,
    pub upper_arm_vec_le: [f32; 3],
    pub fore_arm_vec_le: [f32; 3],
    pub upper_arm_vec_ri: [f32; 3],
    pub fore_arm_vec_ri: [f32; 3],
    pub sh_anchor_le: [f32; 3],
    pub sh_anchor_ri: [f32; 3],
    pub max_sh_x_le: f32,
    pub max_sh_x_ri: f32,
    pub elbow_pole_le: [f32; 3],
    pub elbow_pole_ri: [f32; 3],
    pub max_reach_margin: f32,
    pub min_reach_margin: f32,
    pub rx180_parity: [[f32; 3]; 3],
}

impl ViewmodelIkConstants {
    pub fn validate(&self) -> AfResult<()> {
        let vecs = [
            self.bo1_torso_rest,
            self.upper_arm_vec_le,
            self.fore_arm_vec_le,
            self.upper_arm_vec_ri,
            self.fore_arm_vec_ri,
            self.sh_anchor_le,
            self.sh_anchor_ri,
            self.elbow_pole_le,
            self.elbow_pole_ri,
        ];
        if vecs.iter().any(|v| !Vec3::from_array(*v).is_finite()) {
            return Err(AfError::validation(
                "viewmodel IK constants contain non-finite vector values",
            ));
        }
        let scalars = [
            self.upper_arm_len,
            self.fore_arm_len,
            self.max_sh_x_le,
            self.max_sh_x_ri,
            self.max_reach_margin,
            self.min_reach_margin,
        ];
        if scalars.iter().any(|s| !s.is_finite()) {
            return Err(AfError::validation(
                "viewmodel IK constants contain non-finite scalar values",
            ));
        }
        if self.upper_arm_len <= 0.0 || self.fore_arm_len <= 0.0 {
            return Err(AfError::validation(
                "viewmodel IK arm segment lengths must be positive",
            ));
        }
        Ok(())
    }
}

/// Off-camera X-coordinate swap stripping thresholds for articulated weapons.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OffcameraXBounds {
    pub min_x: f32,
    pub max_x: f32,
    pub vertex_min_x: f32,
    #[serde(default)]
    pub exempt_bones: Vec<String>,
}

/// Complete viewmodel and viewhands IK preset (`presets/bonemaps/t9_to_t5_viewmodel.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewmodelIkPreset {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source_rig: String,
    #[serde(default, deserialize_with = "deserialize_target_game")]
    pub target_game: TargetGame,
    #[serde(default)]
    pub rig_profile: RigProfile,
    #[serde(default)]
    pub target_viewhands: String,
    #[serde(default = "default_max_bones")]
    pub max_bones: usize,
    #[serde(default)]
    pub recommended_weapon_max_bones: Option<usize>,
    #[serde(default = "default_fallback_root")]
    pub fallback_root: String,
    pub ik_constants: ViewmodelIkConstants,
    #[serde(default)]
    pub sleeve_bones_le: Vec<String>,
    #[serde(default)]
    pub sleeve_bones_ri: Vec<String>,
    #[serde(default)]
    pub protected_weapon_bones: Vec<String>,
    #[serde(default)]
    pub offcamera_swap_bones: Vec<String>,
    #[serde(default)]
    pub keep_hideable_sights: Vec<String>,
    #[serde(default)]
    pub offcamera_x_bounds: Option<OffcameraXBounds>,
    #[serde(default)]
    pub weapon_root_aliases: HashMap<String, String>,
    #[serde(default)]
    pub bo1_hand_parents: HashMap<String, String>,
    #[serde(default)]
    pub finger_aliases: HashMap<String, String>,
}

impl ViewmodelIkPreset {
    pub fn load_from_file(path: &Path) -> AfResult<Self> {
        let raw = fs::read_to_string(path)?;
        Self::from_json_str(&raw)
    }

    pub fn from_json_str(json: &str) -> AfResult<Self> {
        let preset: Self = serde_json::from_str(json)?;
        preset.validate()?;
        Ok(preset)
    }

    pub fn validate(&self) -> AfResult<()> {
        if self.schema_version == 0 {
            return Err(AfError::validation(
                "viewmodel IK preset schema_version must be >= 1",
            ));
        }
        if self.id.trim().is_empty() {
            return Err(AfError::validation("viewmodel IK preset id cannot be empty"));
        }
        if self.max_bones == 0 || self.max_bones > MAX_COD_BONES {
            return Err(AfError::BoneLimitExceeded {
                asset: self.id.clone(),
                count: self.max_bones,
                limit: MAX_COD_BONES,
            });
        }
        self.ik_constants.validate()?;
        Ok(())
    }
}

/// Unified bone-map preset loaded from `presets/bonemaps/*.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoneMapPreset {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source_rig: String,
    #[serde(default, deserialize_with = "deserialize_target_game")]
    pub target_game: TargetGame,
    #[serde(default)]
    pub rig_profile: RigProfile,
    #[serde(default = "default_max_bones")]
    pub max_bones: usize,
    #[serde(default = "default_max_weights")]
    pub max_weights_per_vertex: usize,
    #[serde(default = "default_fallback_root")]
    pub fallback_root: String,
    #[serde(default)]
    pub target_skeleton_preset: Option<String>,
    #[serde(default)]
    pub protected_bones: Vec<String>,
    #[serde(default)]
    pub aliases: HashMap<String, String>,
    #[serde(default)]
    pub collapse_prefixes: Vec<String>,
    #[serde(default)]
    pub default_fk_deltas: DefaultFkDeltas,
    #[serde(default)]
    pub target_skeleton: Vec<TargetBoneDef>,
    // Optional viewmodel preset fields so viewmodel JSON files also parse cleanly as BoneMapPreset.
    #[serde(default)]
    pub ik_constants: Option<ViewmodelIkConstants>,
    #[serde(default)]
    pub protected_weapon_bones: Vec<String>,
    #[serde(default)]
    pub offcamera_swap_bones: Vec<String>,
    #[serde(default)]
    pub keep_hideable_sights: Vec<String>,
    #[serde(default)]
    pub offcamera_x_bounds: Option<OffcameraXBounds>,
    #[serde(default)]
    pub weapon_root_aliases: HashMap<String, String>,
    #[serde(default)]
    pub bo1_hand_parents: HashMap<String, String>,
    #[serde(default)]
    pub finger_aliases: HashMap<String, String>,
}

impl Default for BoneMapPreset {
    fn default() -> Self {
        Self {
            schema_version: 1,
            id: String::from("default"),
            description: String::new(),
            source_rig: String::new(),
            target_game: TargetGame::T5,
            rig_profile: RigProfile::Humanoid,
            max_bones: MAX_COD_BONES,
            max_weights_per_vertex: MAX_COD_WEIGHTS_PER_VERTEX,
            fallback_root: String::from("j_mainroot"),
            target_skeleton_preset: None,
            protected_bones: Vec::new(),
            aliases: HashMap::new(),
            collapse_prefixes: Vec::new(),
            default_fk_deltas: DefaultFkDeltas::default(),
            target_skeleton: Vec::new(),
            ik_constants: None,
            protected_weapon_bones: Vec::new(),
            offcamera_swap_bones: Vec::new(),
            keep_hideable_sights: Vec::new(),
            offcamera_x_bounds: None,
            weapon_root_aliases: HashMap::new(),
            bo1_hand_parents: HashMap::new(),
            finger_aliases: HashMap::new(),
        }
    }
}

impl BoneMapPreset {
    /// Load and validate a bonemap preset JSON file.
    /// If `target_skeleton` is empty and `target_skeleton_preset` is specified,
    /// attempts to hydrate `target_skeleton` from the sibling `<id>.json` file.
    pub fn load_from_file(path: &Path) -> AfResult<Self> {
        let raw = fs::read_to_string(path)?;
        let mut preset: Self = serde_json::from_str(&raw)?;
        if preset.target_skeleton.is_empty() {
            if let Some(ref ref_id) = preset.target_skeleton_preset {
                if let Some(parent_dir) = path.parent() {
                    let sibling = parent_dir.join(format!("{ref_id}.json"));
                    if sibling.is_file() {
                        let sib_raw = fs::read_to_string(&sibling)?;
                        let sib: Self = serde_json::from_str(&sib_raw)?;
                        preset.target_skeleton = sib.target_skeleton;
                    }
                }
            }
        }
        preset.validate()?;
        Ok(preset)
    }

    /// Parse and validate a bonemap preset directly from a JSON string.
    pub fn from_json_str(json: &str) -> AfResult<Self> {
        let preset: Self = serde_json::from_str(json)?;
        preset.validate()?;
        Ok(preset)
    }

    /// Validate preset invariants, bone caps, FK deltas, and embedded target skeleton.
    pub fn validate(&self) -> AfResult<()> {
        if self.schema_version == 0 {
            return Err(AfError::validation("bonemap schema_version must be >= 1"));
        }
        if self.id.trim().is_empty() {
            return Err(AfError::validation("bonemap preset id cannot be empty"));
        }
        if self.max_bones == 0 || self.max_bones > MAX_COD_BONES {
            return Err(AfError::BoneLimitExceeded {
                asset: self.id.clone(),
                count: self.max_bones,
                limit: MAX_COD_BONES,
            });
        }
        if self.max_weights_per_vertex == 0
            || self.max_weights_per_vertex > MAX_COD_WEIGHTS_PER_VERTEX
        {
            return Err(AfError::validation(format!(
                "bonemap '{}' max_weights_per_vertex={} must be in 1..={}",
                self.id, self.max_weights_per_vertex, MAX_COD_WEIGHTS_PER_VERTEX
            )));
        }
        if self.protected_bones.len() > MAX_COD_BONES {
            return Err(AfError::BoneLimitExceeded {
                asset: self.id.clone(),
                count: self.protected_bones.len(),
                limit: MAX_COD_BONES,
            });
        }
        if self.target_skeleton.len() > MAX_COD_BONES {
            return Err(AfError::BoneLimitExceeded {
                asset: self.id.clone(),
                count: self.target_skeleton.len(),
                limit: MAX_COD_BONES,
            });
        }
        for (bn, spec) in &self.default_fk_deltas.bones {
            spec.validate(bn)?;
        }
        for (pname, pmap) in &self.default_fk_deltas.presets {
            for (bn, spec) in pmap {
                spec.validate(&format!("{pname}:{bn}"))?;
            }
        }
        if let Some(ref ik) = self.ik_constants {
            ik.validate()?;
        }
        if !self.target_skeleton.is_empty() {
            let _ = self.build_target_skeleton()?;
        }
        Ok(())
    }

    /// Convert the preset's embedded `target_skeleton` definitions into a validated `AfSkeleton`.
    pub fn build_target_skeleton(&self) -> AfResult<AfSkeleton> {
        if self.target_skeleton.is_empty() {
            return Err(AfError::validation(format!(
                "bonemap preset '{}' does not define a target_skeleton",
                self.id
            )));
        }
        if self.target_skeleton.len() > MAX_COD_BONES {
            return Err(AfError::BoneLimitExceeded {
                asset: self.id.clone(),
                count: self.target_skeleton.len(),
                limit: MAX_COD_BONES,
            });
        }

        let mut name_to_idx: HashMap<String, usize> =
            HashMap::with_capacity(self.target_skeleton.len());
        for (i, def) in self.target_skeleton.iter().enumerate() {
            let lower = def.name.trim().to_ascii_lowercase();
            if lower.is_empty() {
                return Err(AfError::validation(format!(
                    "target_skeleton bone at index {i} has an empty name"
                )));
            }
            if name_to_idx.insert(lower, i).is_some() {
                return Err(AfError::validation(format!(
                    "duplicate bone '{}' in target_skeleton of '{}'",
                    def.name, self.id
                )));
            }
        }

        let mut bones = Vec::with_capacity(self.target_skeleton.len());
        for (i, def) in self.target_skeleton.iter().enumerate() {
            let parent_idx = match def.parent.as_deref() {
                None => -1,
                Some(p) if p.trim().is_empty() => -1,
                Some(p) => {
                    let plower = p.trim().to_ascii_lowercase();
                    match name_to_idx.get(&plower) {
                        Some(&pi) => pi as i32,
                        None => {
                            return Err(AfError::validation(format!(
                                "target_skeleton bone '{}' (index {i}) references unknown parent '{p}'",
                                def.name
                            )));
                        }
                    }
                }
            };
            let pos = def.global_pos();
            if !pos.is_finite() {
                return Err(AfError::validation(format!(
                    "target_skeleton bone '{}' has non-finite position",
                    def.name
                )));
            }
            for row in &def.rotation {
                if !Vec3::from_array(*row).is_finite() {
                    return Err(AfError::validation(format!(
                        "target_skeleton bone '{}' has non-finite rotation",
                        def.name
                    )));
                }
            }
            bones.push(AfBone {
                name: def.name.clone(),
                parent: parent_idx,
                global_pos: pos,
                global_rot: def.global_rot(),
                scale: Vec3::ONE,
            });
        }

        let skel = AfSkeleton::new(bones);
        skel.validate_hierarchy()?;
        Ok(skel)
    }

    /// Build a lowercase alias map combining `aliases`, `weapon_root_aliases`, and `finger_aliases`.
    pub fn lowercase_alias_map(&self) -> HashMap<String, String> {
        let mut out = HashMap::with_capacity(
            self.aliases.len() + self.weapon_root_aliases.len() + self.finger_aliases.len(),
        );
        for (k, v) in &self.aliases {
            out.insert(k.to_ascii_lowercase(), v.to_ascii_lowercase());
        }
        for (k, v) in &self.weapon_root_aliases {
            out.entry(k.to_ascii_lowercase())
                .or_insert_with(|| v.to_ascii_lowercase());
        }
        for (k, v) in &self.finger_aliases {
            out.entry(k.to_ascii_lowercase())
                .or_insert_with(|| v.to_ascii_lowercase());
        }
        out
    }

    /// Resolve a bone name through the alias table (case-insensitive), returning lowercase target name.
    pub fn resolve_alias(&self, bone_name: &str) -> Option<String> {
        let needle = bone_name.to_ascii_lowercase();
        for (k, v) in &self.aliases {
            if k.eq_ignore_ascii_case(&needle) {
                return Some(v.to_ascii_lowercase());
            }
        }
        for (k, v) in &self.weapon_root_aliases {
            if k.eq_ignore_ascii_case(&needle) {
                return Some(v.to_ascii_lowercase());
            }
        }
        for (k, v) in &self.finger_aliases {
            if k.eq_ignore_ascii_case(&needle) {
                return Some(v.to_ascii_lowercase());
            }
        }
        None
    }

    /// Lowercase set of all protected and target-skeleton bone names.
    pub fn protected_bone_set(&self) -> HashSet<String> {
        let mut set = HashSet::with_capacity(
            self.protected_bones.len()
                + self.protected_weapon_bones.len()
                + self.target_skeleton.len()
                + 1,
        );
        for b in &self.protected_bones {
            set.insert(b.to_ascii_lowercase());
        }
        for b in &self.protected_weapon_bones {
            set.insert(b.to_ascii_lowercase());
        }
        for b in &self.target_skeleton {
            set.insert(b.name.to_ascii_lowercase());
        }
        if !self.fallback_root.trim().is_empty() {
            set.insert(self.fallback_root.to_ascii_lowercase());
        }
        set
    }

    /// Returns true if `bone_name` starts with any configured collapse prefix (case-insensitive).
    pub fn matches_collapse_prefix(&self, bone_name: &str) -> bool {
        let lower = bone_name.to_ascii_lowercase();
        self.collapse_prefixes
            .iter()
            .any(|p| lower.starts_with(&p.to_ascii_lowercase()))
    }

    /// Collect FK world-rotation deltas (default `bones` merged with optional named preset).
    pub fn fk_deltas_map(&self, preset_name: Option<&str>) -> HashMap<String, (Vec3, f32)> {
        let mut out = HashMap::new();
        for (bn, spec) in &self.default_fk_deltas.bones {
            out.insert(bn.to_ascii_lowercase(), spec.to_axis_angle());
        }
        if let Some(name) = preset_name {
            if let Some(pmap) = self.default_fk_deltas.presets.get(name) {
                for (bn, spec) in pmap {
                    out.insert(bn.to_ascii_lowercase(), spec.to_axis_angle());
                }
            }
        }
        out
    }
}
