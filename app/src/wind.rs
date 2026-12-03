//! Wind and grass that parts, like Unity's Wind Zone and the touch bending
//! of vegetation packs.
//!
//! A [`WindZone`] makes [`crate::Foliage`] lean, flutter and ripple with
//! gusts that roll across a field, and pushes [`crate::ParticleSystem3D`]
//! particles. A [`FoliageBender`] (and every moving [`Rigidbody3D`] with a
//! collider) pushes interactive foliage aside, leaving a short flattened
//! trail that springs back.
//!
//! All of it is drawing: the simulation never reads the wind, and the
//! grass is never game state, so none of this is in rollback. The maths is
//! in floats on purpose.

use std::collections::HashMap;

use reign::core::{Fx, FxVec3};
use reign::physics::shape3d::Shape3D;
use reign::render::{Bender, MAX_BENDERS, Vec3, Wind, WindSource};
use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};

use crate::physics::BodyType;
use crate::physics3d::Rigidbody3D;

/// How a [`WindZone`] blows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum WindMode {
    /// One way over the whole scene.
    #[default]
    Directional,
    /// Out from the object, fading to nothing at `radius`: a fan, a
    /// helicopter's downdraught, a blast.
    Spherical,
}

/// Wind for foliage and 3D particles. Directional zones blow along
/// `direction`, or the object's forward (its -z, turned by its
/// `Transform3D`) while `direction` is zero; Spherical ones blow out from
/// the object. Gusts (`pulse_magnitude` stronger, `pulse_frequency` a
/// second) roll across the scene with the wind. Only drawn: the game never
/// feels it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct WindZone {
    pub mode: WindMode,
    /// Which way a Directional zone blows, in the world; zero uses the
    /// object's forward.
    pub direction: FxVec3,
    /// How far a Spherical zone reaches, in units.
    #[reflect(range(0, 1000))]
    pub radius: Fx,
    /// Its strength: 1 is a breeze that leans grass a little.
    #[reflect(range(0, 20))]
    pub main: Fx,
    /// How much it swirls, unsteadily.
    #[reflect(range(0, 20))]
    pub turbulence: Fx,
    /// How much stronger a gust is: 0.5 is half as strong again.
    #[reflect(range(0, 20))]
    pub pulse_magnitude: Fx,
    /// Gusts a second.
    #[reflect(range(0, 10))]
    pub pulse_frequency: Fx,
}

impl Default for WindZone {
    fn default() -> Self {
        WindZone {
            mode: WindMode::Directional,
            direction: FxVec3::ZERO,
            radius: Fx::from_px(20),
            main: Fx::ONE,
            turbulence: Fx::from_subpx(0, 64),
            pulse_magnitude: Fx::from_subpx(0, 128),
            pulse_frequency: Fx::from_subpx(0, 64),
        }
    }
}

/// Pushes interactive [`crate::Foliage`] aside within `radius` of the
/// object (across the ground): all but flat within half of it at a
/// `strength` of 100, standing again at its edge. A moving
/// [`Rigidbody3D`] with a collider does this by itself; this sets the
/// reach for one that should push more or less, or for an object with no
/// body (a character moved by script).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct FoliageBender {
    /// In units, across the ground.
    #[reflect(range(0, 100))]
    pub radius: Fx,
    /// In percent.
    #[reflect(range(0, 100))]
    pub strength: u8,
}

impl Default for FoliageBender {
    fn default() -> Self {
        FoliageBender { radius: Fx::ONE, strength: 100 }
    }
}

/// How much farther than its collider a body bends grass: flat beneath
/// it, and blades leaning in from beyond its edge pushed back.
const BODY_REACH: f32 = 2.0;
/// Seconds flattened grass takes to spring back behind a bender.
pub const TRAIL_SECONDS: f32 = 1.0;
/// Trail marks kept per bender.
const TRAIL_MARKS: usize = 12;

fn vec3(v: FxVec3) -> Vec3 {
    let [x, y, z] = v.to_f32();
    Vec3::new(x, y, z)
}

/// The scene's wind zones as the renderer takes them.
pub fn sources(scene: &Scene) -> Vec<WindSource> {
    scene
        .iter::<WindZone>()
        .map(|(id, z)| {
            let world = crate::scene3d::world_matrix(scene, id);
            let direction = if z.direction == FxVec3::ZERO {
                world.transform_vector(-Vec3::Z)
            } else {
                vec3(z.direction)
            };
            WindSource {
                spherical: z.mode == WindMode::Spherical,
                position: world.transform_point(Vec3::ZERO),
                radius: z.radius.to_f32().abs(),
                direction: direction.normalize(),
                main: z.main.to_f32(),
                turbulence: z.turbulence.to_f32(),
                pulse_magnitude: z.pulse_magnitude.to_f32(),
                pulse_frequency: z.pulse_frequency.to_f32().max(0.0),
            }
        })
        .collect()
}

/// The wind at `position`, `time` seconds on, from every [`WindZone`] in
/// `scene`: the way it blows times its strength. Drawing only; it's what
/// foliage leans along and what pushes particles.
pub fn wind_at(scene: &Scene, position: Vec3, time: f32) -> Vec3 {
    Wind { zones: sources(scene), ..Wind::default() }.at(position, time)
}

/// Where a collider bends grass from, and how far across: low in the shape
/// (so a tall capsule bends round its feet) and as wide as it is across
/// the ground.
fn shape_bender(shape: &Shape3D) -> (Vec3, f32) {
    let p = |v: reign::physics::precise::P3| {
        let [x, y, z] = v.to_f32();
        Vec3::new(x, y, z)
    };
    let unit = reign::physics::precise::ONE as f32;
    match *shape {
        Shape3D::Round { a, b, radius } => {
            let (a, b, r) = (p(a), p(b), radius as f32 / unit);
            let low = if a.y <= b.y { a } else { b };
            let across = Vec3::new(a.x - b.x, 0.0, a.z - b.z).length() * 0.5 + r;
            let mid = (a + b) * 0.5;
            (Vec3::new(mid.x, low.y, mid.z), across)
        }
        Shape3D::Box { centre, axes, half } => {
            let c = p(centre);
            let half = p(half);
            let [ax, ay, az] = axes.0.map(p);
            let reach = |f: fn(Vec3) -> f32| {
                f(ax).abs() * half.x + f(ay).abs() * half.y + f(az).abs() * half.z
            };
            let (wx, hy, wz) = (reach(|v| v.x), reach(|v| v.y), reach(|v| v.z));
            let across = (wx * wx + wz * wz).sqrt();
            (Vec3::new(c.x, c.y - hy + across.min(hy), c.z), across)
        }
    }
}

/// Everything that bends foliage this frame, by object: each
/// [`FoliageBender`], and each moving [`Rigidbody3D`] with a solid collider
/// (unless it has a `FoliageBender` of its own), with a reach a little
/// past its collider.
pub fn benders(scene: &Scene) -> Vec<(ObjectId, Bender)> {
    let mut out: Vec<(ObjectId, Bender)> = scene
        .iter::<FoliageBender>()
        .map(|(id, b)| {
            let at = crate::scene3d::world_matrix(scene, id).transform_point(Vec3::ZERO);
            let bender = Bender {
                position: at,
                radius: b.radius.to_f32().abs(),
                strength: f32::from(b.strength.min(100)) / 100.0,
            };
            (id, bender)
        })
        .collect();
    let has_bodies = scene.iter::<Rigidbody3D>().next().is_some();
    if has_bodies {
        let moves = |id| {
            scene.get::<Rigidbody3D>(id).is_some_and(|b| b.body_type != BodyType::Static)
                && scene.get::<FoliageBender>(id).is_none()
        };
        for (id, shape, trigger) in crate::physics3d::colliders(scene) {
            if trigger || !moves(id) || out.iter().any(|(o, _)| *o == id) {
                continue;
            }
            let (position, across) = shape_bender(&shape);
            let radius = across * BODY_REACH;
            out.push((id, Bender { position, radius, strength: 1.0 }));
        }
    }
    out
}

/// The nearest `max` of `benders` to `eye`, nearest first.
pub fn nearest(mut benders: Vec<Bender>, eye: Vec3, max: usize) -> Vec<Bender> {
    let d = |b: &Bender| (b.position - eye).dot(b.position - eye);
    benders.sort_by(|a, b| d(a).total_cmp(&d(b)));
    benders.truncate(max);
    benders
}

/// One place a bender was, flattening the grass there for a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mark {
    bender: Bender,
    time: f32,
}

/// The short trails of flattened grass benders leave behind, kept by the
/// drawing side between frames.
#[derive(Default)]
pub struct Trails {
    marks: HashMap<ObjectId, Vec<Mark>>,
}

impl Trails {
    pub fn clear(&mut self) {
        self.marks.clear();
    }

    /// Notes where each of `live` is at `now` (seconds), and returns what
    /// bends the grass this frame: the live ones nearest `eye` first, then
    /// their trails (fading as they spring back over [`TRAIL_SECONDS`]),
    /// [`MAX_BENDERS`] in all.
    pub fn update(&mut self, live: &[(ObjectId, Bender)], now: f32, eye: Vec3) -> Vec<Bender> {
        for &(id, b) in live {
            let marks = self.marks.entry(id).or_default();
            let moved = marks.last().is_none_or(|m| {
                let d = m.bender.position - b.position;
                d.dot(d) > (b.radius * 0.3).powi(2)
            });
            if moved {
                marks.push(Mark { bender: b, time: now });
                if marks.len() > TRAIL_MARKS {
                    marks.remove(0);
                }
            }
        }
        // Marks fade whether their bender is still here or not; the clock
        // going back (a new run) clears them.
        self.marks.retain(|_, marks| {
            marks.retain(|m| now >= m.time && now - m.time < TRAIL_SECONDS);
            !marks.is_empty()
        });
        let mut out = nearest(live.iter().map(|&(_, b)| b).collect(), eye, MAX_BENDERS);
        let mut trail: Vec<Bender> = Vec::new();
        for (id, marks) in &self.marks {
            let here = live.iter().find(|(o, _)| o == id).map(|(_, b)| b);
            for m in marks {
                // Where it is now already bends: only what's behind it.
                if here.is_some_and(|b| {
                    let d = b.position - m.bender.position;
                    d.dot(d) < (b.radius * 0.3).powi(2)
                }) {
                    continue;
                }
                let left = 1.0 - (now - m.time) / TRAIL_SECONDS;
                trail.push(Bender { strength: m.bender.strength * left * left, ..m.bender });
            }
        }
        let room = MAX_BENDERS - out.len();
        out.extend(nearest(trail, eye, room));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics3d::{BoxCollider3D, CapsuleCollider3D, SphereCollider3D};
    use crate::scene3d::Transform3D;

    fn fx(v: f32) -> Fx {
        Fx::from_raw((v * 256.0).round() as i32)
    }

    fn at(x: f32, y: f32, z: f32) -> Transform3D {
        Transform3D::at(FxVec3::new(fx(x), fx(y), fx(z)))
    }

    #[test]
    fn a_directional_zone_blows_along_the_objects_forward_unless_told() {
        let mut scene = Scene::new();
        let id = scene.spawn("Wind");
        // Turned a quarter about y: its forward (-z) points along -x.
        let turned = Transform3D {
            rotation: FxVec3::new(Fx::ZERO, Fx::from_px(90), Fx::ZERO),
            ..Transform3D::default()
        };
        scene.insert(id, turned);
        scene.insert(
            id,
            WindZone {
                main: Fx::from_px(2),
                pulse_magnitude: Fx::ZERO,
                turbulence: Fx::ZERO,
                ..WindZone::default()
            },
        );
        let w = wind_at(&scene, Vec3::new(5.0, 0.0, 5.0), 1.0);
        assert!((w - Vec3::new(-2.0, 0.0, 0.0)).length() < 0.02, "{w:?}");
        let explicit = FxVec3::new(Fx::ZERO, Fx::ZERO, Fx::from_px(3));
        scene.get_mut::<WindZone>(id).unwrap().direction = explicit;
        let w = wind_at(&scene, Vec3::new(5.0, 0.0, 5.0), 1.0);
        assert!((w - Vec3::new(0.0, 0.0, 2.0)).length() < 0.02, "{w:?}");
        assert_eq!(wind_at(&Scene::new(), Vec3::ZERO, 0.0), Vec3::ZERO, "no zones, no wind");
    }

    #[test]
    fn a_spherical_zone_blows_out_from_the_object_within_its_radius() {
        let mut scene = Scene::new();
        let id = scene.spawn("Fan");
        scene.insert(id, at(0.0, 0.0, 10.0));
        let zone = WindZone {
            mode: WindMode::Spherical,
            radius: Fx::from_px(5),
            turbulence: Fx::ZERO,
            pulse_magnitude: Fx::ZERO,
            ..WindZone::default()
        };
        scene.insert(id, zone);
        let w = wind_at(&scene, Vec3::new(0.0, 0.0, 12.0), 0.0);
        assert!((w - Vec3::new(0.0, 0.0, 0.6)).length() < 1e-3, "{w:?}");
        let w = wind_at(&scene, Vec3::new(-1.0, 0.0, 10.0), 0.0);
        assert!((w - Vec3::new(-0.8, 0.0, 0.0)).length() < 1e-3, "{w:?}");
        assert_eq!(wind_at(&scene, Vec3::new(0.0, 0.0, 20.0), 0.0), Vec3::ZERO);
    }

    #[test]
    fn gusts_come_and_go_and_turbulence_swirls() {
        let mut scene = Scene::new();
        let id = scene.spawn("Wind");
        let zone = WindZone {
            direction: FxVec3::new(Fx::ONE, Fx::ZERO, Fx::ZERO),
            turbulence: Fx::ZERO,
            pulse_magnitude: Fx::ONE,
            pulse_frequency: Fx::ONE,
            ..WindZone::default()
        };
        scene.insert(id, zone.clone());
        let strengths: Vec<f32> =
            (0..100).map(|i| wind_at(&scene, Vec3::ZERO, i as f32 * 0.02).x).collect();
        let (lo, hi) = strengths.iter().fold((f32::MAX, 0.0f32), |(l, h), &s| (l.min(s), h.max(s)));
        // A gust a second: in two seconds, calm and nearly twice as strong.
        assert!(lo < 1.05 && hi > 1.7, "{lo} {hi}");
        // Turbulence pushes across the wind too, and changes over time.
        scene.get_mut::<WindZone>(id).unwrap().turbulence = Fx::ONE;
        let a = wind_at(&scene, Vec3::ZERO, 0.0);
        let b = wind_at(&scene, Vec3::ZERO, 0.4);
        assert!(a.z.abs() > 0.1 || b.z.abs() > 0.1, "{a:?} {b:?}");
        assert!((a - b).length() > 0.05);
    }

    #[test]
    fn moving_bodies_bend_grass_with_a_reach_from_their_collider() {
        let mut scene = Scene::new();
        let ball = scene.spawn("Ball");
        scene.insert(ball, at(1.0, 0.5, 2.0));
        scene.insert(ball, Rigidbody3D::default());
        scene.insert(
            ball,
            SphereCollider3D { radius: Fx::from_subpx(0, 128), ..Default::default() },
        );
        let hero = scene.spawn("Hero");
        scene.insert(hero, at(-3.0, 1.0, 0.0));
        scene.insert(hero, Rigidbody3D::of(BodyType::Kinematic));
        scene.insert(hero, CapsuleCollider3D::default());
        // A static floor and a trigger don't.
        let floor = scene.spawn("Floor");
        scene.insert(floor, Rigidbody3D::of(BodyType::Static));
        scene.insert(floor, BoxCollider3D::default());
        let zone = scene.spawn("Zone");
        scene.insert(zone, Rigidbody3D::default());
        scene.insert(zone, BoxCollider3D { is_trigger: true, ..Default::default() });
        // A box with its own bender uses that instead.
        let crate_ = scene.spawn("Crate");
        scene.insert(crate_, at(4.0, 0.5, 0.0));
        scene.insert(crate_, Rigidbody3D::default());
        scene.insert(crate_, BoxCollider3D::default());
        scene.insert(crate_, FoliageBender { radius: Fx::from_px(3), strength: 50 });
        let found = benders(&scene);
        assert_eq!(found.len(), 3, "{found:?}");
        let of = |id| found.iter().find(|(o, _)| *o == id).unwrap().1;
        let b = of(ball);
        assert!((b.position - Vec3::new(1.0, 0.5, 2.0)).length() < 0.01, "{b:?}");
        assert!((b.radius - 1.0).abs() < 0.01 && b.strength == 1.0, "{b:?}");
        let h = of(hero);
        // Round its feet: the lower end of the capsule's middle segment.
        assert!((h.position - Vec3::new(-3.0, 0.5, 0.0)).length() < 0.01, "{h:?}");
        assert!((h.radius - 1.0).abs() < 0.01, "{h:?}");
        let c = of(crate_);
        assert_eq!((c.radius, c.strength), (3.0, 0.5));
    }

    #[test]
    fn the_nearest_benders_to_the_camera_are_kept() {
        let many: Vec<Bender> = (0..100)
            .map(|i| Bender { position: Vec3::new(i as f32, 0.0, 0.0), radius: 1.0, strength: 1.0 })
            .collect();
        let eye = Vec3::new(80.0, 0.0, 0.0);
        let kept = nearest(many, eye, MAX_BENDERS);
        assert_eq!(kept.len(), MAX_BENDERS);
        assert_eq!(kept[0].position.x, 80.0);
        // All 20 beyond it, and the 44 nearest before it.
        let first = kept.iter().map(|b| b.position.x).fold(f32::MAX, f32::min);
        assert_eq!(first, 36.0);
    }

    #[test]
    fn a_trail_springs_back_behind_a_moving_bender() {
        let mut trails = Trails::default();
        let id = ObjectId { index: 1, generation: 0 };
        let bender =
            |x: f32| Bender { position: Vec3::new(x, 0.0, 0.0), radius: 1.0, strength: 1.0 };
        let eye = Vec3::ZERO;
        assert_eq!(trails.update(&[(id, bender(0.0))], 0.0, eye), vec![bender(0.0)]);
        // It moved on: where it was still bends, a little less.
        let now = trails.update(&[(id, bender(2.0))], 0.25, eye);
        assert_eq!(now.len(), 2, "{now:?}");
        assert_eq!(now[0], bender(2.0));
        assert_eq!(now[1].position.x, 0.0);
        assert!((now[1].strength - 0.75 * 0.75).abs() < 1e-5, "{}", now[1].strength);
        // A second on, the first mark has sprung back.
        let later = trails.update(&[(id, bender(2.0))], 1.1, eye);
        assert_eq!(later, vec![bender(2.0)]);
        // Gone, its trail still fades out.
        let gone = trails.update(&[], 1.2, eye);
        assert_eq!(gone.len(), 1);
        assert!(trails.update(&[], 2.5, eye).is_empty());
    }

    /// A field of grass seen from straight above (an orthographic camera
    /// ten units up showing ten units top to bottom), with `bender` in the
    /// middle if any, drawn on the GPU at a fixed wind time; `None` where
    /// there's no GPU.
    fn field(bender: Option<FoliageBender>) -> Option<Vec<u8>> {
        use crate::foliage::Foliage;
        use crate::scene3d::{Camera3D, DirectionalLight};
        use reign::core::FxVec2;
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Color, Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        let size = (VIEW_WIDTH, VIEW_HEIGHT);
        let mut renderer =
            match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("No GPU adapter available ({e}): skipping a foliage test");
                    return None;
                }
            };
        let mut scene = Scene::new();
        let camera = scene.spawn("Camera");
        let down = FxVec3::new(Fx::from_px(-90), Fx::ZERO, Fx::ZERO);
        scene.insert(camera, Transform3D { rotation: down, ..at(0.0, 10.0, 0.0) });
        let ortho = Camera3D {
            orthographic: true,
            size: Fx::from_px(10),
            antialiasing: false,
            ..Camera3D::default()
        };
        scene.insert(camera, ortho);
        let sun = scene.spawn("Sun");
        scene.insert(sun, DirectionalLight { shadows: false, ..DirectionalLight::default() });
        let grass = scene.spawn("Grass");
        scene.insert(grass, Transform3D::default());
        let foliage = Foliage {
            count: 6000,
            area: FxVec2::from_px(16, 10),
            min_scale: 60,
            max_scale: 90,
            ..Foliage::default()
        };
        scene.insert(grass, foliage);
        if let Some(b) = bender {
            let pusher = scene.spawn("Pusher");
            scene.insert(pusher, at(0.0, 0.4, 0.0));
            scene.insert(pusher, b);
        }
        let dir = std::env::temp_dir().join(format!("reign-wind-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
        let mut sprites = crate::view::Sprites::default();
        sprites.wind_time = Some(1.5);
        sprites.draw_game(&mut renderer, &scene, Some(&db), Color::BLACK);
        renderer.read_offscreen()
    }

    #[test]
    fn a_bender_parts_the_grass_round_it_and_nowhere_else() {
        let Some(plain) = field(None) else { return };
        let parted = field(Some(FoliageBender { radius: Fx::from_subpx(1, 128), strength: 100 }))
            .expect("drew once");
        assert_eq!(plain, field(None).unwrap(), "the same frame twice");
        let (w, h) = (reign::render::VIEW_WIDTH as i32, reign::render::VIEW_HEIGHT as i32);
        // 36 pixels a unit, the bender in the middle.
        let per_unit = h as f32 / 10.0;
        let (mut near, mut near_changed, mut far_changed) = (0, 0, 0);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let changed = plain[i..i + 3] != parted[i..i + 3];
                let d = (((x - w / 2) as f32).powi(2) + ((y - h / 2) as f32).powi(2)).sqrt();
                let units = d / per_unit;
                if units < 1.5 {
                    near += 1;
                    near_changed += usize::from(changed);
                } else if units > 3.0 {
                    far_changed += usize::from(changed);
                }
            }
        }
        assert!(near_changed * 4 > near, "parted: {near_changed} of {near} pixels changed");
        assert_eq!(far_changed, 0, "grass far from the bender doesn't move");
    }
}
