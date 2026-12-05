//! Skeletons and skeletal animation imported with a rigged glTF model, as
//! Unity imports a model's rig and clips: [`Mesh::skeleton`](crate::Mesh)
//! holds the joints, [`Mesh::joints`](crate::Mesh) and
//! [`Mesh::weights`](crate::Mesh) bind each vertex to up to four of them,
//! and [`Mesh::animations`](crate::Mesh) holds the clips.
//!
//! Everything here is presentation: `f32` maths for drawing, never fed to
//! the simulation.
//!
//! # Conventions
//!
//! - Matrices are `[[f32; 4]; 4]`, column-major as glTF stores them:
//!   `m[column][row]`, translation in `m[3]`. They multiply column vectors
//!   (`p' = M * p`).
//! - Quaternions are `[x, y, z, w]`.
//! - Times are seconds; distances are the model's units (metres in glTF).
//!
//! # Posing
//!
//! [`Animation::sample`] gives one local [`Transform3`] per joint (the rest
//! pose with the animated properties replaced);
//! [`Skeleton::skin_matrices`] turns those into one matrix per joint,
//! `world(joint) * inverse_bind`, with `world = root_transform * parent's
//! world * local`. A vertex is skinned with
//! `sum(weights[i] * matrices[joints[i]]) * position` (normals with the
//! same blend, renormalised); [`Mesh::skinned_positions`](crate::Mesh)
//! does that on the CPU. At the rest pose ([`Skeleton::rest_pose`]) the
//! skin matrices of a well-made model are identity, so the vertices stay
//! where they were imported.

/// A local transform: translation, then rotation, then scale applied to a
/// point first (`T * R * S`), as glTF and Unity compose them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform3 {
    pub translation: [f32; 3],
    /// A unit quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

impl Default for Transform3 {
    fn default() -> Self {
        Transform3::IDENTITY
    }
}

impl Transform3 {
    pub const IDENTITY: Transform3 =
        Transform3 { translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };

    /// The column-major matrix `T * R * S`.
    pub fn matrix(&self) -> [[f32; 4]; 4] {
        let [x, y, z, w] = quat_normalize(self.rotation);
        let [sx, sy, sz] = self.scale;
        let [tx, ty, tz] = self.translation;
        [
            [
                (1.0 - 2.0 * (y * y + z * z)) * sx,
                2.0 * (x * y + z * w) * sx,
                2.0 * (x * z - y * w) * sx,
                0.0,
            ],
            [
                2.0 * (x * y - z * w) * sy,
                (1.0 - 2.0 * (x * x + z * z)) * sy,
                2.0 * (y * z + x * w) * sy,
                0.0,
            ],
            [
                2.0 * (x * z + y * w) * sz,
                2.0 * (y * z - x * w) * sz,
                (1.0 - 2.0 * (x * x + y * y)) * sz,
                0.0,
            ],
            [tx, ty, tz, 1.0],
        ]
    }
}

/// A model's joints (bones), parents before children.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skeleton {
    pub joints: Vec<Joint>,
    /// The world transform of the node above the skeleton's root joints
    /// (identity if they are at the top of the scene): a root joint's world
    /// matrix is `root_transform * its local`.
    pub root_transform: [[f32; 4]; 4],
}

/// One joint of a [`Skeleton`].
#[derive(Clone, Debug, PartialEq)]
pub struct Joint {
    /// The glTF node's name (`"node N"` if it has none).
    pub name: String,
    /// The parent joint, an index into [`Skeleton::joints`] always smaller
    /// than this joint's; `None` for a root.
    pub parent: Option<usize>,
    /// The local transform in the model's rest pose (its node's transform).
    pub rest: Transform3,
    /// Takes a vertex from the mesh's bind space into the joint's space
    /// (column-major).
    pub inverse_bind: [[f32; 4]; 4],
}

/// One animation clip of a model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Animation {
    /// The glTF animation's name (`"Animation N"` if it has none, N its
    /// index in the file).
    pub name: String,
    /// Seconds: the last key time of any channel.
    pub duration: f32,
    pub channels: Vec<Channel>,
}

/// One animated property of one joint.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// An index into [`Skeleton::joints`].
    pub joint: usize,
    pub property: Property,
    pub interpolation: Interpolation,
    /// Key times in seconds, increasing; never empty.
    pub times: Vec<f32>,
    /// One per key (`xyz` with `w = 0` for translation and scale, a
    /// quaternion `xyzw` for rotation); for [`Interpolation::CubicSpline`]
    /// three per key, as glTF stores them: in-tangent, value, out-tangent.
    pub values: Vec<[f32; 4]>,
}

/// Which part of a joint's [`Transform3`] a [`Channel`] animates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Property {
    Translation,
    Rotation,
    Scale,
}

/// How a [`Channel`] goes from one key to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Interpolation {
    /// Holds each key's value until the next key.
    Step,
    /// Straight lines; rotations take the shortest arc (slerp).
    Linear,
    /// Cubic Hermite with the keys' tangents (scaled by the key interval).
    CubicSpline,
}

impl Skeleton {
    /// Every joint's rest transform.
    pub fn rest_pose(&self) -> Vec<Transform3> {
        self.joints.iter().map(|j| j.rest).collect()
    }

    /// Each joint's world matrix for the local transforms `locals` (one per
    /// joint; missing ones use the rest pose): `root_transform`, then the
    /// parents' locals, then the joint's own.
    pub fn world_matrices(&self, locals: &[Transform3]) -> Vec<[[f32; 4]; 4]> {
        let mut world: Vec<[[f32; 4]; 4]> = Vec::with_capacity(self.joints.len());
        for (i, joint) in self.joints.iter().enumerate() {
            let local = locals.get(i).unwrap_or(&joint.rest).matrix();
            let parent = match joint.parent {
                Some(p) if p < i => &world[p],
                _ => &self.root_transform,
            };
            world.push(mat_mul(parent, &local));
        }
        world
    }

    /// The skinning matrix of each joint for the local transforms `locals`
    /// (see [`Skeleton::world_matrices`]): `world * inverse_bind`.
    pub fn skin_matrices(&self, locals: &[Transform3]) -> Vec<[[f32; 4]; 4]> {
        self.world_matrices(locals)
            .iter()
            .zip(&self.joints)
            .map(|(world, joint)| mat_mul(world, &joint.inverse_bind))
            .collect()
    }
}

impl Animation {
    /// The pose at `time` seconds: every joint's rest transform with the
    /// channels' properties sampled over it. With `looping` the time wraps
    /// around [`Animation::duration`]; without, it is clamped to
    /// `0..=duration`. Before a channel's first key it holds the first
    /// value, after its last the last.
    pub fn sample(&self, skeleton: &Skeleton, time: f32, looping: bool) -> Vec<Transform3> {
        let mut pose = skeleton.rest_pose();
        let time = self.wrap(time, looping);
        for channel in &self.channels {
            let Some(local) = pose.get_mut(channel.joint) else { continue };
            let Some(v) = channel.sample(time) else { continue };
            match channel.property {
                Property::Translation => local.translation = [v[0], v[1], v[2]],
                Property::Rotation => local.rotation = quat_normalize(v),
                Property::Scale => local.scale = [v[0], v[1], v[2]],
            }
        }
        pose
    }

    /// `time` wrapped into, or clamped to, the clip.
    fn wrap(&self, time: f32, looping: bool) -> f32 {
        if !time.is_finite() || self.duration <= 0.0 {
            return 0.0;
        }
        if looping { time.rem_euclid(self.duration) } else { time.clamp(0.0, self.duration) }
    }
}

impl Channel {
    /// The value at `time` seconds, `None` if the channel has no keys.
    pub fn sample(&self, time: f32) -> Option<[f32; 4]> {
        let cubic = self.interpolation == Interpolation::CubicSpline;
        let stride = if cubic { 3 } else { 1 };
        let keys = self.times.len().min(self.values.len() / stride);
        let value = |k: usize| self.values[k * stride + usize::from(cubic)];
        if keys == 0 {
            return None;
        }
        let rotation = self.property == Property::Rotation;
        let times = &self.times[..keys];
        if keys == 1 || time <= times[0] {
            return Some(value(0));
        }
        if time >= times[keys - 1] {
            return Some(value(keys - 1));
        }
        // The last key at or before `time`.
        let k = times.partition_point(|&t| t <= time).saturating_sub(1).min(keys - 2);
        let dt = times[k + 1] - times[k];
        let u = if dt > 0.0 { ((time - times[k]) / dt).clamp(0.0, 1.0) } else { 0.0 };
        let (a, b) = (value(k), value(k + 1));
        Some(match self.interpolation {
            Interpolation::Step => a,
            Interpolation::Linear if rotation => quat_slerp(a, b, u),
            Interpolation::Linear => lerp4(a, b, u),
            Interpolation::CubicSpline => {
                let out_tangent = self.values[k * 3 + 2];
                let in_tangent = self.values[(k + 1) * 3];
                let (u2, u3) = (u * u, u * u * u);
                let h = [
                    2.0 * u3 - 3.0 * u2 + 1.0,
                    dt * (u3 - 2.0 * u2 + u),
                    -2.0 * u3 + 3.0 * u2,
                    dt * (u3 - u2),
                ];
                let mut v = [0.0; 4];
                for i in 0..4 {
                    v[i] = h[0] * a[i] + h[1] * out_tangent[i] + h[2] * b[i] + h[3] * in_tangent[i];
                }
                if rotation { quat_normalize(v) } else { v }
            }
        })
    }
}

pub(crate) const IDENTITY: [[f32; 4]; 4] =
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// `a * b` (column-major).
pub(crate) fn mat_mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for (c, column) in out.iter_mut().enumerate() {
        for (r, value) in column.iter_mut().enumerate() {
            *value = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

/// The inverse of an affine matrix (bottom row `0 0 0 1`), identity if it
/// can't be inverted.
pub(crate) fn affine_inverse(m: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let [a, b, c] = [0, 1, 2].map(|i| [m[i][0], m[i][1], m[i][2]]);
    let cross = |u: [f32; 3], v: [f32; 3]| {
        [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]]
    };
    let dot = |u: [f32; 3], v: [f32; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let (bc, ca, ab) = (cross(b, c), cross(c, a), cross(a, b));
    let det = dot(a, bc);
    if det.abs() < f32::MIN_POSITIVE || !det.is_finite() {
        return IDENTITY;
    }
    // The rows of the inverse 3x3 are b×c, c×a and a×b over the determinant.
    let rows = [bc, ca, ab].map(|r| r.map(|v| v / det));
    let t = [m[3][0], m[3][1], m[3][2]];
    let mut out = IDENTITY;
    for col in 0..3 {
        for row in 0..3 {
            out[col][row] = rows[row][col];
        }
    }
    for row in 0..3 {
        out[3][row] = -dot(rows[row], t);
    }
    out
}

/// Two poses mixed: `t` 0 is all `from`, 1 all `to`. Translations and
/// scales blend straight, rotations the short way round, joint by joint
/// (a joint missing from one pose keeps the other's). How an animator
/// crossfades from one clip to the next.
pub fn blend_poses(from: &[Transform3], to: &[Transform3], t: f32) -> Vec<Transform3> {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 1.0 };
    let n = from.len().max(to.len());
    (0..n)
        .map(|i| match (from.get(i), to.get(i)) {
            (Some(a), Some(b)) => {
                let mix3 = |a: [f32; 3], b: [f32; 3]| [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t);
                Transform3 {
                    translation: mix3(a.translation, b.translation),
                    rotation: quat_slerp(a.rotation, b.rotation, t),
                    scale: mix3(a.scale, b.scale),
                }
            }
            (Some(only), None) | (None, Some(only)) => *only,
            (None, None) => Transform3::IDENTITY,
        })
        .collect()
}

/// `m * (p, 1)`.
pub(crate) fn mat_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    let row = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    [row(0), row(1), row(2)]
}

fn lerp4(a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * u)
}

fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let len = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    if len > 0.0 && len.is_finite() { q.map(|v| v / len) } else { [0.0, 0.0, 0.0, 1.0] }
}

/// Spherical interpolation the short way round; nearly equal rotations
/// fall back to a normalised lerp.
fn quat_slerp(a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    let mut d: f32 = (0..4).map(|i| a[i] * b[i]).sum();
    let b = if d < 0.0 {
        d = -d;
        b.map(|v| -v)
    } else {
        b
    };
    if d > 0.9995 {
        return quat_normalize(lerp4(a, b, u));
    }
    let theta = d.min(1.0).acos();
    let s = theta.sin();
    let (wa, wb) = (((1.0 - u) * theta).sin() / s, (u * theta).sin() / s);
    quat_normalize([0, 1, 2, 3].map(|i| a[i] * wa + b[i] * wb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poses_blend_halfway() {
        let a = Transform3 { translation: [0.0; 3], ..Transform3::IDENTITY };
        // A quarter turn about z.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let b = Transform3 {
            translation: [2.0, 0.0, 0.0],
            rotation: [0.0, 0.0, h, h],
            scale: [3.0; 3],
        };
        let mid = blend_poses(&[a], &[b], 0.5)[0];
        assert!(close(&mid.translation, &[1.0, 0.0, 0.0]));
        assert!(close(&mid.scale, &[2.0; 3]));
        // An eighth turn.
        let s = (std::f32::consts::PI / 8.0).sin();
        let c = (std::f32::consts::PI / 8.0).cos();
        assert!(close(&mid.rotation, &[0.0, 0.0, s, c]), "{:?}", mid.rotation);
        assert_eq!(blend_poses(&[a], &[b], 0.0)[0], a);
        assert_eq!(blend_poses(&[a], &[b], 1.0)[0].translation, b.translation);
    }

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4)
    }

    #[test]
    fn transforms_compose_translation_rotation_scale() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        // A quarter turn about +z, doubled, then moved up.
        let t = Transform3 {
            translation: [0.0, 1.0, 0.0],
            rotation: [0.0, 0.0, s, s],
            scale: [2.0, 2.0, 2.0],
        };
        let m = t.matrix();
        assert!(close(&mat_point(&m, [1.0, 0.0, 0.0]), &[0.0, 3.0, 0.0]));
        let inv = affine_inverse(&m);
        assert!(close(&mat_point(&inv, [0.0, 3.0, 0.0]), &[1.0, 0.0, 0.0]));
        assert!(close(mat_mul(&m, &inv).as_flattened(), IDENTITY.as_flattened()));
        assert_eq!(Transform3::default().matrix(), IDENTITY);
    }

    #[test]
    fn slerp_takes_the_short_way_and_cubic_splines_hit_their_keys() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let a = [0.0, 0.0, 0.0, 1.0];
        // -q is the same quarter turn about +y; the halfway point is 45°.
        let b = [0.0, -s, 0.0, -s];
        let h = quat_slerp(a, b, 0.5);
        let half = (std::f32::consts::FRAC_PI_8).sin();
        assert!(close(&h, &[0.0, half, 0.0, std::f32::consts::FRAC_PI_8.cos()]), "{h:?}");

        let channel = Channel {
            joint: 0,
            property: Property::Translation,
            interpolation: Interpolation::CubicSpline,
            times: vec![0.0, 2.0],
            values: vec![
                [0.0; 4],
                [0.0, 0.0, 0.0, 0.0],
                [0.0; 4],
                [0.0; 4],
                [4.0, 0.0, 0.0, 0.0],
                [0.0; 4],
            ],
        };
        assert!(close(&channel.sample(0.0).unwrap(), &[0.0; 4]));
        assert!(close(&channel.sample(2.0).unwrap(), &[4.0, 0.0, 0.0, 0.0]));
        // Flat tangents: smoothstep, halfway at the middle.
        assert!(close(&channel.sample(1.0).unwrap(), &[2.0, 0.0, 0.0, 0.0]));
        assert!(close(&channel.sample(0.5).unwrap(), &[0.625, 0.0, 0.0, 0.0]));
    }
}
