//! The ocean, like Sea of Thieves': big rolling waves out to the horizon,
//! and things that float on them.
//!
//! An [`Ocean3D`] is a sea at its object's height made of up to eight
//! Gerstner waves: one long swell along `direction` (or the strongest
//! [`crate::WindZone`]'s way) and shorter ones fanned round it. The waves
//! are worked out in fixed point from the component and its own clock, a
//! tick at a time, so [`height_at`] is the same on every machine and in
//! every replay; the renderer is handed the very same waves (as floats)
//! and the same clock, so what's drawn is where the game thinks the water
//! is.
//!
//! A [`Buoyancy3D`] makes a [`Rigidbody3D`] float: each tick, before
//! physics, it's pushed up by how deep its sample points are under the
//! surface, slowed in the water, carried with the waves' swirl and tilted
//! to their slope.
//!
//! Drawing is in `reign_render::ocean` (the grid, the shading) and
//! `view.rs` (queuing it); none of this costs anything in a scene without
//! an ocean. [`Wakes`] remembers where moving floating things have been,
//! for the foam and Kelvin wakes behind them: it's kept by whatever draws
//! the scene, never by the simulation.

use std::collections::{BTreeMap, VecDeque};

use reign::core::{Fx, FxVec2, FxVec3};
use reign::physics::precise::{self, ONE, P, P3, div, mul};
use reign::scene::{Component, ObjectId, Rgba8, Scene};
use serde::{Deserialize, Serialize};

use crate::physics::BodyType;
use crate::physics3d::{BoxCollider3D, CapsuleCollider3D, Rigidbody3D, SphereCollider3D};
use crate::scene3d::Transform3D;

/// A sea of rolling waves at the object's height, reaching the horizon
/// (or `size`, x by z, round the object). The waves are a long swell along
/// `direction` (degrees round y: 0 rolls towards +x, 90 towards +z) and
/// smaller ones fanned `spread` degrees round it; with `follow_wind`, the
/// strongest Directional [`crate::WindZone`] sets their way, and its
/// strength scales them (1 leaves them as set).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Ocean3D {
    /// How high the biggest crests rise above the sea (and the troughs
    /// fall below it), in units.
    #[reflect(range(0, 20))]
    pub amplitude: Fx,
    /// Crest to crest of the long swell, in units.
    #[reflect(range(1, 400))]
    pub wavelength: Fx,
    /// How sharp and choppy the crests are, in percent: 0 rounded swells,
    /// 100 as pinched as they get without folding over.
    #[reflect(range(0, 100))]
    pub steepness: u8,
    /// Which way the waves roll, in degrees round y.
    #[reflect(range(-180, 180))]
    pub direction: Fx,
    /// Rolls the way the strongest Directional WindZone blows, bigger in
    /// a stronger wind.
    pub follow_wind: bool,
    /// How far the smaller waves turn from the swell, in degrees.
    #[reflect(range(0, 90))]
    pub spread: u8,
    /// How many waves are summed: more is busier, 1 a single swell.
    #[reflect(range(1, 8))]
    pub waves: u8,
    /// How fast they roll, in percent of deep water's own speed.
    #[reflect(range(0, 400))]
    pub speed: u16,
    /// Deep water, and shallow water over something.
    pub deep_color: Rgba8,
    pub shallow_color: Rgba8,
    /// The colour sunlight takes through the waves' crests.
    pub scatter_color: Rgba8,
    /// How brightly the crests glow when the sun is behind them, in
    /// percent.
    #[reflect(range(0, 400))]
    pub scatter: u16,
    /// How much foam gathers on the crests, in percent.
    #[reflect(range(0, 100))]
    pub foam_amount: u8,
    /// How far out from a shore foam reaches, in units of water depth.
    #[reflect(range(0, 10))]
    pub shore_foam: Fx,
    /// How far the eye sees into the water, in units.
    #[reflect(range(0, 100))]
    pub clarity: Fx,
    /// How strong the small ripples are, in percent.
    #[reflect(range(0, 100))]
    pub ripples: u8,
    /// How far the waves bend what's seen through them, in percent.
    #[reflect(range(0, 400))]
    pub refraction: u16,
    /// Width (x) and depth (z) round the object; zero reaches the horizon.
    pub size: FxVec2,
    /// Ticks the waves have rolled for. State, not a setting.
    #[serde(skip)]
    #[reflect(read_only)]
    pub ticks: u32,
}

impl Default for Ocean3D {
    fn default() -> Self {
        Ocean3D {
            amplitude: Fx::from_px(2),
            wavelength: Fx::from_px(40),
            steepness: 70,
            direction: Fx::ZERO,
            follow_wind: true,
            spread: 40,
            waves: 6,
            speed: 100,
            deep_color: Rgba8::rgb(16, 74, 120),
            shallow_color: Rgba8::rgb(60, 215, 200),
            scatter_color: Rgba8::rgb(40, 222, 188),
            scatter: 100,
            foam_amount: 45,
            shore_foam: Fx::from_subpx(1, 128),
            clarity: Fx::from_px(6),
            ripples: 40,
            refraction: 100,
            size: FxVec2::ZERO,
            ticks: 0,
        }
    }
}

/// Makes a [`Rigidbody3D`] float on an [`Ocean3D`]: crates, barrels,
/// ships. Each tick its `points` (in its own space; empty is the four
/// bottom corners of its collider) are pushed up by how far under the
/// surface they are, so it bobs, rocks and drifts with the waves.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Buoyancy3D {
    /// Where the water pushes, in the object's own space; empty uses the
    /// bottom corners of its collider.
    pub points: Vec<FxVec3>,
    /// How strongly it floats, in percent: 100 floats half under (by its
    /// collider's height), 200 rides high, below 50 sinks.
    #[reflect(range(0, 400))]
    pub float_strength: u16,
    /// How quickly the water slows it, per second, when it's all under.
    #[reflect(range(0, 20))]
    pub water_drag: Fx,
    /// How much it tilts with the waves' slope, in percent (with
    /// `freeze_rotation` off, how hard the water twists it).
    #[reflect(range(0, 100))]
    pub angular: u8,
    /// How much of it is under the water, in percent. State, not a
    /// setting.
    #[serde(skip)]
    #[reflect(read_only)]
    pub submerged: u8,
    /// How many times it has splashed into the water: it counts up when it
    /// falls in fast. State, not a setting.
    #[serde(skip)]
    #[reflect(read_only)]
    pub splashes: u32,
}

impl Default for Buoyancy3D {
    fn default() -> Self {
        Buoyancy3D {
            points: Vec::new(),
            float_strength: 100,
            water_drag: Fx::from_px(2),
            angular: 70,
            submerged: 0,
            splashes: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Fixed-point sines, by turns.

/// sin of `i / 256` of a quarter turn, in 16.16 fixed point, worked out at
/// compile time from the Taylor series.
const QUARTER: [i64; 257] = {
    // pi / 2 in 4.60 fixed point.
    const HALF_PI: i128 = 1_811_004_864_519_280_710;
    const Q60: i128 = 1 << 60;
    let mut t = [0; 257];
    let mut i = 0;
    while i <= 256 {
        let x = HALF_PI * i as i128 / 256;
        let mut term = x;
        let mut sum = x;
        let mut k = 1;
        while k < 14 {
            term = -(term * x / Q60) * x / Q60 / ((2 * k) * (2 * k + 1));
            sum += term;
            k += 1;
        }
        t[i] = ((sum + (1 << 43)) >> 44) as i64;
        i += 1;
    }
    t
};

/// The sine of an angle in turns (2^32 a whole turn), 16.16 fixed point,
/// within about 1/65536.
fn sin_turns(turns: u32) -> P {
    let quadrant = turns >> 30;
    let within = turns & 0x3FFF_FFFF;
    // Mirrored in the second and fourth quarters.
    let x = if quadrant & 1 == 1 { 0x4000_0000 - within } else { within };
    // 256 steps a quarter: 22 bits within each.
    let i = (x >> 22) as usize;
    let f = (x & 0x3F_FFFF) as i64;
    let v = if i >= 256 {
        QUARTER[256]
    } else {
        QUARTER[i] + (((QUARTER[i + 1] - QUARTER[i]) * f) >> 22)
    };
    if quadrant >= 2 { -v } else { v }
}

fn cos_turns(turns: u32) -> P {
    sin_turns(turns.wrapping_add(0x4000_0000))
}

/// `deg` degrees as turns.
fn turns_of_degrees(deg: Fx) -> u32 {
    // raw / 256 degrees * 2^32 / 360.
    ((deg.raw() as i64) << 32).div_euclid(360 * 256) as u32
}

// ---------------------------------------------------------------------------
// The waves.

/// Each wave's length, as a share (in percent) of the swell's; and how far
/// it turns from the swell, in percent of `spread`.
const LENGTHS: [i64; 8] = [100, 62, 41, 30, 21, 15, 11, 8];
const TURNS: [i64; 8] = [0, 60, -75, 30, -45, 90, -20, 65];
/// How much of the height each has: about its length to the power 1.5, so
/// the swell stands out over the chop.
const WEIGHTS: [i64; 8] = [1000, 488, 263, 164, 96, 58, 36, 23];
/// Where each starts in its cycle, in turns.
const PHASES: [u32; 8] =
    [0, 0x5A3C_0000, 0x1F9B_0000, 0xC2E1_0000, 0x7E44_0000, 0x3B17_0000, 0xA8D0_0000, 0xE56A_0000];
/// g / 2 pi, for deep water's speed.
const G_OVER_TAU: P = 102_321;
/// 1 / 2 pi.
const INV_TAU: P = 10_430;
/// Ticks a second.
const HZ: i128 = crate::TICKS_PER_SECOND as i128;
/// Newton steps towards the water over a point: `ITERATIONS` in the
/// renderer's ocean.
const STEPS: usize = 4;

/// One Gerstner wave, in 16.16 fixed point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wave {
    /// Which way it rolls (x, z), about unit length.
    pub direction: (P, P),
    pub length: P,
    pub amplitude: P,
    /// How far the water moves along `direction` and back.
    pub horizontal: P,
    /// Units a second.
    pub speed: P,
    /// Where it is in its cycle at the origin at tick 0, in turns.
    pub phase: u32,
}

impl Wave {
    /// Where it is in its cycle at the origin after `ticks`, in turns.
    fn phase_at(&self, ticks: u32) -> u32 {
        let rolled =
            ((self.speed as i128 * ticks as i128) << 32) / (HZ * self.length.max(1) as i128);
        self.phase.wrapping_sub(rolled as i64 as u32)
    }
}

/// An ocean's waves at one tick: what [`height_at`] reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaveSet {
    pub waves: Vec<Wave>,
    /// Each wave's phase at the origin now, in turns.
    pub phases: Vec<u32>,
    /// The calm sea's height.
    pub sea_level: P,
    /// Where it stops (min x, min z, max x, max z), if it does.
    pub bounds: Option<[P; 4]>,
}

/// Which way the strongest Directional wind blows, in degrees round y,
/// and how strong it is.
fn dominant_wind(scene: &Scene) -> Option<(Fx, Fx)> {
    use crate::wind::{WindMode, WindZone};
    let (id, zone) = scene
        .iter::<WindZone>()
        .filter(|(_, z)| z.mode == WindMode::Directional)
        .min_by_key(|(id, z)| (std::cmp::Reverse(z.main), *id))?;
    let way = if zone.direction == FxVec3::ZERO {
        crate::physics3d::frame(scene, id).basis.apply(P3::new(0, 0, -ONE)).to_fx()
    } else {
        zone.direction
    };
    if way.x == Fx::ZERO && way.z == Fx::ZERO {
        return None;
    }
    Some((Fx::atan2_deg(way.z, way.x), zone.main))
}

/// `o`'s waves, blowing `wind`'s way (degrees, strength) if it follows it.
pub fn waves(o: &Ocean3D, wind: Option<(Fx, Fx)>) -> Vec<Wave> {
    let n = o.waves.clamp(1, 8) as usize;
    let (mut amplitude, mut length) =
        (precise::from_fx(o.amplitude.abs()), precise::from_fx(o.wavelength));
    let mut direction = o.direction;
    if o.follow_wind
        && let Some((way, main)) = wind
    {
        direction = way;
        let scale = precise::from_fx(main).clamp(ONE / 4, 3 * ONE);
        amplitude = mul(amplitude, scale);
        length = mul(length, precise::sqrt(scale));
    }
    let length = length.max(ONE / 4);
    let total: i64 = WEIGHTS[..n].iter().sum();
    let steep = P::from(o.steepness.min(100)) * ONE / 100;
    (0..n)
        .map(|i| {
            let l = length * LENGTHS[i] / 100;
            let a = amplitude * WEIGHTS[i] / total;
            let turn = direction
                + Fx::from_raw((i64::from(o.spread.min(90)) * TURNS[i] * 256 / 100) as i32);
            let t = turns_of_degrees(turn);
            Wave {
                direction: (cos_turns(t), sin_turns(t)),
                length: l,
                amplitude: a,
                // At most 1 / (k n): crests bunch up by s / n each at most,
                // so all of them together never fold over. And at most four
                // times the height, so a flat sea is still.
                horizontal: mul((mul(l, INV_TAU) / n as i64).min(4 * a), steep),
                speed: mul(precise::sqrt(mul(l, G_OVER_TAU)), P::from(o.speed) * ONE / 100),
                phase: PHASES[i],
            }
        })
        .collect()
}

impl WaveSet {
    /// The waves of the ocean on object `id` after `ticks`.
    pub fn of(scene: &Scene, id: ObjectId, o: &Ocean3D, ticks: u32) -> WaveSet {
        let waves = waves(o, dominant_wind(scene));
        let phases = waves.iter().map(|w| w.phase_at(ticks)).collect();
        let origin = crate::physics3d::frame(scene, id).origin;
        let half = (precise::from_fx(o.size.x.abs()) / 2, precise::from_fx(o.size.y.abs()) / 2);
        let bounds = (half.0 > 0 && half.1 > 0)
            .then(|| [origin.x - half.0, origin.z - half.1, origin.x + half.0, origin.z + half.1]);
        WaveSet { waves, phases, sea_level: origin.y, bounds }
    }

    /// Whether it reaches world (`x`, `z`).
    pub fn covers(&self, x: P, z: P) -> bool {
        self.bounds.is_none_or(|[x0, z0, x1, z1]| (x0..=x1).contains(&x) && (z0..=z1).contains(&z))
    }

    /// Where the water at rest over (`x`, `z`) is carried (an offset; y is
    /// above the sea), and how that moves with x and with z.
    fn surface(&self, x: P, z: P) -> (P3, P3, P3) {
        let (mut o, mut dx, mut dz) = (P3::ZERO, P3::X, P3::Z);
        for (w, &phase) in self.waves.iter().zip(&self.phases) {
            let (ax, az) = w.direction;
            let along = mul(ax, x) + mul(az, z);
            // along / length, in turns.
            let spatial = ((along as i128) << 32) / w.length.max(1) as i128;
            let theta = (spatial as i64 as u32).wrapping_add(phase);
            let (s, c) = (sin_turns(theta), cos_turns(theta));
            let (a, h) = (w.amplitude, w.horizontal);
            let k = div(ONE * 205_887 / 32_768, w.length.max(1));
            let (hc, hs, ac) = (mul(h, c), mul(mul(h, k), s), mul(mul(a, k), c));
            o += P3::new(mul(hc, ax), mul(a, s), mul(hc, az));
            dx += P3::new(-mul(mul(hs, ax), ax), mul(ac, ax), -mul(mul(hs, ax), az));
            dz += P3::new(-mul(mul(hs, ax), az), mul(ac, az), -mul(mul(hs, az), az));
        }
        (o, dx, dz)
    }

    /// The water at rest that's been carried over (`x`, `z`), found by
    /// the same Newton steps as the renderer's `height_at`.
    fn rest_point(&self, x: P, z: P) -> (P, P) {
        let (mut gx, mut gz) = (x, z);
        for step in 0..STEPS {
            let (o, dx, dz) = self.surface(gx, gz);
            let (rx, rz) = (gx + o.x - x, gz + o.z - z);
            let det = mul(dx.x, dz.z) - mul(dz.x, dx.z);
            if step == 0 || det < ONE / 10 {
                gx -= rx;
                gz -= rz;
            } else {
                gx -= div(mul(dz.z, rx) - mul(dz.x, rz), det);
                gz -= div(mul(dx.x, rz) - mul(dx.z, rx), det);
            }
        }
        (gx, gz)
    }

    /// The surface's height in the world over (`x`, `z`) and its normal.
    pub fn at(&self, x: P, z: P) -> (P, P3) {
        let (gx, gz) = self.rest_point(x, z);
        let (o, dx, dz) = self.surface(gx, gz);
        (self.sea_level + o.y, dz.cross(dx).normalize())
    }

    /// How fast the water at the surface over (`x`, `z`) is moving, in
    /// units a second: round and round as the waves pass.
    pub fn velocity(&self, x: P, z: P) -> P3 {
        let (gx, gz) = self.rest_point(x, z);
        let mut v = P3::ZERO;
        for (w, &phase) in self.waves.iter().zip(&self.phases) {
            let (ax, az) = w.direction;
            let along = mul(ax, gx) + mul(az, gz);
            let spatial = ((along as i128) << 32) / w.length.max(1) as i128;
            let theta = (spatial as i64 as u32).wrapping_add(phase);
            let (s, c) = (sin_turns(theta), cos_turns(theta));
            // The phase falls by omega a second: d/dt of h cos and a sin.
            let omega = div(ONE * 205_887 / 32_768, w.length.max(1));
            let omega = mul(omega, w.speed);
            let across = mul(mul(w.horizontal, omega), s);
            v += P3::new(mul(across, ax), -mul(mul(w.amplitude, omega), c), mul(across, az));
        }
        v
    }

    /// The same waves as floats for the renderer.
    pub fn render_waves(&self) -> Vec<reign::render::OceanWave> {
        let f = |v: P| v as f32 / ONE as f32;
        self.waves
            .iter()
            .zip(&self.phases)
            .map(|(w, &phase)| reign::render::OceanWave {
                direction: [f(w.direction.0), f(w.direction.1)],
                wavelength: f(w.length),
                amplitude: f(w.amplitude),
                horizontal: f(w.horizontal),
                phase: (phase as f64 / 4_294_967_296.0 * std::f64::consts::TAU) as f32,
            })
            .collect()
    }
}

/// Every ocean's waves now, by object.
pub fn wave_sets(scene: &Scene) -> Vec<(ObjectId, WaveSet)> {
    scene.iter::<Ocean3D>().map(|(id, o)| (id, WaveSet::of(scene, id, o, o.ticks))).collect()
}

/// The height of the water's surface over world (`x`, `z`) and its normal,
/// from the first ocean that reaches there; `None` if none does. The same
/// on every machine.
pub fn surface_at(scene: &Scene, x: Fx, z: Fx) -> Option<(Fx, FxVec3)> {
    let (x, z) = (precise::from_fx(x), precise::from_fx(z));
    wave_sets(scene).into_iter().find(|(_, w)| w.covers(x, z)).map(|(_, w)| {
        let (h, n) = w.at(x, z);
        (precise::to_fx(h), n.to_fx())
    })
}

/// The height of the water's surface over world (`x`, `z`): see
/// [`surface_at`].
pub fn height_at(scene: &Scene, x: Fx, z: Fx) -> Option<Fx> {
    surface_at(scene, x, z).map(|(h, _)| h)
}

// ---------------------------------------------------------------------------
// The tick.

/// Below this falling speed (units a second) landing in the water isn't a
/// splash.
const SPLASH_SPEED: P = 2 * ONE;
/// How many times harder the water slows a turning body's spin than its
/// speed.
const SPIN_DRAG: P = 8;
/// How much of the way to the waves' tilt a body turns each tick.
const TILT_RATE: P = ONE * 8 / 100;

/// Where a body's water pushes by default: the bottom corners of its
/// collider (or a ring round the bottom of a round one), in its own space,
/// and how tall it is.
fn default_points(scene: &Scene, id: ObjectId) -> (Vec<P3>, P) {
    let corners = |centre: P3, half: P3| {
        [(-1, -1), (1, -1), (1, 1), (-1, 1)]
            .map(|(sx, sz)| {
                P3::new(centre.x + half.x * sx, centre.y - half.y, centre.z + half.z * sz)
            })
            .to_vec()
    };
    if let Some(b) = scene.get::<BoxCollider3D>(id) {
        let half = P3::from_fx(b.size).abs().div_int(2);
        return (corners(P3::from_fx(b.offset), half), half.y * 2);
    }
    if let Some(s) = scene.get::<SphereCollider3D>(id) {
        let r = precise::from_fx(s.radius.abs());
        let across = r * 7 / 10;
        return (corners(P3::from_fx(s.offset), P3::new(across, r, across)), 2 * r);
    }
    if let Some(c) = scene.get::<CapsuleCollider3D>(id) {
        use crate::physics3d::CapsuleAxis;
        let r = precise::from_fx(c.radius.abs());
        let long = (precise::from_fx(c.height.abs()) / 2).max(r);
        let half = match c.axis {
            CapsuleAxis::Y => P3::new(r * 7 / 10, long, r * 7 / 10),
            CapsuleAxis::X => P3::new(long - r / 2, r, r * 7 / 10),
            CapsuleAxis::Z => P3::new(r * 7 / 10, r, long - r / 2),
        };
        return (corners(P3::from_fx(c.offset), half), half.y * 2);
    }
    (corners(P3::ZERO, P3::new(ONE / 2, ONE / 2, ONE / 2)), ONE)
}

/// One tick of every ocean: their clocks run on, then every floating body
/// is pushed, slowed and tilted by the water. Runs before physics. Does
/// nothing in a scene without an ocean.
pub fn tick(scene: &mut Scene) {
    if scene.iter::<Ocean3D>().next().is_none() {
        return;
    }
    let ids: Vec<ObjectId> = scene.iter::<Ocean3D>().map(|(id, _)| id).collect();
    for id in ids {
        if let Some(o) = scene.get_mut::<Ocean3D>(id) {
            o.ticks = o.ticks.wrapping_add(1);
        }
    }
    let seas = wave_sets(scene);
    let floating: Vec<ObjectId> = scene
        .iter::<Buoyancy3D>()
        .filter(|(id, _)| {
            scene.get::<Rigidbody3D>(*id).is_some_and(|b| b.body_type == BodyType::Dynamic)
        })
        .map(|(id, _)| id)
        .collect();
    for id in floating {
        float(scene, id, &seas);
    }
}

/// Pushes one floating body.
fn float(scene: &mut Scene, id: ObjectId, seas: &[(ObjectId, WaveSet)]) {
    let (Some(b), Some(body)) = (scene.get::<Buoyancy3D>(id), scene.get::<Rigidbody3D>(id)) else {
        return;
    };
    let frame = crate::physics3d::frame(scene, id);
    let (mut points, span) = default_points(scene, id);
    if !b.points.is_empty() {
        points = b.points.iter().map(|&p| P3::from_fx(p)).collect();
    }
    let span = mul(span, frame.scale.y).max(ONE / 16);
    let n = points.len().max(1) as i64;
    // A body that turns is twisted by where the water pushes; a frozen one
    // is tilted to the waves' slope below instead.
    let turns = body.turns();
    let mut pushes = Vec::new();
    let (mut under, mut water_velocity, mut normal, mut wet) = (0, P3::ZERO, P3::ZERO, 0);
    for p in &points {
        let s = P3::new(mul(p.x, frame.scale.x), mul(p.y, frame.scale.y), mul(p.z, frame.scale.z));
        let at = frame.origin + frame.basis.apply(s);
        if turns {
            pushes.push((at, 0));
        }
        let Some((_, sea)) = seas.iter().find(|(_, w)| w.covers(at.x, at.z)) else { continue };
        let (h, up) = sea.at(at.x, at.z);
        let depth = h - at.y;
        if depth > 0 {
            let share = div(depth, span).min(ONE);
            under += share;
            water_velocity += sea.velocity(at.x, at.z);
            wet += 1;
            if let Some(last) = pushes.last_mut() {
                last.1 = share;
            }
        }
        normal += up;
    }
    let submerged = under / n;
    let was = b.submerged;
    let (strength, drag, angular) =
        (P::from(b.float_strength), precise::from_fx(b.water_drag).max(0), b.angular);
    let mut v = body.precise_velocity();
    let falling = -v.y;
    let gravity = mul(crate::physics3d::GRAVITY, precise::from_fx(body.gravity_scale));
    let hz = crate::TICKS_PER_SECOND as i64;
    if submerged > 0 {
        // Floats half under at 100%: the push matches gravity there.
        let lift = mul(gravity, submerged) * 2 * strength / 100;
        v.y += lift / hz;
        // Slowed towards the water's own swirl, more the deeper it is.
        let flow = water_velocity.div_int(wet.max(1));
        let slow = (mul(drag, submerged) / hz).min(ONE);
        v -= (v - flow) * slow;
    }
    let splashed = was == 0 && submerged > 0 && falling > SPLASH_SPEED;
    let mass = precise::from_fx(body.mass);
    let mass = if mass > 0 { mass } else { ONE };
    if let Some(rb) = scene.get_mut::<Rigidbody3D>(id) {
        rb.set_precise_velocity(v);
        if turns && submerged > 0 {
            // The water slows its spin too, and harder than its drift: a
            // crate thrown about by a crest mustn't keep tumbling.
            let w = rb.precise_spin();
            let slow = (mul(drag, submerged) * SPIN_DRAG / hz).min(ONE);
            rb.set_precise_spin(w - w * slow);
        }
    }
    if turns && submerged > 0 {
        // How much more (or less) each point is under than on average
        // pushes up (or down) where it is, by `angular` percent: the deeper
        // side rises, so it rocks with the waves and rights itself.
        // (Pushing each point by its whole share would hold it up from
        // below, like a pencil on its tip: it would capsize.)
        let mut twist = P3::ZERO;
        let angular = P::from(angular.min(100));
        for (at, share) in pushes {
            let lift = mul(gravity, (share - submerged) / n) * 2 * strength / 100 / hz;
            let lift = lift * angular / 100;
            twist += (at - frame.origin).cross(P3::new(0, mul(lift, mass), 0));
        }
        crate::physics3d::kick(scene, id, P3::ZERO, twist);
    }
    if let Some(b) = scene.get_mut::<Buoyancy3D>(id) {
        b.submerged = (submerged * 100 / ONE).clamp(0, 100) as u8;
        if splashed {
            b.splashes = b.splashes.wrapping_add(1);
        }
    }
    // Tilted towards the waves' average slope under it, seen with its own
    // turn round y taken off.
    if !turns && angular > 0 && submerged > 0 && normal != P3::ZERO {
        let Some(t) = scene.get::<Transform3D>(id) else { return };
        let yaw = FxVec3::new(Fx::ZERO, t.rotation.y, Fx::ZERO);
        let local = normal.normalize().to_fx().unrotated_deg(yaw);
        let share = Fx::from_raw(i32::from(angular.min(100)) * 256 / 100);
        let roll = Fx::atan2_deg(-local.x, local.y) * share;
        let pitch = Fx::atan2_deg(local.z, local.y) * share;
        let rate = precise::to_fx(TILT_RATE);
        let ease = |now: Fx, to: Fx| now + (to - now.wrap_deg()) * rate;
        let rotation =
            FxVec3::new(ease(t.rotation.x, pitch), t.rotation.y, ease(t.rotation.z, roll));
        if let Some(t) = scene.get_mut::<Transform3D>(id) {
            t.rotation = rotation;
        }
    }
}

// ---------------------------------------------------------------------------
// Drawing.

/// A burst of spray for something `size` units across landing in the
/// water: drawn only, when a [`Buoyancy3D`]'s `splashes` counts up. In
/// the particle system's pixels, at 32 to a unit.
pub fn splash_effect(size: f32) -> reign::assets::ParticleEffect {
    use reign::assets::particles::{
        BlendMode, Burst, ColorKey, ColorRange, CountRange, Gradient, Range, RenderMode, ShapeKind,
    };
    let px = 32.0;
    let size = size.clamp(0.3, 6.0);
    let mut e = reign::assets::ParticleEffect::default();
    e.main.looping = false;
    e.main.duration = 0.2;
    e.main.lifetime = Range(0.5, 1.1);
    e.main.speed = Range(2.5 * px, (3.5 + size) * px);
    e.main.size = Range(0.12 * px, (0.2 + size * 0.08) * px);
    e.main.color = ColorRange([235, 248, 255, 230], [255, 255, 255, 255]);
    e.main.max_particles = 200;
    e.emission.rate = 0.0;
    let count = (24.0 + size * 24.0) as u32;
    e.emission.bursts = vec![Burst { count: CountRange(count, count + 12), ..Burst::default() }];
    e.shape.kind = ShapeKind::Cone;
    e.shape.radius = size * px;
    e.shape.spread = 70.0;
    e.forces.gravity = 9.81 * px;
    e.forces.drag = 0.4;
    e.color.enabled = true;
    e.color.gradient = Gradient(vec![
        ColorKey { t: 0.0, color: [255, 255, 255, 255] },
        ColorKey { t: 0.6, color: [255, 255, 255, 200] },
        ColorKey { t: 1.0, color: [255, 255, 255, 0] },
    ]);
    e.render.mode = RenderMode::Glow;
    e.render.blend = BlendMode::Alpha;
    e
}

fn linear(c: Rgba8) -> reign::render::Color {
    reign::render::Color::rgba8(c.r, c.g, c.b, c.a)
}

/// The ocean on object `id` as the renderer draws it, `seconds` into the
/// game when its own clock hasn't started (in the editor, so it still
/// rolls), with foam round every floating body.
pub fn render_ocean(
    scene: &Scene,
    id: ObjectId,
    o: &Ocean3D,
    seconds: f32,
) -> reign::render::Ocean {
    let ticks = if o.ticks > 0 {
        o.ticks
    } else {
        (seconds.max(0.0) * crate::TICKS_PER_SECOND as f32) as u32
    };
    let set = WaveSet::of(scene, id, o, ticks);
    let f = |v: P| v as f32 / ONE as f32;
    let floaters = scene
        .iter::<Buoyancy3D>()
        .map(|(fid, _)| {
            let frame = crate::physics3d::frame(scene, fid);
            let [x, y, z] = frame.origin.to_f32();
            let yaw = scene.get::<Transform3D>(fid).map_or(0.0, |t| t.rotation.y.to_f32());
            let (half, round) = footprint(scene, fid);
            // Turned round y as the object is.
            let position = reign::render::Vec3::new(x, y, z);
            reign::render::Floater { position, half, round, yaw: yaw.to_radians() }
        })
        .collect();
    reign::render::Ocean {
        sea_level: f(set.sea_level),
        waves: set.render_waves(),
        seconds: ticks as f32 / crate::TICKS_PER_SECOND as f32,
        deep_color: linear(o.deep_color),
        shallow_color: linear(o.shallow_color),
        scatter_color: linear(o.scatter_color),
        scatter: f32::from(o.scatter) / 100.0,
        foam: f32::from(o.foam_amount.min(100)) / 100.0,
        shore_foam: o.shore_foam.to_f32().max(0.0),
        clarity: o.clarity.to_f32().max(0.05),
        refraction: f32::from(o.refraction) / 100.0,
        ripples: f32::from(o.ripples.min(100)) / 100.0,
        bounds: set.bounds.map(|b| b.map(f)),
        floaters,
        wakes: Vec::new(),
    }
}

/// Object `id`'s footprint on the water, from its collider and scale: half
/// its width and depth (its own x and z) and how far its corners are
/// rounded.
fn footprint(scene: &Scene, fid: ObjectId) -> ([f32; 2], f32) {
    let f = |v: P| v as f32 / ONE as f32;
    let frame = crate::physics3d::frame(scene, fid);
    let (sx, sz) = (f(frame.scale.x), f(frame.scale.z));
    if let Some(b) = scene.get::<BoxCollider3D>(fid) {
        let [bx, _, bz] = b.size.to_f32().map(f32::abs);
        ([bx * sx / 2.0, bz * sz / 2.0], 0.05)
    } else if let Some(s) = scene.get::<SphereCollider3D>(fid) {
        ([0.0, 0.0], s.radius.to_f32().abs() * sx.max(sz))
    } else if let Some(c) = scene.get::<CapsuleCollider3D>(fid) {
        use crate::physics3d::CapsuleAxis;
        let (r, long) = (c.radius.to_f32().abs(), (c.height.to_f32().abs() / 2.0));
        let long = (long - r).max(0.0);
        match c.axis {
            CapsuleAxis::X => ([long * sx, 0.0], r * sz),
            CapsuleAxis::Z => ([0.0, long * sz], r * sx),
            CapsuleAxis::Y => ([0.0, 0.0], r * sx.max(sz)),
        }
    } else {
        ([sx / 2.0, sz / 2.0], 0.05)
    }
}

// ---------------------------------------------------------------------------
// Wakes: drawing only.

/// The most points a wake keeps.
pub const MAX_WAKE_POINTS: usize = 32;
/// The most floating things that leave wakes at once.
pub const MAX_WAKES: usize = 16;
/// Slower than this, in units a second, leaves no wake.
const WAKE_MIN_SPEED: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
struct TrailPoint {
    position: [f32; 2],
    speed: f32,
    /// When it was there, by the ocean's clock.
    seconds: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Trail {
    /// Newest first: the first follows the thing; the rest stay put.
    points: VecDeque<TrailPoint>,
    half_width: f32,
    /// When it last threw spray off its bow.
    sprayed: f32,
}

/// Where each moving floating thing (a [`Buoyancy3D`], or any
/// [`Rigidbody3D`] touching the water) has been over the last
/// [`reign::render::WAKE_SECONDS`]: a point every so often along its
/// path, with its speed. Kept by the view, a frame at a time, by the
/// ocean's clock; never read by the simulation.
///
/// On the first frame, a moving thing's wake is filled in back along its
/// velocity (as far back as the ocean's clock goes), so a single frame (a
/// screenshot) already shows one.
#[derive(Clone, Debug, Default)]
pub struct Wakes {
    trails: BTreeMap<ObjectId, Trail>,
    seconds: Option<f32>,
}

/// A thing's place on the water, its velocity across the water (less the
/// water's own swirl, so bobbing in the waves leaves no wake), half its
/// width and the surface's height there, if it's floating or touching the
/// water.
fn on_water(
    scene: &Scene,
    seas: &[(ObjectId, WaveSet)],
    id: ObjectId,
) -> Option<([f32; 2], [f32; 2], f32, f32)> {
    let body = scene.get::<Rigidbody3D>(id)?;
    let frame = crate::physics3d::frame(scene, id);
    let f = |v: P| v as f32 / ONE as f32;
    let (x, y, z) = (f(frame.origin.x), f(frame.origin.y), f(frame.origin.z));
    let (px, pz) = (frame.origin.x, frame.origin.z);
    let (_, sea) = seas.iter().find(|(_, w)| w.covers(px, pz))?;
    let (h, _) = sea.at(px, pz);
    let h = f(h);
    if scene.get::<Buoyancy3D>(id).is_none() {
        // Only touching the water: within half its height of the surface.
        let tall = f(frame.scale.y).abs() * 0.5 + 0.3;
        if (y - h).abs() > tall {
            return None;
        }
    }
    let (half, round) = footprint(scene, id);
    let flow = sea.velocity(px, pz);
    let [vx, _, vz] = body.velocity.to_f32();
    let v = [vx - f(flow.x), vz - f(flow.z)];
    Some(([x, z], v, half[0].max(half[1]) + round, h))
}

impl Wakes {
    /// Follows every floating thing to `seconds` by the ocean's clock:
    /// moving ones lay down a point every so often, old points fade out,
    /// and things gone from the scene lose their wakes. The clock running
    /// backwards (a scene started again) forgets them all.
    pub fn update(&mut self, scene: &Scene, seconds: f32) {
        let life = reign::render::WAKE_SECONDS;
        let went_back = self.seconds.is_some_and(|was| seconds < was - 1e-3);
        if went_back {
            self.trails.clear();
        }
        let first = self.seconds.is_none() || went_back;
        self.seconds = Some(seconds);
        self.trails.retain(|id, _| scene.get::<Rigidbody3D>(*id).is_some());
        let seas = wave_sets(scene);
        if seas.is_empty() {
            return;
        }
        let ids: Vec<ObjectId> = scene.iter::<Rigidbody3D>().map(|(id, _)| id).collect();
        for id in ids {
            let Some((at, v, half_width, _)) = on_water(scene, &seas, id) else { continue };
            let speed = (v[0] * v[0] + v[1] * v[1]).sqrt();
            if speed < WAKE_MIN_SPEED {
                // Too slow to leave a wake: what it left fades.
                continue;
            }
            let point = TrailPoint { position: at, speed, seconds };
            if !self.trails.contains_key(&id) {
                if self.trails.len() >= MAX_WAKES {
                    continue;
                }
                if !first {
                    let trail = Trail { points: [point].into(), half_width, sprayed: seconds };
                    self.trails.insert(id, trail);
                    continue;
                }
                // The first frame drawn: filled in back along where it was
                // heading.
                let back = seconds.clamp(0.0, life);
                let n = MAX_WAKE_POINTS / 2;
                let points = (0..=n)
                    .map(|i| {
                        let ago = back * i as f32 / n as f32;
                        TrailPoint {
                            position: [at[0] - v[0] * ago, at[1] - v[1] * ago],
                            speed,
                            seconds: seconds - ago,
                        }
                    })
                    .collect();
                let trail = Trail { points, half_width, sprayed: seconds };
                self.trails.insert(id, trail);
                continue;
            }
            let Some(trail) = self.trails.get_mut(&id) else { continue };
            trail.half_width = half_width;
            // A point every so far (further apart the faster, so a wake
            // fits in its points) or every half second.
            let spacing = (speed * life / (MAX_WAKE_POINTS - 4) as f32).max(0.5);
            let settled = trail.points.get(1).is_some_and(|last| {
                let (dx, dz) = (at[0] - last.position[0], at[1] - last.position[1]);
                (dx * dx + dz * dz).sqrt() < spacing && seconds - last.seconds < 0.5
            });
            if settled {
                trail.points[0] = point;
            } else {
                trail.points.push_front(point);
            }
            trail.points.truncate(MAX_WAKE_POINTS);
        }
        for trail in self.trails.values_mut() {
            // Kept to the first point too old to see, so the wake fades to
            // its very end.
            while trail.points.len() > 2
                && trail.points[trail.points.len() - 2].seconds < seconds - life
            {
                trail.points.pop_back();
            }
        }
        self.trails.retain(|_, t| t.points.front().is_some_and(|p| p.seconds >= seconds - life));
    }

    /// The wakes as the renderer takes them, ages counted to the last
    /// [`Wakes::update`].
    pub fn trails(&self) -> Vec<reign::render::WakeTrail> {
        let now = self.seconds.unwrap_or(0.0);
        self.trails
            .values()
            .map(|t| reign::render::WakeTrail {
                points: t
                    .points
                    .iter()
                    .map(|p| reign::render::WakePoint {
                        position: p.position,
                        speed: p.speed,
                        age: (now - p.seconds).max(0.0),
                    })
                    .collect(),
                half_width: t.half_width,
            })
            .collect()
    }

    /// The things going fast enough to throw spray off their bows, due
    /// another puff: where (just ahead of them, on the water), how big,
    /// and a seed. Each throws one every quarter second.
    pub fn spray(&mut self, scene: &Scene) -> Vec<(reign::render::Vec3, f32, u64)> {
        let now = self.seconds.unwrap_or(0.0);
        let seas = wave_sets(scene);
        let mut out = Vec::new();
        for (id, trail) in &mut self.trails {
            let Some(head) = trail.points.front() else { continue };
            if head.speed < 3.0 || now - trail.sprayed < 0.25 || head.seconds < now {
                continue;
            }
            trail.sprayed = now;
            let Some((at, v, half, y)) = on_water(scene, &seas, *id) else { continue };
            let ahead = half / head.speed.max(1e-3);
            let position = reign::render::Vec3::new(at[0] + v[0] * ahead, y, at[1] + v[1] * ahead);
            let seed = u64::from(id.index) << 32 | u64::from((now * 4.0) as u32);
            out.push((position, half * (head.speed / 6.0).min(1.5), seed));
        }
        out
    }
}

/// A puff of spray off a fast thing's bow, `size` units across: smaller
/// and shorter-lived than [`splash_effect`].
pub fn bow_spray_effect(size: f32) -> reign::assets::ParticleEffect {
    use reign::assets::particles::{Burst, CountRange, Range};
    let px = 32.0;
    let mut e = splash_effect(size);
    e.main.lifetime = Range(0.3, 0.7);
    e.main.speed = Range(1.5 * px, (2.0 + size) * px);
    e.main.size = Range(0.08 * px, 0.16 * px);
    e.emission.bursts = vec![Burst { count: CountRange(8, 16), ..Burst::default() }];
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{Hash, Hasher};

    fn fx(v: f32) -> Fx {
        Fx::from_raw((v * 256.0).round() as i32)
    }

    fn hash_of(scene: &Scene) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        scene.hash(&mut h);
        h.finish()
    }

    /// A scene with an ocean at y 0 (calm with no `amplitude`) and a unit
    /// crate with `buoyancy` dropped from `drop` units up.
    fn sea(ocean: Ocean3D, buoyancy: Option<Buoyancy3D>, drop: f32) -> (Scene, ObjectId) {
        let mut scene = Scene::new();
        let water = scene.spawn("Ocean");
        scene.insert(water, Transform3D::default());
        scene.insert(water, ocean);
        let body = scene.spawn("Crate");
        scene.insert(body, Transform3D::at(FxVec3::new(Fx::ZERO, fx(drop), Fx::ZERO)));
        scene.insert(body, Rigidbody3D::default());
        scene.insert(body, BoxCollider3D::default());
        if let Some(b) = buoyancy {
            scene.insert(body, b);
        }
        (scene, body)
    }

    /// One game tick of what floats: the ocean, then physics.
    fn step(scene: &mut Scene) {
        tick(scene);
        crate::physics3d::step(scene);
    }

    fn y(scene: &Scene, id: ObjectId) -> f32 {
        scene.get::<Transform3D>(id).unwrap().position.y.to_f32()
    }

    #[test]
    fn fixed_point_sines_match_floats() {
        for i in 0..4096u32 {
            let turns = i.wrapping_mul(1_048_573).wrapping_add(i * 977);
            let angle = turns as f64 / 4_294_967_296.0 * std::f64::consts::TAU;
            let s = sin_turns(turns) as f64 / ONE as f64;
            let c = cos_turns(turns) as f64 / ONE as f64;
            assert!((s - angle.sin()).abs() < 3e-5, "{turns}: {s} vs {}", angle.sin());
            assert!((c - angle.cos()).abs() < 3e-5);
        }
        assert_eq!(turns_of_degrees(Fx::from_px(90)), 0x4000_0000);
        assert_eq!(turns_of_degrees(Fx::from_px(-90)), 0xC000_0000);
    }

    #[test]
    fn fixed_point_heights_match_the_drawn_waves() {
        let (scene, _) = sea(Ocean3D::default(), None, 5.0);
        let (id, o) = scene.iter::<Ocean3D>().next().map(|(id, o)| (id, o.clone())).unwrap();
        let mut worst = 0.0f32;
        for ticks in [0, 1, 777, 120 * 60 * 30] {
            let set = WaveSet::of(&scene, id, &o, ticks);
            let drawn = set.render_waves();
            for i in 0..50 {
                let (x, z) = (i as f32 * 3.7 - 90.0, (i * 7 % 23) as f32 * 2.9 - 30.0);
                let (h, n) = set.at(precise::from_fx(fx(x)), precise::from_fx(fx(z)));
                let fixed = h as f32 / ONE as f32;
                let float = reign::render::ocean_height_at(&drawn, fx(x).to_f32(), fx(z).to_f32());
                worst = worst.max((fixed - float).abs());
                let n = n.to_f32();
                assert!(n[1] > 0.2 && (n[0] * n[0] + n[1] * n[1] + n[2] * n[2] - 1.0).abs() < 0.01);
            }
        }
        assert!(worst < 0.01, "fixed point is {worst} units from the drawn surface");
    }

    #[test]
    fn heights_are_the_same_every_run_and_roll_on_with_the_clock() {
        let (mut a, _) = sea(Ocean3D::default(), None, 5.0);
        let (mut b, _) = sea(Ocean3D::default(), None, 5.0);
        let at = |s: &Scene| height_at(s, fx(3.5), fx(-7.25)).unwrap();
        let first = at(&a);
        for _ in 0..600 {
            tick(&mut a);
            tick(&mut b);
        }
        assert_eq!(at(&a), at(&b), "replayed, the same height");
        assert_ne!(at(&a), first, "the waves have moved on");
        // The clock is all there is: the same tick computed directly.
        let (id, o) = a.iter::<Ocean3D>().next().map(|(id, o)| (id, o.clone())).unwrap();
        assert_eq!(o.ticks, 600);
        let direct = WaveSet::of(&a, id, &Ocean3D { ticks: 0, ..o }, 600);
        assert_eq!(
            precise::to_fx(direct.at(precise::from_fx(fx(3.5)), precise::from_fx(fx(-7.25))).0),
            at(&a)
        );
        assert_eq!(hash_of(&a), hash_of(&b));
        // Nowhere outside a bounded ocean.
        let small = Ocean3D { size: FxVec2::from_px(10, 10), ..Ocean3D::default() };
        let (bounded, _) = sea(small, None, 5.0);
        assert!(height_at(&bounded, fx(4.0), fx(-4.0)).is_some());
        assert!(height_at(&bounded, fx(6.0), Fx::ZERO).is_none());
    }

    #[test]
    fn steeper_waves_have_sharper_crests_and_flatter_troughs() {
        // One wave rolling along x: how much of a wavelength stands above
        // the sea, and how sharp the top is.
        let profile = |steepness: u8| {
            let o = Ocean3D { waves: 1, steepness, follow_wind: false, ..Ocean3D::default() };
            let (scene, _) = sea(o.clone(), None, 5.0);
            let id = scene.iter::<Ocean3D>().next().unwrap().0;
            let set = WaveSet::of(&scene, id, &o, 0);
            let length = o.wavelength.to_f32();
            let samples: Vec<f32> = (0..400)
                .map(|i| {
                    let x = precise::from_fx(fx(i as f32 / 400.0 * length));
                    set.at(x, 0).0 as f32 / ONE as f32
                })
                .collect();
            let above = samples.iter().filter(|&&h| h > 0.0).count() as f32 / 400.0;
            let top = samples.iter().cloned().fold(f32::MIN, f32::max);
            let bottom = samples.iter().cloned().fold(f32::MAX, f32::min);
            (above, top, bottom)
        };
        let (round, top, bottom) = profile(0);
        assert!((round - 0.5).abs() < 0.02, "a sine is half above: {round}");
        assert!((top - 2.0).abs() < 0.05 && (bottom + 2.0).abs() < 0.05, "{top} {bottom}");
        let (sharp, top, bottom) = profile(100);
        assert!(sharp < 0.42, "steep crests are narrow: {sharp} of a wavelength above");
        assert!(
            (top - 2.0).abs() < 0.05 && (bottom + 2.0).abs() < 0.05,
            "same height: {top} {bottom}"
        );
        let (middle, _, _) = profile(50);
        assert!(sharp < middle && middle < round, "{sharp} {middle} {round}");
    }

    #[test]
    fn the_wind_turns_the_waves_and_makes_them_bigger() {
        let o = Ocean3D { waves: 1, ..Ocean3D::default() };
        let calm = waves(&o, None);
        assert_eq!(calm[0].direction, (ONE, 0));
        let blown = waves(&o, Some((Fx::from_px(90), Fx::from_px(2))));
        assert!(blown[0].direction.0.abs() < 2 && blown[0].direction.1 == ONE);
        assert_eq!(blown[0].amplitude, calm[0].amplitude * 2);
        let ignored = waves(&Ocean3D { follow_wind: false, ..o }, Some((Fx::from_px(90), Fx::ONE)));
        assert_eq!(ignored, calm);
    }

    #[test]
    fn a_buoyant_crate_settles_half_under_a_calm_sea() {
        let calm = Ocean3D { amplitude: Fx::ZERO, ..Ocean3D::default() };
        let (mut scene, crate_) = sea(calm, Some(Buoyancy3D::default()), 3.0);
        let mut lowest = f32::MAX;
        for _ in 0..120 * 15 {
            step(&mut scene);
            lowest = lowest.min(y(&scene, crate_));
        }
        // Half under: its middle at the sea.
        assert!(y(&scene, crate_).abs() < 0.05, "rests at {}", y(&scene, crate_));
        assert!(lowest > -2.0, "it dipped to {lowest}, but never sank");
        let v = scene.get::<Rigidbody3D>(crate_).unwrap().velocity.to_f32();
        assert!(v.iter().all(|c| c.abs() < 0.05), "{v:?}");
        let b = scene.get::<Buoyancy3D>(crate_).unwrap();
        assert!((45..=55).contains(&b.submerged), "{}", b.submerged);
        assert_eq!(b.splashes, 1, "it splashed in once");
    }

    #[test]
    fn a_crate_rides_the_swell_and_neither_sinks_nor_flies_off() {
        let (mut scene, crate_) = sea(Ocean3D::default(), Some(Buoyancy3D::default()), 2.0);
        let (mut low, mut high, mut tilted) = (f32::MAX, f32::MIN, 0.0f32);
        for t in 0..120 * 30 {
            step(&mut scene);
            if t > 120 * 5 {
                let at = y(&scene, crate_);
                low = low.min(at);
                high = high.max(at);
                let r = scene.get::<Transform3D>(crate_).unwrap().rotation.to_f32();
                tilted = tilted.max(r[0].abs().max(r[2].abs()));
                // Always about on the water where it is.
                let p = scene.get::<Transform3D>(crate_).unwrap().position;
                let sea = height_at(&scene, p.x, p.z).unwrap().to_f32();
                assert!((at - sea).abs() < 1.5, "at {at}, the sea at {sea}");
            }
        }
        assert!(high - low > 1.0, "it bobs with the waves: {low}..{high}");
        assert!(low > -3.0 && high < 3.0, "{low}..{high}");
        assert!(tilted > 2.0 && tilted < 45.0, "tilts with the slope: {tilted} degrees");
        let p = scene.get::<Transform3D>(crate_).unwrap().position.to_f32();
        assert!(p[0].abs() < 20.0 && p[2].abs() < 20.0, "drifts, but not away: {p:?}");
    }

    #[test]
    fn a_heavier_crate_floats_lower_and_a_sinker_sinks() {
        let calm = Ocean3D { amplitude: Fx::ZERO, ..Ocean3D::default() };
        let rest = |strength: u16| {
            let b = Buoyancy3D { float_strength: strength, ..Buoyancy3D::default() };
            let (mut scene, id) = sea(calm.clone(), Some(b), 1.0);
            for _ in 0..120 * 15 {
                step(&mut scene);
            }
            y(&scene, id)
        };
        let (light, normal, heavy, sinker) = (rest(200), rest(100), rest(70), rest(30));
        assert!(light > normal && normal > heavy, "{light} {normal} {heavy}");
        assert!((light - 0.25).abs() < 0.06, "a quarter under at 200%: {light}");
        assert!(sinker < -10.0, "below 50% it sinks: {sinker}");
    }

    #[test]
    fn without_an_ocean_nothing_floats_or_changes() {
        // Bodies with Buoyancy3D, but no ocean: the tick leaves the scene
        // exactly as it was.
        let mut scene = Scene::new();
        let body = scene.spawn("Crate");
        scene.insert(body, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::from_px(3), Fx::ZERO)));
        scene.insert(body, Rigidbody3D::default());
        scene.insert(body, BoxCollider3D::default());
        scene.insert(body, Buoyancy3D::default());
        let before = hash_of(&scene);
        tick(&mut scene);
        assert_eq!(hash_of(&scene), before);
        assert_eq!(height_at(&scene, Fx::ZERO, Fx::ZERO), None);
    }

    #[test]
    fn simulating_an_ocean_twice_gives_the_same_state_hash() {
        let dir = std::env::temp_dir().join(format!("reign-ocean-sim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
        let run = || {
            let (mut scene, _) = sea(Ocean3D::default(), Some(Buoyancy3D::default()), 4.0);
            let wind = scene.spawn("Wind");
            let way = FxVec3::new(Fx::ONE, Fx::ZERO, fx(0.5));
            scene.insert(wind, crate::WindZone { direction: way, ..Default::default() });
            let sim = crate::headless::Simulation { ticks: 900, ..Default::default() };
            let out = crate::headless::simulate(&db, scene, "sea", &crate::Scripts::none(), &sim);
            out.pretty()
        };
        let (first, second) = (run(), run());
        assert!(first.contains("\"state_hash\""));
        assert_eq!(first, second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The view from 3 units over the sea, looking along -z, drawn on the
    /// GPU: with the sun low ahead (or behind), and a crate floating, an
    /// ocean if `ocean` is given. `None` without a GPU.
    fn view(
        ocean: Option<Ocean3D>,
        sun_ahead: bool,
        camera: crate::scene3d::Camera3D,
    ) -> Option<Vec<u8>> {
        use crate::scene3d::{DirectionalLight, Environment3D, MeshRenderer};
        let mut scene = Scene::new();
        let eye = scene.spawn("Camera");
        let down = FxVec3::new(Fx::from_px(-8), Fx::ZERO, Fx::ZERO);
        scene.insert(
            eye,
            Transform3D {
                rotation: down,
                ..Transform3D::at(FxVec3::new(Fx::ZERO, Fx::from_px(3), Fx::ZERO))
            },
        );
        scene.insert(eye, camera);
        let sun = scene.spawn("Sun");
        let z = if sun_ahead { fx(1.0) } else { fx(-1.0) };
        let light = DirectionalLight {
            direction: FxVec3::new(Fx::ZERO, fx(-0.2), z),
            color: Rgba8::rgb(255, 230, 200),
            shadows: false,
            ..DirectionalLight::default()
        };
        scene.insert(sun, light);
        let env = scene.spawn("Sky");
        scene.insert(env, Environment3D::default());
        let box_ = scene.spawn("Crate");
        scene.insert(box_, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::ZERO, Fx::from_px(-8))));
        scene.insert(
            box_,
            MeshRenderer { color: Rgba8::rgb(120, 80, 50), ..MeshRenderer::default() },
        );
        if let Some(o) = ocean {
            let water = scene.spawn("Ocean");
            scene.insert(water, Transform3D::default());
            scene.insert(water, Ocean3D { ticks: 300, ..o });
        }
        let mut r = renderer()?;
        Some(draw(&mut r, &scene))
    }

    /// A renderer without a window; `None` without a GPU.
    fn renderer() -> Option<reign::render::Renderer> {
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!("No GPU adapter available ({e}): skipping an ocean test");
                None
            }
        }
    }

    /// `scene` drawn as the game draws it, as RGBA bytes.
    fn draw(r: &mut reign::render::Renderer, scene: &Scene) -> Vec<u8> {
        let dir = std::env::temp_dir().join(format!("reign-ocean-gpu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
        let mut sprites = crate::view::Sprites::default();
        sprites.wind_time = Some(2.0);
        sprites.draw_game(r, scene, Some(&db), reign::render::Color::BLACK);
        r.read_offscreen().expect("read back")
    }

    /// A sea with a camera at `eye` turned `rotation` (degrees), the sun
    /// high, and a crate at `crate_at` moving at `velocity` if given.
    fn seascape(
        ocean: Ocean3D,
        eye: [f32; 3],
        rotation: [f32; 3],
        crate_at: Option<([f32; 3], [f32; 3])>,
    ) -> Scene {
        use crate::scene3d::{Camera3D, DirectionalLight, Environment3D, MeshRenderer};
        let v = |[x, y, z]: [f32; 3]| FxVec3::new(fx(x), fx(y), fx(z));
        let mut scene = Scene::new();
        let camera = scene.spawn("Camera");
        scene.insert(camera, Transform3D { rotation: v(rotation), ..Transform3D::at(v(eye)) });
        scene.insert(camera, Camera3D { antialiasing: false, ..Camera3D::default() });
        let sun = scene.spawn("Sun");
        let light = DirectionalLight {
            direction: FxVec3::new(fx(0.3), fx(-1.0), fx(-0.2)),
            shadows: false,
            ..DirectionalLight::default()
        };
        scene.insert(sun, light);
        let env = scene.spawn("Sky");
        scene.insert(env, Environment3D::default());
        let water = scene.spawn("Ocean");
        scene.insert(water, Transform3D::default());
        scene.insert(water, ocean);
        if let Some((at, velocity)) = crate_at {
            let body = scene.spawn("Crate");
            scene.insert(body, Transform3D::at(v(at)));
            scene.insert(
                body,
                MeshRenderer { color: Rgba8::rgb(120, 80, 50), ..MeshRenderer::default() },
            );
            let mut rb = Rigidbody3D::default();
            rb.velocity = v(velocity);
            scene.insert(body, rb);
            scene.insert(body, BoxCollider3D::default());
            scene.insert(body, Buoyancy3D::default());
        }
        scene
    }

    /// The average colour of the pixels in a box (fractions of the view).
    fn average(frame: &[u8], [x0, y0, x1, y1]: [f32; 4]) -> [f32; 3] {
        let (w, h) = (reign::render::VIEW_WIDTH as usize, reign::render::VIEW_HEIGHT as usize);
        let (mut sum, mut n) = ([0.0f32; 3], 0.0f32);
        for y in (y0 * h as f32) as usize..(y1 * h as f32) as usize {
            for x in (x0 * w as f32) as usize..(x1 * w as f32) as usize {
                let i = (y * w + x) * 4;
                for c in 0..3 {
                    sum[c] += f32::from(frame[i + c]);
                }
                n += 1.0;
            }
        }
        sum.map(|s| s / n.max(1.0))
    }

    #[test]
    fn under_the_water_the_view_is_blue_green_and_darker_further_off() {
        use crate::scene3d::MeshRenderer;
        let calm_sea = || Ocean3D { ticks: 300, ..Ocean3D::default() };
        let calm = calm_sea();
        let Some(mut r) = renderer() else { return };
        // Looking along -z from 4 units down at a white block, near or far
        // but the same size on screen.
        let block = |distance: f32| {
            let mut scene = seascape(calm.clone(), [0.0, -4.0, 0.0], [0.0; 3], None);
            let b = scene.spawn("Block");
            let size = distance / 4.0;
            scene.insert(
                b,
                Transform3D {
                    scale: FxVec3::new(fx(size), fx(size), fx(size)),
                    ..Transform3D::at(FxVec3::new(Fx::ZERO, fx(-4.0), fx(-distance)))
                },
            );
            scene.insert(
                b,
                MeshRenderer { color: Rgba8::rgb(255, 255, 255), ..MeshRenderer::default() },
            );
            scene
        };
        let middle = [0.47, 0.45, 0.53, 0.55];
        let near = average(&draw(&mut r, &block(4.0)), middle);
        let far = average(&draw(&mut r, &block(30.0)), middle);
        let open = average(&draw(&mut r, &block(400.0)), middle);
        let sum = |c: [f32; 3]| c[0] + c[1] + c[2];
        for c in [near, far, open] {
            assert!(c[1] > c[0] + 10.0 && c[2] > c[0] + 10.0, "blue-green: {c:?}");
        }
        assert!(sum(near) > sum(far) + 30.0, "the near block is brighter: {near:?} {far:?}");
        assert!(far[0] < near[0], "reds go first: {near:?} {far:?}");
        // Far enough, it's lost in the water.
        assert!((sum(open) - sum(far)).abs() < (sum(near) - sum(far)).abs(), "{open:?} {far:?}");
        // Looking down is darker than looking up.
        let down = draw(&mut r, &seascape(calm.clone(), [0.0, -4.0, 0.0], [-60.0, 0.0, 0.0], None));
        let up = draw(&mut r, &seascape(calm, [0.0, -4.0, 0.0], [30.0, 0.0, 0.0], None));
        let whole = [0.0, 0.0, 1.0, 1.0];
        assert!(sum(average(&up, whole)) > sum(average(&down, whole)) + 20.0);
        // However meshes are drawn: antialiased, pixelated.
        use crate::scene3d::Camera3D;
        for camera in [Camera3D::default(), Camera3D { pixelated: true, ..Camera3D::default() }] {
            let mut scene = seascape(calm_sea(), [0.0, -4.0, 0.0], [0.0; 3], None);
            let id = scene.iter::<Camera3D>().map(|(id, _)| id).next().unwrap();
            scene.insert(id, camera);
            let c = average(&draw(&mut r, &scene), whole);
            assert!(c[1] > c[0] + 10.0 && c[2] > c[0] + 10.0, "blue-green: {c:?}");
        }
    }

    #[test]
    fn above_water_frames_are_untouched_by_the_underwater_view() {
        let sea = Ocean3D { ticks: 300, ..Ocean3D::default() };
        let Some(mut r) = renderer() else { return };
        // A crate at rest: no wake.
        let still = Some(([0.0, 0.0, -6.0], [0.0; 3]));
        let above = seascape(sea.clone(), [0.0, 4.0, 0.0], [-15.0, 0.0, 0.0], still);
        let below = seascape(sea, [0.0, -3.0, 0.0], [10.0, 0.0, 0.0], still);
        let first = draw(&mut r, &above);
        let under = draw(&mut r, &below);
        assert_ne!(under, first);
        assert_eq!(draw(&mut r, &above), first, "byte for byte as before going under");
        // A fresh renderer draws it the same too.
        let mut fresh = renderer().unwrap();
        assert_eq!(draw(&mut fresh, &above), first);
    }

    #[test]
    fn a_moving_floater_leaves_more_foam_behind_it_than_ahead() {
        // Seen from straight above, a crate heading along +x (right on
        // screen) on a sea with no foam of its own.
        let sea = Ocean3D { ticks: 600, foam_amount: 0, ..Ocean3D::default() };
        let Some(mut r) = renderer() else { return };
        let mut look = |velocity: [f32; 3]| {
            let at = Some(([0.0, 0.0, 0.0], velocity));
            draw(&mut r, &seascape(sea.clone(), [0.0, 25.0, 0.0], [-90.0, 0.0, 0.0], at))
        };
        let (moving, still) = (look([5.0, 0.0, 0.0]), look([0.0; 3]));
        let (w, h) = (reign::render::VIEW_WIDTH as usize, reign::render::VIEW_HEIGHT as usize);
        // Pixels that are white in `frame`, and weren't with the crate
        // still, left of the crate (behind it) and right (ahead).
        let foam = |x0: usize, x1: usize| {
            let white = |f: &[u8], i: usize| f[i..i + 3].iter().all(|&c| c > 170);
            (0..h)
                .flat_map(|y| (x0..x1).map(move |x| (y * w + x) * 4))
                .filter(|&i| white(&moving, i) && !white(&still, i))
                .count()
        };
        let (behind, ahead) = (foam(0, w / 2 - 20), foam(w / 2 + 20, w));
        assert!(behind > 200 && behind > ahead * 4, "{behind} behind, {ahead} ahead");
    }

    /// A sea with a crate on it at `x`, moving at `vx`.
    fn wake_scene(x: f32, vx: f32) -> (Scene, ObjectId) {
        let (mut scene, body) = sea(
            Ocean3D { amplitude: Fx::ZERO, ..Ocean3D::default() },
            Some(Buoyancy3D::default()),
            0.0,
        );
        if let Some(t) = scene.get_mut::<Transform3D>(body) {
            t.position.x = fx(x);
        }
        if let Some(b) = scene.get_mut::<Rigidbody3D>(body) {
            b.velocity = FxVec3::new(fx(vx), Fx::ZERO, Fx::ZERO);
        }
        (scene, body)
    }

    #[test]
    fn wakes_record_where_things_went_fade_and_stay_bounded() {
        let life = reign::render::WAKE_SECONDS;
        let mut wakes = Wakes::default();
        // Still: no wake.
        let (scene, _) = wake_scene(0.0, 0.0);
        wakes.update(&scene, 1.0);
        assert!(wakes.trails().is_empty());
        // Seen moving for the first time: filled in back along its way.
        let mut wakes = Wakes::default();
        let (scene, _) = wake_scene(0.0, 4.0);
        wakes.update(&scene, 2.0);
        let t = &wakes.trails()[0];
        assert_eq!(t.points[0].position, [0.0, 0.0]);
        assert_eq!(t.points[0].age, 0.0);
        let last = t.points.last().unwrap();
        assert!((last.position[0] + 8.0).abs() < 1e-3 && (last.age - 2.0).abs() < 1e-3, "{last:?}");
        // Sailing on at 4 a second for 20 seconds, a frame every 60th.
        let mut x = 0.0;
        for frame in 1..=1200 {
            x += 4.0 / 60.0;
            let (scene, _) = wake_scene(x, 4.0);
            wakes.update(&scene, 2.0 + frame as f32 / 60.0);
            let t = &wakes.trails()[0];
            assert!(t.points.len() <= MAX_WAKE_POINTS);
            assert!((t.points[0].position[0] - x).abs() < 0.01, "the newest follows it");
            // Newest first, older and further back.
            assert!(t.points.windows(2).all(|p| p[0].age <= p[1].age));
        }
        let t = &wakes.trails()[0];
        let oldest = t.points.last().unwrap();
        // Kept to just past how long a wake lasts, and no further.
        assert!(oldest.age >= life && oldest.age < life + 1.0, "{}", oldest.age);
        assert!(t.points.len() >= 8, "a point every so far: {}", t.points.len());
        // Stopped: its wake fades away, then goes.
        let now = 22.0;
        let (scene, _) = wake_scene(x, 0.0);
        wakes.update(&scene, now + 1.0);
        assert!(!wakes.trails().is_empty());
        wakes.update(&scene, now + life + 1.0);
        assert!(wakes.trails().is_empty(), "faded out");
        // The clock going back (the scene started again) forgets them.
        let (scene, _) = wake_scene(0.0, 4.0);
        wakes.update(&scene, 30.0);
        assert!(!wakes.trails().is_empty());
        wakes.update(&scene, 1.0);
        assert!(wakes.trails()[0].points.iter().all(|p| p.age <= 1.0 + 1e-3));
        // Gone from the scene: so is its wake.
        let mut empty = scene.clone();
        let ids: Vec<ObjectId> = empty.iter::<Rigidbody3D>().map(|(id, _)| id).collect();
        for id in ids {
            empty.despawn(id);
        }
        wakes.update(&empty, 1.5);
        assert!(wakes.trails().is_empty());
        // However many things move, only so many leave wakes.
        let mut fleet = wake_scene(0.0, 4.0).0;
        for i in 0..40 {
            let b = fleet.spawn("Crate");
            fleet.insert(b, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::ZERO, fx(i as f32 * 3.0))));
            let mut body = Rigidbody3D::default();
            body.velocity = FxVec3::new(fx(3.0), Fx::ZERO, Fx::ZERO);
            fleet.insert(b, body);
            fleet.insert(b, BoxCollider3D::default());
            fleet.insert(b, Buoyancy3D::default());
        }
        let mut wakes = Wakes::default();
        wakes.update(&fleet, 3.0);
        assert_eq!(wakes.trails().len(), MAX_WAKES);
    }

    /// Pixels of the bottom half (all sea) as [r, g, b].
    fn sea_pixels(frame: &[u8]) -> Vec<[i32; 3]> {
        let (w, h) = (reign::render::VIEW_WIDTH as usize, reign::render::VIEW_HEIGHT as usize);
        (h / 2..h)
            .flat_map(|y| (0..w).map(move |x| (y * w + x) * 4))
            .map(|i| [frame[i] as i32, frame[i + 1] as i32, frame[i + 2] as i32])
            .collect()
    }

    #[test]
    fn the_ocean_draws_blue_green_water_however_meshes_are_drawn() {
        use crate::scene3d::Camera3D;
        let cameras = [
            Camera3D::default(),
            Camera3D { antialiasing: false, ..Camera3D::default() },
            Camera3D { pixelated: true, ..Camera3D::default() },
        ];
        for camera in cameras {
            let Some(dry) = view(None, true, camera.clone()) else { return };
            let wet = view(Some(Ocean3D::default()), true, camera.clone()).expect("drew once");
            let sea = sea_pixels(&wet);
            let changed = sea_pixels(&dry).iter().zip(&sea).filter(|(a, b)| a != b).count();
            assert!(changed * 10 > sea.len() * 9, "the sea covers the ground: {changed}");
            let blue = sea.iter().filter(|p| p[2] > p[0] + 10 && p[1] > p[0]).count();
            assert!(blue * 2 > sea.len(), "mostly blue-green: {blue} of {}", sea.len());
        }
    }

    #[test]
    fn a_low_sun_ahead_glints_and_glows_through_the_waves() {
        use crate::scene3d::Camera3D;
        let camera = Camera3D { antialiasing: false, ..Camera3D::default() };
        let sea = Ocean3D { foam_amount: 0, ..Ocean3D::default() };
        let Some(ahead) = view(Some(sea.clone()), true, camera.clone()) else { return };
        let behind = view(Some(sea.clone()), false, camera.clone()).unwrap();
        let bright = |f: &[u8]| sea_pixels(f).iter().filter(|p| p.iter().all(|&c| c > 225)).count();
        assert!(
            bright(&ahead) > 20 && bright(&ahead) > bright(&behind) * 4,
            "the sun's glint: {} pixels ahead, {} behind",
            bright(&ahead),
            bright(&behind)
        );
        // Light through the waves: turquoise, far more with the sun behind
        // them (the sky lights crests a little either way).
        let dark = Ocean3D { scatter: 0, ..sea };
        let green =
            |f: &[u8]| sea_pixels(f).iter().map(|p| (p[1] - p[0]).max(0) as i64).sum::<i64>();
        let glow = green(&ahead) - green(&view(Some(dark.clone()), true, camera.clone()).unwrap());
        let away = green(&behind) - green(&view(Some(dark), false, camera).unwrap());
        assert!(glow > 0 && glow > away * 2, "scattering adds {glow} ahead, {away} behind");
    }

    #[test]
    fn frames_without_an_ocean_are_untouched_by_one() {
        use crate::scene3d::Camera3D;
        let Some(before) = view(None, true, Camera3D::default()) else { return };
        assert_eq!(view(None, true, Camera3D::default()).unwrap(), before, "the same frame twice");
        // One renderer: a frame without, one with, then one without again.
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Color, Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        let mut r =
            pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)).unwrap();
        let mut scene = Scene::new();
        let eye = scene.spawn("Camera");
        scene.insert(eye, Transform3D::at(FxVec3::new(Fx::ZERO, Fx::from_px(2), Fx::from_px(6))));
        scene.insert(eye, Camera3D::default());
        let cube = scene.spawn("Cube");
        scene.insert(cube, Transform3D::default());
        scene.insert(cube, crate::scene3d::MeshRenderer::default());
        let dir = std::env::temp_dir().join(format!("reign-ocean-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
        let mut draw = |scene: &Scene| {
            let mut sprites = crate::view::Sprites::default();
            sprites.wind_time = Some(1.0);
            sprites.draw_game(&mut r, scene, Some(&db), Color::BLACK);
            r.read_offscreen().unwrap()
        };
        let plain = draw(&scene);
        let mut wet = scene.clone();
        let water = wet.spawn("Ocean");
        wet.insert(water, Transform3D::default());
        wet.insert(water, Ocean3D::default());
        assert_ne!(draw(&wet), plain);
        assert_eq!(draw(&scene), plain, "byte for byte as before the ocean");
    }
}
