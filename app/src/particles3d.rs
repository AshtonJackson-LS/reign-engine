//! Particle effects in 3D: the same `*.particles.ron` effects as 2D (the
//! Particles tab makes them), played at a [`ParticleSystem3D`]'s object
//! and drawn as camera-facing quads through the mesh pass, instanced.
//!
//! Like the 2D ones, this is drawing, not simulation: the scene holds what
//! scripts set (`plays`, `emitting`), and the particles live here, stepping
//! in real time. An effect's pixels become units through the component's
//! `pixels_per_unit`; its "up" (an angle of -90) is the object's own up.
//! These 2D-only parts of an effect aren't used in 3D yet: collision,
//! sub-emitters, lights, streaks and sprite sheets. [`crate::WindZone`]s
//! push the particles, as far as `wind_influence` lets them.

use std::collections::HashMap;
use std::sync::Arc;

use reign::assets::particles::{BlendMode, RenderMode, ShapeKind};
use reign::assets::{Handle, ParticleEffect, Texture};
use reign::render::{Camera3D, Mat4, Vec3, Wind};
use reign::scene::{Component, ObjectId, Scene};
use serde::{Deserialize, Serialize};

/// Plays a particle effect (`*.particles.ron`) in 3D at the object's
/// `Transform3D`. Scripts start it again with `ctx.play_particles(me)` and
/// stop it with `ctx.stop_particles(me)`, as for the 2D `ParticleSystem`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct ParticleSystem3D {
    pub effect: Handle<ParticleEffect>,
    pub play_on_start: bool,
    /// Untick to stop emitting; the particles already out finish their
    /// lives.
    pub emitting: bool,
    /// How many of the effect's pixels make one unit (Unity's Pixels Per
    /// Unit): its speeds, sizes and shapes are in pixels.
    #[reflect(range(1, 1000))]
    pub pixels_per_unit: u16,
    /// An image for each particle; empty draws the effect's own look (a
    /// square or a soft glow).
    pub texture: Handle<Texture>,
    /// How hard [`crate::WindZone`]s push its particles, in percent: 0
    /// ignores the wind.
    #[reflect(range(0, 1000))]
    pub wind_influence: u16,
    /// How many times scripts have started it. State, not a setting.
    #[serde(skip)]
    #[reflect(read_only)]
    pub plays: u32,
}

impl Default for ParticleSystem3D {
    fn default() -> Self {
        ParticleSystem3D {
            effect: Handle::NONE,
            play_on_start: true,
            emitting: true,
            pixels_per_unit: 32,
            texture: Handle::NONE,
            wind_influence: 100,
            plays: 0,
        }
    }
}

/// One particle, in the world (or, for a `Local` effect, the emitter's
/// space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    pub position: Vec3,
    pub velocity: Vec3,
    pub age: f32,
    pub life: f32,
    pub size: f32,
    pub color: [f32; 4],
}

/// A playing effect.
#[derive(Clone, Debug)]
pub struct Emitter {
    pub effect: Arc<ParticleEffect>,
    pub particles: Vec<Particle>,
    /// Seconds since it started (counting the start delay).
    time: f32,
    /// Particles owed by the emission rate, carried between steps.
    owed: f32,
    /// Bursts fired this cycle, by burst and repeat.
    fired: Vec<u32>,
    cycle: u32,
    pub emitting: bool,
    rng: u64,
}

impl Emitter {
    pub fn new(effect: Arc<ParticleEffect>, seed: u64) -> Self {
        let bursts = effect.emission.bursts.len();
        Emitter {
            effect,
            particles: Vec::new(),
            time: 0.0,
            owed: 0.0,
            fired: vec![0; bursts],
            cycle: 0,
            emitting: true,
            rng: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn random(&mut self) -> f32 {
        self.rng = self.rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Done: not emitting and nothing left.
    pub fn finished(&self) -> bool {
        !self.emitting && self.particles.is_empty()
    }

    /// Moves `dt` seconds on with no wind zones.
    #[cfg(test)]
    pub fn step(&mut self, dt: f32, frame: &Mat4, per_unit: f32) {
        self.step_in_wind(dt, frame, per_unit, |_| Vec3::ZERO);
    }

    /// Moves `dt` seconds on: births, motion and deaths. `frame` is the
    /// emitter's world matrix; `per_unit` its pixels per unit; `wind` the
    /// push (units a second²) of the scene's wind at a point.
    pub fn step_in_wind(
        &mut self,
        dt: f32,
        frame: &Mat4,
        per_unit: f32,
        wind: impl Fn(Vec3) -> Vec3,
    ) {
        let e = Arc::clone(&self.effect);
        let px = 1.0 / per_unit.max(1e-3);
        // Age, move and drop the old ones.
        let gravity = Vec3::new(0.0, -e.forces.gravity * px, 0.0);
        let wind_force = Vec3::new(e.forces.wind[0] * px, -e.forces.wind[1] * px, 0.0);
        let drag = (1.0 - e.forces.drag.clamp(0.0, 1.0) * dt).max(0.0);
        for p in &mut self.particles {
            p.age += dt;
            p.velocity = (p.velocity + (gravity + wind_force + wind(p.position)) * dt) * drag;
            let mut v = p.velocity;
            if e.velocity.enabled {
                let t = (p.age / p.life.max(1e-4)).min(1.0);
                let linear = Vec3::new(e.velocity.linear[0], -e.velocity.linear[1], 0.0) * px;
                v = v * e.velocity.speed.at(t) + linear;
            }
            p.position = p.position + v * dt;
        }
        self.particles.retain(|p| p.age < p.life);

        // Births, once the start delay is over.
        let before = self.time;
        self.time += dt;
        if !self.emitting || self.time < e.main.start_delay {
            return;
        }
        let duration = e.main.duration.max(1e-3);
        let mut t0 = (before - e.main.start_delay).max(0.0) - self.cycle as f32 * duration;
        let mut t1 = self.time - e.main.start_delay - self.cycle as f32 * duration;
        let mut births = 0u32;
        loop {
            if e.emission.enabled {
                self.owed += e.emission.rate.max(0.0) * (t1.min(duration) - t0).max(0.0);
                for (i, b) in e.emission.bursts.iter().enumerate() {
                    while self.fired[i] < b.cycles.max(1) {
                        let at = b.time + self.fired[i] as f32 * b.interval;
                        if at >= t1 || at >= duration {
                            break;
                        }
                        self.fired[i] += 1;
                        if self.random() <= b.probability {
                            let span = b.count.1.saturating_sub(b.count.0) + 1;
                            births += b.count.0 + (self.random() * span as f32) as u32 % span;
                        }
                    }
                }
            }
            if t1 < duration {
                break;
            }
            // The cycle ended inside this step.
            if !e.main.looping {
                self.emitting = false;
                break;
            }
            self.cycle += 1;
            self.fired.iter_mut().for_each(|f| *f = 0);
            t0 = 0.0;
            t1 -= duration;
        }
        births += self.owed as u32;
        self.owed = self.owed.fract();
        let room = e.main.max_particles.saturating_sub(self.particles.len() as u32);
        for _ in 0..births.min(room) {
            let p = self.born(&e, frame, px);
            self.particles.push(p);
        }
    }

    /// A new particle where the effect's shape puts it.
    fn born(&mut self, e: &ParticleEffect, frame: &Mat4, px: f32) -> Particle {
        let s = &e.shape;
        // The emitter's own axes and place in the world.
        let right = frame.transform_vector(Vec3::X).normalize();
        let up = frame.transform_vector(Vec3::Y).normalize();
        let ahead = frame.transform_vector(Vec3::Z).normalize();
        let origin = frame.transform_point(Vec3::ZERO);
        // The effect's angle turns in the emitter's x-y plane, -90 up.
        let a = s.angle.to_radians();
        let heading = (right * a.cos() - up * a.sin()).normalize();
        let half = (s.spread.clamp(0.0, 360.0) * 0.5).to_radians();
        let (side, lift) = basis(heading);
        // A random way within the spread: a cone round the heading.
        let cos = 1.0 - self.random() * (1.0 - half.cos());
        let sin = (1.0 - cos * cos).max(0.0).sqrt();
        let spin = self.random() * std::f32::consts::TAU;
        let mut direction = heading * cos + (side * spin.cos() + lift * spin.sin()) * sin;
        let offset = right * (s.offset[0] * px) - up * (s.offset[1] * px);
        let mut at = origin + offset;
        let radius = s.radius * px;
        match s.kind {
            ShapeKind::Point => {}
            ShapeKind::Cone => {
                // Across a round mouth square to the heading.
                let r = radius * 0.5 * self.random().sqrt();
                let turn = self.random() * std::f32::consts::TAU;
                at = at + (side * turn.cos() + lift * turn.sin()) * r;
            }
            ShapeKind::Circle => {
                // A ball: inside, or on its surface, heading outward.
                let out = self.unit();
                let r = if s.edge { radius } else { radius * self.random().cbrt() };
                at = at + out * r;
                direction = out;
            }
            ShapeKind::Box => {
                let [w, h] = [s.size[0] * px, s.size[1] * px];
                let (x, y, z) = (self.random() - 0.5, self.random() - 0.5, self.random() - 0.5);
                at = at + right * (x * w) + up * (y * h) + ahead * (z * w);
            }
            ShapeKind::Line => {
                at = at + right * ((self.random() - 0.5) * s.size[0] * px);
            }
        }
        if s.randomize > 0.0 {
            let r = self.unit();
            direction = (direction * (1.0 - s.randomize) + r * s.randomize).normalize();
        }
        let m = &e.main;
        let (from, to) = (m.color.0, m.color.1);
        let t = self.random();
        let color = std::array::from_fn(|i| {
            (f32::from(from[i]) + (f32::from(to[i]) - f32::from(from[i])) * t) / 255.0
        });
        Particle {
            position: at,
            velocity: direction * (m.speed.lerp(self.random()) * px),
            age: 0.0,
            life: m.lifetime.lerp(self.random()).max(1e-3),
            size: m.size.lerp(self.random()) * px,
            color,
        }
    }

    /// A random direction.
    fn unit(&mut self) -> Vec3 {
        let z = self.random() * 2.0 - 1.0;
        let turn = self.random() * std::f32::consts::TAU;
        let r = (1.0 - z * z).max(0.0).sqrt();
        Vec3::new(r * turn.cos(), r * turn.sin(), z)
    }

    /// Each particle's colour and size now, after the over-life modules.
    pub fn look(&self, p: &Particle) -> ([f32; 4], f32) {
        let t = (p.age / p.life).clamp(0.0, 1.0);
        let e = &self.effect;
        let mut c = p.color;
        if e.color.enabled {
            let g = e.color.gradient.at(t);
            c = std::array::from_fn(|i| c[i] * g[i]);
        }
        let size = if e.size.enabled { p.size * e.size.curve.at(t) } else { p.size };
        (c, size)
    }

    /// Whether it adds light rather than covering by alpha.
    pub fn additive(&self) -> bool {
        self.effect.render.blend == BlendMode::Add
    }

    /// Whether it's drawn as a soft glow (with no texture of its own).
    pub fn glow(&self) -> bool {
        self.effect.render.mode == RenderMode::Glow
    }
}

/// Two directions square to `d` and each other.
fn basis(d: Vec3) -> (Vec3, Vec3) {
    let other = if d.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let side = d.cross(other).normalize();
    (side, side.cross(d).normalize())
}

/// A quad facing the camera at `at`, `size` across.
pub fn billboard(camera: &Camera3D, at: Vec3, size: f32) -> Mat4 {
    let forward = (camera.target - camera.eye).normalize();
    let right = forward.cross(camera.up).normalize();
    let up = right.cross(forward).normalize();
    let toward = forward * -1.0;
    let col = |v: Vec3, s: f32| [v.x * s, v.y * s, v.z * s, 0.0];
    Mat4 { cols: [col(right, size), col(up, size), col(toward, size), [at.x, at.y, at.z, 1.0]] }
}

/// What a scene's [`ParticleSystem3D`]s last asked for and their playing
/// effects, kept between frames by the drawing side.
#[derive(Default)]
pub struct SceneParticles3D {
    pub emitters: HashMap<ObjectId, (Handle<ParticleEffect>, u32, Emitter)>,
    last: Option<std::time::Instant>,
    /// A fixed step instead of the real clock: frames recorded off-line.
    pub fixed_step: Option<f32>,
}

impl SceneParticles3D {
    pub fn reset(&mut self) {
        self.emitters.clear();
        self.last = None;
    }

    /// Seconds since the last frame (at most a tenth, so a stall doesn't
    /// throw everything out at once).
    pub fn frame_time(&mut self) -> f32 {
        if let Some(step) = self.fixed_step {
            return step;
        }
        let now = std::time::Instant::now();
        let dt = self.last.map_or(0.0, |l| now.duration_since(l).as_secs_f32());
        self.last = Some(now);
        dt.min(0.1)
    }

    /// Starts, stops and steps the scene's systems by `dt` seconds, loading
    /// effects with `load`, in `wind` as it is `time` seconds on.
    pub fn sync(
        &mut self,
        scene: &Scene,
        dt: f32,
        wind: &Wind,
        time: f32,
        load: impl Fn(Handle<ParticleEffect>) -> Option<Arc<ParticleEffect>>,
    ) {
        let mut seen = Vec::new();
        for (id, ps) in scene.iter::<ParticleSystem3D>() {
            seen.push(id);
            let frame = crate::scene3d::world_matrix(scene, id);
            let fresh = |load: &dyn Fn(_) -> Option<Arc<ParticleEffect>>| {
                load(ps.effect)
                    .map(|e| Emitter::new(e, u64::from(id.index) << 32 | u64::from(ps.plays)))
            };
            match self.emitters.get_mut(&id) {
                None => {
                    if ps.play_on_start
                        && ps.emitting
                        && let Some(e) = fresh(&load)
                    {
                        self.emitters.insert(id, (ps.effect, ps.plays, e));
                    }
                }
                Some((effect, plays, e)) => {
                    if *effect != ps.effect || *plays != ps.plays {
                        if let Some(new) = fresh(&load).filter(|_| ps.emitting) {
                            // Played again: the old particles carry on.
                            let old = std::mem::take(&mut e.particles);
                            *e = new;
                            if *effect == ps.effect {
                                e.particles = old;
                            }
                        }
                        (*effect, *plays) = (ps.effect, ps.plays);
                    }
                    if !ps.emitting {
                        e.emitting = false;
                    }
                }
            }
            if let Some((_, _, e)) = self.emitters.get_mut(&id) {
                let influence = f32::from(ps.wind_influence) / 100.0;
                let calm = wind.zones.is_empty() || influence == 0.0;
                let blown = |p: Vec3| {
                    if calm { Vec3::ZERO } else { wind.at(p, time) * influence }
                };
                e.step_in_wind(dt, &frame, f32::from(ps.pixels_per_unit.max(1)), blown);
            }
        }
        self.emitters.retain(|id, _| seen.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reign::assets::particles::{Burst, CountRange, Range};

    fn effect() -> ParticleEffect {
        let mut e = ParticleEffect::default();
        e.main.lifetime = Range(1.0, 1.0);
        e.main.speed = Range(32.0, 32.0);
        e.main.looping = false;
        e.emission.rate = 0.0;
        e.emission.bursts = vec![Burst { count: CountRange(50, 50), ..Burst::default() }];
        e.shape.spread = 0.0;
        e
    }

    #[test]
    fn a_burst_flies_up_at_its_speed_in_units_and_dies() {
        let mut em = Emitter::new(Arc::new(effect()), 7);
        let frame = Mat4::translation(Vec3::new(5.0, 0.0, 0.0));
        em.step(0.01, &frame, 32.0);
        assert_eq!(em.particles.len(), 50);
        for _ in 0..50 {
            em.step(0.01, &frame, 32.0);
        }
        // 32 pixels a second at 32 a unit: about half a unit up in half a
        // second, straight up with no spread.
        for p in &em.particles {
            assert!((p.position.y - 0.5).abs() < 0.03, "{p:?}");
            assert!((p.position.x - 5.0).abs() < 1e-3);
        }
        for _ in 0..60 {
            em.step(0.01, &frame, 32.0);
        }
        assert!(em.finished(), "it didn't loop, and they all died");
    }

    #[test]
    fn the_emitter_turns_the_effect_with_it() {
        let mut em = Emitter::new(Arc::new(effect()), 7);
        // Turned a quarter about z: its up points along -x.
        let frame = Mat4::rotation_about(Vec3::Z, std::f32::consts::FRAC_PI_2);
        em.step(0.01, &frame, 32.0);
        em.step(0.5, &frame, 32.0);
        for p in &em.particles {
            assert!(p.position.x < -0.4 && p.position.y.abs() < 0.05, "{p:?}");
        }
    }

    #[test]
    fn rate_and_gravity() {
        let mut e = effect();
        e.emission.bursts.clear();
        e.emission.rate = 100.0;
        e.main.looping = true;
        e.forces.gravity = 64.0;
        e.main.speed = Range(0.0, 0.0);
        let mut em = Emitter::new(Arc::new(e), 1);
        for _ in 0..50 {
            em.step(0.01, &Mat4::IDENTITY, 32.0);
        }
        assert!((48..=52).contains(&em.particles.len()), "{}", em.particles.len());
        // The oldest fell for about half a second at 2 units a second².
        let lowest = em.particles.iter().map(|p| p.position.y).fold(0.0, f32::min);
        assert!((lowest + 0.25).abs() < 0.03, "{lowest}");
    }

    #[test]
    fn wind_zones_push_particles_as_far_as_their_influence() {
        use reign::render::WindSource;
        let mut e = effect();
        e.main.speed = Range(0.0, 0.0);
        e.main.lifetime = Range(5.0, 5.0);
        let effect = Arc::new(e);
        let mut scene = Scene::new();
        let id = scene.spawn("Smoke");
        scene.insert(id, ParticleSystem3D::default());
        let zone = WindSource { direction: Vec3::X, main: 2.0, ..WindSource::default() };
        let wind = Wind { zones: vec![zone], ..Wind::default() };
        let run = |influence: u16| {
            let mut scene = scene.clone();
            scene.get_mut::<ParticleSystem3D>(id).unwrap().wind_influence = influence;
            let mut s = SceneParticles3D::default();
            for i in 0..100 {
                s.sync(&scene, 0.01, &wind, i as f32 * 0.01, |_| Some(Arc::clone(&effect)));
            }
            s.emitters[&id].2.particles.iter().map(|p| p.position.x).sum::<f32>() / 50.0
        };
        // Two units a second² for about a second: about a unit along +x.
        let full = run(100);
        assert!((full - 1.0).abs() < 0.05, "{full}");
        let half = run(50);
        assert!((half - 0.5).abs() < 0.05, "{half}");
        assert_eq!(run(0), 0.0);
    }

    #[test]
    fn billboards_face_the_camera() {
        let camera = Camera3D::default();
        let m = billboard(&camera, Vec3::ZERO, 2.0);
        let toward = (camera.eye - camera.target).normalize();
        let z = m.transform_vector(Vec3::Z).normalize();
        assert!((z - toward).length() < 1e-4);
        assert!((m.transform_vector(Vec3::X).length() - 2.0).abs() < 1e-4);
    }
}
