//! Just enough 3D maths for drawing: vectors, 4x4 matrices and cameras.
//!
//! 3D space is right-handed with y **up** (unlike the 2D world, where y
//! grows downwards): x to the right, y up, and the camera looks down -z by
//! default. Matrices are column-major, as WGSL expects, and project to
//! wgpu's 0..1 depth range. This is drawing code, so it is all `f32`;
//! simulation state stays in `Fx`.

use std::ops::{Add, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Vec3 = Vec3::new(0.0, 0.0, 0.0);
    pub const ONE: Vec3 = Vec3::new(1.0, 1.0, 1.0);
    pub const X: Vec3 = Vec3::new(1.0, 0.0, 0.0);
    pub const Y: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    pub const Z: Vec3 = Vec3::new(0.0, 0.0, 1.0);

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Vec3 { x, y, z }
    }

    pub fn dot(self, o: Vec3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    /// The same direction at length 1, or zero for a zero vector.
    pub fn normalize(self) -> Vec3 {
        let len = self.length();
        if len > 0.0 { self * (1.0 / len) } else { Vec3::ZERO }
    }

    pub fn to_array(self) -> [f32; 3] {
        [self.x, self.y, self.z]
    }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

impl Mul<f32> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f32) -> Vec3 {
        Vec3::new(self.x * s, self.y * s, self.z * s)
    }
}

impl Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        Vec3::new(-self.x, -self.y, -self.z)
    }
}

/// A 4x4 matrix stored as four columns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4 {
    pub cols: [[f32; 4]; 4],
}

impl Default for Mat4 {
    fn default() -> Self {
        Mat4::IDENTITY
    }
}

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4 {
        cols: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
    };

    pub fn translation(t: Vec3) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        m.cols[3] = [t.x, t.y, t.z, 1.0];
        m
    }

    pub fn scale(s: Vec3) -> Mat4 {
        Mat4 {
            cols: [
                [s.x, 0.0, 0.0, 0.0],
                [0.0, s.y, 0.0, 0.0],
                [0.0, 0.0, s.z, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// Turns `radians` about x, counter-clockwise looking down the axis.
    pub fn rotation_x(radians: f32) -> Mat4 {
        let (s, c) = radians.sin_cos();
        Mat4 {
            cols: [[1.0, 0.0, 0.0, 0.0], [0.0, c, s, 0.0], [0.0, -s, c, 0.0], [0.0, 0.0, 0.0, 1.0]],
        }
    }

    pub fn rotation_y(radians: f32) -> Mat4 {
        let (s, c) = radians.sin_cos();
        Mat4 {
            cols: [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]],
        }
    }

    pub fn rotation_z(radians: f32) -> Mat4 {
        let (s, c) = radians.sin_cos();
        Mat4 {
            cols: [[c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
        }
    }

    /// Turns by `rotation.x`, `.y` and `.z` radians about those axes,
    /// applied z first, then x, then y (as Unity does).
    pub fn rotation(rotation: Vec3) -> Mat4 {
        Mat4::rotation_y(rotation.y) * Mat4::rotation_x(rotation.x) * Mat4::rotation_z(rotation.z)
    }

    /// Turns `radians` about `axis` (any length), counter-clockwise looking
    /// down it towards the origin.
    pub fn rotation_about(axis: Vec3, radians: f32) -> Mat4 {
        let a = axis.normalize();
        let (s, c) = radians.sin_cos();
        let t = 1.0 - c;
        Mat4 {
            cols: [
                [t * a.x * a.x + c, t * a.x * a.y + s * a.z, t * a.x * a.z - s * a.y, 0.0],
                [t * a.x * a.y - s * a.z, t * a.y * a.y + c, t * a.y * a.z + s * a.x, 0.0],
                [t * a.x * a.z + s * a.y, t * a.y * a.z - s * a.x, t * a.z * a.z + c, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// The angles [`Mat4::rotation`] would need to make this matrix's
    /// rotation (about x, y and z in radians, x within ±90°), with any
    /// scale divided out first.
    pub fn euler_angles(&self) -> Vec3 {
        let col =
            |c: usize| Vec3::new(self.cols[c][0], self.cols[c][1], self.cols[c][2]).normalize();
        let (c0, c1, c2) = (col(0), col(1), col(2));
        // Row r, column c of the rotation is cN's r-th component.
        let x = (-c2.y).clamp(-1.0, 1.0).asin();
        if x.cos().abs() > 1e-4 {
            Vec3::new(x, c2.x.atan2(c2.z), c0.y.atan2(c1.y))
        } else {
            // Looking straight up or down: roll and yaw do the same, so
            // it's all yaw.
            Vec3::new(x, (-c0.z).atan2(c0.x), 0.0)
        }
    }

    /// Scale, then [`Mat4::rotation`] (radians), then move to `position`:
    /// the usual object transform.
    pub fn transform(position: Vec3, rotation: Vec3, scale: Vec3) -> Mat4 {
        Mat4::translation(position) * Mat4::rotation(rotation) * Mat4::scale(scale)
    }

    /// A camera at `eye` looking at `target`, with `up` roughly up.
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Mat4 {
        let f = (target - eye).normalize();
        let s = f.cross(up).normalize();
        let u = s.cross(f);
        Mat4 {
            cols: [
                [s.x, u.x, -f.x, 0.0],
                [s.y, u.y, -f.y, 0.0],
                [s.z, u.z, -f.z, 0.0],
                [-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0],
            ],
        }
    }

    /// Perspective projection: `fov_y` in radians, `aspect` width over
    /// height. Depth runs 0 at `near` to 1 at `far`.
    pub fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let f = 1.0 / (fov_y * 0.5).tan();
        let r = far / (near - far);
        Mat4 {
            cols: [
                [f / aspect, 0.0, 0.0, 0.0],
                [0.0, f, 0.0, 0.0],
                [0.0, 0.0, r, -1.0],
                [0.0, 0.0, near * r, 0.0],
            ],
        }
    }

    /// Orthographic projection of a box `height` tall, `height * aspect`
    /// wide, centred on the view axis. Depth runs 0 at `near` to 1 at `far`.
    pub fn orthographic(height: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
        let (hw, hh) = (height * aspect * 0.5, height * 0.5);
        let r = 1.0 / (near - far);
        Mat4 {
            cols: [
                [1.0 / hw, 0.0, 0.0, 0.0],
                [0.0, 1.0 / hh, 0.0, 0.0],
                [0.0, 0.0, r, 0.0],
                [0.0, 0.0, near * r, 1.0],
            ],
        }
    }

    /// `p` as a point (w = 1), divided by w afterwards.
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        let v = *self * [p.x, p.y, p.z, 1.0];
        let w = if v[3] != 0.0 { v[3] } else { 1.0 };
        Vec3::new(v[0] / w, v[1] / w, v[2] / w)
    }

    /// `d` as a direction (w = 0): turned and scaled, not moved.
    pub fn transform_vector(&self, d: Vec3) -> Vec3 {
        let v = *self * [d.x, d.y, d.z, 0.0];
        Vec3::new(v[0], v[1], v[2])
    }

    /// The matrix that undoes this one, or `None` if it squashes space
    /// flat and can't be undone.
    pub fn inverse(&self) -> Option<Mat4> {
        // Cofactor expansion on the flattened column-major array.
        let m: [f32; 16] = std::array::from_fn(|i| self.cols[i / 4][i % 4]);
        let mut inv = [0.0f32; 16];
        inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
            + m[9] * m[7] * m[14]
            + m[13] * m[6] * m[11]
            - m[13] * m[7] * m[10];
        inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
            - m[8] * m[7] * m[14]
            - m[12] * m[6] * m[11]
            + m[12] * m[7] * m[10];
        inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
            + m[8] * m[7] * m[13]
            + m[12] * m[5] * m[11]
            - m[12] * m[7] * m[9];
        inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
            - m[8] * m[6] * m[13]
            - m[12] * m[5] * m[10]
            + m[12] * m[6] * m[9];
        inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
            - m[9] * m[3] * m[14]
            - m[13] * m[2] * m[11]
            + m[13] * m[3] * m[10];
        inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
            + m[8] * m[3] * m[14]
            + m[12] * m[2] * m[11]
            - m[12] * m[3] * m[10];
        inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
            - m[8] * m[3] * m[13]
            - m[12] * m[1] * m[11]
            + m[12] * m[3] * m[9];
        inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
            + m[8] * m[2] * m[13]
            + m[12] * m[1] * m[10]
            - m[12] * m[2] * m[9];
        inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
            + m[5] * m[3] * m[14]
            + m[13] * m[2] * m[7]
            - m[13] * m[3] * m[6];
        inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
            - m[4] * m[3] * m[14]
            - m[12] * m[2] * m[7]
            + m[12] * m[3] * m[6];
        inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
            + m[4] * m[3] * m[13]
            + m[12] * m[1] * m[7]
            - m[12] * m[3] * m[5];
        inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
            - m[4] * m[2] * m[13]
            - m[12] * m[1] * m[6]
            + m[12] * m[2] * m[5];
        inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
            - m[5] * m[3] * m[10]
            - m[9] * m[2] * m[7]
            + m[9] * m[3] * m[6];
        inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
            + m[4] * m[3] * m[10]
            + m[8] * m[2] * m[7]
            - m[8] * m[3] * m[6];
        inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
            - m[4] * m[3] * m[9]
            - m[8] * m[1] * m[7]
            + m[8] * m[3] * m[5];
        inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
            + m[4] * m[2] * m[9]
            + m[8] * m[1] * m[6]
            - m[8] * m[2] * m[5];
        let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
        if det.abs() < f32::EPSILON * 1e-3 {
            return None;
        }
        let k = 1.0 / det;
        Some(Mat4 { cols: std::array::from_fn(|c| std::array::from_fn(|r| inv[c * 4 + r] * k)) })
    }

    /// What normals are multiplied by so they stay at right angles to a
    /// surface under this transform's scale: the upper 3x3's cofactors
    /// (its inverse transpose times its determinant, sign kept positive).
    /// Normals are renormalised after, so the scale doesn't matter.
    pub fn normal_matrix(&self) -> [[f32; 3]; 3] {
        let c = |col: usize| Vec3::new(self.cols[col][0], self.cols[col][1], self.cols[col][2]);
        let (a, b, d) = (c(0), c(1), c(2));
        // Columns of the cofactor matrix are the cross products of the
        // other two columns.
        let (x, y, z) = (b.cross(d), d.cross(a), a.cross(b));
        let sign = if a.dot(x) < 0.0 { -1.0 } else { 1.0 };
        [(x * sign).to_array(), (y * sign).to_array(), (z * sign).to_array()]
    }
}

impl Mul for Mat4 {
    type Output = Mat4;
    fn mul(self, o: Mat4) -> Mat4 {
        let mut cols = [[0.0; 4]; 4];
        for (out, col) in cols.iter_mut().zip(o.cols) {
            *out = self * col;
        }
        Mat4 { cols }
    }
}

impl Mul<[f32; 4]> for Mat4 {
    type Output = [f32; 4];
    fn mul(self, v: [f32; 4]) -> [f32; 4] {
        let mut out = [0.0; 4];
        for (col, s) in self.cols.iter().zip(v) {
            for (o, c) in out.iter_mut().zip(col) {
                *o += c * s;
            }
        }
        out
    }
}

/// How a [`Camera3D`] flattens the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    /// Far things look smaller. Vertical field of view in radians.
    Perspective { fov_y: f32 },
    /// No foreshortening: `height` world units fill the view top to bottom.
    /// Good for isometric and side-on 2.5D.
    Orthographic { height: f32 },
}

/// Where 3D draws are seen from. Takes effect for meshes queued after
/// [`crate::Renderer::set_camera3d`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera3D {
    pub eye: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub projection: Projection,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera3D {
    fn default() -> Self {
        Camera3D {
            eye: Vec3::new(0.0, 2.0, 6.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
            projection: Projection::Perspective { fov_y: 60f32.to_radians() },
            near: 0.1,
            far: 500.0,
        }
    }
}

impl Camera3D {
    /// How much of the view's height a sphere at `centre` of `radius`
    /// fills, 0 to 1 (and past 1 when it's bigger than the view): what a
    /// level of detail is chosen by, as Unity's LOD Group does.
    pub fn screen_share(&self, centre: Vec3, radius: f32) -> f32 {
        match self.projection {
            Projection::Perspective { fov_y } => {
                let distance = (centre - self.eye).length().max(self.near).max(1e-4);
                radius / (distance * (fov_y * 0.5).tan().max(1e-4))
            }
            Projection::Orthographic { height } => 2.0 * radius / height.max(1e-4),
        }
    }

    pub fn view(&self) -> Mat4 {
        Mat4::look_at(self.eye, self.target, self.up)
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        match self.projection {
            Projection::Perspective { fov_y } => {
                Mat4::perspective(fov_y, aspect, self.near, self.far)
            }
            Projection::Orthographic { height } => {
                Mat4::orthographic(height, aspect, self.near, self.far)
            }
        }
    }

    /// World to clip space for a view `aspect` wide over high.
    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        self.projection(aspect) * self.view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_share_halves_with_twice_the_distance() {
        let camera = Camera3D { eye: Vec3::ZERO, ..Camera3D::default() };
        let near = camera.screen_share(Vec3::new(0.0, 0.0, -10.0), 1.0);
        let far = camera.screen_share(Vec3::new(0.0, 0.0, -20.0), 1.0);
        assert!((near - 2.0 * far).abs() < 1e-5);
        // 60° tall: at distance d the view is 2 d tan 30° high.
        assert!((near - 1.0 / (10.0 * 30f32.to_radians().tan())).abs() < 1e-5);
        let flat = Camera3D { projection: Projection::Orthographic { height: 8.0 }, ..camera };
        assert_eq!(flat.screen_share(Vec3::new(0.0, 0.0, -99.0), 1.0), 0.25);
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-5
    }

    #[test]
    fn transforms_compose_right_to_left() {
        let m = Mat4::translation(Vec3::new(1.0, 2.0, 3.0)) * Mat4::scale(Vec3::new(2.0, 2.0, 2.0));
        assert!(close(m.transform_point(Vec3::ONE), Vec3::new(3.0, 4.0, 5.0)));
        assert!(close(m.transform_vector(Vec3::X), Vec3::new(2.0, 0.0, 0.0)));
    }

    #[test]
    fn rotations_turn_counter_clockwise_about_their_axis() {
        let q = std::f32::consts::FRAC_PI_2;
        assert!(close(Mat4::rotation_z(q).transform_point(Vec3::X), Vec3::Y));
        assert!(close(Mat4::rotation_x(q).transform_point(Vec3::Y), Vec3::Z));
        assert!(close(Mat4::rotation_y(q).transform_point(Vec3::Z), Vec3::X));
    }

    #[test]
    fn look_at_puts_the_target_straight_ahead_down_negative_z() {
        let view = Mat4::look_at(Vec3::new(3.0, 4.0, 5.0), Vec3::new(3.0, 4.0, -5.0), Vec3::Y);
        assert!(close(view.transform_point(Vec3::new(3.0, 4.0, -5.0)), Vec3::new(0.0, 0.0, -10.0)));
        // Right of the camera is +x, above it +y.
        assert!(close(view.transform_point(Vec3::new(4.0, 5.0, 5.0)), Vec3::new(1.0, 1.0, 0.0)));
    }

    #[test]
    fn projections_map_near_and_far_to_zero_and_one() {
        for proj in [
            Mat4::perspective(1.0, 16.0 / 9.0, 0.5, 100.0),
            Mat4::orthographic(10.0, 16.0 / 9.0, 0.5, 100.0),
        ] {
            assert!((proj.transform_point(Vec3::new(0.0, 0.0, -0.5)).z).abs() < 1e-5);
            assert!((proj.transform_point(Vec3::new(0.0, 0.0, -100.0)).z - 1.0).abs() < 1e-4);
        }
        // Half the field of view up lands on the top edge.
        let p = Mat4::perspective(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 10.0);
        assert!((p.transform_point(Vec3::new(0.0, 2.0, -2.0)).y - 1.0).abs() < 1e-5);
        let o = Mat4::orthographic(4.0, 2.0, 0.1, 10.0);
        assert!(close(o.transform_point(Vec3::new(4.0, 2.0, -0.1)), Vec3::new(1.0, 1.0, 0.0)));
    }

    #[test]
    fn euler_angles_round_trip_through_rotation() {
        for angles in [
            Vec3::new(0.3, -1.2, 0.7),
            Vec3::new(-1.0, 2.5, -2.9),
            Vec3::ZERO,
            Vec3::new(std::f32::consts::FRAC_PI_2, 0.4, 0.0),
        ] {
            let m = Mat4::rotation(angles) * Mat4::scale(Vec3::new(2.0, 3.0, 0.5));
            let back = Mat4::rotation(m.euler_angles());
            let plain = Mat4::rotation(angles);
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                let (a, b) = (back.transform_vector(axis), plain.transform_vector(axis));
                assert!(close(a, b), "{angles:?}: {a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn rotation_about_an_axis_matches_the_axis_rotations() {
        let q = 0.8;
        for (axis, m) in [
            (Vec3::X, Mat4::rotation_x(q)),
            (Vec3::Y, Mat4::rotation_y(q)),
            (Vec3::Z, Mat4::rotation_z(q)),
        ] {
            let about = Mat4::rotation_about(axis * 3.0, q);
            for v in [Vec3::X, Vec3::Y, Vec3::Z] {
                assert!(close(about.transform_vector(v), m.transform_vector(v)));
            }
        }
    }

    #[test]
    fn inverses_undo_their_matrix() {
        let camera = Camera3D { eye: Vec3::new(3.0, 2.0, 5.0), ..Default::default() };
        for m in [
            Mat4::transform(
                Vec3::new(1.0, -2.0, 3.0),
                Vec3::new(0.3, 1.1, -0.4),
                Vec3::new(2.0, 0.5, 1.5),
            ),
            camera.view_projection(16.0 / 9.0),
        ] {
            let product = m * m.inverse().unwrap();
            for (c, col) in product.cols.iter().enumerate() {
                for (r, v) in col.iter().enumerate() {
                    let want = if c == r { 1.0 } else { 0.0 };
                    assert!((v - want).abs() < 1e-4, "{product:?}");
                }
            }
        }
        assert!(Mat4::scale(Vec3::new(1.0, 0.0, 1.0)).inverse().is_none());
    }

    #[test]
    fn normals_stay_perpendicular_under_uneven_scale() {
        let m = Mat4::rotation_y(0.7) * Mat4::scale(Vec3::new(4.0, 1.0, 0.5));
        let n = m.normal_matrix();
        let apply = |v: Vec3| {
            Vec3::new(
                n[0][0] * v.x + n[1][0] * v.y + n[2][0] * v.z,
                n[0][1] * v.x + n[1][1] * v.y + n[2][1] * v.z,
                n[0][2] * v.x + n[1][2] * v.y + n[2][2] * v.z,
            )
        };
        // A slanted surface: its normal and a line along it.
        let normal = Vec3::new(1.0, 1.0, 0.0);
        let along = Vec3::new(1.0, -1.0, 0.0);
        assert!(apply(normal).dot(m.transform_vector(along)).abs() < 1e-4);
        // Mirroring doesn't turn normals inside out.
        let mirrored = Mat4::scale(Vec3::new(-1.0, 1.0, 1.0)).normal_matrix();
        assert!(mirrored[1][1] > 0.0);
    }
}
