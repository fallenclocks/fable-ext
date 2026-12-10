//! Small 4x4 matrix helpers (column-major, like glTF) for rest poses and baked transforms.

use super::model::Transform;

/// Column-major 4x4 matrix.
pub type Mat4 = [f32; 16];

/// Identity matrix.
pub const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Matrix of a translation, rotation and scale (scale applied first).
#[must_use]
pub fn from_trs(t: &Transform) -> Mat4 {
    let [x, y, z, w] = t.rotation;
    let [sx, sy, sz] = t.scale;
    let (x2, y2, z2) = (x + x, y + y, z + z);
    let (xx, xy, xz) = (x * x2, x * y2, x * z2);
    let (yy, yz, zz) = (y * y2, y * z2, z * z2);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    [
        (1.0 - (yy + zz)) * sx,
        (xy + wz) * sx,
        (xz - wy) * sx,
        0.0,
        (xy - wz) * sy,
        (1.0 - (xx + zz)) * sy,
        (yz + wx) * sy,
        0.0,
        (xz + wy) * sz,
        (yz - wx) * sz,
        (1.0 - (xx + yy)) * sz,
        0.0,
        t.translation[0],
        t.translation[1],
        t.translation[2],
        1.0,
    ]
}

/// `a * b`.
#[must_use]
pub fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            out[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    out
}

/// Inverse of an affine matrix (last row `0 0 0 1`). Returns `None` when singular.
#[must_use]
pub fn inverse_affine(m: &Mat4) -> Option<Mat4> {
    let (a, b, c) = (m[0], m[4], m[8]);
    let (d, e, f) = (m[1], m[5], m[9]);
    let (g, h, i) = (m[2], m[6], m[10]);
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if det.abs() < 1.0e-12 || !det.is_finite() {
        return None;
    }
    let inv = 1.0 / det;
    // Inverse 3x3 (row-major thinking, stored column-major below).
    let r00 = (e * i - f * h) * inv;
    let r01 = (c * h - b * i) * inv;
    let r02 = (b * f - c * e) * inv;
    let r10 = (f * g - d * i) * inv;
    let r11 = (a * i - c * g) * inv;
    let r12 = (c * d - a * f) * inv;
    let r20 = (d * h - e * g) * inv;
    let r21 = (b * g - a * h) * inv;
    let r22 = (a * e - b * d) * inv;
    let (tx, ty, tz) = (m[12], m[13], m[14]);
    Some([
        r00,
        r10,
        r20,
        0.0,
        r01,
        r11,
        r21,
        0.0,
        r02,
        r12,
        r22,
        0.0,
        -(r00 * tx + r01 * ty + r02 * tz),
        -(r10 * tx + r11 * ty + r12 * tz),
        -(r20 * tx + r21 * ty + r22 * tz),
        1.0,
    ])
}

/// Transforms a point.
#[must_use]
pub fn point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

/// Transforms a direction (no translation).
#[must_use]
pub fn vector(m: &Mat4, v: [f32; 3]) -> [f32; 3] {
    [
        m[0] * v[0] + m[4] * v[1] + m[8] * v[2],
        m[1] * v[0] + m[5] * v[1] + m[9] * v[2],
        m[2] * v[0] + m[6] * v[1] + m[10] * v[2],
    ]
}

/// Normal matrix (inverse transpose of the upper 3x3), as a 4x4 with no translation.
#[must_use]
pub fn normal_matrix(m: &Mat4) -> Option<Mat4> {
    let inv = inverse_affine(m)?;
    Some([
        inv[0], inv[4], inv[8], 0.0, inv[1], inv[5], inv[9], 0.0, inv[2], inv[6], inv[10], 0.0,
        0.0, 0.0, 0.0, 1.0,
    ])
}

/// Normalizes a 3-vector; returns it unchanged when its length is zero.
#[must_use]
pub fn normalize(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 0.0 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        v
    }
}

/// Splits an affine matrix into translation, rotation and (positive) scale.
#[must_use]
pub fn decompose(m: &Mat4) -> Transform {
    let len = |c: usize| (m[c] * m[c] + m[c + 1] * m[c + 1] + m[c + 2] * m[c + 2]).sqrt();
    let mut scale = [len(0), len(4), len(8)];
    let det = m[0] * (m[5] * m[10] - m[9] * m[6]) - m[4] * (m[1] * m[10] - m[9] * m[2])
        + m[8] * (m[1] * m[6] - m[5] * m[2]);
    if det < 0.0 {
        scale[0] = -scale[0];
    }
    let s = |v: f32| if v == 0.0 { 1.0 } else { v };
    let (m00, m10, m20) = (m[0] / s(scale[0]), m[1] / s(scale[0]), m[2] / s(scale[0]));
    let (m01, m11, m21) = (m[4] / s(scale[1]), m[5] / s(scale[1]), m[6] / s(scale[1]));
    let (m02, m12, m22) = (m[8] / s(scale[2]), m[9] / s(scale[2]), m[10] / s(scale[2]));
    let trace = m00 + m11 + m22;
    let rotation = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (m01 + m10) / s, (m02 + m20) / s, (m21 - m12) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(m01 + m10) / s, 0.25 * s, (m12 + m21) / s, (m02 - m20) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(m02 + m20) / s, (m12 + m21) / s, 0.25 * s, (m10 - m01) / s]
    };
    Transform {
        translation: [m[12], m[13], m[14]],
        rotation,
        scale,
    }
}

/// `true` when every element is within `tol` of the identity matrix.
#[must_use]
pub fn is_identity(m: &Mat4, tol: f32) -> bool {
    m.iter()
        .zip(IDENTITY.iter())
        .all(|(a, b)| (a - b).abs() <= tol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trs_round_trips_through_matrix() {
        let t = Transform {
            translation: [1.0, 2.0, 3.0],
            rotation: [0.0, 0.382_683_43, 0.0, 0.923_879_5],
            scale: [2.0, 2.0, 2.0],
        };
        let m = from_trs(&t);
        let back = decompose(&m);
        for i in 0..3 {
            assert!((back.translation[i] - t.translation[i]).abs() < 1e-5);
            assert!((back.scale[i] - t.scale[i]).abs() < 1e-5);
        }
        for i in 0..4 {
            assert!((back.rotation[i] - t.rotation[i]).abs() < 1e-5);
        }
        let inv = inverse_affine(&m).unwrap();
        assert!(is_identity(&mul(&m, &inv), 1e-5));
    }
}
