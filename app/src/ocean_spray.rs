//! Spray and finer foam on an [`crate::Ocean3D`]: presentation only. None
//! of it is game state or feeds the simulation; it's kept by the view a
//! frame at a time, on the ocean's clock, like wakes.
//!
//! - **Wind-blown spray**: round the camera, points on the water are
//!   tried each frame (more of them near it); where a crest is about to
//!   break (the waves bunch the water up most, as the shader's crest foam
//!   reads it, [`reign::render::ocean_crest`]) small white drops are torn
//!   off and blown downwind, rising, falling and fading. More, and
//!   further, in a stronger wind (the scene's Directional
//!   [`crate::WindZone`]s).
//! - **Impact spray**: where a crest reaches a shore (the water over
//!   [`crate::Terrain3D`] is shallow) or a rock (a collider with no
//!   rigidbody standing in the water), a burst of spray is thrown up and a
//!   patch of foam is left on the water, drifting and fading.
//! - **Detailed foam** ([`reign::render::OceanDetail`]): multi-scale foam
//!   that lingers behind breaking crests and drifts as streaks, with fine
//!   bubbles near the camera, drawn by the ocean's shader.
//!
//! Without an [`OceanSpray`] it's all on with a wind and all off without
//! one, so a calm sea draws exactly as it did. An [`OceanSpray`] anywhere
//! in the scene sets how much there is (and turns shore spray and finer
//! foam on with no wind). Drops and patches are bounded
//! ([`MAX_DROPS`], [`MAX_PATCHES`]); the first frame fills them in as if
//! the sea had been running a moment, so a single screenshot shows spray.

use reign::core::Fx;
use reign::render::{Camera3D, OceanWave, Vec3};
use reign::scene::{Component, Scene};
use serde::{Deserialize, Serialize};

/// The most drops of spray in the air at once.
pub const MAX_DROPS: usize = 900;
/// The most patches of foam left by impacts at once.
pub const MAX_PATCHES: usize = 48;
/// A wind zone's `main` of 1, in units a second.
pub const WIND_SPEED: f32 = 4.0;
/// How long the first frame fills in, in seconds.
const WARM_UP: f32 = 1.5;
/// Points tried for breaking crests each step, and for impacts.
const CREST_SAMPLES: usize = 40;
const SHORE_SAMPLES: usize = 64;
const GRAVITY: f32 = 9.81;

/// How much spray an ocean throws (presentation only; see the module
/// docs). Without one, spray and finer foam come with a wind.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct OceanSpray {
    /// Spray torn off breaking crests by the wind, in percent.
    #[reflect(range(0, 400))]
    pub wind_spray: u16,
    /// Spray where waves hit shores and rocks, in percent.
    #[reflect(range(0, 400))]
    pub shore_spray: u16,
    /// Foam that lingers behind crests in streaks, with bubbles near the
    /// camera.
    pub detailed_foam: bool,
    /// How far from the camera spray is thrown, in units.
    #[reflect(range(5, 200))]
    pub reach: Fx,
}

impl Default for OceanSpray {
    fn default() -> Self {
        OceanSpray {
            wind_spray: 100,
            shore_spray: 100,
            detailed_foam: true,
            reach: Fx::from_px(45),
        }
    }
}

/// What a frame's spray is made with, from the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// 1 is [`OceanSpray`]'s 100%.
    pub wind_spray: f32,
    pub shore_spray: f32,
    pub detailed_foam: bool,
    pub reach: f32,
}

impl Settings {
    /// The scene's [`OceanSpray`], or the defaults in a wind and nothing
    /// without one. `wind` is [`steady_wind`]'s.
    pub fn of(scene: &Scene, wind: Vec3) -> Settings {
        let windy = wind.length() > 0.05;
        let (s, set) = match scene.iter::<OceanSpray>().next() {
            Some((_, s)) => (s.clone(), true),
            None => (OceanSpray::default(), false),
        };
        let on = set || windy;
        Settings {
            wind_spray: if on { f32::from(s.wind_spray) / 100.0 } else { 0.0 },
            shore_spray: if on { f32::from(s.shore_spray) / 100.0 } else { 0.0 },
            detailed_foam: on && s.detailed_foam,
            reach: s.reach.to_f32().clamp(5.0, 200.0),
        }
    }

    pub fn any(&self) -> bool {
        self.wind_spray > 0.0 || self.shore_spray > 0.0
    }
}

/// The scene's steady wind: its Directional zones' ways times their
/// strength, in units a second.
pub fn steady_wind(scene: &Scene) -> Vec3 {
    crate::wind::sources(scene)
        .iter()
        .filter(|z| !z.spherical)
        .fold(Vec3::ZERO, |sum, z| sum + z.direction.normalize() * (z.main * WIND_SPEED))
}

/// A rock standing in the water: a circle across it, from its bottom to
/// its top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rock {
    pub centre: [f32; 2],
    pub radius: f32,
    pub bottom: f32,
    pub top: f32,
}

/// Colliders with no rigidbody that stand in the water at `sea`: what
/// waves break on.
pub fn rocks(scene: &Scene, sea: f32) -> Vec<Rock> {
    use crate::physics3d::{BoxCollider3D, Rigidbody3D, SphereCollider3D};
    let mut out = Vec::new();
    let mut add = |id, offset: [f32; 3], half: [f32; 3]| {
        if scene.get::<Rigidbody3D>(id).is_some() {
            return;
        }
        let m = crate::scene3d::world_matrix(scene, id);
        let c = m.transform_point(Vec3::new(offset[0], offset[1], offset[2]));
        let scale = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| m.transform_vector(a).length());
        let (hx, hy, hz) = (half[0] * scale[0], half[1] * scale[1], half[2] * scale[2]);
        let (bottom, top) = (c.y - hy, c.y + hy);
        // Big slabs (a floor) aren't rocks.
        if bottom < sea && top > sea - 0.5 && hx.max(hz) < 25.0 {
            out.push(Rock { centre: [c.x, c.z], radius: hx.max(hz), bottom, top });
        }
    };
    for (id, b) in scene.iter::<BoxCollider3D>() {
        let [x, y, z] = b.size.to_f32().map(|v| v.abs() * 0.5);
        add(id, b.offset.to_f32(), [x, y, z]);
    }
    for (id, s) in scene.iter::<SphereCollider3D>() {
        let r = s.radius.to_f32().abs();
        add(id, s.offset.to_f32(), [r, r, r]);
    }
    out
}

/// One drop of spray in the air.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drop {
    pub position: Vec3,
    pub velocity: Vec3,
    pub age: f32,
    pub life: f32,
    pub size: f32,
    /// Where it left the water: it's gone once it falls back below.
    floor: f32,
}

impl Drop {
    /// How opaque it is now, 0..1: in quickly, out slowly.
    pub fn alpha(&self) -> f32 {
        let t = (self.age / self.life).clamp(0.0, 1.0);
        (t / 0.1).min(1.0) * (1.0 - t)
    }

    /// How big it is now: it spreads as it goes.
    pub fn width(&self) -> f32 {
        self.size * (1.0 + 2.2 * (self.age / self.life).clamp(0.0, 1.0))
    }
}

/// A patch of foam an impact left on the water.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    /// World x and z.
    pub position: [f32; 2],
    pub age: f32,
    pub life: f32,
    pub size: f32,
    /// Which way it drifts, units a second.
    pub drift: [f32; 2],
    /// How it's turned, in radians.
    pub turn: f32,
}

impl Patch {
    pub fn alpha(&self) -> f32 {
        let t = (self.age / self.life).clamp(0.0, 1.0);
        (t / 0.05).min(1.0) * (1.0 - t) * (1.0 - t)
    }

    pub fn width(&self) -> f32 {
        self.size * (1.0 + 0.6 * (self.age / self.life).clamp(0.0, 1.0))
    }
}

/// A frame's sea, as spray sees it.
pub struct Sea<'a> {
    pub waves: &'a [OceanWave],
    pub sea_level: f32,
    pub bounds: Option<[f32; 4]>,
    /// How much foam gathers on crests, 0..1 (the ocean's `foam`).
    pub foam: f32,
    /// The steady wind, units a second.
    pub wind: Vec3,
    pub settings: Settings,
    /// Where spray is thrown round, and the way the camera looks.
    pub eye: Vec3,
    pub forward: Vec3,
    /// The ground's height at world (x, z), if there's any.
    pub ground: &'a dyn Fn(f32, f32) -> Option<f32>,
    pub rocks: &'a [Rock],
}

impl Sea<'_> {
    fn inside(&self, x: f32, z: f32) -> bool {
        self.bounds.is_none_or(|[x0, z0, x1, z1]| x >= x0 && x <= x1 && z >= z0 && z <= z1)
    }

    /// All the waves' height together: how high a crest can get.
    fn height(&self) -> f32 {
        self.waves.iter().map(|w| w.amplitude.abs()).sum::<f32>().max(1e-3)
    }

    /// The longest wave's way and speed (deep water's), for spray thrown
    /// along with it.
    fn swell(&self) -> Vec3 {
        self.waves
            .iter()
            .max_by(|a, b| (a.amplitude * a.wavelength).total_cmp(&(b.amplitude * b.wavelength)))
            .map_or(Vec3::ZERO, |w| {
                let c = (GRAVITY * w.wavelength / std::f32::consts::TAU).sqrt();
                Vec3::new(w.direction[0], 0.0, w.direction[1]) * c
            })
    }
}

/// The spray over one ocean, kept between frames by the view.
#[derive(Clone, Debug, Default)]
pub struct Spray {
    pub drops: Vec<Drop>,
    pub patches: Vec<Patch>,
    rng: u64,
    /// The ocean's clock at the last update.
    last: Option<f32>,
    /// Seconds until shore spray may burst again.
    cooldown: f32,
}

impl Spray {
    /// Brings the spray up to `seconds` on the ocean's clock: the first
    /// time (or after a jump) it fills in [`WARM_UP`] seconds at once;
    /// paused, it stays as it is.
    pub fn update(&mut self, sea: &Sea, seconds: f32) {
        if !sea.settings.any() {
            self.drops.clear();
            self.patches.clear();
            self.last = Some(seconds);
            return;
        }
        let dt = match self.last {
            Some(last) if (seconds - last).abs() <= 1.0 => (seconds - last).max(0.0),
            _ => {
                self.rng = 0x9E37_79B9_7F4A_7C15 ^ (seconds.to_bits() as u64);
                self.drops.clear();
                self.patches.clear();
                WARM_UP
            }
        };
        self.last = Some(seconds);
        let mut left = dt;
        while left > 1e-5 {
            let step = left.min(1.0 / 30.0);
            self.step(sea, step);
            left -= step;
        }
    }

    fn random(&mut self) -> f32 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let v = self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D);
        (v >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.random()
    }

    /// A point on the water in front of the eye (in a wedge a little
    /// wider than the view), more of them near it.
    fn sample(&mut self, sea: &Sea) -> (f32, f32) {
        let u = self.random();
        self.sample_at(sea, 0.06 + 0.94 * u * u)
    }

    /// The same, evenly over the wedge's area (shores far off count as
    /// much as near ones).
    fn sample_even(&mut self, sea: &Sea) -> (f32, f32) {
        let u = self.random();
        self.sample_at(sea, 0.06 + 0.94 * u.sqrt())
    }

    /// A point `share` of the reach out, at a random angle in the wedge.
    fn sample_at(&mut self, sea: &Sea, share: f32) -> (f32, f32) {
        let r = sea.settings.reach * share;
        let heading = sea.forward.z.atan2(sea.forward.x);
        let a = heading + (self.random() - 0.5) * 2.0;
        (sea.eye.x + r * a.cos(), sea.eye.z + r * a.sin())
    }

    fn step(&mut self, sea: &Sea, dt: f32) {
        self.spawn_wind_spray(sea, dt);
        self.spawn_impacts(sea, dt);
        let wind = sea.wind;
        for d in &mut self.drops {
            d.age += dt;
            // Falling, and dragged along by the wind.
            d.velocity.y -= GRAVITY * dt;
            d.velocity = d.velocity + (wind - d.velocity) * (1.4 * dt).min(1.0);
            d.position = d.position + d.velocity * dt;
        }
        self.drops.retain(|d| d.age < d.life && !(d.velocity.y < 0.0 && d.position.y < d.floor));
        for p in &mut self.patches {
            p.age += dt;
            p.position[0] += p.drift[0] * dt;
            p.position[1] += p.drift[1] * dt;
        }
        self.patches.retain(|p| p.age < p.life);
        self.cooldown = (self.cooldown - dt).max(0.0);
    }

    /// Drops torn off crests about to break, more in a stronger wind.
    fn spawn_wind_spray(&mut self, sea: &Sea, dt: f32) {
        let wind = sea.wind.length();
        let strength = sea.settings.wind_spray * (wind / WIND_SPEED);
        if strength <= 0.01 || sea.waves.is_empty() {
            return;
        }
        let height = sea.height();
        let swell = sea.swell();
        let along = if wind > 1e-3 { sea.wind * (1.0 / wind) } else { Vec3::ZERO };
        // Where the shader's crest foam is fresh (its `churn` over its
        // edge, which a wind lowers), on crests squeezed enough to be
        // steep at all.
        let reach: f32 = sea
            .waves
            .iter()
            .map(|w| w.horizontal * std::f32::consts::TAU / w.wavelength.max(1e-3))
            .sum::<f32>()
            .max(1e-3);
        let edge = foam_edge(sea.foam, wind);
        // Drops a second from one breaking point.
        let rate = 160.0 * strength.min(3.0);
        for _ in 0..CREST_SAMPLES {
            if self.drops.len() >= MAX_DROPS {
                return;
            }
            let (x, z) = self.sample(sea);
            if !sea.inside(x, z) {
                continue;
            }
            let (offset, jacobian) = reign::render::ocean_crest(sea.waves, x, z);
            let raised = offset.y / height;
            let squeezed = 1.0 - jacobian;
            let crest = (raised * 0.5 + 0.5).clamp(0.0, 1.0);
            let churn = (squeezed / reach).min(1.0) * 0.9 + crest * 0.45;
            let breaking = smoothstep(edge, edge + 0.25, churn) * smoothstep(0.1, 0.25, squeezed);
            if breaking <= 0.0 {
                continue;
            }
            let at = Vec3::new(x + offset.x, sea.sea_level + offset.y, z + offset.z);
            let mut count = rate * breaking * dt;
            while count > 0.0 && self.drops.len() < MAX_DROPS {
                if count < 1.0 && self.random() > count {
                    break;
                }
                count -= 1.0;
                let side = Vec3::new(self.range(-1.0, 1.0), 0.0, self.range(-1.0, 1.0));
                let up = self.range(0.8, 2.6) * (0.6 + 0.4 * strength.min(2.5));
                let velocity = along * (wind * self.range(0.35, 0.8))
                    + swell * 0.25
                    + side * 0.7
                    + Vec3::Y * up;
                let jitter = Vec3::new(self.range(-0.4, 0.4), 0.0, self.range(-0.4, 0.4));
                let drop = Drop {
                    position: at + jitter + Vec3::Y * 0.05,
                    velocity,
                    age: 0.0,
                    life: self.range(0.7, 1.5),
                    size: self.range(0.12, 0.38),
                    floor: at.y - 0.4,
                };
                self.drops.push(drop);
            }
        }
    }

    /// Bursts where crests reach a shore or a rock, and the foam they
    /// leave.
    fn spawn_impacts(&mut self, sea: &Sea, dt: f32) {
        let amount = sea.settings.shore_spray;
        if amount <= 0.0 || sea.waves.is_empty() {
            return;
        }
        let height = sea.height();
        let swell = sea.swell();
        let wind = sea.wind;
        let mut tries = 0;
        while tries < SHORE_SAMPLES && self.cooldown <= 0.0 {
            tries += 1;
            // Every other try on a rock's edge, if there are rocks.
            let (x, z, out) = if tries % 2 == 0 && !sea.rocks.is_empty() {
                let i = (self.random() * sea.rocks.len() as f32) as usize;
                let rock = sea.rocks[i.min(sea.rocks.len() - 1)];
                let a = self.random() * std::f32::consts::TAU;
                let (c, s) = (a.cos(), a.sin());
                let r = rock.radius + 0.1;
                let close = (rock.centre[0] - sea.eye.x).hypot(rock.centre[1] - sea.eye.z);
                if close > sea.settings.reach * 1.5 {
                    continue;
                }
                let water = sea.sea_level
                    + reign::render::ocean_height_at(
                        sea.waves,
                        rock.centre[0] + c * r,
                        rock.centre[1] + s * r,
                    );
                if water > rock.top + 0.3 || water < rock.bottom {
                    continue;
                }
                (rock.centre[0] + c * r, rock.centre[1] + s * r, Vec3::new(c, 0.0, s))
            } else {
                let (x, z) = self.sample_even(sea);
                let Some(ground) = (sea.ground)(x, z) else { continue };
                let water = sea.sea_level + reign::render::ocean_height_at(sea.waves, x, z);
                let depth = water - ground;
                if !(-0.05..=0.5 + height * 0.3).contains(&depth) {
                    continue;
                }
                (x, z, swell.normalize() * -1.0)
            };
            if !sea.inside(x, z) {
                continue;
            }
            let (offset, _) = reign::render::ocean_crest(sea.waves, x, z);
            let raised = offset.y / height;
            // A crest arriving.
            let chance = smoothstep(0.1, 0.5, raised) * amount * 12.0 * dt;
            if self.random() >= chance {
                continue;
            }
            let at =
                Vec3::new(x, sea.sea_level + reign::render::ocean_height_at(sea.waves, x, z), z);
            self.burst(at, out, wind, amount);
            self.cooldown = 0.08 / amount.max(0.25);
        }
    }

    fn burst(&mut self, at: Vec3, out: Vec3, wind: Vec3, amount: f32) {
        let count = (self.range(14.0, 26.0) * amount.clamp(0.5, 2.0)) as usize;
        for _ in 0..count {
            if self.drops.len() >= MAX_DROPS {
                break;
            }
            let side = Vec3::new(self.range(-1.0, 1.0), 0.0, self.range(-1.0, 1.0));
            let velocity = Vec3::Y * self.range(3.0, 7.5)
                + out * self.range(0.3, 1.8)
                + side * 1.2
                + wind * 0.25;
            let drop = Drop {
                position: at + side * 0.3,
                velocity,
                age: 0.0,
                life: self.range(0.9, 1.8),
                size: self.range(0.25, 0.6),
                floor: at.y - 0.5,
            };
            self.drops.push(drop);
        }
        if self.patches.len() >= MAX_PATCHES {
            self.patches.remove(0);
        }
        let patch = Patch {
            position: [at.x, at.z],
            age: 0.0,
            life: self.range(3.0, 6.0),
            size: self.range(1.6, 3.2),
            drift: [out.x * 0.25 + wind.x * 0.04, out.z * 0.25 + wind.z * 0.04],
            turn: self.random() * std::f32::consts::TAU,
        };
        self.patches.push(patch);
    }
}

/// Where the ocean shader's crest foam starts, for foam `amount` (0..1)
/// in a wind of `wind` units a second: the `OCEAN` shader's `edge`, which
/// a wind lowers with detailed foam on.
pub fn foam_edge(amount: f32, wind: f32) -> f32 {
    0.9 - amount.clamp(0.0, 1.0) * 0.8 - 0.08 * (wind / 8.0).clamp(0.0, 3.0)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A lacy patch of foam, white, fading out to its edges: what impacts
/// leave on the water.
pub fn patch_image() -> (Vec<u8>, u32) {
    const SIDE: u32 = 64;
    let hash = |x: i32, y: i32| {
        let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841);
        h ^= h >> 13;
        h = h.wrapping_mul(0x85eb_ca6b);
        h ^= h >> 16;
        (h & 0xffff) as f32 / 65535.0
    };
    let noise = |x: f32, y: f32| {
        let (ix, iy) = (x.floor() as i32, y.floor() as i32);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let (ux, uy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
        let a = hash(ix, iy) + (hash(ix + 1, iy) - hash(ix, iy)) * ux;
        let b = hash(ix, iy + 1) + (hash(ix + 1, iy + 1) - hash(ix, iy + 1)) * ux;
        a + (b - a) * uy
    };
    let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for y in 0..SIDE {
        for x in 0..SIDE {
            let d = |v: u32| (v as f32 + 0.5) / SIDE as f32 * 2.0 - 1.0;
            let r = (d(x) * d(x) + d(y) * d(y)).sqrt();
            let (u, v) = (x as f32 / 6.0, y as f32 / 6.0);
            let lace = noise(u, v) * 0.6 + noise(u * 2.3 + 7.0, v * 2.3 + 3.0) * 0.4;
            let edge = (1.0 - r).clamp(0.0, 1.0);
            let a = (smoothstep(0.35, 0.7, lace + edge * 0.35) * edge.sqrt()).clamp(0.0, 1.0);
            rgba.extend([255, 255, 255, (a * 230.0) as u8]);
        }
    }
    (rgba, SIDE)
}

/// Where drops and patches are drawn, as billboards and flat quads: their
/// world matrices and opacity, nearest the camera last.
pub fn quads(spray: &Spray, camera: &Camera3D, sea: &Sea) -> Vec<(reign::render::Mat4, f32)> {
    use reign::render::Mat4;
    let mut out: Vec<(f32, Mat4, f32)> = Vec::new();
    for p in &spray.patches {
        let [x, z] = p.position;
        let y = sea.sea_level + reign::render::ocean_height_at(sea.waves, x, z) + 0.04;
        let w = p.width();
        let model = Mat4::translation(Vec3::new(x, y, z))
            * Mat4::rotation_y(p.turn)
            * Mat4::rotation_x(-std::f32::consts::FRAC_PI_2)
            * Mat4::scale(Vec3::new(w, w, 1.0));
        let far = (Vec3::new(x, y, z) - camera.eye).length();
        out.push((far + 1e4, model, p.alpha() * 0.85));
    }
    for d in &spray.drops {
        let model = crate::particles3d::billboard(camera, d.position, d.width());
        out.push(((d.position - camera.eye).length(), model, d.alpha() * 0.75));
    }
    // Patches first (they lie on the water), then drops far to near.
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().map(|(_, m, a)| (m, a)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waves(steep: f32) -> Vec<OceanWave> {
        // A swell and a chop across it, steep enough to break at `steep`.
        [(0.0f32, 30.0f32, 1.0f32), (0.6, 13.0, 0.4), (-0.5, 7.0, 0.2)]
            .iter()
            .map(|&(turn, wavelength, share)| {
                let k = std::f32::consts::TAU / wavelength;
                let amplitude = 1.2 * share;
                OceanWave {
                    direction: [turn.cos(), turn.sin()],
                    wavelength,
                    amplitude,
                    horizontal: steep * share / k,
                    phase: 0.3,
                }
            })
            .collect()
    }

    fn sea<'a>(
        waves: &'a [OceanWave],
        wind: Vec3,
        ground: &'a dyn Fn(f32, f32) -> Option<f32>,
    ) -> Sea<'a> {
        Sea {
            waves,
            sea_level: 0.0,
            bounds: None,
            foam: 0.45,
            wind,
            settings: Settings {
                wind_spray: 1.0,
                shore_spray: 1.0,
                detailed_foam: true,
                reach: 45.0,
            },
            eye: Vec3::new(0.0, 4.0, 10.0),
            forward: Vec3::new(0.0, -0.2, -1.0).normalize(),
            ground,
            rocks: &[],
        }
    }

    #[test]
    fn spray_flies_downwind_off_steep_crests_and_not_off_a_calm_sea() {
        let none = |_: f32, _: f32| None;
        let wind = Vec3::new(3.0 * WIND_SPEED, 0.0, 0.0);
        let rough = waves(0.9);
        let mut spray = Spray::default();
        spray.update(&sea(&rough, wind, &none), 5.0);
        let n = spray.drops.len();
        assert!(n > 40, "a windy, breaking sea throws spray: {n}");
        assert!(n <= MAX_DROPS);
        // Blown the wind's way: on average they've moved along +x.
        let vx: f32 = spray.drops.iter().map(|d| d.velocity.x).sum::<f32>() / n as f32;
        assert!(vx > 2.0, "downwind: {vx}");
        // Off crests: each left the water high up a wave.
        let mean_floor: f32 = spray.drops.iter().map(|d| d.floor + 0.4).sum::<f32>() / n as f32;
        assert!(mean_floor > 0.2, "from crests, not troughs: {mean_floor}");
        // Keeps going, bounded, over many frames.
        for i in 1..200 {
            spray.update(&sea(&rough, wind, &none), 5.0 + i as f32 / 60.0);
            assert!(spray.drops.len() <= MAX_DROPS && spray.patches.len() <= MAX_PATCHES);
        }
        // A calm sea in the same wind: rounded swells never break.
        let mut calm = Spray::default();
        calm.update(&sea(&waves(0.06), wind, &none), 5.0);
        assert!(calm.drops.is_empty(), "no spray off rounded swells: {}", calm.drops.len());
        // And no wind, no wind spray.
        let mut still = Spray::default();
        let mut s = sea(&rough, Vec3::ZERO, &none);
        s.settings.shore_spray = 0.0;
        still.update(&s, 5.0);
        assert!(still.drops.is_empty());
        // Stronger wind, more spray.
        let choppy = waves(0.35);
        let less = |w: Vec3| {
            let mut s = sea(&choppy, w, &none);
            s.settings.wind_spray = 0.1;
            s
        };
        let mut gale = Spray::default();
        gale.update(&less(wind), 5.0);
        let mut breeze = Spray::default();
        breeze.update(&less(wind * 0.25), 5.0);
        assert!(
            gale.drops.len() > breeze.drops.len() * 2,
            "{} vs {}",
            gale.drops.len(),
            breeze.drops.len()
        );
    }

    #[test]
    fn waves_reaching_a_shore_throw_spray_up_and_leave_foam() {
        // A beach: the ground rises out of the sea towards -z.
        let beach = |_: f32, z: f32| Some(-1.5 + (-z) * 0.25);
        let open = |_: f32, _: f32| None;
        let w = waves(0.4);
        let mut shore = Spray::default();
        let mut s = sea(&w, Vec3::ZERO, &beach);
        s.settings.wind_spray = 0.0;
        for i in 0..120 {
            shore.update(&s, 2.0 + i as f32 / 30.0);
        }
        assert!(!shore.patches.is_empty(), "foam left on the shore");
        let thrown = shore.drops.iter().map(|d| d.position.y - d.floor).fold(0.0, f32::max);
        assert!(thrown > 0.8, "spray thrown up: {thrown}");
        let mut sea_only = Spray::default();
        let mut s = sea(&w, Vec3::ZERO, &open);
        s.settings.wind_spray = 0.0;
        for i in 0..120 {
            sea_only.update(&s, 2.0 + i as f32 / 30.0);
        }
        assert!(sea_only.drops.is_empty() && sea_only.patches.is_empty(), "nothing to hit");
        // A rock in open water.
        let rock = [Rock { centre: [0.0, 0.0], radius: 1.5, bottom: -3.0, top: 1.0 }];
        let mut rocky = Spray::default();
        let mut s = sea(&w, Vec3::ZERO, &open);
        s.settings.wind_spray = 0.0;
        s.rocks = &rock;
        for i in 0..120 {
            rocky.update(&s, 2.0 + i as f32 / 30.0);
        }
        assert!(!rocky.patches.is_empty(), "waves break on the rock");
    }

    #[test]
    fn without_wind_or_settings_there_is_none() {
        let scene = Scene::new();
        let s = Settings::of(&scene, Vec3::ZERO);
        assert!(!s.any() && !s.detailed_foam, "a calm scene draws as it did");
        let windy = Settings::of(&scene, Vec3::new(4.0, 0.0, 0.0));
        assert!(windy.any() && windy.detailed_foam);
    }
}
