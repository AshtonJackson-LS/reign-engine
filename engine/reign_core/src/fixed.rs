//! Fixed-point numbers for positions and velocities.
//!
//! One unit is 1/256 of a world pixel, so movement can be tuned in subpixels
//! while staying bit-exact across machines.

use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// Signed fixed-point value with 8 fractional bits (24.8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fx(i32);

impl Fx {
    pub const FRAC_BITS: u32 = 8;
    pub const ONE: Fx = Fx(1 << Self::FRAC_BITS);
    pub const ZERO: Fx = Fx(0);

    pub const fn from_raw(raw: i32) -> Self {
        Fx(raw)
    }

    pub const fn raw(self) -> i32 {
        self.0
    }

    pub const fn from_px(px: i32) -> Self {
        Fx(px << Self::FRAC_BITS)
    }

    /// Whole pixels plus a subpixel fraction in 1/256ths, for tuning tables.
    pub const fn from_subpx(px: i32, sub: i32) -> Self {
        Fx((px << Self::FRAC_BITS) + sub)
    }

    /// Rounds toward negative infinity to the containing pixel.
    pub const fn floor_px(self) -> i32 {
        self.0 >> Self::FRAC_BITS
    }

    /// Rounds to the nearest whole pixel, halves rounding up.
    pub const fn round_px(self) -> i32 {
        (self.0 + (1 << (Self::FRAC_BITS - 1))) >> Self::FRAC_BITS
    }

    pub const fn signum(self) -> i32 {
        self.0.signum()
    }

    pub const fn abs(self) -> Self {
        Fx(self.0.abs())
    }

    pub fn clamp(self, lo: Fx, hi: Fx) -> Self {
        Fx(self.0.clamp(lo.0, hi.0))
    }

    /// Moves toward `target` by at most `step`, never overshooting.
    pub fn approach(self, target: Fx, step: Fx) -> Self {
        if self < target {
            Fx((self.0 + step.0).min(target.0))
        } else {
            Fx((self.0 - step.0).max(target.0))
        }
    }

    /// For presentation only. Never feed the result back into the simulation.
    pub fn to_f32(self) -> f32 {
        self.0 as f32 / Self::ONE.0 as f32
    }

    /// The largest and smallest values, for clamping.
    pub const MAX: Fx = Fx(i32::MAX);
    pub const MIN: Fx = Fx(i32::MIN);

    /// The nearest `Fx` to a 64-bit raw value, clamped to what fits.
    const fn saturate(raw: i64) -> Fx {
        if raw > i32::MAX as i64 {
            Fx::MAX
        } else if raw < i32::MIN as i64 {
            Fx::MIN
        } else {
            Fx(raw as i32)
        }
    }

    /// The sine of an angle in degrees: `Fx::from_px(30).sin_deg()` is
    /// one half. Integer maths only, so it's the same on every machine;
    /// within 1/256 of the true value.
    pub fn sin_deg(self) -> Fx {
        Fx(round_shift(sin_q16(self.0) as i64, 8) as i32)
    }

    /// The cosine of an angle in degrees, like [`Fx::sin_deg`].
    pub fn cos_deg(self) -> Fx {
        Fx(round_shift(cos_q16(self.0) as i64, 8) as i32)
    }

    /// The angle in degrees, in (-180, 180], from the +x axis to the point
    /// (`x`, `y`): counter-clockwise is positive. `Fx::atan2_deg(y, x)`
    /// takes y first, like `f64::atan2`. Zero for (0, 0). Integer maths
    /// only, so it's the same on every machine.
    pub fn atan2_deg(y: Fx, x: Fx) -> Fx {
        Fx(atan2_q8(y.0 as i64, x.0 as i64))
    }

    /// [`Fx::atan2_deg`] of a point given in any fixed-point scale (both
    /// at the same one), for more precision than an `Fx` holds: 3D
    /// physics passes 30-bit fractions. Each must be within ±2^36.
    pub fn atan2_deg_wide(y: i64, x: i64) -> Fx {
        let limit = 1_i64 << 36;
        Fx(atan2_q8(y.clamp(-limit, limit), x.clamp(-limit, limit)))
    }

    /// The square root, rounded down to the next 1/256; zero for negative
    /// numbers.
    pub fn sqrt(self) -> Fx {
        if self.0 <= 0 {
            return Fx::ZERO;
        }
        // sqrt(raw / 256) * 256 = sqrt(raw * 256).
        Fx(((self.0 as u64) << Self::FRAC_BITS).isqrt() as i32)
    }

    /// The same angle in degrees, brought into (-180, 180]: 270 becomes
    /// -90, -180 becomes 180.
    pub fn wrap_deg(self) -> Fx {
        let turn = 360 << Self::FRAC_BITS;
        let half = 180 << Self::FRAC_BITS;
        let r = self.0.rem_euclid(turn);
        Fx(if r > half { r - turn } else { r })
    }
}

/// `v / 2^shift`, rounding halves up.
const fn round_shift(v: i64, shift: u32) -> i64 {
    (v + (1 << (shift - 1))) >> shift
}

/// π in 4.60 fixed point.
const PI_Q60: i128 = 3_622_009_729_038_561_421;
const Q60: i128 = 1 << 60;

/// sin(`deg` degrees) in 4.60 fixed point, for 0 ≤ deg ≤ 90, by its Taylor
/// series. Only run at compile time, to fill [`SIN_TABLE`].
const fn sin_q60(deg: i128) -> i128 {
    let x = deg * PI_Q60 / 180;
    let mut term = x;
    let mut sum = x;
    let mut k = 1;
    while k < 14 {
        term = -(term * x / Q60) * x / Q60 / ((2 * k) * (2 * k + 1));
        sum += term;
        k += 1;
    }
    sum
}

/// sin of each whole degree from 0 to 90, in 16.16 fixed point.
const SIN_TABLE: [i32; 91] = {
    let mut t = [0; 91];
    let mut d = 0;
    while d <= 90 {
        let q60 = sin_q60(d as i128);
        // Down to 16 fractional bits, rounding.
        t[d] = ((q60 + (1 << 43)) >> 44) as i32;
        d += 1;
    }
    t
};

/// sin of an angle given in raw [`Fx`] degrees (1/256ths), in 16.16 fixed
/// point: the table, read between whole degrees in a straight line (within
/// 1/25000 of the curve).
fn sin_q16(raw_deg: i32) -> i32 {
    let half = 180 << Fx::FRAC_BITS;
    let quarter = 90 << Fx::FRAC_BITS;
    let mut r = raw_deg.rem_euclid(2 * half);
    let negative = r >= half;
    if negative {
        r -= half;
    }
    if r > quarter {
        r = half - r;
    }
    let i = (r >> Fx::FRAC_BITS) as usize;
    let frac = r & 0xff;
    let v = if i >= 90 {
        SIN_TABLE[90]
    } else {
        let (a, b) = (SIN_TABLE[i], SIN_TABLE[i + 1]);
        a + (((b - a) * frac + 128) >> Fx::FRAC_BITS)
    };
    if negative { -v } else { v }
}

/// cos, like [`sin_q16`]: the sine a quarter turn on.
fn cos_q16(raw_deg: i32) -> i32 {
    let turn = 360 << Fx::FRAC_BITS;
    sin_q16(raw_deg.rem_euclid(turn) + (90 << Fx::FRAC_BITS))
}

/// atan(2^-i) in degrees, 32 fractional bits, for the CORDIC steps in
/// [`atan2_q8`]. Worked out at compile time from the Taylor series.
const ATAN_TABLE: [i64; 32] = {
    let mut t = [0; 32];
    t[0] = 45 << 32;
    let mut i = 1;
    while i < 32 {
        let x: i128 = 1 << (60 - i);
        let mut power = x;
        let mut sum = x;
        let mut k = 1;
        while k < 30 {
            power = power * x / Q60 * x / Q60;
            let term = power / (2 * k + 1);
            sum += if k % 2 == 1 { -term } else { term };
            k += 1;
        }
        // Radians (4.60) to degrees (32.32).
        t[i] = ((sum * 180 * (1 << 32) + PI_Q60 / 2) / PI_Q60) as i64;
        i += 1;
    }
    t
};

/// atan2 in raw [`Fx`] degrees, in (-180, 180], by CORDIC: the point is
/// turned towards the x axis in halving steps, adding up how far it went.
fn atan2_q8(y: i64, x: i64) -> i32 {
    if x == 0 && y == 0 {
        return 0;
    }
    // In the first quadrant, scaled up so the small steps still count.
    let (mut cx, mut cy) = (x.abs() << 24, y.abs() << 24);
    let mut z: i64 = 0;
    for (i, step) in ATAN_TABLE.iter().enumerate() {
        let (dx, dy) = (cy >> i, cx >> i);
        if cy > 0 {
            cx += dx;
            cy -= dy;
            z += step;
        } else if cy < 0 {
            cx -= dx;
            cy += dy;
            z -= step;
        }
    }
    let mut deg = round_shift(z, 24) as i32;
    if x < 0 {
        deg = (180 << Fx::FRAC_BITS) - deg;
    }
    if y < 0 {
        deg = -deg;
    }
    if deg == -(180 << Fx::FRAC_BITS) { 180 << Fx::FRAC_BITS } else { deg }
}

impl Add for Fx {
    type Output = Fx;
    fn add(self, rhs: Fx) -> Fx {
        Fx(self.0 + rhs.0)
    }
}

impl AddAssign for Fx {
    fn add_assign(&mut self, rhs: Fx) {
        self.0 += rhs.0;
    }
}

impl Sub for Fx {
    type Output = Fx;
    fn sub(self, rhs: Fx) -> Fx {
        Fx(self.0 - rhs.0)
    }
}

impl SubAssign for Fx {
    fn sub_assign(&mut self, rhs: Fx) {
        self.0 -= rhs.0;
    }
}

impl Neg for Fx {
    type Output = Fx;
    fn neg(self) -> Fx {
        Fx(-self.0)
    }
}

impl Mul for Fx {
    type Output = Fx;
    fn mul(self, rhs: Fx) -> Fx {
        Fx(((self.0 as i64 * rhs.0 as i64) >> Self::FRAC_BITS) as i32)
    }
}

impl Mul<i32> for Fx {
    type Output = Fx;
    fn mul(self, rhs: i32) -> Fx {
        Fx(self.0 * rhs)
    }
}

impl Div<i32> for Fx {
    type Output = Fx;
    fn div(self, rhs: i32) -> Fx {
        Fx(self.0 / rhs)
    }
}

impl Fx {
    /// `self / rhs`, or `None` when `rhs` is zero. Rounds towards zero and
    /// saturates rather than overflowing.
    pub fn checked_div(self, rhs: Fx) -> Option<Fx> {
        if rhs.0 == 0 {
            return None;
        }
        let q = ((self.0 as i64) << Self::FRAC_BITS) / rhs.0 as i64;
        Some(Fx(q.clamp(i32::MIN as i64, i32::MAX as i64) as i32))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FxVec2 {
    pub x: Fx,
    pub y: Fx,
}

impl FxVec2 {
    pub const ZERO: FxVec2 = FxVec2 { x: Fx::ZERO, y: Fx::ZERO };

    pub const fn new(x: Fx, y: Fx) -> Self {
        FxVec2 { x, y }
    }

    pub const fn from_px(x: i32, y: i32) -> Self {
        FxVec2 { x: Fx::from_px(x), y: Fx::from_px(y) }
    }

    /// (1, 1): a scale that changes nothing.
    pub const ONE: FxVec2 = FxVec2 { x: Fx::ONE, y: Fx::ONE };

    /// Both axes as floats, for drawing.
    pub fn to_f32(self) -> (f32, f32) {
        (self.x.to_f32(), self.y.to_f32())
    }

    /// Each axis multiplied by the other vector's: a scale.
    pub fn scaled(self, scale: FxVec2) -> FxVec2 {
        FxVec2::new(self.x * scale.x, self.y * scale.y)
    }

    /// Turned `degrees` about the origin: clockwise on screen, where y
    /// grows downwards (from +x towards +y). Integer maths only, so it's
    /// the same on every machine; no turn returns it unchanged.
    pub fn rotated_deg(self, degrees: Fx) -> FxVec2 {
        if degrees.wrap_deg() == Fx::ZERO {
            return self;
        }
        let (s, c) = (sin_q16(degrees.0) as i64, cos_q16(degrees.0) as i64);
        let (x, y) = (self.x.0 as i64, self.y.0 as i64);
        let at = |v: i64| Fx(round_shift(v, 16).clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        FxVec2::new(at(x * c - y * s), at(x * s + y * c))
    }
}

impl Add for FxVec2 {
    type Output = FxVec2;
    fn add(self, rhs: FxVec2) -> FxVec2 {
        FxVec2::new(self.x + rhs.x, self.y + rhs.y)
    }
}

impl AddAssign for FxVec2 {
    fn add_assign(&mut self, rhs: FxVec2) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl Sub for FxVec2 {
    type Output = FxVec2;
    fn sub(self, rhs: FxVec2) -> FxVec2 {
        FxVec2::new(self.x - rhs.x, self.y - rhs.y)
    }
}

impl SubAssign for FxVec2 {
    fn sub_assign(&mut self, rhs: FxVec2) {
        self.x -= rhs.x;
        self.y -= rhs.y;
    }
}

/// A point or direction in 3D, for simulation state. One unit is
/// [`Fx::ONE`]; what a unit means (a pixel, a metre) is up to the game.
/// Like the 3D renderer's space, y is up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FxVec3 {
    pub x: Fx,
    pub y: Fx,
    pub z: Fx,
}

impl FxVec3 {
    pub const ZERO: FxVec3 = FxVec3 { x: Fx::ZERO, y: Fx::ZERO, z: Fx::ZERO };
    pub const ONE: FxVec3 = FxVec3 { x: Fx::ONE, y: Fx::ONE, z: Fx::ONE };

    pub const fn new(x: Fx, y: Fx, z: Fx) -> Self {
        FxVec3 { x, y, z }
    }

    /// Whole units on each axis.
    pub const fn from_units(x: i32, y: i32, z: i32) -> Self {
        FxVec3 { x: Fx::from_px(x), y: Fx::from_px(y), z: Fx::from_px(z) }
    }

    /// For presentation only. Never feed the result back into the simulation.
    pub fn to_f32(self) -> [f32; 3] {
        [self.x.to_f32(), self.y.to_f32(), self.z.to_f32()]
    }

    /// Straight up (+y).
    pub const UP: FxVec3 = FxVec3::from_units(0, 1, 0);
    /// Right (+x).
    pub const RIGHT: FxVec3 = FxVec3::from_units(1, 0, 0);
    /// Ahead (-z): the way an unturned object or camera faces.
    pub const FORWARD: FxVec3 = FxVec3::from_units(0, 0, -1);

    fn raw(self) -> [i64; 3] {
        [self.x.0 as i64, self.y.0 as i64, self.z.0 as i64]
    }

    /// The dot product: how much two directions agree (positive ahead,
    /// zero at right angles, negative behind).
    pub fn dot(self, other: FxVec3) -> Fx {
        let [ax, ay, az] = self.raw().map(i128::from);
        let [bx, by, bz] = other.raw().map(i128::from);
        let sum = (ax * bx + ay * by + az * bz) >> Fx::FRAC_BITS;
        Fx::saturate(sum.clamp(i64::MIN as i128, i64::MAX as i128) as i64)
    }

    /// The cross product: a direction at right angles to both.
    pub fn cross(self, other: FxVec3) -> FxVec3 {
        let [ax, ay, az] = self.raw().map(i128::from);
        let [bx, by, bz] = other.raw().map(i128::from);
        let f = |v: i128| {
            Fx::saturate((v >> Fx::FRAC_BITS).clamp(i64::MIN as i128, i64::MAX as i128) as i64)
        };
        FxVec3::new(f(ay * bz - az * by), f(az * bx - ax * bz), f(ax * by - ay * bx))
    }

    /// How long it is, rounded down to the next 1/256.
    pub fn length(self) -> Fx {
        let [x, y, z] = self.raw().map(i128::from);
        // Squares of 24.8 numbers have 16 fractional bits; the root has 8.
        let squared = (x * x + y * y + z * z) as u128;
        Fx::saturate(squared.isqrt() as i64)
    }

    /// The distance between two points.
    pub fn distance(self, other: FxVec3) -> Fx {
        let [ax, ay, az] = self.raw();
        let [bx, by, bz] = other.raw();
        // In 64 bits, so points far apart don't overflow.
        let [x, y, z] = [bx - ax, by - ay, bz - az].map(i128::from);
        Fx::saturate(((x * x + y * y + z * z) as u128).isqrt() as i64)
    }

    /// The same direction with length one (to within 1/256), or zero for
    /// the zero vector.
    pub fn normalize(self) -> FxVec3 {
        // The length unclamped, so even the longest vectors shrink right.
        let [x, y, z] = self.raw().map(i128::from);
        let len = ((x * x + y * y + z * z) as u128).isqrt() as i64;
        if len == 0 {
            return FxVec3::ZERO;
        }
        let f = |v: i64| Fx::saturate((v << Fx::FRAC_BITS) / len);
        let [x, y, z] = self.raw();
        FxVec3::new(f(x), f(y), f(z))
    }

    /// The point `t` of the way from `self` to `to`: `t` 0 is `self`, one
    /// half the middle, one `to`. `t` isn't clamped.
    pub fn lerp(self, to: FxVec3, t: Fx) -> FxVec3 {
        let t = t.0 as i128;
        let f = |a: Fx, b: Fx| {
            let step = ((b.0 as i128 - a.0 as i128) * t) >> Fx::FRAC_BITS;
            let at = (a.0 as i128 + step).clamp(i64::MIN as i128, i64::MAX as i128);
            Fx::saturate(at as i64)
        };
        FxVec3::new(f(self.x, to.x), f(self.y, to.y), f(self.z, to.z))
    }

    /// Turned by `degrees` about x, y and z the way a 3D object's rotation
    /// turns it: about z first, then x, then y (as in Unity). Positive is
    /// counter-clockwise looking down the axis towards the origin.
    pub fn rotated_deg(self, degrees: FxVec3) -> FxVec3 {
        let v = self.raw();
        let v = turn(v, 0, 1, degrees.z);
        let v = turn(v, 1, 2, degrees.x);
        let v = turn(v, 2, 0, degrees.y);
        FxVec3::new(Fx::saturate(v[0]), Fx::saturate(v[1]), Fx::saturate(v[2]))
    }

    /// Undoes [`FxVec3::rotated_deg`]: the opposite turns in the opposite
    /// order.
    pub fn unrotated_deg(self, degrees: FxVec3) -> FxVec3 {
        let v = self.raw();
        let v = turn(v, 2, 0, -degrees.y.wrap_deg());
        let v = turn(v, 1, 2, -degrees.x.wrap_deg());
        let v = turn(v, 0, 1, -degrees.z.wrap_deg());
        FxVec3::new(Fx::saturate(v[0]), Fx::saturate(v[1]), Fx::saturate(v[2]))
    }
}

/// `v` turned `angle` degrees in the plane from axis `a` towards axis `b`
/// (z: x to y, x: y to z, y: z to x), with 16-bit sines for precision.
fn turn(mut v: [i64; 3], a: usize, b: usize, angle: Fx) -> [i64; 3] {
    if angle.0 == 0 {
        return v;
    }
    let (s, c) = (sin_q16(angle.0) as i64, cos_q16(angle.0) as i64);
    let (va, vb) = (v[a], v[b]);
    v[a] = round_shift(va * c - vb * s, 16);
    v[b] = round_shift(va * s + vb * c, 16);
    v
}

impl Add for FxVec3 {
    type Output = FxVec3;
    fn add(self, rhs: FxVec3) -> FxVec3 {
        FxVec3::new(self.x + rhs.x, self.y + rhs.y, self.z + rhs.z)
    }
}

impl AddAssign for FxVec3 {
    fn add_assign(&mut self, rhs: FxVec3) {
        *self = *self + rhs;
    }
}

impl Sub for FxVec3 {
    type Output = FxVec3;
    fn sub(self, rhs: FxVec3) -> FxVec3 {
        FxVec3::new(self.x - rhs.x, self.y - rhs.y, self.z - rhs.z)
    }
}

impl SubAssign for FxVec3 {
    fn sub_assign(&mut self, rhs: FxVec3) {
        *self = *self - rhs;
    }
}

impl Neg for FxVec3 {
    type Output = FxVec3;
    fn neg(self) -> FxVec3 {
        FxVec3::new(-self.x, -self.y, -self.z)
    }
}

impl Mul<Fx> for FxVec3 {
    type Output = FxVec3;
    fn mul(self, rhs: Fx) -> FxVec3 {
        FxVec3::new(self.x * rhs, self.y * rhs, self.z * rhs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vec2_turns_and_stretches() {
        let v = FxVec2::new(Fx::from_px(10), Fx::from_subpx(-3, 77));
        assert_eq!(v.rotated_deg(Fx::ZERO), v);
        assert_eq!(v.rotated_deg(Fx::from_px(360)), v);
        assert_eq!(v.scaled(FxVec2::ONE), v);
        let x = FxVec2::from_px(10, 0);
        // Clockwise on screen: +x turns towards +y (down).
        assert_eq!(x.rotated_deg(Fx::from_px(90)), FxVec2::from_px(0, 10));
        assert_eq!(x.rotated_deg(Fx::from_px(180)), FxVec2::from_px(-10, 0));
        assert_eq!(x.rotated_deg(Fx::from_px(-90)), FxVec2::from_px(0, -10));
        let d = x.rotated_deg(Fx::from_px(45));
        assert_eq!((d.x, d.y), (Fx::from_subpx(7, 18), Fx::from_subpx(7, 18)));
        let back = v.rotated_deg(Fx::from_px(33)).rotated_deg(Fx::from_px(-33));
        assert!((back.x - v.x).abs() <= Fx::from_raw(1) && (back.y - v.y).abs() <= Fx::from_raw(1));
        let s = FxVec2::new(Fx::from_px(2), Fx::from_subpx(-2, 128));
        assert_eq!(FxVec2::from_px(3, 4).scaled(s), FxVec2::new(Fx::from_px(6), Fx::from_px(-6)));
        assert_eq!(Fx::from_px(-6).checked_div(s.y), Some(Fx::from_px(4)));
        assert_eq!(Fx::ONE.checked_div(Fx::ZERO), None);
    }

    #[test]
    fn vec3_arithmetic_is_exact() {
        let a = FxVec3::from_units(1, -2, 3);
        let b = FxVec3::new(Fx::from_subpx(0, 128), Fx::ONE, Fx::ZERO);
        assert_eq!(a + b - b, a);
        assert_eq!(-a, FxVec3::from_units(-1, 2, -3));
        assert_eq!(a * Fx::from_px(2), FxVec3::from_units(2, -4, 6));
        assert_eq!((a + b).to_f32(), [1.5, -1.0, 3.0]);
    }

    #[test]
    fn pixel_round_trip() {
        assert_eq!(Fx::from_px(-3).floor_px(), -3);
        assert_eq!(Fx::from_subpx(2, 255).floor_px(), 2);
        assert_eq!(Fx::from_subpx(-1, 128).floor_px(), -1);
        assert_eq!(Fx::from_subpx(2, 128).round_px(), 3);
        assert_eq!(Fx::from_subpx(2, 127).round_px(), 2);
        assert_eq!(Fx::from_subpx(-3, 128).round_px(), -2);
    }

    #[test]
    fn multiply_keeps_scale() {
        let half = Fx::from_raw(128);
        assert_eq!(Fx::from_px(6) * half, Fx::from_px(3));
        assert_eq!(Fx::from_px(-6) * half, Fx::from_px(-3));
    }

    fn deg(raw: i32) -> f64 {
        raw as f64 / 256.0
    }

    #[test]
    fn sine_and_cosine_match_f64_everywhere() {
        let mut worst = 0.0f64;
        // Every 1/256 degree over a turn and a half each way, plus far out.
        let far = (0..2000).map(|i| i * 1_000_003 - 1_000_000_000);
        for raw in (-540 * 256..=540 * 256).chain(far) {
            let a = deg(raw).to_radians();
            let s = Fx::from_raw(raw).sin_deg().to_f32() as f64;
            let c = Fx::from_raw(raw).cos_deg().to_f32() as f64;
            worst = worst.max((s - a.sin()).abs()).max((c - a.cos()).abs());
        }
        assert!(worst <= 1.0 / 256.0, "off by {worst}");
        // The exact ones are exact.
        for (d, s) in [(0, 0), (30, 128), (90, 256), (150, 128), (180, 0), (270, -256)] {
            assert_eq!(Fx::from_px(d).sin_deg(), Fx::from_raw(s), "sin {d}");
        }
        assert_eq!(Fx::from_px(60).cos_deg(), Fx::from_raw(128));
        assert_eq!(Fx::from_px(-90).cos_deg(), Fx::ZERO);
        assert_eq!(Fx::MIN.sin_deg(), Fx::MIN.sin_deg());
        assert_eq!(Fx::MAX.cos_deg(), Fx::MAX.cos_deg());
    }

    #[test]
    fn trigonometry_is_the_same_every_call() {
        let run = || {
            let mut hash = 0i64;
            for raw in (-100_000..100_000).step_by(7) {
                let a = Fx::from_raw(raw);
                let b = Fx::from_raw(raw / 3 - 999);
                for v in [a.sin_deg(), a.cos_deg(), Fx::atan2_deg(a, b), a.abs().sqrt()] {
                    hash = hash.wrapping_mul(31).wrapping_add(v.raw() as i64);
                }
            }
            hash
        };
        assert_eq!(run(), run());
        // Pinned, so a change to the maths that would change replays shows.
        assert_eq!(Fx::from_raw(12345).sin_deg().raw(), 191);
        assert_eq!(Fx::atan2_deg(Fx::from_px(1), Fx::from_px(2)).raw(), 6801);
    }

    #[test]
    fn atan2_matches_f64_in_every_quadrant() {
        let mut worst = 0.0f64;
        let values: Vec<i32> = (-40..=40)
            .map(|i| i * i * i * 97)
            .chain([1, -1, 255, i32::MAX, i32::MIN + 1])
            .collect();
        for &y in &values {
            for &x in &values {
                let got = Fx::atan2_deg(Fx::from_raw(y), Fx::from_raw(x)).to_f32() as f64;
                assert!(got > -180.0 && got <= 180.0, "atan2({y}, {x}) = {got}");
                let want = (y as f64).atan2(x as f64).to_degrees();
                let mut off = (got - want).abs();
                if off > 180.0 {
                    off = 360.0 - off; // 180 and -180 are the same way.
                }
                worst = worst.max(off);
            }
        }
        assert!(worst <= 1.0 / 256.0, "off by {worst} degrees");
        assert_eq!(Fx::atan2_deg(Fx::ZERO, Fx::ZERO), Fx::ZERO);
        assert_eq!(Fx::atan2_deg(Fx::ZERO, -Fx::ONE), Fx::from_px(180));
        assert_eq!(Fx::atan2_deg(-Fx::ONE, Fx::ZERO), Fx::from_px(-90));
        assert_eq!(Fx::atan2_deg(Fx::ONE, Fx::ONE), Fx::from_px(45));
    }

    #[test]
    fn square_roots_round_down() {
        assert_eq!(Fx::from_px(9).sqrt(), Fx::from_px(3));
        assert_eq!(Fx::from_raw(64).sqrt(), Fx::from_raw(128)); // sqrt(1/4) = 1/2
        assert_eq!(Fx::from_px(-4).sqrt(), Fx::ZERO);
        for raw in (1..i32::MAX).step_by(65_537).chain([i32::MAX]) {
            let got = Fx::from_raw(raw).sqrt().to_f32() as f64;
            let want = deg(raw).sqrt();
            assert!(got <= want + 1e-9 && want - got < 1.0 / 256.0, "sqrt {raw}: {got} {want}");
        }
    }

    #[test]
    fn angles_wrap_into_a_half_turn_either_side() {
        let w = |d: i32| Fx::from_px(d).wrap_deg();
        assert_eq!(w(270), Fx::from_px(-90));
        assert_eq!(w(-180), Fx::from_px(180));
        assert_eq!(w(180), Fx::from_px(180));
        assert_eq!(w(-181), Fx::from_px(179));
        assert_eq!(w(720 + 45), Fx::from_px(45));
        assert_eq!(Fx::from_subpx(-180, -1).wrap_deg(), Fx::from_subpx(179, 255));
        assert_eq!(Fx::MIN.wrap_deg(), Fx::MIN.wrap_deg());
    }

    #[test]
    fn vec3_helpers() {
        let a = FxVec3::from_units(3, 4, 0);
        assert_eq!(a.length(), Fx::from_px(5));
        assert_eq!(a.dot(FxVec3::from_units(1, 2, 3)), Fx::from_px(11));
        assert_eq!(FxVec3::RIGHT.cross(FxVec3::UP), FxVec3::from_units(0, 0, 1));
        let n = a.normalize();
        assert_eq!(n, FxVec3::new(Fx::from_raw(153), Fx::from_raw(204), Fx::ZERO));
        assert_eq!(FxVec3::ZERO.normalize(), FxVec3::ZERO);
        let half = Fx::from_raw(128);
        assert_eq!(
            FxVec3::ZERO.lerp(a, half),
            FxVec3::new(Fx::from_raw(384), Fx::from_px(2), Fx::ZERO)
        );
        assert_eq!(a.lerp(-a, Fx::ONE), -a);
        assert_eq!(FxVec3::ZERO.distance(a), Fx::from_px(5));
        // Far apart, nothing overflows.
        let big = FxVec3::new(Fx::MAX, Fx::MAX, Fx::MAX);
        let small = FxVec3::new(Fx::MIN, Fx::MIN, Fx::MIN);
        assert_eq!(big.distance(small), Fx::MAX);
        assert_eq!(big.length(), Fx::MAX);
        assert_eq!(big.dot(big), Fx::MAX);
        assert_eq!(big.lerp(small, Fx::ONE), small);
        assert_eq!(
            big.normalize(),
            FxVec3::new(Fx::from_raw(147), Fx::from_raw(147), Fx::from_raw(147))
        );
    }

    #[test]
    fn rotating_vectors_follows_the_transform_convention() {
        let r = |x: i32, y: i32, z: i32| FxVec3::from_units(x, y, z);
        // A quarter turn about y takes +z to +x, so ahead (-z) to -x.
        assert_eq!(FxVec3::FORWARD.rotated_deg(r(0, 90, 0)), r(-1, 0, 0));
        // About x takes +y to +z; about z takes +x to +y.
        assert_eq!(FxVec3::UP.rotated_deg(r(90, 0, 0)), r(0, 0, 1));
        assert_eq!(FxVec3::RIGHT.rotated_deg(r(0, 0, 90)), r(0, 1, 0));
        // z first, then x, then y.
        assert_eq!(FxVec3::RIGHT.rotated_deg(r(90, 0, 90)), r(0, 0, 1));
        assert_eq!(FxVec3::RIGHT.rotated_deg(r(90, 90, 90)), r(1, 0, 0));
        let v = r(5, -7, 11);
        let turned = r(33, -120, 71);
        let back = v.rotated_deg(turned).unrotated_deg(turned);
        assert!((back - v).length() <= Fx::from_raw(4), "{back:?}");
    }

    #[test]
    fn approach_never_overshoots() {
        let v = Fx::from_px(1).approach(Fx::from_px(2), Fx::from_px(5));
        assert_eq!(v, Fx::from_px(2));
        let v = Fx::from_px(1).approach(Fx::from_px(-2), Fx::from_px(1));
        assert_eq!(v, Fx::ZERO);
    }
}
