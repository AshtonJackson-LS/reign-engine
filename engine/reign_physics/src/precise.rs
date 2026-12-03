//! Precise fixed-point numbers for 3D physics.
//!
//! [`Fx`] has 8 fractional bits, which is plenty for a position but too
//! coarse for what happens to it in one 1/120 s tick: a body moving at
//! 0.4 units a second covers less than 1/256 of a unit. So 3D physics works
//! in [`P`] (16 fractional bits, in an `i64`) and [`P3`] vectors, and only
//! rounds back to `Fx` when it stores a result, keeping what was rounded off
//! for the next tick. Integer maths only, so it's exact on every machine.

use std::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};

use reign_core::{Fx, FxVec3};

/// Fractional bits in a [`P`].
pub const P_BITS: u32 = 16;
/// One, as a [`P`].
pub const ONE: P = 1 << P_BITS;
/// Bits a [`P`] has beyond an [`Fx`].
const EXTRA_BITS: u32 = P_BITS - Fx::FRAC_BITS;

/// A precise number: 1/65536ths of a unit.
pub type P = i64;

/// `a * b` for two [`P`]s.
pub fn mul(a: P, b: P) -> P {
    saturate((a as i128 * b as i128) >> P_BITS)
}

/// `a / b` for two [`P`]s, rounded towards zero; zero when `b` is zero.
pub fn div(a: P, b: P) -> P {
    if b == 0 {
        return 0;
    }
    saturate(((a as i128) << P_BITS) / b as i128)
}

/// The square root, rounded down; zero for negative numbers.
pub fn sqrt(a: P) -> P {
    if a <= 0 {
        return 0;
    }
    // sqrt(a / 2^16) * 2^16 = sqrt(a * 2^16).
    saturate((((a as u128) << P_BITS).isqrt()) as i128)
}

fn saturate(v: i128) -> P {
    v.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// The angle from the x axis to the point (`x`, `y`), in radians with
/// [`P_BITS`] fractional bits, in (-π, π]; zero at the origin. Integer
/// maths only: the ratio is halved twice with the half-angle formula, then
/// summed as a series, so it's exact to the last bit on every machine.
pub fn atan2(y: P, x: P) -> P {
    if x == 0 && y == 0 {
        return 0;
    }
    let one = Q_ONE as i128;
    let (ax, ay) = (x.unsigned_abs() as i128, y.unsigned_abs() as i128);
    let steep = ay > ax;
    let (num, den) = if steep { (ax, ay) } else { (ay, ax) };
    // tan of the angle to the nearer axis, in [0, 1].
    let mut t = (num << Q_BITS) / den;
    // atan(t) = 2 atan(t / (1 + sqrt(1 + t²))), twice: t ends under 0.2.
    for _ in 0..2 {
        let s = ((one * one + t * t) as u128).isqrt() as i128;
        t = (t << Q_BITS) / (one + s);
    }
    let t2 = qmul(t, t);
    let (mut term, mut sum) = (t, t);
    for n in 1..12_i128 {
        term = -qmul(term, t2);
        sum += term / (2 * n + 1);
    }
    let pi = PI_Q40 >> (40 - Q_BITS);
    let mut a = sum * 4;
    if steep {
        a = pi / 2 - a;
    }
    if x < 0 {
        a = pi - a;
    }
    if y < 0 {
        a = -a;
    }
    let shift = Q_BITS - P_BITS;
    ((a + (1 << (shift - 1))) >> shift) as P
}

/// An [`Fx`] as a [`P`], exactly.
pub fn from_fx(v: Fx) -> P {
    (v.raw() as i64) << EXTRA_BITS
}

/// A [`P`] rounded to the nearest [`Fx`].
pub fn to_fx(v: P) -> Fx {
    let raw = (v.saturating_add(1 << (EXTRA_BITS - 1))) >> EXTRA_BITS;
    Fx::from_raw(raw.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

/// A percentage (0-100) as a [`P`] fraction.
pub fn percent(p: u8) -> P {
    ONE * p.min(100) as i64 / 100
}

/// A point or direction in 3D with 16 fractional bits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct P3 {
    pub x: P,
    pub y: P,
    pub z: P,
}

impl P3 {
    pub const ZERO: P3 = P3 { x: 0, y: 0, z: 0 };
    pub const X: P3 = P3 { x: ONE, y: 0, z: 0 };
    pub const Y: P3 = P3 { x: 0, y: ONE, z: 0 };
    pub const Z: P3 = P3 { x: 0, y: 0, z: ONE };

    pub const fn new(x: P, y: P, z: P) -> Self {
        P3 { x, y, z }
    }

    /// Whole units on each axis.
    pub const fn units(x: i64, y: i64, z: i64) -> Self {
        P3 { x: x << P_BITS, y: y << P_BITS, z: z << P_BITS }
    }

    pub fn from_fx(v: FxVec3) -> Self {
        P3::new(from_fx(v.x), from_fx(v.y), from_fx(v.z))
    }

    /// Rounded to the nearest [`FxVec3`].
    pub fn to_fx(self) -> FxVec3 {
        FxVec3::new(to_fx(self.x), to_fx(self.y), to_fx(self.z))
    }

    /// For drawing and tests only.
    pub fn to_f32(self) -> [f32; 3] {
        [self.x, self.y, self.z].map(|v| v as f32 / ONE as f32)
    }

    pub fn get(self, axis: usize) -> P {
        [self.x, self.y, self.z][axis]
    }

    pub fn dot(self, o: P3) -> P {
        let s = (self.x as i128 * o.x as i128)
            .saturating_add(self.y as i128 * o.y as i128)
            .saturating_add(self.z as i128 * o.z as i128);
        saturate(s >> P_BITS)
    }

    pub fn cross(self, o: P3) -> P3 {
        let f = |a: P, b: P, c: P, d: P| {
            saturate((a as i128 * b as i128).saturating_sub(c as i128 * d as i128) >> P_BITS)
        };
        P3::new(
            f(self.y, o.z, self.z, o.y),
            f(self.z, o.x, self.x, o.z),
            f(self.x, o.y, self.y, o.x),
        )
    }

    fn squared_raw(self) -> u128 {
        let [x, y, z] = [self.x, self.y, self.z].map(|v| v.unsigned_abs() as u128);
        x * x + y * y + z * z
    }

    pub fn length(self) -> P {
        saturate(self.squared_raw().isqrt() as i128)
    }

    /// The same direction with length one, or zero for (near enough) the
    /// zero vector.
    pub fn normalize(self) -> P3 {
        let len = self.squared_raw().isqrt() as i128;
        if len == 0 {
            return P3::ZERO;
        }
        let f = |v: P| saturate(((v as i128) << P_BITS) / len);
        P3::new(f(self.x), f(self.y), f(self.z))
    }

    /// Multiplied by a [`P`].
    pub fn scale(self, s: P) -> P3 {
        P3::new(mul(self.x, s), mul(self.y, s), mul(self.z, s))
    }

    /// Divided by a whole number.
    pub fn div_int(self, d: i64) -> P3 {
        P3::new(self.x / d, self.y / d, self.z / d)
    }

    pub fn min(self, o: P3) -> P3 {
        P3::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }

    pub fn max(self, o: P3) -> P3 {
        P3::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }

    pub fn abs(self) -> P3 {
        P3::new(self.x.saturating_abs(), self.y.saturating_abs(), self.z.saturating_abs())
    }

    /// The largest of the three.
    pub fn max_element(self) -> P {
        self.x.max(self.y).max(self.z)
    }
}

impl Add for P3 {
    type Output = P3;
    fn add(self, o: P3) -> P3 {
        P3::new(self.x.saturating_add(o.x), self.y.saturating_add(o.y), self.z.saturating_add(o.z))
    }
}

impl AddAssign for P3 {
    fn add_assign(&mut self, o: P3) {
        *self = *self + o;
    }
}

impl Sub for P3 {
    type Output = P3;
    fn sub(self, o: P3) -> P3 {
        P3::new(self.x.saturating_sub(o.x), self.y.saturating_sub(o.y), self.z.saturating_sub(o.z))
    }
}

impl SubAssign for P3 {
    fn sub_assign(&mut self, o: P3) {
        *self = *self - o;
    }
}

impl Neg for P3 {
    type Output = P3;
    fn neg(self) -> P3 {
        P3::new(self.x.saturating_neg(), self.y.saturating_neg(), self.z.saturating_neg())
    }
}

impl Mul<P> for P3 {
    type Output = P3;
    fn mul(self, s: P) -> P3 {
        self.scale(s)
    }
}

/// An orientation as three unit axes: where an object's own x, y and z
/// point in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Basis(pub [P3; 3]);

impl Basis {
    pub const IDENTITY: Basis = Basis([P3::X, P3::Y, P3::Z]);

    /// The turn a 3D object's rotation (degrees about x, y and z, applied
    /// z, then x, then y) makes, as [`FxVec3::rotated_deg`] does it.
    pub fn from_degrees(degrees: FxVec3) -> Basis {
        // An `FxVec3` whose raw parts are 65536 is a P3 unit vector once
        // turned, at the full 16-bit precision of the sines.
        let unit = Fx::from_raw(ONE as i32);
        let z = Fx::ZERO;
        let turn = |v: FxVec3| {
            let t = v.rotated_deg(degrees);
            P3::new(t.x.raw() as P, t.y.raw() as P, t.z.raw() as P)
        };
        Basis([
            turn(FxVec3::new(unit, z, z)),
            turn(FxVec3::new(z, unit, z)),
            turn(FxVec3::new(z, z, unit)),
        ])
    }

    /// This turn followed by `outer`'s (a parent's).
    pub fn then(self, outer: Basis) -> Basis {
        Basis(self.0.map(|a| outer.apply(a)))
    }

    /// A vector in this basis' space turned into the world's.
    pub fn apply(self, v: P3) -> P3 {
        self.0[0] * v.x + self.0[1] * v.y + self.0[2] * v.z
    }

    /// A world vector in this basis' space: the opposite of [`apply`].
    ///
    /// [`apply`]: Basis::apply
    pub fn unapply(self, v: P3) -> P3 {
        P3::new(v.dot(self.0[0]), v.dot(self.0[1]), v.dot(self.0[2]))
    }
}

/// Fractional bits of a [`Quat`]'s parts: finer than [`P`], so a slow spin
/// still turns a body a little every tick.
pub const Q_BITS: u32 = 30;
/// One, in a [`Quat`]'s parts.
pub const Q_ONE: i64 = 1 << Q_BITS;
/// π in 24.40 fixed point.
pub const PI_Q40: i128 = 3_454_217_652_358;

/// How near facing straight up or down (the cosine of the pitch, with
/// [`Q_BITS`] fractional bits; about 0.0035 degrees) [`Quat::to_degrees`]
/// takes as exactly so: nearer, y and z can't be told apart, and a body
/// resting on its side would show them wandering.
const LOCKED: i64 = Q_ONE >> 14;

/// `a * b` for two numbers with [`Q_BITS`] fractional bits.
fn qmul(a: i128, b: i128) -> i128 {
    (a * b) >> Q_BITS
}

/// sin and cos of `r` radians (30 fractional bits, at most about a quarter
/// turn either way), by their Taylor series: integer maths only.
fn sin_cos_q30(r: i64) -> (i64, i64) {
    let x = (r as i128).abs();
    let x2 = qmul(x, x);
    let (mut term, mut s) = (x, x);
    let (mut cterm, mut c) = (Q_ONE as i128, Q_ONE as i128);
    for k in 1..12_i128 {
        term = -qmul(term, x2) / ((2 * k) * (2 * k + 1));
        s += term;
        cterm = -qmul(cterm, x2) / ((2 * k - 1) * (2 * k));
        c += cterm;
    }
    let s = if r < 0 { -s } else { s };
    (s as i64, c as i64)
}

/// An orientation as a unit quaternion, its parts with [`Q_BITS`]
/// fractional bits: what 3D physics turns a spinning body by, kept
/// normalized with the integer square root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Quat {
    pub w: i64,
    pub x: i64,
    pub y: i64,
    pub z: i64,
}

impl Quat {
    pub const IDENTITY: Quat = Quat { w: Q_ONE, x: 0, y: 0, z: 0 };

    /// A turn of `degrees` (an [`Fx`] angle, any size) about one of the
    /// world's axes (0 x, 1 y, 2 z).
    pub fn about(axis: usize, degrees: Fx) -> Quat {
        // Half the angle, in (-90, 90] degrees, in radians.
        let half_raw = degrees.wrap_deg().raw() as i128;
        let r = (half_raw * PI_Q40 / (2 * 180 * 256)) >> (40 - Q_BITS);
        let (s, c) = sin_cos_q30(r as i64);
        let mut q = Quat { w: c, x: 0, y: 0, z: 0 };
        match axis {
            0 => q.x = s,
            1 => q.y = s,
            _ => q.z = s,
        }
        q
    }

    /// The turn a 3D object's rotation makes (degrees about x, y and z,
    /// applied z, then x, then y), as [`Basis::from_degrees`] does.
    pub fn from_degrees(degrees: FxVec3) -> Quat {
        Quat::about(1, degrees.y)
            .then_after(Quat::about(0, degrees.x))
            .then_after(Quat::about(2, degrees.z))
            .normalized()
    }

    /// `self * inner`: `inner`'s turn first, then this one.
    pub fn then_after(self, inner: Quat) -> Quat {
        let (a, b) = (self.parts(), inner.parts());
        let m = |i: usize, j: usize| a[i] * b[j];
        let w = m(0, 0) - m(1, 1) - m(2, 2) - m(3, 3);
        let x = m(0, 1) + m(1, 0) + m(2, 3) - m(3, 2);
        let y = m(0, 2) - m(1, 3) + m(2, 0) + m(3, 1);
        let z = m(0, 3) + m(1, 2) - m(2, 1) + m(3, 0);
        let s = |v: i128| (v >> Q_BITS) as i64;
        Quat { w: s(w), x: s(x), y: s(y), z: s(z) }
    }

    fn parts(self) -> [i128; 4] {
        [self.w, self.x, self.y, self.z].map(|v| v as i128)
    }

    /// The opposite turn.
    pub fn conjugate(self) -> Quat {
        Quat { w: self.w, x: -self.x, y: -self.y, z: -self.z }
    }

    /// Scaled back to length one; the identity for (near enough) zero.
    pub fn normalized(self) -> Quat {
        let n2: u128 = self.parts().iter().map(|&v| (v * v) as u128).sum();
        let len = n2.isqrt() as i128;
        if len == 0 {
            return Quat::IDENTITY;
        }
        let f = |v: i64| (((v as i128) << Q_BITS) / len) as i64;
        Quat { w: f(self.w), x: f(self.x), y: f(self.y), z: f(self.z) }
    }

    /// This orientation after turning at `omega` (radians a second about
    /// the world's x, y and z) for `1 / rate` of a second: exactly about
    /// the spin's axis, by the series for the half angle's sine and cosine.
    pub fn turned(self, omega: P3, rate: i64) -> Quat {
        if omega == P3::ZERO {
            return self;
        }
        // Half the turn, as a vector with 30 fractional bits.
        let h = [omega.x, omega.y, omega.z]
            .map(|w| ((w as i128) << (Q_BITS - P_BITS)) / (2 * rate.max(1) as i128));
        let h2 = qmul(h[0], h[0]) + qmul(h[1], h[1]) + qmul(h[2], h[2]);
        let h4 = qmul(h2, h2);
        let h6 = qmul(h4, h2);
        let one = Q_ONE as i128;
        let cos = one - h2 / 2 + h4 / 24 - h6 / 720;
        let sinc = one - h2 / 6 + h4 / 120 - h6 / 5040;
        let d = Quat {
            w: cos as i64,
            x: qmul(h[0], sinc) as i64,
            y: qmul(h[1], sinc) as i64,
            z: qmul(h[2], sinc) as i64,
        };
        d.then_after(self).normalized()
    }

    /// Where this turn sends the world's x, y and z, with 30 fractional
    /// bits: the columns of its rotation matrix.
    fn columns(self) -> [[i64; 3]; 3] {
        let [w, x, y, z] = self.parts();
        let two = |a: i128, b: i128| ((2 * a * b) >> Q_BITS) as i64;
        let one = Q_ONE;
        [
            [one - two(y, y) - two(z, z), two(x, y) + two(w, z), two(x, z) - two(w, y)],
            [two(x, y) - two(w, z), one - two(x, x) - two(z, z), two(y, z) + two(w, x)],
            [two(x, z) + two(w, y), two(y, z) - two(w, x), one - two(x, x) - two(y, y)],
        ]
    }

    /// The same turn as three unit axes, in [`P`] precision.
    pub fn basis(self) -> Basis {
        let shift = Q_BITS - P_BITS;
        let round = |v: i64| (v + (1 << (shift - 1))) >> shift;
        Basis(self.columns().map(|c| P3::new(round(c[0]), round(c[1]), round(c[2]))))
    }

    /// The same turn as degrees about x, y and z (applied z, then x, then
    /// y), the way a `Transform3D` stores it: x in [-90, 90], y and z in
    /// (-180, 180]. Facing straight up or down (where y and z turn about
    /// the same axis), z is zero and y does the turning.
    pub fn to_degrees(self) -> FxVec3 {
        let [ex, ey, ez] = self.columns();
        // R = Ry Rx Rz: R z = (cos x sin y, -sin x, cos x cos y),
        // (R x).y = sin z cos x and (R y).y = cos z cos x.
        let sx = -ez[1];
        let cx = ((ez[0] as i128 * ez[0] as i128 + ez[2] as i128 * ez[2] as i128) as u128).isqrt()
            as i64;
        let x = Fx::atan2_deg_wide(sx, cx);
        let (y, z) = if cx > LOCKED {
            (Fx::atan2_deg_wide(ez[0], ez[2]), Fx::atan2_deg_wide(ex[1], ey[1]))
        } else {
            (Fx::atan2_deg_wide(-ex[2], ex[0]), Fx::ZERO)
        };
        FxVec3::new(x, y, z)
    }

    /// How far apart two orientations are, in radians with [`P_BITS`]
    /// fractional bits (approximately, for small angles: twice the length
    /// of the difference's vector part).
    pub fn angle_to(self, o: Quat) -> P {
        let d = o.then_after(self.conjugate());
        let v = ((d.x as i128 * d.x as i128 + d.y as i128 * d.y as i128 + d.z as i128 * d.z as i128)
            as u128)
            .isqrt() as i64;
        (2 * v) >> (Q_BITS - P_BITS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atan2_finds_angles_in_every_quadrant() {
        let quarter = (PI_Q40 >> 25) as P; // π/2 in P.
        assert_eq!(atan2(0, 0), 0);
        assert_eq!(atan2(0, ONE), 0);
        assert!((atan2(ONE, 0) - quarter).abs() <= 1);
        assert!((atan2(0, -ONE) - 2 * quarter).abs() <= 1);
        assert!((atan2(-ONE, 0) + quarter).abs() <= 1);
        assert!((atan2(ONE, ONE) - quarter / 2).abs() <= 1);
        // -3π/4 = -2.3561945 rad.
        assert!((atan2(-ONE, -ONE) + 154416).abs() <= 1, "{}", atan2(-ONE, -ONE));
        // atan(0.5) = 0.4636476 rad.
        assert!((atan2(ONE, 2 * ONE) - 30386).abs() <= 1, "{}", atan2(ONE, 2 * ONE));
        // Scale doesn't matter.
        assert_eq!(atan2(3 * ONE, 4 * ONE), atan2(3, 4));
    }

    #[test]
    fn quaternions_turn_as_euler_angles_do() {
        for d in [(0, 90, 0), (30, 45, -60), (-89, 10, 170), (12, -135, 77), (90, 30, 0)] {
            let deg = FxVec3::from_units(d.0, d.1, d.2);
            let q = Quat::from_degrees(deg).basis();
            let b = Basis::from_degrees(deg);
            for i in 0..3 {
                let e = (q.0[i] - b.0[i]).abs().max_element();
                assert!(e < 8, "{d:?} axis {i}: {:?} vs {:?}", q.0[i], b.0[i]);
            }
        }
    }

    #[test]
    fn euler_round_trips_are_stable_even_facing_straight_up() {
        let raw =
            |x: i32, y: i32, z: i32| FxVec3::new(Fx::from_raw(x), Fx::from_raw(y), Fx::from_raw(z));
        let cases = [
            raw(0, 0, 0),
            raw(30 * 256, 45 * 256, -60 * 256),
            raw(89 * 256 + 200, 17, -4000),
            raw(90 * 256, 30 * 256, 0),
            raw(-90 * 256, -120 * 256, 0),
            raw(-89 * 256 - 255, 179 * 256, 179 * 256),
            raw(5, -5, 7),
        ];
        for deg in cases {
            let q = Quat::from_degrees(deg);
            let back = q.to_degrees();
            let again = Quat::from_degrees(back);
            // The same turn, within the 1/256 degree an Fx angle holds.
            let err = q.angle_to(again);
            assert!(err < ONE / 4000, "{deg:?} -> {back:?}: off by {err}");
            // And converting once more changes nothing (but within a
            // hair of straight up, where y and z are the same turn).
            if back.x.abs() < Fx::from_px(89) {
                assert_eq!(again.to_degrees(), back, "{deg:?}");
            } else {
                assert!(again.angle_to(Quat::from_degrees(again.to_degrees())) < ONE / 4000);
            }
        }
    }

    #[test]
    fn spinning_turns_by_the_angle_it_should() {
        // 90 degrees a second about y for one second, in 120 steps.
        let omega = P3::new(0, ONE * 102_944 / 65_536, 0);
        let mut q = Quat::IDENTITY;
        for _ in 0..120 {
            q = q.turned(omega, 120);
        }
        let d = q.to_degrees();
        assert!((d.y.to_f32() - 90.0).abs() < 0.02, "{d:?}");
        assert!(d.x.raw().abs() <= 1 && d.z.raw().abs() <= 1, "{d:?}");
    }

    #[test]
    fn fx_round_trips() {
        let v = FxVec3::new(Fx::from_subpx(3, 17), Fx::from_subpx(-2, 200), Fx::ZERO);
        assert_eq!(P3::from_fx(v).to_fx(), v);
        assert_eq!(to_fx(from_fx(Fx::ONE) + 127), Fx::ONE);
        assert_eq!(to_fx(from_fx(Fx::ONE) + 128), Fx::from_raw(257));
    }

    #[test]
    fn arithmetic() {
        assert_eq!(mul(3 * ONE, ONE / 2), 3 * ONE / 2);
        assert_eq!(div(3 * ONE, 2 * ONE), 3 * ONE / 2);
        assert_eq!(sqrt(9 * ONE), 3 * ONE);
        assert_eq!(P3::units(3, 4, 0).length(), 5 * ONE);
        assert_eq!(P3::units(0, 0, 7).normalize(), P3::Z);
        assert_eq!(P3::X.cross(P3::Y), P3::Z);
    }

    #[test]
    fn a_quarter_turn_about_y() {
        let b = Basis::from_degrees(FxVec3::from_units(0, 90, 0));
        // About y, x turns towards -z and z towards x.
        assert_eq!(b.0[0], -P3::Z);
        assert_eq!(b.0[2], P3::X);
        let v = P3::units(1, 2, 3);
        assert_eq!(b.unapply(b.apply(v)), v);
    }

    #[test]
    fn saturated_values_stay_defined() {
        assert_eq!(to_fx(P::MAX), Fx::from_raw(i32::MAX));
        assert_eq!(to_fx(P::MIN), Fx::from_raw(i32::MIN));
        assert_eq!((-P3::new(P::MIN, 0, 0)).x, P::MAX);
        assert_eq!(P3::new(P::MIN, 0, 0).abs().x, P::MAX);
        let big = P3::new(P::MAX, P::MAX, P::MAX);
        assert_eq!(big.dot(big), P::MAX);
    }
}
