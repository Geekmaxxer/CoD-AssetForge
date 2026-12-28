//! Analytical wrist-locked BO1 `viewhands_usmc` 2-bone IK solver and viewmodel XAnim retargeter.
//!
//! Verified against `BO1-CW-Overhaul` constants:
//! - Wrist lands millimeter-exact at target `wr_p` (`|fk_wr - wr_p| < 1e-4` in).
//! - Shoulders stay behind camera (`X <= -3.0` left, `X <= -5.5` right) so open sleeve rims never clip.
//! - Local-X 180-degree parity (`RX180 = diag(1, -1, -1)`) applied to shoulders, elbows, wrists,
//!   wristtwist, and thumbs (NOT index/mid/ring/pinky).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use af_core::error::{AfError, AfResult};
use af_core::ir::{AfAnim, AfAnimBoneTrack, AfAnimType, AfNotetrack};
use af_core::math::{Mat3, Quat, Vec3, RX180 as CORE_RX180};

/// Exact retail BO1 `viewhands_usmc` `tag_torso` rest offset from `tag_view` (CoD inches).
pub const BO1_TORSO_REST: Vec3 = Vec3::new(-4.6318, 0.0, -1.3770);
/// Exact retail BO1 `viewhands_usmc` upper-arm length (`j_shoulder` -> `j_elbow`) in inches.
pub const BO1_UPPER_ARM_LEN: f32 = 12.0939;
/// Exact retail BO1 `viewhands_usmc` forearm length (`j_elbow` -> `j_wrist`) in inches.
pub const BO1_FORE_ARM_LEN: f32 = 11.5711;
/// Left upper-arm local bone vector (`+X` along left arm).
pub const BO1_UPPER_ARM_LE: Vec3 = Vec3::new(12.0939, 0.0, 0.0);
/// Left forearm local bone vector (`+X` along left forearm).
pub const BO1_FORE_ARM_LE: Vec3 = Vec3::new(11.5711, 0.0, 0.0);
/// Right upper-arm local bone vector (`-X` along right arm).
pub const BO1_UPPER_ARM_RI: Vec3 = Vec3::new(-12.0939, 0.0, 0.0);
/// Right forearm local bone vector (`-X` along right forearm).
pub const BO1_FORE_ARM_RI: Vec3 = Vec3::new(-11.5711, 0.0, 0.0);
/// Behind-camera left shoulder anchor matching retail `viewmodel_commando_idle`.
pub const BO1_SH_ANCHOR_LE: Vec3 = Vec3::new(-4.0, 8.4, -2.5);
/// Behind-camera right shoulder anchor matching retail `viewmodel_commando_idle`.
pub const BO1_SH_ANCHOR_RI: Vec3 = Vec3::new(-11.0, -7.2, -5.2);
/// Maximum X coordinate permitted for left shoulder (strictly behind camera).
pub const MAX_SH_X_LE: f32 = -3.0;
/// Maximum X coordinate permitted for right shoulder (strictly behind camera).
pub const MAX_SH_X_RI: f32 = -5.5;
/// Preferred elbow pole vector for left arm (downward-outward below viewport).
pub const BO1_ELBOW_POLE_LE: Vec3 = Vec3::new(0.15, 0.55, -0.82);
/// Preferred elbow pole vector for right arm (downward-outward below viewport).
pub const BO1_ELBOW_POLE_RI: Vec3 = Vec3::new(0.15, -0.55, -0.82);
/// Local-X 180-degree rotation parity matrix `diag(1, -1, -1)` between BO1 and T9 viewhands.
pub const RX180: Mat3 = CORE_RX180;

pub const BO1_SLEEVE_BONES_LE: &[&str] = &[
    "j_sleave_reshape_bottom_le_1",
    "j_sleave_reshape_bottom_le_2",
    "j_sleave_reshape_top_le_1",
    "j_sleave_reshape_top_le_2",
    "j_sleave_reshape_top_le_3",
];

pub const BO1_SLEEVE_BONES_RI: &[&str] = &[
    "j_sleave_reshape_top_ri_1",
    "j_sleave_reshape_top_ri_2",
    "j_sleave_reshape_top_ri_3",
];

/// Built-in default BO1 `viewhands_usmc` local rest transforms `(local_pos_in, local_quat)` for
/// sleeve reshape, webbing, wristtwist, palm, and finger bones. Used automatically when
/// `ViewmodelRetargetOptions::bo1_viewhands_rest` is empty so fingers, palms, and sleeves never
/// collapse to origin or twist on retail `BlackOps.exe`.
pub fn default_bo1_viewhands_rest() -> HashMap<String, (Vec3, Quat)> {
    const ENTRIES: &[(&str, [f32; 3], [f32; 4])] = &[
        ("j_sleave_reshape_bottom_le_1", [9.90226, -1.05613, -0.89676], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_bottom_le_2", [9.51956, -1.25558, 0.73033], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_top_le_1", [10.4272, 1.48325, -0.78632], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_top_le_2", [10.32763, 1.69910, 0.53844], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_top_le_3", [9.94355, 0.73963, 1.14474], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_top_ri_1", [-10.42722, -1.48322, 0.78632], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_top_ri_2", [-10.32766, -1.69908, -0.53844], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_sleave_reshape_top_ri_3", [-9.94359, -0.73960, -1.14476], [-0.712181, 0.003082, -0.001129, 0.701988]),
        ("j_wristtwist_le", [8.50543, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
        ("j_wristtwist_ri", [-8.50544, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
        ("j_webbing_le", [3.08270, 1.58779, 0.53600], [-0.672479, -0.036134, -0.168066, 0.719875]),
        ("j_webbing_ri", [4.16204, -0.84562, 0.53601], [-0.672479, -0.036134, -0.168066, 0.719875]),
        ("j_ringpalm_le", [1.06614, -0.40618, 0.06247], [0.714779, -0.114567, -0.105106, 0.681849]),
        ("j_ringpalm_ri", [-1.06616, 0.40620, -0.06244], [0.714779, -0.114567, -0.105106, 0.681849]),
        ("j_pinkypalm_le", [0.84620, -1.07075, 0.20211], [0.689936, -0.231973, -0.190345, 0.658746]),
        ("j_pinkypalm_ri", [-0.84621, 1.07081, -0.20208], [0.689936, -0.231973, -0.190345, 0.658746]),
        ("j_thumb_le_0", [0.44984, 0.96504, 0.41061], [-0.110783, -0.290598, 0.282053, 0.907593]),
        ("j_thumb_ri_0", [-0.44984, -0.96503, -0.41059], [-0.110783, -0.290598, 0.282053, 0.907593]),
        ("j_thumb_le_1", [2.15794, 0.09978, 0.05563], [0.096407, 0.094240, -0.322089, 0.937061]),
        ("j_thumb_ri_1", [-2.15800, -0.09984, -0.05563], [0.096407, 0.094240, -0.322089, 0.937061]),
        ("j_thumb_le_2", [1.61436, -0.05966, 0.11199], [-0.014984, -0.070436, -0.239263, 0.968281]),
        ("j_thumb_ri_2", [-1.61434, 0.05966, -0.11200], [-0.014984, -0.070436, -0.239263, 0.968281]),
        ("j_index_le_0", [3.89654, 0.75422, -0.37164], [0.684502, -0.191748, 0.258218, 0.654227]),
        ("j_index_ri_0", [-3.89663, -0.75424, 0.37164], [0.684502, -0.191748, 0.258218, 0.654227]),
        ("j_index_le_1", [1.76066, -0.00001, -0.00002], [0.025788, -0.008362, 0.226847, 0.973553]),
        ("j_index_ri_1", [-1.76071, -0.00001, 0.00001], [0.025789, -0.008362, 0.226847, 0.973553]),
        ("j_index_le_2", [1.21572, 0.0, -0.06080], [-0.004974, 0.036012, 0.144963, 0.988769]),
        ("j_index_ri_2", [-1.21577, -0.00002, 0.06078], [-0.004975, 0.036012, 0.144963, 0.988769]),
        ("j_mid_le_0", [3.78990, -0.33063, -0.19226], [0.668196, -0.238988, 0.206852, 0.673506]),
        ("j_mid_ri_0", [-3.78997, 0.33066, 0.19226], [0.668196, -0.238988, 0.206852, 0.673506]),
        ("j_mid_le_1", [1.95355, 0.0, 0.00001], [-0.016144, -0.014130, 0.424879, 0.904996]),
        ("j_mid_ri_1", [-1.95352, 0.0, 0.00001], [-0.016144, -0.014130, 0.424879, 0.904996]),
        ("j_mid_le_2", [1.46062, 0.0, 0.00001], [-0.028932, -0.005127, 0.289379, 0.956764]),
        ("j_mid_ri_2", [-1.46062, 0.00004, -0.00004], [-0.028932, -0.005127, 0.289379, 0.956764]),
        ("j_ring_le_0", [2.59536, -0.02205, 0.14854], [-0.026582, -0.006836, 0.249217, 0.968059]),
        ("j_ring_ri_0", [-2.59550, 0.02208, -0.14854], [-0.026582, -0.006836, 0.249217, 0.968059]),
        ("j_ring_le_1", [1.70251, 0.00002, -0.00004], [0.010163, 0.009552, 0.487835, 0.872824]),
        ("j_ring_ri_1", [-1.70267, 0.00003, 0.00005], [0.010163, 0.009552, 0.487835, 0.872824]),
        ("j_ring_le_2", [1.38598, 0.0, -0.00005], [-0.000763, -0.003052, 0.310893, 0.950440]),
        ("j_ring_ri_2", [-1.38597, 0.0, 0.00004], [-0.000763, -0.003052, 0.310893, 0.950440]),
        ("j_pinky_le_0", [2.24685, 0.12264, -0.14565], [-0.004273, 0.111789, 0.186620, 0.976042]),
        ("j_pinky_ri_0", [-2.24695, -0.12261, 0.14566], [-0.004273, 0.111789, 0.186620, 0.976042]),
        ("j_pinky_le_1", [1.41579, 0.00001, -0.00001], [0.022675, 0.016419, 0.472550, 0.880859]),
        ("j_pinky_ri_1", [-1.41584, 0.00002, 0.00004], [0.022675, 0.016419, 0.472550, 0.880859]),
        ("j_pinky_le_2", [0.88665, 0.0, -0.00002], [-0.032898, 0.007202, 0.342901, 0.938768]),
        ("j_pinky_ri_2", [-0.88667, -0.00002, 0.00002], [-0.032898, 0.007202, 0.342901, 0.938768]),
    ];
    let mut map = HashMap::with_capacity(ENTRIES.len());
    for &(name, t, q) in ENTRIES {
        map.insert(
            name.to_string(),
            (Vec3::from_array(t), Quat::new(q[0], q[1], q[2], q[3]).normalize()),
        );
    }
    map
}

/// Arm side selector for viewhands IK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArmSide {
    Left,
    Right,
}

impl ArmSide {
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Left => "le",
            Self::Right => "ri",
        }
    }

    pub const fn upper_arm_vec(self) -> Vec3 {
        match self {
            Self::Left => BO1_UPPER_ARM_LE,
            Self::Right => BO1_UPPER_ARM_RI,
        }
    }

    pub const fn fore_arm_vec(self) -> Vec3 {
        match self {
            Self::Left => BO1_FORE_ARM_LE,
            Self::Right => BO1_FORE_ARM_RI,
        }
    }
}

/// Viewmodel animation retargeting mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewmodelAnimMode {
    #[default]
    Standard,
    Ads,
    DwRight,
    DwLeft,
}

/// Exact analytical BO1 arm IK solution for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ArmIkSolution {
    /// Exact shoulder position in torso-local space (`sh_exact`).
    pub shoulder_pos: Vec3,
    /// Orthonormal BO1 shoulder world/torso-local rotation matrix.
    pub shoulder_rot: Mat3,
    /// Resulting elbow position (`shoulder_pos + shoulder_rot * v_up`).
    pub elbow_pos: Vec3,
    /// Orthonormal BO1 elbow world/torso-local rotation matrix.
    pub elbow_rot: Mat3,
    /// Elbow rotation local to shoulder (`shoulder_rot^T * elbow_rot`).
    pub elbow_local_rot: Mat3,
    /// Wrist world/torso-local rotation in BO1 frame (`wr_cw * RX180`).
    pub wrist_rot: Mat3,
    /// Wrist rotation local to elbow (`elbow_rot^T * wrist_rot`).
    pub wrist_local_rot: Mat3,
    /// Pure local-X forearm twist quaternion `(qx, 0, 0, qw)` for `j_wristtwist_<side>`.
    pub wrist_twist_quat: Quat,
    /// Forward-kinematics reconstructed wrist position (`sh_exact + sh_rot*v_up + el_rot*v_fo`).
    pub fk_wrist_pos: Vec3,
    /// Euclidean wrist lock error `|fk_wrist_pos - wr_p|` in CoD inches.
    pub wrist_error: f32,
}

/// One frame of source world-space (or `tag_view`-space) viewhands & weapon bone transforms.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ViewhandsWorldFrame {
    pub bones: HashMap<String, (Vec3, Mat3)>,
}

/// Optional tuning parameters for `retarget_viewmodel_anim_with_options`.
#[derive(Debug, Clone, Default)]
pub struct ViewmodelRetargetOptions {
    pub name: String,
    pub weapon_bone_parents: HashMap<String, String>,
    pub bo1_viewhands_rest: HashMap<String, (Vec3, Quat)>,
    pub weapon_root_offset: Vec3,
    pub view_pose_shift: Vec3,
    pub left_hand_offset: Vec3,
    pub max_frames: usize,
}

#[inline]
fn v3_sub_f64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v3_dot_f64(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v3_cross_f64(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn v3_norm_f64(a: [f64; 3]) -> f64 {
    v3_dot_f64(a, a).sqrt()
}

#[inline]
fn v3_unit_f64(a: [f64; 3], fallback: [f64; 3]) -> [f64; 3] {
    let n = v3_norm_f64(a);
    if n < 1e-8 || !n.is_finite() {
        fallback
    } else {
        [a[0] / n, a[1] / n, a[2] / n]
    }
}

fn build_arm_frame_f64(bone_dir: [f64; 3], ref_m: &Mat3, sign: f64) -> Mat3 {
    let ax = v3_unit_f64(
        [bone_dir[0] * sign, bone_dir[1] * sign, bone_dir[2] * sign],
        [sign, 0.0, 0.0],
    );
    let ref_z = [
        ref_m.cols[2].x as f64,
        ref_m.cols[2].y as f64,
        ref_m.cols[2].z as f64,
    ];
    let dot_z = v3_dot_f64(ref_z, ax);
    let az_raw = [
        ref_z[0] - dot_z * ax[0],
        ref_z[1] - dot_z * ax[1],
        ref_z[2] - dot_z * ax[2],
    ];
    let (ay, az) = if v3_norm_f64(az_raw) < 1e-4 {
        let ref_y = [
            ref_m.cols[1].x as f64,
            ref_m.cols[1].y as f64,
            ref_m.cols[1].z as f64,
        ];
        let dot_y = v3_dot_f64(ref_y, ax);
        let ay = v3_unit_f64(
            [
                ref_y[0] - dot_y * ax[0],
                ref_y[1] - dot_y * ax[1],
                ref_y[2] - dot_y * ax[2],
            ],
            [0.0, 1.0, 0.0],
        );
        let az = v3_unit_f64(v3_cross_f64(ax, ay), [0.0, 0.0, 1.0]);
        (ay, az)
    } else {
        let az = v3_unit_f64(az_raw, [0.0, 0.0, 1.0]);
        let ay = v3_unit_f64(v3_cross_f64(az, ax), [0.0, 1.0, 0.0]);
        (ay, az)
    };
    Mat3::from_axes(
        Vec3::new(ax[0] as f32, ax[1] as f32, ax[2] as f32),
        Vec3::new(ay[0] as f32, ay[1] as f32, ay[2] as f32),
        Vec3::new(az[0] as f32, az[1] as f32, az[2] as f32),
    )
    .orthonormalize()
}

/// Extract pure local-X rotation angle (radians) from a 3x3 rotation matrix.
/// Matches `atan2(m[2][1] - m[1][2], m[1][1] + m[2][2])` in `cw_xanim_io.py`.
#[inline]
fn extract_local_x_roll_rad(m: &Mat3) -> f64 {
    let sin_part = (m.cols[1].z - m.cols[2].y) as f64;
    let cos_part = (m.cols[1].y + m.cols[2].z) as f64;
    sin_part.atan2(cos_part)
}

/// Analytical 2-bone IK from retail behind-camera BO1 shoulder anchor to exact wrist `wr_p`.
///
/// Guarantees:
/// 1. Wrist lands millimeter-exact at `wr_p` (`|fk_wr - wr_p| < 1e-4` in).
/// 2. Shoulder stays strictly behind camera (`X <= -3.0` left, `X <= -5.5` right) during reach solving.
/// 3. Elbow sweeps downward-outward along `BO1_ELBOW_POLE_*`.
/// 4. Applies `RX180` parity for arms, wrists, and wristtwist and solves pure X-axis wristtwist roll.
pub fn solve_bo1_arm_ik(
    side: ArmSide,
    wr_p: Vec3,
    sh_cw: Mat3,
    el_cw: Mat3,
    wr_cw: Mat3,
    wt_cw: Option<Mat3>,
) -> ArmIkSolution {
    let wr_safe = if wr_p.is_finite() { wr_p } else { Vec3::ZERO };
    let sh_cw_bo1 = sh_cw.mul_mat3(&RX180).orthonormalize();
    let el_cw_bo1 = el_cw.mul_mat3(&RX180).orthonormalize();
    let wr_bo1 = wr_cw.mul_mat3(&RX180).orthonormalize();

    let l1 = BO1_UPPER_ARM_LEN as f64;
    let l2 = BO1_FORE_ARM_LEN as f64;
    let max_reach = l1 + l2 - 0.55;
    let min_reach = (l1 - l2).abs() + 2.0;

    let (anchor, pole, max_sh_x, sgn) = match side {
        ArmSide::Left => (
            [
                BO1_SH_ANCHOR_LE.x as f64,
                BO1_SH_ANCHOR_LE.y as f64,
                BO1_SH_ANCHOR_LE.z as f64,
            ],
            [
                BO1_ELBOW_POLE_LE.x as f64,
                BO1_ELBOW_POLE_LE.y as f64,
                BO1_ELBOW_POLE_LE.z as f64,
            ],
            MAX_SH_X_LE as f64,
            1.0_f64,
        ),
        ArmSide::Right => (
            [
                BO1_SH_ANCHOR_RI.x as f64,
                BO1_SH_ANCHOR_RI.y as f64,
                BO1_SH_ANCHOR_RI.z as f64,
            ],
            [
                BO1_ELBOW_POLE_RI.x as f64,
                BO1_ELBOW_POLE_RI.y as f64,
                BO1_ELBOW_POLE_RI.z as f64,
            ],
            MAX_SH_X_RI as f64,
            -1.0_f64,
        ),
    };

    let wr = [wr_safe.x as f64, wr_safe.y as f64, wr_safe.z as f64];
    let mut sh_p = anchor;
    let diff = v3_sub_f64(wr, sh_p);
    let dist = v3_norm_f64(diff);

    if dist > max_reach {
        let u = v3_unit_f64(diff, [1.0, 0.0, 0.0]);
        let shift = dist - max_reach;
        sh_p[0] += u[0] * shift;
        sh_p[1] += u[1] * shift;
        sh_p[2] += u[2] * shift;
        if sh_p[0] > max_sh_x {
            sh_p[0] = max_sh_x;
            let dx = wr[0] - sh_p[0];
            let rem_sq = (max_reach * max_reach - dx * dx).max(0.25);
            let dy = wr[1] - sh_p[1];
            let dz = wr[2] - sh_p[2];
            let yz_d = (dy * dy + dz * dz).sqrt();
            let max_yz = rem_sq.sqrt();
            if yz_d > max_yz && yz_d > 1e-6 {
                let sc = max_yz / yz_d;
                sh_p[1] = wr[1] - dy * sc;
                sh_p[2] = wr[2] - dz * sc;
            }
        }
    } else if dist < min_reach {
        sh_p[0] = max_sh_x.min(sh_p[0] - (min_reach - dist));
    }

    let d_vec = v3_sub_f64(wr, sh_p);
    let d = v3_norm_f64(d_vec).clamp(1e-4, l1 + l2 - 0.05);
    let u_dir = v3_unit_f64(d_vec, [1.0, 0.0, 0.0]);

    // Law of cosines for elbow placement in the plane spanned by u_dir and projected pole.
    let cos_a = ((l1 * l1 + d * d - l2 * l2) / (2.0 * l1 * d)).clamp(-1.0, 1.0);
    let sin_a = (1.0 - cos_a * cos_a).max(0.0).sqrt();

    let pd = v3_dot_f64(pole, u_dir);
    let mut p_orth = [
        pole[0] - pd * u_dir[0],
        pole[1] - pd * u_dir[1],
        pole[2] - pd * u_dir[2],
    ];
    if v3_norm_f64(p_orth) < 1e-4 {
        p_orth = v3_cross_f64(u_dir, [0.0, 1.0, 0.0]);
    }
    let p_dir = v3_unit_f64(p_orth, [0.0, 0.0, -1.0]);

    let el_t = [
        sh_p[0] + u_dir[0] * (l1 * cos_a) + p_dir[0] * (l1 * sin_a),
        sh_p[1] + u_dir[1] * (l1 * cos_a) + p_dir[1] * (l1 * sin_a),
        sh_p[2] + u_dir[2] * (l1 * cos_a) + p_dir[2] * (l1 * sin_a),
    ];

    let upper_dir = v3_unit_f64(v3_sub_f64(el_t, sh_p), [1.0, 0.0, 0.0]);
    let fore_dir = v3_unit_f64(v3_sub_f64(wr, el_t), [1.0, 0.0, 0.0]);
    let sh_bo1 = build_arm_frame_f64(upper_dir, &sh_cw_bo1, sgn);
    let el_bo1 = build_arm_frame_f64(fore_dir, &el_cw_bo1, sgn);

    // Floating-point exact wrist-lock back-solve:
    //   sh_exact + sh_bo1 * v_up + el_bo1 * v_fo == wr_p
    let v_up = side.upper_arm_vec();
    let v_fo = side.fore_arm_vec();
    let sh_exact = wr_safe - el_bo1.mul_vec3(v_fo) - sh_bo1.mul_vec3(v_up);
    let elbow_pos = sh_exact + sh_bo1.mul_vec3(v_up);
    let fk_wrist_pos = elbow_pos + el_bo1.mul_vec3(v_fo);
    let wrist_error = (fk_wrist_pos - wr_safe).length();

    let el_local_rot = sh_bo1.transpose().mul_mat3(&el_bo1).orthonormalize();
    let wr_local_rot = el_bo1.transpose().mul_mat3(&wr_bo1).orthonormalize();

    // Pure X-axis roll for j_wristtwist_<side> (child of j_elbow_<side>).
    let wr_x_ang = extract_local_x_roll_rad(&wr_local_rot);
    let mut wt_ang = 0.0_f64;
    if let Some(wt_m) = wt_cw {
        let wt_bo1 = wt_m.mul_mat3(&RX180).orthonormalize();
        let wt_rel = el_bo1.transpose().mul_mat3(&wt_bo1).orthonormalize();
        wt_ang = extract_local_x_roll_rad(&wt_rel);
    }
    if (wt_ang * 0.5).sin().abs() < 0.05 && wr_x_ang.abs() > 0.08 {
        wt_ang = 0.60 * wr_x_ang;
    }
    let mut wt_qx = (wt_ang * 0.5).sin();
    let mut wt_qw = (wt_ang * 0.5).cos();
    if wt_qw < 0.0 {
        wt_qx = -wt_qx;
        wt_qw = -wt_qw;
    }
    let wrist_twist_quat = Quat::new(wt_qx as f32, 0.0, 0.0, wt_qw as f32).normalize();

    ArmIkSolution {
        shoulder_pos: sh_exact,
        shoulder_rot: sh_bo1,
        elbow_pos,
        elbow_rot: el_bo1,
        elbow_local_rot: el_local_rot,
        wrist_rot: wr_bo1,
        wrist_local_rot: wr_local_rot,
        wrist_twist_quat,
        fk_wrist_pos,
        wrist_error,
    }
}

/// Retarget world-space viewhands and weapon frames into a BO1-ready `AfAnim`.
///
/// Supports `Standard`, `Ads`, `DwRight`, and `DwLeft`:
/// - Holds `j_ringpalm_<side>` and `j_pinkypalm_<side>` at BO1 rest pose.
/// - Maps CW fingers `_1/_2/_3` -> BO1 `_0/_1/_2`, omitting `_3` fingertip caps.
/// - Applies `RX180` to arms, wrists, wristtwist, and thumbs (NOT index/mid/ring/pinky).
/// - Emits `j_wristtwist_<side>` under `j_elbow_<side>` as pure X-axis roll.
/// - Emits articulated weapon child bone tracks as `delta_trans = local_pos - rest_local_pos`,
///   omitting static child bones and idle off-camera swap teleports.
pub fn retarget_viewmodel_anim(
    frames: &[ViewhandsWorldFrame],
    rest_weapon_bones: &HashMap<String, (Vec3, Quat)>,
    mode: ViewmodelAnimMode,
    fps: f32,
    looped: bool,
    is_idle: bool,
    notetracks: Vec<AfNotetrack>,
) -> AfResult<AfAnim> {
    retarget_viewmodel_anim_with_options(
        frames,
        rest_weapon_bones,
        mode,
        fps,
        looped,
        is_idle,
        notetracks,
        &ViewmodelRetargetOptions::default(),
    )
}

/// Full-featured viewmodel retargeter accepting optional weapon parent map, BO1 rest pose table,
/// calibration offsets, and frame cap.
#[allow(clippy::too_many_arguments)]
pub fn retarget_viewmodel_anim_with_options(
    frames: &[ViewhandsWorldFrame],
    rest_weapon_bones: &HashMap<String, (Vec3, Quat)>,
    mode: ViewmodelAnimMode,
    fps: f32,
    looped: bool,
    is_idle: bool,
    notetracks: Vec<AfNotetrack>,
    opts: &ViewmodelRetargetOptions,
) -> AfResult<AfAnim> {
    if frames.is_empty() {
        return Err(AfError::invalid_input(
            "retarget_viewmodel_anim requires at least 1 frame",
        ));
    }
    if !fps.is_finite() || fps <= 0.0 {
        return Err(AfError::invalid_input(format!(
            "animation fps must be finite and positive, got {fps}"
        )));
    }

    // Optional downsampling when caller sets a positive max_frames cap.
    let mut src_frames: Vec<&ViewhandsWorldFrame> = frames.iter().collect();
    let mut out_fps = fps;
    if opts.max_frames > 1 && src_frames.len() > opts.max_frames {
        let step = (src_frames.len() as f32 / opts.max_frames as f32).ceil() as usize;
        let step = step.max(1);
        src_frames = src_frames.into_iter().step_by(step).collect();
        out_fps = (out_fps / step as f32).max(10.0);
    }

    // Retail T4/T5 XAnims require at least 2 keyed frames.
    if src_frames.len() == 1 {
        src_frames.push(src_frames[0]);
    }

    let num_frames = src_frames.len();
    let clamped_notes: Vec<AfNotetrack> = notetracks
        .into_iter()
        .map(|mut nt| {
            nt.frame = nt.frame.min((num_frames - 1) as u32);
            nt
        })
        .collect();

    // ---- MODE: ADS (1-bone tag_torso relative to tag_view) ----
    if mode == ViewmodelAnimMode::Ads {
        let f0 = src_frames[0];
        let f0_tp = f0
            .bones
            .get("tag_torso")
            .or_else(|| f0.bones.get("tag_ads"))
            .map(|(p, _)| *p)
            .unwrap_or(Vec3::ZERO);
        let already_has_torso_rest = (f0_tp.x - BO1_TORSO_REST.x).abs() < 1.2
            && (f0_tp.z - BO1_TORSO_REST.z).abs() < 1.2;

        let n_f = (num_frames - 1).max(1) as f32;
        let is_ads_down = opts.name.to_ascii_lowercase().contains("down");
        let mut rots = Vec::with_capacity(num_frames);
        let mut trans = Vec::with_capacity(num_frames);

        for (fi, fd) in src_frames.iter().enumerate() {
            let (tp, tm) = fd
                .bones
                .get("tag_torso")
                .or_else(|| fd.bones.get("tag_ads"))
                .copied()
                .unwrap_or((Vec3::ZERO, Mat3::IDENTITY));
            let mut base_t = if already_has_torso_rest {
                tp
            } else {
                BO1_TORSO_REST + tp
            };
            if opts.view_pose_shift != Vec3::ZERO {
                let alpha = if is_ads_down {
                    1.0 - (fi as f32 / n_f)
                } else {
                    fi as f32 / n_f
                };
                base_t -= opts.view_pose_shift * alpha;
            }
            rots.push((fi as u32, Quat::from_mat3(&tm)));
            trans.push((fi as u32, base_t));
        }

        return Ok(AfAnim {
            name: opts.name.clone(),
            fps: out_fps,
            frame_count: num_frames as u32,
            looped: false,
            delta: false,
            left_hand_grip_ik: false,
            streamable: false,
            anim_type: AfAnimType::Relative,
            tracks: vec![AfAnimBoneTrack {
                bone_name: String::from("tag_torso"),
                rotations: rots,
                translations: trans,
                scales: Vec::new(),
                world_space: false,
            }],
            notetracks: clamped_notes,
        });
    }

    // ---- MODES: Standard, DwRight, DwLeft ----
    let (root_gun, mount_tag, src_mount_candidates, active_sides): (
        &str,
        &str,
        &[&str],
        &[ArmSide],
    ) = match mode {
        ViewmodelAnimMode::Standard => (
            "j_gun",
            "tag_weapon",
            &["tag_weapon", "tag_weapon_right"],
            &[ArmSide::Left, ArmSide::Right],
        ),
        ViewmodelAnimMode::DwRight => (
            "j_gun",
            "tag_weapon",
            &["tag_weapon", "tag_weapon_right"],
            &[ArmSide::Right],
        ),
        ViewmodelAnimMode::DwLeft => (
            "j_gun1",
            "tag_weapon1",
            &["tag_weapon_left", "tag_weapon1", "tag_weapon"],
            &[ArmSide::Left],
        ),
        ViewmodelAnimMode::Ads => unreachable!(),
    };

    // Collect articulated weapon child bones present across the frames.
    let mut anim_bone_set: HashSet<String> = HashSet::new();
    for fd in &src_frames {
        for bn in fd.bones.keys() {
            anim_bone_set.insert(bn.clone());
        }
    }

    let mut wpn_bones_to_track: Vec<String> = Vec::new();
    if !opts.weapon_bone_parents.is_empty() {
        for bn in opts.weapon_bone_parents.keys() {
            if bn == root_gun || bn == "j_gun" || bn == "j_gun1" {
                continue;
            }
            if anim_bone_set.contains(bn) {
                wpn_bones_to_track.push(bn.clone());
            }
        }
    } else if !rest_weapon_bones.is_empty() {
        for bn in rest_weapon_bones.keys() {
            if bn == root_gun || bn == "j_gun" || bn == "j_gun1" || is_viewhands_or_system_bone(bn)
            {
                continue;
            }
            if anim_bone_set.contains(bn) {
                wpn_bones_to_track.push(bn.clone());
            }
        }
    } else {
        for bn in &anim_bone_set {
            if bn == root_gun || is_viewhands_or_system_bone(bn) {
                continue;
            }
            wpn_bones_to_track.push(bn.clone());
        }
    }
    wpn_bones_to_track.sort();

    let mut track_quats: BTreeMap<String, Vec<(u32, Quat)>> = BTreeMap::new();
    let mut track_trans: BTreeMap<String, Vec<(u32, Vec3)>> = BTreeMap::new();
    let mut wpn_child_quats: BTreeMap<String, Vec<(u32, Quat)>> = BTreeMap::new();
    let mut wpn_child_deltas: BTreeMap<String, Vec<(u32, Vec3)>> = BTreeMap::new();

    let mut push_qt = |bn: &str, fi: u32, q: Quat, t: Option<Vec3>| {
        track_quats.entry(bn.to_string()).or_default().push((fi, q));
        if let Some(tv) = t {
            track_trans
                .entry(bn.to_string())
                .or_default()
                .push((fi, tv));
        }
    };

    let default_bo1_rest_owned;
    let bo1_rest: &HashMap<String, (Vec3, Quat)> = if opts.bo1_viewhands_rest.is_empty() {
        default_bo1_rest_owned = default_bo1_viewhands_rest();
        &default_bo1_rest_owned
    } else {
        &opts.bo1_viewhands_rest
    };

    for (fi_usize, fd) in src_frames.iter().enumerate() {
        let fi = fi_usize as u32;
        let (cw_torso_p, cw_torso_m) = fd
            .bones
            .get("tag_torso")
            .copied()
            .unwrap_or((Vec3::ZERO, Mat3::IDENTITY));
        let cw_torso_inv = cw_torso_m.orthonormalize().transpose();

        let to_torso_local = |wp: Vec3, wm: Mat3| -> (Vec3, Mat3) {
            let lp = cw_torso_inv.mul_vec3(wp - cw_torso_p);
            let lm = cw_torso_inv.mul_mat3(&wm).orthonormalize();
            (lp, lm)
        };

        // 1. Weapon mount tag (`tag_weapon` or `tag_weapon1`).
        let w_src = src_mount_candidates
            .iter()
            .find_map(|cand| fd.bones.get(*cand).copied());
        let (wp_w, wm_w, wm_loc_frame) = if let Some((mut wp_w, wm_w)) = w_src {
            if opts.weapon_root_offset != Vec3::ZERO {
                wp_w += wm_w.mul_vec3(opts.weapon_root_offset);
            }
            let (mut wp_loc, wm_loc) = to_torso_local(wp_w, wm_w);
            if opts.view_pose_shift != Vec3::ZERO {
                wp_loc += opts.view_pose_shift;
            }
            push_qt(
                mount_tag,
                fi,
                Quat::from_mat3(&wm_loc),
                Some(wp_loc - BO1_TORSO_REST),
            );
            (wp_w, wm_w, wm_loc)
        } else {
            let fallback_wp = Vec3::new(9.5, -3.5, -6.5);
            let wp_loc = fallback_wp + opts.view_pose_shift;
            push_qt(
                mount_tag,
                fi,
                Quat::IDENTITY,
                Some(wp_loc - BO1_TORSO_REST),
            );
            (fallback_wp, Mat3::IDENTITY, Mat3::IDENTITY)
        };

        // 2. Arms, wristtwist, palms, and fingers.
        for &side in active_sides {
            let sfx = side.suffix();
            let sh_nm = format!("j_shoulder_{sfx}");
            let el_nm = format!("j_elbow_{sfx}");
            let wr_nm = format!("j_wrist_{sfx}");
            let wt_nm = format!("j_wristtwist_{sfx}");

            if let (Some(&sh_raw), Some(&el_raw), Some(&wr_raw)) = (
                fd.bones.get(&sh_nm),
                fd.bones.get(&el_nm),
                fd.bones.get(&wr_nm),
            ) {
                let (_, sh_cw) = to_torso_local(sh_raw.0, sh_raw.1);
                let (_, el_cw) = to_torso_local(el_raw.0, el_raw.1);
                let (mut wr_p, wr_cw) = to_torso_local(wr_raw.0, wr_raw.1);

                if side == ArmSide::Left && opts.left_hand_offset != Vec3::ZERO {
                    wr_p += wm_loc_frame.mul_vec3(opts.left_hand_offset);
                }
                if opts.view_pose_shift != Vec3::ZERO {
                    wr_p += opts.view_pose_shift;
                }

                let wt_cw = fd
                    .bones
                    .get(&wt_nm)
                    .or_else(|| fd.bones.get(&format!("j_wristtwist3_{sfx}")))
                    .or_else(|| fd.bones.get(&format!("j_wristtwist2_{sfx}")))
                    .map(|&(p, m)| to_torso_local(p, m).1);

                let ik = solve_bo1_arm_ik(side, wr_p, sh_cw, el_cw, wr_cw, wt_cw);

                push_qt(
                    &sh_nm,
                    fi,
                    Quat::from_mat3(&ik.shoulder_rot),
                    Some(ik.shoulder_pos - BO1_TORSO_REST),
                );
                push_qt(
                    &el_nm,
                    fi,
                    Quat::from_mat3(&ik.elbow_local_rot),
                    Some(side.upper_arm_vec()),
                );
                push_qt(
                    &wr_nm,
                    fi,
                    Quat::from_mat3(&ik.wrist_local_rot),
                    Some(side.fore_arm_vec()),
                );

                // Emit retail sleeve reshape & webbing rest tracks when provided in BO1 rest table.
                let sleeve_list = match side {
                    ArmSide::Left => BO1_SLEEVE_BONES_LE,
                    ArmSide::Right => BO1_SLEEVE_BONES_RI,
                };
                for &sb_nm in sleeve_list {
                    if let Some(&(sb_t, sb_q)) = bo1_rest.get(sb_nm) {
                        push_qt(sb_nm, fi, sb_q, Some(sb_t));
                    }
                }
                let web_nm = format!("j_webbing_{sfx}");
                if let Some(&(wb_t, wb_q)) = bo1_rest.get(&web_nm) {
                    push_qt(&web_nm, fi, wb_q, Some(wb_t));
                }

                // j_wristtwist_<side> under j_elbow_<side>.
                let default_wt_t = match side {
                    ArmSide::Left => Vec3::new(8.505, 0.0, 0.0),
                    ArmSide::Right => Vec3::new(-8.505, 0.0, 0.0),
                };
                let wt_rest_t = bo1_rest
                    .get(&wt_nm)
                    .map(|(t, _)| *t)
                    .unwrap_or(default_wt_t);
                push_qt(&wt_nm, fi, ik.wrist_twist_quat, Some(wt_rest_t));

                // Hold j_ringpalm_<side> and j_pinkypalm_<side> at BO1 rest pose.
                let mut palm_world: HashMap<&str, Mat3> = HashMap::new();
                for pf in ["ring", "pinky"] {
                    let pnm = format!("j_{pf}palm_{sfx}");
                    let (p_rest_t, p_rest_q) = match bo1_rest.get(&pnm).copied() {
                        Some((t, q)) => (Some(t), q),
                        None => (None, Quat::IDENTITY),
                    };
                    push_qt(&pnm, fi, p_rest_q, p_rest_t);
                    palm_world.insert(
                        pf,
                        ik.wrist_rot.mul_mat3(&p_rest_q.to_mat3()).orthonormalize(),
                    );
                }

                // Fingers & thumb: CW _1/_2/_3 -> BO1 _0/_1/_2 (omit _3 fingertip caps).
                // Thumb receives RX180 parity; index/mid/ring/pinky do NOT receive RX180.
                for f_name in ["thumb", "index", "mid", "ring", "pinky"] {
                    let is_thumb = f_name == "thumb";
                    let mut prev_bo1_m: Option<Mat3> = None;
                    for cw_seg in 1..=3_u32 {
                        let cw_fn = format!("j_{f_name}_{sfx}_{cw_seg}");
                        let bo1_fn = format!("j_{f_name}_{sfx}_{}", cw_seg - 1);
                        let Some(&(fp_w, fm_w)) = fd.bones.get(&cw_fn) else {
                            prev_bo1_m = None;
                            continue;
                        };
                        let (_, fm_cw) = to_torso_local(fp_w, fm_w);
                        let fm_bo1 = if is_thumb {
                            fm_cw.mul_mat3(&RX180).orthonormalize()
                        } else {
                            fm_cw
                        };
                        let par_m = if cw_seg == 1 {
                            palm_world.get(f_name).copied().unwrap_or(ik.wrist_rot)
                        } else {
                            prev_bo1_m.unwrap_or_else(|| {
                                palm_world.get(f_name).copied().unwrap_or(ik.wrist_rot)
                            })
                        };
                        let f_local_m = par_m.transpose().mul_mat3(&fm_bo1).orthonormalize();
                        let f_rest_t = bo1_rest.get(&bo1_fn).map(|(t, _)| *t);
                        push_qt(&bo1_fn, fi, Quat::from_mat3(&f_local_m), f_rest_t);
                        prev_bo1_m = Some(fm_bo1);
                    }
                }
            }
        }

        // 3. Articulated weapon child bone delta-trans tracks.
        for wbn in &wpn_bones_to_track {
            let Some(&(bp, bm)) = fd.bones.get(wbn) else {
                continue;
            };
            let par_name = opts
                .weapon_bone_parents
                .get(wbn)
                .map(String::as_str)
                .unwrap_or(root_gun);
            let (pp, pm) = if matches!(
                par_name,
                "j_gun"
                    | "j_gun1"
                    | "tag_weapon"
                    | "tag_weapon_right"
                    | "tag_weapon_left"
                    | "tag_weapon1"
            ) {
                (wp_w, wm_w)
            } else if let Some(&parent_pose) = fd.bones.get(par_name) {
                parent_pose
            } else {
                (wp_w, wm_w)
            };

            let pm_inv = pm.orthonormalize().transpose();
            let lp = pm_inv.mul_vec3(bp - pp);
            let lm = pm_inv.mul_mat3(&bm).orthonormalize();
            let (rest_p, _) = rest_weapon_bones
                .get(wbn)
                .copied()
                .unwrap_or((Vec3::ZERO, Quat::IDENTITY));
            let delta_lp = lp - rest_p;

            wpn_child_quats
                .entry(wbn.clone())
                .or_default()
                .push((fi, Quat::from_mat3(&lm)));
            wpn_child_deltas
                .entry(wbn.clone())
                .or_default()
                .push((fi, delta_lp));
        }
    }

    // Filter articulated weapon child tracks: skip idle off-camera teleports and static bones.
    for (wbn, qs) in wpn_child_quats {
        if qs.len() != num_frames {
            continue;
        }
        let Some(ds) = wpn_child_deltas.get(&wbn) else {
            continue;
        };
        if ds.len() != num_frames {
            continue;
        }
        let (_, rest_q) = rest_weapon_bones
            .get(&wbn)
            .copied()
            .unwrap_or((Vec3::ZERO, Quat::IDENTITY));
        let rest_q_norm = rest_q.normalize();

        let max_d = ds
            .iter()
            .map(|(_, d)| d.length())
            .fold(0.0_f32, f32::max);
        let max_r = qs
            .iter()
            .map(|(_, q)| 1.0 - q.normalize().dot(rest_q_norm).abs())
            .fold(0.0_f32, f32::max);

        // Skip off-camera swap teleports on idle animations (e.g. > 24 in shift).
        if is_idle && max_d > 24.0 {
            continue;
        }
        // Omit completely static child bones so T4/T5 preserves their exact XModel bind pose.
        if max_d < 0.02 && max_r < 0.0005 {
            continue;
        }

        track_quats.insert(wbn.clone(), qs);
        if max_d >= 0.02 {
            track_trans.insert(wbn, ds.clone());
        }
    }

    // Assemble final AfAnimBoneTrack list (root_gun first as NO_QUAT/NO_TRANS).
    let mut tracks = Vec::with_capacity(track_quats.len() + 1);
    tracks.push(AfAnimBoneTrack {
        bone_name: root_gun.to_string(),
        rotations: Vec::new(),
        translations: Vec::new(),
        scales: Vec::new(),
        world_space: false,
    });

    for (bn, rots) in track_quats {
        if rots.len() != num_frames {
            continue;
        }
        let trans = track_trans
            .remove(&bn)
            .filter(|ts| ts.len() == num_frames)
            .unwrap_or_default();
        tracks.push(AfAnimBoneTrack {
            bone_name: bn,
            rotations: rots,
            translations: trans,
            scales: Vec::new(),
            world_space: false,
        });
    }

    Ok(AfAnim {
        name: opts.name.clone(),
        fps: out_fps,
        frame_count: num_frames as u32,
        looped,
        delta: false,
        left_hand_grip_ik: false,
        streamable: false,
        anim_type: AfAnimType::Relative,
        tracks,
        notetracks: clamped_notes,
    })
}

fn is_viewhands_or_system_bone(bn: &str) -> bool {
    let low = bn.to_ascii_lowercase();
    if matches!(
        low.as_str(),
        "tag_view"
            | "tag_torso"
            | "tag_ads"
            | "tag_cambone"
            | "tag_camera"
            | "tag_fill_light"
            | "tag_flashlight"
            | "tag_gasmask"
            | "tag_gasmask2"
            | "tag_weapon"
            | "tag_weapon_right"
            | "tag_weapon_left"
            | "tag_weapon1"
            | "j_gun"
            | "j_gun1"
            | "tag_origin"
    ) {
        return true;
    }
    low.starts_with("j_wrist")
        || low.starts_with("j_elbow")
        || low.starts_with("j_shoulder")
        || low.starts_with("j_thumb")
        || low.starts_with("j_index")
        || low.starts_with("j_mid")
        || low.starts_with("j_ring")
        || low.starts_with("j_pinky")
        || low.starts_with("j_proc_")
        || low.starts_with("j_clavicle")
        || low.starts_with("j_spine")
        || low.starts_with("j_sleave_")
        || low.starts_with("j_webbing_")
}
