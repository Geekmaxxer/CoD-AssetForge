use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

use serde::{Deserialize, Serialize};

use crate::error::{AfError, AfResult};

/// Centimeters to Call of Duty inches conversion factor.
pub const CM_TO_INCH: f32 = 1.0 / 2.54;
/// Meters to Call of Duty inches conversion factor.
pub const M_TO_INCH: f32 = 100.0 / 2.54;
/// Call of Duty inches to centimeters conversion factor.
pub const INCH_TO_CM: f32 = 2.54;
/// Call of Duty inches to meters conversion factor.
pub const INCH_TO_M: f32 = 0.0254;

/// 180-degree rotation around the local +X axis (BO1 vs T9 viewhands parity).
pub const RX180: Mat3 = Mat3::from_diag(1.0, -1.0, -1.0);

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
    pub const ONE: Self = Self { x: 1.0, y: 1.0 };

    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[inline]
    pub const fn from_array(a: [f32; 2]) -> Self {
        Self { x: a[0], y: a[1] }
    }

    #[inline]
    pub const fn to_array(self) -> [f32; 2] {
        [self.x, self.y]
    }

    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y
    }

    #[inline]
    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }

    #[inline]
    pub fn normalize_or_zero(self) -> Self {
        let len = self.length();
        if len > 1e-8 && len.is_finite() {
            self / len
        } else {
            Self::ZERO
        }
    }

    #[inline]
    pub fn lerp(self, rhs: Self, t: f32) -> Self {
        Self::new(
            self.x + (rhs.x - self.x) * t,
            self.y + (rhs.y - self.y) * t,
        )
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl Add for Vec2 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl Sub for Vec2 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl Mul<f32> for Vec2 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs)
    }
}

impl Div<f32> for Vec2 {
    type Output = Self;
    #[inline]
    fn div(self, rhs: f32) -> Self {
        Self::new(self.x / rhs, self.y / rhs)
    }
}

impl Neg for Vec2 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const ONE: Self = Self {
        x: 1.0,
        y: 1.0,
        z: 1.0,
    };
    pub const X: Self = Self {
        x: 1.0,
        y: 0.0,
        z: 0.0,
    };
    pub const Y: Self = Self {
        x: 0.0,
        y: 1.0,
        z: 0.0,
    };
    pub const Z: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub const fn splat(v: f32) -> Self {
        Self { x: v, y: v, z: v }
    }

    #[inline]
    pub const fn from_array(a: [f32; 3]) -> Self {
        Self {
            x: a[0],
            y: a[1],
            z: a[2],
        }
    }

    #[inline]
    pub const fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }

    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z
    }

    #[inline]
    pub fn cross(self, rhs: Self) -> Self {
        Self {
            x: self.y * rhs.z - self.z * rhs.y,
            y: self.z * rhs.x - self.x * rhs.z,
            z: self.x * rhs.y - self.y * rhs.x,
        }
    }

    #[inline]
    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }

    #[inline]
    pub fn distance(self, rhs: Self) -> f32 {
        (self - rhs).length()
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let len = self.length();
        if len > 1e-8 && len.is_finite() {
            self / len
        } else {
            Self::Z
        }
    }

    #[inline]
    pub fn normalize_or_zero(self) -> Self {
        let len = self.length();
        if len > 1e-8 && len.is_finite() {
            self / len
        } else {
            Self::ZERO
        }
    }

    #[inline]
    pub fn lerp(self, rhs: Self, t: f32) -> Self {
        Self::new(
            self.x + (rhs.x - self.x) * t,
            self.y + (rhs.y - self.y) * t,
            self.z + (rhs.z - self.z) * t,
        )
    }

    #[inline]
    pub fn min(self, rhs: Self) -> Self {
        Self::new(self.x.min(rhs.x), self.y.min(rhs.y), self.z.min(rhs.z))
    }

    #[inline]
    pub fn max(self, rhs: Self) -> Self {
        Self::new(self.x.max(rhs.x), self.y.max(rhs.y), self.z.max(rhs.z))
    }

    #[inline]
    pub fn abs(self) -> Self {
        Self::new(self.x.abs(), self.y.abs(), self.z.abs())
    }

    #[inline]
    pub fn component_mul(self, rhs: Self) -> Self {
        Self::new(self.x * rhs.x, self.y * rhs.y, self.z * rhs.z)
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
}

impl Add for Vec3 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl AddAssign for Vec3 {
    #[inline]
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
        self.z += rhs.z;
    }
}

impl Sub for Vec3 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl SubAssign for Vec3 {
    #[inline]
    fn sub_assign(&mut self, rhs: Self) {
        self.x -= rhs.x;
        self.y -= rhs.y;
        self.z -= rhs.z;
    }
}

impl Mul<f32> for Vec3 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}

impl Mul<Vec3> for f32 {
    type Output = Vec3;
    #[inline]
    fn mul(self, rhs: Vec3) -> Vec3 {
        Vec3::new(self * rhs.x, self * rhs.y, self * rhs.z)
    }
}

impl Div<f32> for Vec3 {
    type Output = Self;
    #[inline]
    fn div(self, rhs: f32) -> Self {
        Self::new(self.x / rhs, self.y / rhs, self.z / rhs)
    }
}

impl Neg for Vec3 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Vec4 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Vec4 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 0.0,
    };
    pub const ONE: Self = Self {
        x: 1.0,
        y: 1.0,
        z: 1.0,
        w: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    #[inline]
    pub const fn from_vec3(v: Vec3, w: f32) -> Self {
        Self {
            x: v.x,
            y: v.y,
            z: v.z,
            w,
        }
    }

    #[inline]
    pub const fn truncate(self) -> Vec3 {
        Vec3::new(self.x, self.y, self.z)
    }

    #[inline]
    pub const fn from_array(a: [f32; 4]) -> Self {
        Self {
            x: a[0],
            y: a[1],
            z: a[2],
            w: a[3],
        }
    }

    #[inline]
    pub const fn to_array(self) -> [f32; 4] {
        [self.x, self.y, self.z, self.w]
    }

    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z + self.w * rhs.w
    }

    #[inline]
    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite() && self.w.is_finite()
    }
}

impl Add for Vec4 {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self::new(
            self.x + rhs.x,
            self.y + rhs.y,
            self.z + rhs.z,
            self.w + rhs.w,
        )
    }
}

impl Sub for Vec4 {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self::new(
            self.x - rhs.x,
            self.y - rhs.y,
            self.z - rhs.z,
            self.w - rhs.w,
        )
    }
}

impl Mul<f32> for Vec4 {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: f32) -> Self {
        Self::new(self.x * rhs, self.y * rhs, self.z * rhs, self.w * rhs)
    }
}

/// 3x3 matrix stored as 3 column vectors (`cols[0] = ax`, `cols[1] = ay`, `cols[2] = az`).
/// Column-vector convention: `M * v = cols[0] * v.x + cols[1] * v.y + cols[2] * v.z`.
/// Matches OpenAssetTools and `cw_mesh_io.py` / `cw_xanim_io.py`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mat3 {
    pub cols: [Vec3; 3],
}

impl Default for Mat3 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat3 {
    pub const IDENTITY: Self = Self::from_diag(1.0, 1.0, 1.0);
    pub const ZERO: Self = Self::from_diag(0.0, 0.0, 0.0);

    /// Construct a 3x3 matrix whose columns are the basis axes `(ax, ay, az)`.
    #[inline]
    pub const fn from_axes(ax: Vec3, ay: Vec3, az: Vec3) -> Self {
        Self { cols: [ax, ay, az] }
    }

    #[inline]
    pub const fn from_cols(c0: Vec3, c1: Vec3, c2: Vec3) -> Self {
        Self { cols: [c0, c1, c2] }
    }

    /// Construct a 3x3 matrix from three row vectors `(r0, r1, r2)`.
    #[inline]
    pub const fn from_rows(r0: Vec3, r1: Vec3, r2: Vec3) -> Self {
        Self {
            cols: [
                Vec3::new(r0.x, r1.x, r2.x),
                Vec3::new(r0.y, r1.y, r2.y),
                Vec3::new(r0.z, r1.z, r2.z),
            ],
        }
    }

    #[inline]
    pub const fn from_diag(dx: f32, dy: f32, dz: f32) -> Self {
        Self {
            cols: [
                Vec3::new(dx, 0.0, 0.0),
                Vec3::new(0.0, dy, 0.0),
                Vec3::new(0.0, 0.0, dz),
            ],
        }
    }

    #[inline]
    pub const fn from_cols_array(a: &[f32; 9]) -> Self {
        Self {
            cols: [
                Vec3::new(a[0], a[1], a[2]),
                Vec3::new(a[3], a[4], a[5]),
                Vec3::new(a[6], a[7], a[8]),
            ],
        }
    }

    #[inline]
    pub const fn to_cols_array(&self) -> [f32; 9] {
        [
            self.cols[0].x,
            self.cols[0].y,
            self.cols[0].z,
            self.cols[1].x,
            self.cols[1].y,
            self.cols[1].z,
            self.cols[2].x,
            self.cols[2].y,
            self.cols[2].z,
        ]
    }

    #[inline]
    pub const fn to_rows(&self) -> [[f32; 3]; 3] {
        [
            [self.cols[0].x, self.cols[1].x, self.cols[2].x],
            [self.cols[0].y, self.cols[1].y, self.cols[2].y],
            [self.cols[0].z, self.cols[1].z, self.cols[2].z],
        ]
    }

    #[inline]
    pub const fn row(&self, r: usize) -> Vec3 {
        match r {
            0 => Vec3::new(self.cols[0].x, self.cols[1].x, self.cols[2].x),
            1 => Vec3::new(self.cols[0].y, self.cols[1].y, self.cols[2].y),
            _ => Vec3::new(self.cols[0].z, self.cols[1].z, self.cols[2].z),
        }
    }

    #[inline]
    pub const fn col(&self, c: usize) -> Vec3 {
        self.cols[c]
    }

    #[inline]
    pub const fn transpose(&self) -> Self {
        Self::from_rows(self.cols[0], self.cols[1], self.cols[2])
    }

    #[inline]
    pub fn mul_vec3(&self, v: Vec3) -> Vec3 {
        self.cols[0] * v.x + self.cols[1] * v.y + self.cols[2] * v.z
    }

    #[inline]
    pub fn mul_mat3(&self, rhs: &Self) -> Self {
        Self {
            cols: [
                self.mul_vec3(rhs.cols[0]),
                self.mul_vec3(rhs.cols[1]),
                self.mul_vec3(rhs.cols[2]),
            ],
        }
    }

    #[inline]
    pub fn det(&self) -> f32 {
        self.cols[0].dot(self.cols[1].cross(self.cols[2]))
    }

    #[inline]
    pub fn trace(&self) -> f32 {
        self.cols[0].x + self.cols[1].y + self.cols[2].z
    }

    #[inline]
    pub fn is_finite(&self) -> bool {
        self.cols[0].is_finite() && self.cols[1].is_finite() && self.cols[2].is_finite()
    }

    /// Nearest proper rotation matrix (`R^T * R = I`, `det(R) = +1`).
    /// Uses high-precision polar decomposition (Newton-Schulz / Jacobi SVD fallback)
    /// when the matrix is well-conditioned, and falls back to right-handed Gram-Schmidt
    /// or `IDENTITY` for degenerate / rank-deficient inputs.
    pub fn orthonormalize(&self) -> Self {
        if !self.is_finite() {
            return Self::IDENTITY;
        }

        // Convert to f64 for stable polar / Jacobi eigendecomposition of M^T M.
        let mut a = [[0.0_f64; 3]; 3];
        for (c, col) in self.cols.iter().enumerate() {
            a[0][c] = col.x as f64;
            a[1][c] = col.y as f64;
            a[2][c] = col.z as f64;
        }

        // Try exact polar decomposition via symmetric 3x3 Jacobi eigendecomposition of A^T A.
        if let Some(rot) = polar_so3_f64(&a) {
            return rot;
        }

        // Fallback: right-handed Gram-Schmidt on columns ensuring det = +1.
        let c0_len = self.cols[0].length();
        if c0_len < 1e-7 {
            return Self::IDENTITY;
        }
        let c0 = self.cols[0] / c0_len;
        let c1_raw = self.cols[1] - c0 * c0.dot(self.cols[1]);
        let c1_len = c1_raw.length();
        let c1 = if c1_len > 1e-7 {
            c1_raw / c1_len
        } else {
            let fallback = if c0.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
            c0.cross(fallback).normalize()
        };
        let c2 = c0.cross(c1).normalize();
        Self::from_axes(c0, c1, c2)
    }
}

impl Mul<Mat3> for Mat3 {
    type Output = Mat3;
    #[inline]
    fn mul(self, rhs: Mat3) -> Mat3 {
        self.mul_mat3(&rhs)
    }
}

impl Mul<Vec3> for Mat3 {
    type Output = Vec3;
    #[inline]
    fn mul(self, rhs: Vec3) -> Vec3 {
        self.mul_vec3(rhs)
    }
}

/// Computes the closest SO(3) rotation matrix `R` (with `det(R) = +1`) to a 3x3 matrix `A`
/// using Jacobi eigendecomposition of `A^T A` (yielding full SVD `A = U * Sigma * V^T`).
fn polar_so3_f64(a: &[[f64; 3]; 3]) -> Option<Mat3> {
    // Compute symmetric G = A^T * A.
    let mut g = [[0.0_f64; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            g[i][j] = a[0][i] * a[0][j] + a[1][i] * a[1][j] + a[2][i] * a[2][j];
        }
    }

    // Jacobi eigenvalue iterations on 3x3 symmetric G -> V^T G V = diag(lambda).
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..32 {
        // Find largest off-diagonal element.
        let pairs = [(0, 1), (0, 2), (1, 2)];
        let mut best_p = 0;
        let mut best_q = 1;
        let mut best_val = g[0][1].abs();
        for &(p, q) in &pairs[1..] {
            let val = g[p][q].abs();
            if val > best_val {
                best_val = val;
                best_p = p;
                best_q = q;
            }
        }
        if best_val < 1e-14 {
            break;
        }

        let p = best_p;
        let q = best_q;
        let gpp = g[p][p];
        let gqq = g[q][q];
        let gpq = g[p][q];

        let tau = (gqq - gpp) / (2.0 * gpq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;

        // Update G = J^T G J.
        let mut new_g = g;
        new_g[p][p] = c * c * gpp - 2.0 * s * c * gpq + s * s * gqq;
        new_g[q][q] = s * s * gpp + 2.0 * s * c * gpq + c * c * gqq;
        new_g[p][q] = 0.0;
        new_g[q][p] = 0.0;
        for r in 0..3 {
            if r != p && r != q {
                let grp = g[r][p];
                let grq = g[r][q];
                let nrp = c * grp - s * grq;
                let nrq = s * grp + c * grq;
                new_g[r][p] = nrp;
                new_g[p][r] = nrp;
                new_g[r][q] = nrq;
                new_g[q][r] = nrq;
            }
        }
        g = new_g;

        // Accumulate V = V * J.
        for row in &mut v {
            let vrp = row[p];
            let vrq = row[q];
            row[p] = c * vrp - s * vrq;
            row[q] = s * vrp + c * vrq;
        }
    }

    // Sort singular values descending so degenerate axes are handled deterministically.
    let mut order = [0usize, 1, 2];
    let lambdas = [g[0][0].max(0.0), g[1][1].max(0.0), g[2][2].max(0.0)];
    order.sort_by(|&i, &j| {
        lambdas[j]
            .partial_cmp(&lambdas[i])
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let s0 = lambdas[order[0]].sqrt();
    let s1 = lambdas[order[1]].sqrt();
    let s2 = lambdas[order[2]].sqrt();
    if s0 < 1e-10 || s1 < 1e-10 {
        return None;
    }

    let mut vs = [[0.0_f64; 3]; 3];
    for (col_out, &col_in) in order.iter().enumerate() {
        for r in 0..3 {
            vs[r][col_out] = v[r][col_in];
        }
    }
    // Ensure det(V) > 0 for clean handling of the third column.
    let det_v = det3_f64(&vs);
    if det_v < 0.0 {
        for row in &mut vs {
            row[2] = -row[2];
        }
    }

    // Compute U columns: u_k = (A * v_k) / s_k for k = 0, 1.
    let mut u = [[0.0_f64; 3]; 3];
    for (k, &sk) in [s0, s1].iter().enumerate() {
        for r in 0..3 {
            u[r][k] = (a[r][0] * vs[0][k] + a[r][1] * vs[1][k] + a[r][2] * vs[2][k]) / sk;
        }
    }
    // Orthonormalize u0, u1 and compute u2 = u0 x u1 so det(U) = +1.
    let n0 = (u[0][0] * u[0][0] + u[1][0] * u[1][0] + u[2][0] * u[2][0]).sqrt();
    if n0 < 1e-10 {
        return None;
    }
    for row in &mut u {
        row[0] /= n0;
    }
    let dot01 = u[0][0] * u[0][1] + u[1][0] * u[1][1] + u[2][0] * u[2][1];
    for row in &mut u {
        row[1] -= dot01 * row[0];
    }
    let n1 = (u[0][1] * u[0][1] + u[1][1] * u[1][1] + u[2][1] * u[2][1]).sqrt();
    if n1 < 1e-10 {
        return None;
    }
    for row in &mut u {
        row[1] /= n1;
    }
    // Third column of U from cross product guarantees det(U) = +1, and since det(V) = +1,
    // R = U * V^T is guaranteed to have det(R) = +1 (even if original A had reflection).
    let _ = s2;
    u[0][2] = u[1][0] * u[2][1] - u[2][0] * u[1][1];
    u[1][2] = u[2][0] * u[0][1] - u[0][0] * u[2][1];
    u[2][2] = u[0][0] * u[1][1] - u[1][0] * u[0][1];

    // R = U * V^T.
    let mut r_mat = [[0.0_f64; 3]; 3];
    for row in 0..3 {
        for col in 0..3 {
            r_mat[row][col] =
                u[row][0] * vs[col][0] + u[row][1] * vs[col][1] + u[row][2] * vs[col][2];
        }
    }

    Some(Mat3::from_axes(
        Vec3::new(r_mat[0][0] as f32, r_mat[1][0] as f32, r_mat[2][0] as f32),
        Vec3::new(r_mat[0][1] as f32, r_mat[1][1] as f32, r_mat[2][1] as f32),
        Vec3::new(r_mat[0][2] as f32, r_mat[1][2] as f32, r_mat[2][2] as f32),
    ))
}

fn det3_f64(m: &[[f64; 3]; 3]) -> f64 {
    m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
        - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
}

/// 4x4 column-major homogeneous transform matrix (ready for glTF inverseBindMatrices).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mat4 {
    pub cols: [Vec4; 4],
}

impl Default for Mat4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        cols: [
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        ],
    };

    pub const ZERO: Self = Self {
        cols: [Vec4::ZERO, Vec4::ZERO, Vec4::ZERO, Vec4::ZERO],
    };

    #[inline]
    pub const fn from_cols(c0: Vec4, c1: Vec4, c2: Vec4, c3: Vec4) -> Self {
        Self {
            cols: [c0, c1, c2, c3],
        }
    }

    #[inline]
    pub const fn from_cols_array(a: &[f32; 16]) -> Self {
        Self {
            cols: [
                Vec4::new(a[0], a[1], a[2], a[3]),
                Vec4::new(a[4], a[5], a[6], a[7]),
                Vec4::new(a[8], a[9], a[10], a[11]),
                Vec4::new(a[12], a[13], a[14], a[15]),
            ],
        }
    }

    #[inline]
    pub const fn to_cols_array(&self) -> [f32; 16] {
        [
            self.cols[0].x,
            self.cols[0].y,
            self.cols[0].z,
            self.cols[0].w,
            self.cols[1].x,
            self.cols[1].y,
            self.cols[1].z,
            self.cols[1].w,
            self.cols[2].x,
            self.cols[2].y,
            self.cols[2].z,
            self.cols[2].w,
            self.cols[3].x,
            self.cols[3].y,
            self.cols[3].z,
            self.cols[3].w,
        ]
    }

    #[inline]
    pub const fn from_rot_trans(rot: Mat3, trans: Vec3) -> Self {
        Self {
            cols: [
                Vec4::from_vec3(rot.cols[0], 0.0),
                Vec4::from_vec3(rot.cols[1], 0.0),
                Vec4::from_vec3(rot.cols[2], 0.0),
                Vec4::from_vec3(trans, 1.0),
            ],
        }
    }

    #[inline]
    pub fn from_trs(trans: Vec3, rot: Quat, scale: Vec3) -> Self {
        let r = rot.to_mat3();
        Self {
            cols: [
                Vec4::from_vec3(r.cols[0] * scale.x, 0.0),
                Vec4::from_vec3(r.cols[1] * scale.y, 0.0),
                Vec4::from_vec3(r.cols[2] * scale.z, 0.0),
                Vec4::from_vec3(trans, 1.0),
            ],
        }
    }

    #[inline]
    pub fn mul_vec4(&self, v: Vec4) -> Vec4 {
        self.cols[0] * v.x + self.cols[1] * v.y + self.cols[2] * v.z + self.cols[3] * v.w
    }

    #[inline]
    pub fn mul_mat4(&self, rhs: &Self) -> Self {
        Self {
            cols: [
                self.mul_vec4(rhs.cols[0]),
                self.mul_vec4(rhs.cols[1]),
                self.mul_vec4(rhs.cols[2]),
                self.mul_vec4(rhs.cols[3]),
            ],
        }
    }

    #[inline]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.mul_vec4(Vec4::from_vec3(p, 1.0)).truncate()
    }

    #[inline]
    pub fn transform_vector(&self, v: Vec3) -> Vec3 {
        self.mul_vec4(Vec4::from_vec3(v, 0.0)).truncate()
    }

    /// Fast exact inverse for rigid transforms (orthonormal upper-left 3x3 + translation).
    #[inline]
    pub fn inverse_rigid(&self) -> Self {
        let r = Mat3::from_cols(
            self.cols[0].truncate(),
            self.cols[1].truncate(),
            self.cols[2].truncate(),
        );
        let rt = r.transpose();
        let t = self.cols[3].truncate();
        let inv_t = -(rt.mul_vec3(t));
        Self::from_rot_trans(rt, inv_t)
    }

    /// General 4x4 matrix inverse using Gauss-Jordan elimination in f64.
    pub fn inverse(&self) -> Option<Self> {
        let arr = self.to_cols_array();
        let mut m = [[0.0_f64; 8]; 4];
        for col in 0..4 {
            for row in 0..4 {
                m[row][col] = arr[col * 4 + row] as f64;
            }
        }
        for i in 0..4 {
            m[i][4 + i] = 1.0;
        }

        for i in 0..4 {
            let mut pivot = i;
            let mut max_val = m[i][i].abs();
            for (r, row) in m.iter().enumerate().skip(i + 1) {
                let v = row[i].abs();
                if v > max_val {
                    max_val = v;
                    pivot = r;
                }
            }
            if max_val < 1e-12 {
                return None;
            }
            if pivot != i {
                m.swap(i, pivot);
            }
            let div = m[i][i];
            for val in &mut m[i] {
                *val /= div;
            }
            let pivot_row = m[i];
            for (r, row) in m.iter_mut().enumerate() {
                if r != i {
                    let factor = row[i];
                    for (cell, &p_val) in row.iter_mut().zip(pivot_row.iter()) {
                        *cell -= factor * p_val;
                    }
                }
            }
        }

        let mut out = [0.0_f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = m[row][4 + col] as f32;
            }
        }
        Some(Self::from_cols_array(&out))
    }

    #[inline]
    pub const fn transpose(&self) -> Self {
        Self {
            cols: [
                Vec4::new(
                    self.cols[0].x,
                    self.cols[1].x,
                    self.cols[2].x,
                    self.cols[3].x,
                ),
                Vec4::new(
                    self.cols[0].y,
                    self.cols[1].y,
                    self.cols[2].y,
                    self.cols[3].y,
                ),
                Vec4::new(
                    self.cols[0].z,
                    self.cols[1].z,
                    self.cols[2].z,
                    self.cols[3].z,
                ),
                Vec4::new(
                    self.cols[0].w,
                    self.cols[1].w,
                    self.cols[2].w,
                    self.cols[3].w,
                ),
            ],
        }
    }
}

impl Mul<Mat4> for Mat4 {
    type Output = Mat4;
    #[inline]
    fn mul(self, rhs: Mat4) -> Mat4 {
        self.mul_mat4(&rhs)
    }
}

/// Unit quaternion stored in `(x, y, z, w)` order, matching right-handed column-vector rotations.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    #[inline]
    pub const fn from_xyzw(a: [f32; 4]) -> Self {
        Self {
            x: a[0],
            y: a[1],
            z: a[2],
            w: a[3],
        }
    }

    #[inline]
    pub const fn to_xyzw(self) -> [f32; 4] {
        [self.x, self.y, self.z, self.w]
    }

    #[inline]
    pub fn dot(self, rhs: Self) -> f32 {
        self.x * rhs.x + self.y * rhs.y + self.z * rhs.z + self.w * rhs.w
    }

    #[inline]
    pub fn length_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn length(self) -> f32 {
        self.length_sq().sqrt()
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let len = self.length();
        if len > 1e-8 && len.is_finite() {
            Self::new(self.x / len, self.y / len, self.z / len, self.w / len)
        } else {
            Self::IDENTITY
        }
    }

    #[inline]
    pub fn conjugate(self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }

    #[inline]
    pub fn inverse(self) -> Self {
        let len_sq = self.length_sq();
        if len_sq > 1e-12 && len_sq.is_finite() {
            Self::new(
                -self.x / len_sq,
                -self.y / len_sq,
                -self.z / len_sq,
                self.w / len_sq,
            )
        } else {
            Self::IDENTITY
        }
    }

    #[inline]
    pub fn canonicalize(self) -> Self {
        let q = self.normalize();
        if q.w < 0.0 {
            Self::new(-q.x, -q.y, -q.z, -q.w)
        } else {
            q
        }
    }

    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn mul(self, rhs: Self) -> Self {
        Self {
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w,
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
        }
    }

    #[inline]
    pub fn rotate_vec3(self, v: Vec3) -> Vec3 {
        let q = self.normalize();
        let u = Vec3::new(q.x, q.y, q.z);
        let t = u.cross(v) * 2.0;
        v + t * q.w + u.cross(t)
    }

    #[inline]
    pub fn nlerp(self, rhs: Self, t: f32) -> Self {
        let mut b = rhs;
        if self.dot(b) < 0.0 {
            b = Self::new(-b.x, -b.y, -b.z, -b.w);
        }
        Self::new(
            self.x + (b.x - self.x) * t,
            self.y + (b.y - self.y) * t,
            self.z + (b.z - self.z) * t,
            self.w + (b.w - self.w) * t,
        )
        .normalize()
    }

    pub fn slerp(self, rhs: Self, t: f32) -> Self {
        let a = self.normalize();
        let mut b = rhs.normalize();
        let mut dot = a.dot(b);
        if dot < 0.0 {
            dot = -dot;
            b = Self::new(-b.x, -b.y, -b.z, -b.w);
        }
        if dot > 0.9995 {
            return a.nlerp(b, t);
        }
        let theta_0 = dot.clamp(-1.0, 1.0).acos();
        let sin_theta_0 = theta_0.sin();
        if sin_theta_0.abs() < 1e-6 {
            return a.nlerp(b, t);
        }
        let theta = theta_0 * t;
        let s0 = (theta_0 - theta).sin() / sin_theta_0;
        let s1 = theta.sin() / sin_theta_0;
        Self::new(
            a.x * s0 + b.x * s1,
            a.y * s0 + b.y * s1,
            a.z * s0 + b.z * s1,
            a.w * s0 + b.w * s1,
        )
        .normalize()
    }

    pub fn from_axis_angle(axis: Vec3, radians: f32) -> Self {
        let len = axis.length();
        if len < 1e-8 || !radians.is_finite() {
            return Self::IDENTITY;
        }
        let n = axis / len;
        let half = radians * 0.5;
        let (s, c) = half.sin_cos();
        Self::new(n.x * s, n.y * s, n.z * s, c).normalize()
    }

    /// Convert a 3x3 rotation matrix to a unit quaternion `(x, y, z, w)`.
    /// Orthonormalizes `m` first to guarantee stability on slightly drifted matrices.
    pub fn from_mat3(m: &Mat3) -> Self {
        let r = m.orthonormalize();
        let m00 = r.cols[0].x as f64;
        let m10 = r.cols[0].y as f64;
        let m20 = r.cols[0].z as f64;
        let m01 = r.cols[1].x as f64;
        let m11 = r.cols[1].y as f64;
        let m21 = r.cols[1].z as f64;
        let m02 = r.cols[2].x as f64;
        let m12 = r.cols[2].y as f64;
        let m22 = r.cols[2].z as f64;

        let tr = m00 + m11 + m22;
        let (x, y, z, w) = if tr > 0.0 {
            let s = (tr + 1.0).sqrt() * 2.0;
            (
                (m21 - m12) / s,
                (m02 - m20) / s,
                (m10 - m01) / s,
                0.25 * s,
            )
        } else if m00 > m11 && m00 > m22 {
            let s = (1.0 + m00 - m11 - m22).max(1e-12).sqrt() * 2.0;
            (
                0.25 * s,
                (m01 + m10) / s,
                (m02 + m20) / s,
                (m21 - m12) / s,
            )
        } else if m11 > m22 {
            let s = (1.0 + m11 - m00 - m22).max(1e-12).sqrt() * 2.0;
            (
                (m01 + m10) / s,
                0.25 * s,
                (m12 + m21) / s,
                (m02 - m20) / s,
            )
        } else {
            let s = (1.0 + m22 - m00 - m11).max(1e-12).sqrt() * 2.0;
            (
                (m02 + m20) / s,
                (m12 + m21) / s,
                0.25 * s,
                (m10 - m01) / s,
            )
        };

        Self::new(x as f32, y as f32, z as f32, w as f32).normalize()
    }

    /// Convert unit quaternion `(x, y, z, w)` to a column-vector 3x3 rotation matrix.
    pub fn to_mat3(&self) -> Mat3 {
        let q = self.normalize();
        let x = q.x;
        let y = q.y;
        let z = q.z;
        let w = q.w;

        let xx = x * x;
        let yy = y * y;
        let zz = z * z;
        let xy = x * y;
        let xz = x * z;
        let yz = y * z;
        let wx = w * x;
        let wy = w * y;
        let wz = w * z;

        Mat3::from_axes(
            Vec3::new(1.0 - 2.0 * (yy + zz), 2.0 * (xy + wz), 2.0 * (xz - wy)),
            Vec3::new(2.0 * (xy - wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz + wx)),
            Vec3::new(2.0 * (xz + wy), 2.0 * (yz - wx), 1.0 - 2.0 * (xx + yy)),
        )
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite() && self.w.is_finite()
    }
}

impl Mul<Quat> for Quat {
    type Output = Quat;
    #[inline]
    fn mul(self, rhs: Quat) -> Quat {
        self.mul(rhs)
    }
}

/// Build a 3x3 rotation matrix using Rodrigues' formula for `axis` and angle in degrees.
pub fn rodrigues_mat3(axis: Vec3, deg: f32) -> Mat3 {
    let rad = (deg as f64).to_radians();
    let len = (axis.x as f64 * axis.x as f64
        + axis.y as f64 * axis.y as f64
        + axis.z as f64 * axis.z as f64)
        .sqrt();
    if len < 1e-9 || rad.abs() < 1e-9 || !rad.is_finite() {
        return Mat3::IDENTITY;
    }
    let x = axis.x as f64 / len;
    let y = axis.y as f64 / len;
    let z = axis.z as f64 / len;
    let c = rad.cos();
    let s = rad.sin();
    let t = 1.0 - c;

    Mat3::from_rows(
        Vec3::new(
            (t * x * x + c) as f32,
            (t * x * y - s * z) as f32,
            (t * x * z + s * y) as f32,
        ),
        Vec3::new(
            (t * x * y + s * z) as f32,
            (t * y * y + c) as f32,
            (t * y * z - s * x) as f32,
        ),
        Vec3::new(
            (t * x * z - s * y) as f32,
            (t * y * z + s * x) as f32,
            (t * z * z + c) as f32,
        ),
    )
}

/// CoD Z-up LHC `(x, y, z)` to glTF Y-up RHC `(x, z, -y)`.
#[inline]
pub const fn lhc_to_rhc(v: Vec3) -> Vec3 {
    Vec3::new(v.x, v.z, -v.y)
}

/// glTF Y-up RHC `(gx, gy, gz)` to CoD Z-up LHC `(gx, -gz, gy)`.
#[inline]
pub const fn rhc_to_lhc(v: Vec3) -> Vec3 {
    Vec3::new(v.x, -v.z, v.y)
}

/// Change-of-basis matrix `C` satisfying `C * v == lhc_to_rhc(v)`.
pub const LHC_TO_RHC_BASIS: Mat3 = Mat3::from_rows(
    Vec3::new(1.0, 0.0, 0.0),
    Vec3::new(0.0, 0.0, 1.0),
    Vec3::new(0.0, -1.0, 0.0),
);

/// Convert a 3x3 rotation matrix from CoD LHC Z-up to glTF RHC Y-up: `C * M * C^T`.
#[inline]
pub fn lhc_to_rhc_mat3(m: &Mat3) -> Mat3 {
    LHC_TO_RHC_BASIS
        .mul_mat3(m)
        .mul_mat3(&LHC_TO_RHC_BASIS.transpose())
}

/// Convert a 3x3 rotation matrix from glTF RHC Y-up to CoD LHC Z-up: `C^T * M * C`.
#[inline]
pub fn rhc_to_lhc_mat3(m: &Mat3) -> Mat3 {
    LHC_TO_RHC_BASIS
        .transpose()
        .mul_mat3(m)
        .mul_mat3(&LHC_TO_RHC_BASIS)
}

/// Reverse triangle winding order between CoD LHC and glTF RHC.
#[inline]
pub const fn flip_winding(tri: [u32; 3]) -> [u32; 3] {
    [tri[2], tri[1], tri[0]]
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Default for Aabb {
    fn default() -> Self {
        Self::empty()
    }
}

impl Aabb {
    #[inline]
    pub const fn empty() -> Self {
        Self {
            min: Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY),
            max: Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
        }
    }

    #[inline]
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.min.x > self.max.x || self.min.y > self.max.y || self.min.z > self.max.z
    }

    #[inline]
    pub fn expand(&mut self, p: Vec3) {
        if !p.is_finite() {
            return;
        }
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    #[inline]
    pub fn merge(&mut self, other: &Self) {
        if other.is_empty() {
            return;
        }
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    #[inline]
    pub fn center(&self) -> Vec3 {
        if self.is_empty() {
            Vec3::ZERO
        } else {
            (self.min + self.max) * 0.5
        }
    }

    #[inline]
    pub fn extents(&self) -> Vec3 {
        if self.is_empty() {
            Vec3::ZERO
        } else {
            (self.max - self.min) * 0.5
        }
    }

    #[inline]
    pub fn radius(&self) -> f32 {
        self.extents().length()
    }
}

/// Rigid bone transform `(pos, rot)` used in Forward Kinematics and Linear Blend Skinning.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct FkTransform {
    pub pos: Vec3,
    pub rot: Mat3,
}

/// Compute global FK transforms from parent indices and local `(pos, rot)` arrays.
/// Supports arbitrary bone ordering (computes topological order internally) and rejects
/// out-of-range parents, self-parents, or parent cycles cleanly via `AfError::Validation`.
pub fn compute_fk_transforms(
    parents: &[i32],
    local_pos: &[Vec3],
    local_rot: &[Mat3],
) -> AfResult<Vec<FkTransform>> {
    let n = parents.len();
    if local_pos.len() != n || local_rot.len() != n {
        return Err(AfError::invalid_input(format!(
            "FK transform slice length mismatch: parents={n}, local_pos={}, local_rot={}",
            local_pos.len(),
            local_rot.len()
        )));
    }
    let order = topological_bone_order(parents)?;
    let mut globals = vec![FkTransform::default(); n];
    for idx in order {
        let p = parents[idx];
        if p < 0 {
            globals[idx] = FkTransform {
                pos: local_pos[idx],
                rot: local_rot[idx].orthonormalize(),
            };
        } else {
            let parent_tf = globals[p as usize];
            globals[idx] = FkTransform {
                pos: parent_tf.pos + parent_tf.rot.mul_vec3(local_pos[idx]),
                rot: parent_tf.rot.mul_mat3(&local_rot[idx]).orthonormalize(),
            };
        }
    }
    Ok(globals)
}

/// Convert global transforms into local parent-relative transforms.
pub fn compute_local_transforms(
    parents: &[i32],
    global_pos: &[Vec3],
    global_rot: &[Mat3],
) -> AfResult<Vec<FkTransform>> {
    let n = parents.len();
    if global_pos.len() != n || global_rot.len() != n {
        return Err(AfError::invalid_input(format!(
            "local transform slice length mismatch: parents={n}, global_pos={}, global_rot={}",
            global_pos.len(),
            global_rot.len()
        )));
    }
    let _ = topological_bone_order(parents)?;
    let mut locals = vec![FkTransform::default(); n];
    for i in 0..n {
        let p = parents[i];
        if p < 0 {
            locals[i] = FkTransform {
                pos: global_pos[i],
                rot: global_rot[i].orthonormalize(),
            };
        } else {
            let pi = p as usize;
            let pr_t = global_rot[pi].orthonormalize().transpose();
            locals[i] = FkTransform {
                pos: pr_t.mul_vec3(global_pos[i] - global_pos[pi]),
                rot: pr_t.mul_mat3(&global_rot[i]).orthonormalize(),
            };
        }
    }
    Ok(locals)
}

/// Compute a parent-before-child topological ordering of bones, rejecting invalid indices and cycles.
pub fn topological_bone_order(parents: &[i32]) -> AfResult<Vec<usize>> {
    let n = parents.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();

    for (i, &p) in parents.iter().enumerate() {
        if p == -1 {
            roots.push(i);
        } else if p < -1 || (p as usize) >= n {
            return Err(AfError::validation(format!(
                "bone {i} has out-of-range parent index {p} (bone count: {n})"
            )));
        } else if (p as usize) == i {
            return Err(AfError::validation(format!(
                "bone {i} cannot be its own parent"
            )));
        } else {
            children[p as usize].push(i);
        }
    }

    let mut order = Vec::with_capacity(n);
    let mut stack = roots;
    // Reverse roots so DFS/BFS visits lower indices first deterministically.
    stack.reverse();
    let mut visited = vec![false; n];

    while let Some(node) = stack.pop() {
        if visited[node] {
            return Err(AfError::validation(format!(
                "cycle detected at bone index {node}"
            )));
        }
        visited[node] = true;
        order.push(node);
        for &child in children[node].iter().rev() {
            stack.push(child);
        }
    }

    if order.len() != n {
        return Err(AfError::validation(format!(
            "cycle detected in bone hierarchy: visited {} of {} bones",
            order.len(),
            n
        )));
    }

    Ok(order)
}
