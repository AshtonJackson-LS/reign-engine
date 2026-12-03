//! A day and night: the [`DayNightCycle`] component's clock (simulation
//! state, advanced each tick, so it replays), and what it does to the sun,
//! the sky and the fog when a frame is drawn (presentation, in floats).

use reign::behaviour::Flow;
use reign::core::Fx;
use reign::render::{Celestial, Color, Environment, Sun, Vec3};
use reign::scene::{Component, Scene};
use serde::{Deserialize, Serialize};

use crate::runtime::{Ctx, Message, TICKS_PER_SECOND};

/// Minutes in a day.
pub const DAY_MINUTES: i32 = 1440;
/// When the sun rises and sets, in minutes: it crosses the horizon at six
/// in the morning and six in the evening whatever the `latitude`.
pub const SUNRISE: i32 = 6 * 60;
pub const SUNSET: i32 = 18 * 60;
/// A day in `Fx`'s raw units of minutes.
const DAY_RAW: i64 = (DAY_MINUTES as i64) << Fx::FRAC_BITS;

/// A day and night, like Unity's time-of-day sky packages: the clock runs
/// on with the game and moves the sun across the sky (warm and low at dawn
/// and dusk, white at noon, gone at night), colours the [`Environment3D`]'s
/// sky, horizon and ground and the fog to match, and at night lights the
/// scene dimly from a bluish moon under the stars. It drives the scene's
/// first [`DirectionalLight`] (its `intensity` is the noon sun's, its
/// shadows follow the sun or moon) and first `Environment3D`. Its object
/// hears `Sunrise` at 6:00 and `Sunset` at 18:00. The first one counts.
///
/// [`Environment3D`]: crate::Environment3D
/// [`DirectionalLight`]: crate::DirectionalLight
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct DayNightCycle {
    /// The time, in minutes after midnight: 360 is 6:00, 720 noon.
    #[reflect(range(0, 1440))]
    pub time_of_day: Fx,
    /// How many real seconds a whole day takes; 0 stops the clock.
    #[reflect(range(0, 86400))]
    pub day_length_seconds: u32,
    /// Stops the clock.
    pub paused: bool,
    /// How far the sun's path leans towards +z, in degrees: 0 passes
    /// straight overhead at noon; 40 peaks at 50 degrees up.
    #[reflect(range(-80, 80))]
    pub latitude: Fx,
    /// Turns the sun's path round the vertical, in degrees: at 0 it rises
    /// towards +x and sets towards -x.
    #[reflect(range(-180, 180))]
    pub north: Fx,
    /// How bright the moon's light is at night.
    #[reflect(range(0, 2))]
    pub moon_intensity: Fx,
    /// How bright the stars are, 0..1.
    #[reflect(range(0, 1))]
    pub stars: Fx,
    /// Colours the fog with the sky's horizon (on by default).
    pub tint_fog: bool,
    /// What's left over of a minute's 256th, in 1 / (day length in ticks)
    /// parts, so that no time is lost to rounding.
    #[reflect(skip)]
    pub carry: u32,
}

impl Default for DayNightCycle {
    fn default() -> Self {
        DayNightCycle {
            time_of_day: Fx::from_px(9 * 60),
            day_length_seconds: 600,
            paused: false,
            latitude: Fx::from_px(25),
            north: Fx::ZERO,
            moon_intensity: Fx::from_subpx(0, 77),
            stars: Fx::ONE,
            tint_fog: true,
            carry: 0,
        }
    }
}

/// Whether one tick of a cycle passed sunrise and sunset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Crossed {
    pub sunrise: bool,
    pub sunset: bool,
}

impl DayNightCycle {
    /// Runs the clock on by one tick. Exact: a day of `day_length_seconds`
    /// takes exactly that many seconds' ticks, however they divide.
    pub fn advance(&mut self) -> Crossed {
        if self.paused || self.day_length_seconds == 0 {
            return Crossed::default();
        }
        let ticks = i64::from(self.day_length_seconds) * i64::from(TICKS_PER_SECOND);
        let carry = i64::from(self.carry) + DAY_RAW;
        let step = carry / ticks;
        self.carry = (carry % ticks) as u32;
        let before = i64::from(self.time_of_day.raw()).rem_euclid(DAY_RAW);
        let after = before + step;
        let passed = |minute: i32| {
            let mark = i64::from(minute) << Fx::FRAC_BITS;
            (before < mark && mark <= after) || (before < mark + DAY_RAW && mark + DAY_RAW <= after)
        };
        let crossed = Crossed { sunrise: passed(SUNRISE), sunset: passed(SUNSET) };
        self.time_of_day = Fx::from_raw(after.rem_euclid(DAY_RAW) as i32);
        crossed
    }

    /// Sets the time, wrapped into one day; the sub-minute carry restarts.
    pub fn set_time(&mut self, minutes: Fx) {
        self.time_of_day = Fx::from_raw(i64::from(minutes.raw()).rem_euclid(DAY_RAW) as i32);
        self.carry = 0;
    }

    /// The way towards the sun at `minutes` past midnight (normalised).
    pub fn sun_direction(&self, minutes: f32) -> Vec3 {
        let turn = minutes / DAY_MINUTES as f32 * std::f32::consts::TAU;
        // Rises in +x at 6:00, overhead (less the tilt) at noon.
        let (x, y) = (turn.sin(), -turn.cos());
        let tilt = self.latitude.to_f32().to_radians();
        let v = Vec3::new(x, y * tilt.cos(), y * tilt.sin());
        let north = self.north.to_f32().to_radians();
        let (s, c) = north.sin_cos();
        Vec3::new(v.x * c + v.z * s, v.y, -v.x * s + v.z * c).normalize()
    }

    /// The way towards the moon: on the sun's path, a little less than half
    /// a day behind it.
    pub fn moon_direction(&self, minutes: f32) -> Vec3 {
        self.sun_direction(minutes + 670.0)
    }
}

/// Advances every [`DayNightCycle`] by a tick, and tells its object
/// `Sunrise` and `Sunset` as the clock passes them.
pub(crate) fn system(ctx: &mut Ctx) -> Flow {
    let ids: Vec<_> = ctx.game.scene.iter::<DayNightCycle>().map(|(id, _)| id).collect();
    for id in ids {
        let Some(cycle) = ctx.game.scene.get_mut::<DayNightCycle>(id) else { continue };
        let crossed = cycle.advance();
        if crossed.sunrise {
            ctx.send(id, Message::new("Sunrise"));
        }
        if crossed.sunset {
            ctx.send(id, Message::new("Sunset"));
        }
    }
    Flow::Continue
}

/// The colours of the sky and light for one height of the sun.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub sky: [f32; 3],
    pub horizon: [f32; 3],
    pub ground: [f32; 3],
    /// The flat ambient, for a scene without an environment.
    pub ambient: [f32; 3],
    /// The sun's colour.
    pub sun: [f32; 3],
    /// The glow round the sun, and how strong it is.
    pub glow: [f32; 3],
    pub glow_strength: f32,
}

const fn rgb(r: u8, g: u8, b: u8) -> [f32; 3] {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]
}

/// The palettes by the height of the sun (the sine of its elevation):
/// deep night, twilight, the sun on the horizon, golden hour, morning and
/// noon. Between two, colours blend evenly, so a day has no jumps.
const KEYS: [(f32, Palette); 7] = [
    (
        -1.0,
        Palette {
            sky: rgb(9, 15, 38),
            horizon: rgb(22, 33, 64),
            ground: rgb(12, 14, 22),
            ambient: rgb(38, 46, 78),
            sun: rgb(255, 120, 60),
            glow: rgb(60, 50, 90),
            glow_strength: 0.0,
        },
    ),
    (
        -0.3,
        Palette {
            sky: rgb(9, 15, 38),
            horizon: rgb(22, 33, 64),
            ground: rgb(12, 14, 22),
            ambient: rgb(38, 46, 78),
            sun: rgb(255, 120, 60),
            glow: rgb(60, 50, 90),
            glow_strength: 0.0,
        },
    ),
    (
        -0.12,
        Palette {
            sky: rgb(24, 34, 78),
            horizon: rgb(132, 76, 82),
            ground: rgb(24, 22, 34),
            ambient: rgb(56, 54, 88),
            sun: rgb(255, 100, 50),
            glow: rgb(230, 96, 56),
            glow_strength: 0.35,
        },
    ),
    (
        -0.02,
        Palette {
            sky: rgb(44, 62, 122),
            horizon: rgb(226, 120, 72),
            ground: rgb(46, 38, 44),
            ambient: rgb(100, 82, 96),
            sun: rgb(255, 110, 40),
            glow: rgb(255, 118, 48),
            glow_strength: 1.1,
        },
    ),
    (
        0.09,
        Palette {
            sky: rgb(74, 108, 172),
            horizon: rgb(246, 172, 112),
            ground: rgb(72, 62, 54),
            ambient: rgb(132, 116, 110),
            sun: rgb(255, 172, 98),
            glow: rgb(255, 150, 72),
            glow_strength: 0.8,
        },
    ),
    (
        0.3,
        Palette {
            sky: rgb(72, 124, 206),
            horizon: rgb(188, 206, 224),
            ground: rgb(80, 72, 62),
            ambient: rgb(140, 146, 162),
            sun: rgb(255, 234, 204),
            glow: rgb(255, 222, 176),
            glow_strength: 0.25,
        },
    ),
    (
        1.0,
        Palette {
            sky: rgb(58, 112, 208),
            horizon: rgb(176, 202, 230),
            ground: rgb(84, 78, 66),
            ambient: rgb(150, 156, 172),
            sun: rgb(255, 250, 242),
            glow: rgb(255, 246, 232),
            glow_strength: 0.15,
        },
    ),
];

/// The palette with the sun at `height` (the sine of its elevation, -1 to
/// 1), blended between the two nearest keys.
pub fn palette(height: f32) -> Palette {
    let h = height.clamp(-1.0, 1.0);
    let i = KEYS.iter().rposition(|(k, _)| *k <= h).unwrap_or(0).min(KEYS.len() - 2);
    let ((a, p), (b, q)) = (KEYS[i], KEYS[i + 1]);
    let t = ((h - a) / (b - a)).clamp(0.0, 1.0);
    // Smoothed, so the blend doesn't turn sharply at a key.
    let t = t * t * (3.0 - 2.0 * t);
    let mix = |x: [f32; 3], y: [f32; 3]| std::array::from_fn(|n| x[n] + (y[n] - x[n]) * t);
    Palette {
        sky: mix(p.sky, q.sky),
        horizon: mix(p.horizon, q.horizon),
        ground: mix(p.ground, q.ground),
        ambient: mix(p.ambient, q.ambient),
        sun: mix(p.sun, q.sun),
        glow: mix(p.glow, q.glow),
        glow_strength: p.glow_strength + (q.glow_strength - p.glow_strength) * t,
    }
}

fn color([r, g, b]: [f32; 3]) -> Color {
    Color { r, g, b, a: 1.0 }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The scene's first [`DayNightCycle`], if any.
pub fn scene_cycle(scene: &Scene) -> Option<&DayNightCycle> {
    scene.iter::<DayNightCycle>().next().map(|(_, c)| c)
}

/// What the cycle's time does to the frame: turns `sun` into the sun (or,
/// at night, the moon), colours `environment` and its fog, and puts the
/// sun, moon and stars in its sky. `seconds` is the drawing clock, which
/// stars twinkle by. Does nothing without a cycle.
pub fn apply(scene: &Scene, sun: &mut Sun, environment: &mut Option<Environment>, seconds: f32) {
    let Some(cycle) = scene_cycle(scene) else { return };
    let minutes = cycle.time_of_day.to_f32();
    let to_sun = cycle.sun_direction(minutes);
    let to_moon = cycle.moon_direction(minutes);
    let p = palette(to_sun.y);
    // The sun's light fades out just below the horizon; then the moon's
    // fades in, so the light swaps from one to the other in the dark.
    let day = smoothstep(-0.04, 0.12, to_sun.y);
    let night = smoothstep(-0.04, -0.18, to_sun.y) * smoothstep(-0.05, 0.12, to_moon.y);
    let moon_light = cycle.moon_intensity.to_f32().max(0.0);
    if to_sun.y > -0.04 {
        sun.direction = -to_sun;
        sun.color = color(p.sun);
        sun.intensity *= day;
    } else {
        sun.direction = -to_moon;
        sun.color = Color::rgb8(150, 172, 235);
        sun.intensity = moon_light * night;
    }
    sun.ambient = color(p.ambient);
    if let Some(env) = environment.as_mut() {
        env.sky = color(p.sky);
        env.horizon = color(p.horizon);
        env.ground = color(p.ground);
        if cycle.tint_fog
            && let Some(fog) = env.fog.as_mut()
        {
            let haze: [f32; 3] = std::array::from_fn(|n| p.horizon[n] * 0.8 + p.sky[n] * 0.2);
            fog.color = color(haze);
        }
        env.celestial = Some(Celestial {
            sun: to_sun,
            glow: color(p.glow),
            glow_strength: p.glow_strength,
            moon: to_moon,
            moon_brightness: (0.3 + 0.7 * night) * smoothstep(-0.02, 0.06, to_moon.y),
            stars: cycle.stars.to_f32().clamp(0.0, 1.0) * smoothstep(-0.08, -0.25, to_sun.y),
            time: seconds,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::World;

    fn at(minutes: i32) -> DayNightCycle {
        DayNightCycle { time_of_day: Fx::from_px(minutes), ..DayNightCycle::default() }
    }

    #[test]
    fn a_day_takes_exactly_its_length_and_wraps_at_midnight() {
        // 7 seconds don't divide a day's 256ths evenly: the carry keeps it
        // exact.
        let mut c = DayNightCycle { day_length_seconds: 7, ..at(0) };
        let ticks = 7 * TICKS_PER_SECOND as usize;
        let mut last = c.time_of_day;
        let mut wraps = 0;
        for _ in 0..ticks {
            c.advance();
            if c.time_of_day < last {
                wraps += 1;
            }
            last = c.time_of_day;
            assert!(c.time_of_day >= Fx::ZERO && c.time_of_day < Fx::from_px(DAY_MINUTES));
        }
        assert_eq!(c.time_of_day, Fx::ZERO, "back at midnight exactly");
        assert_eq!(c.carry, 0);
        assert_eq!(wraps, 1);
        // Half a day on from 18:00 is 6:00.
        let mut c = DayNightCycle { day_length_seconds: 7, ..at(1080) };
        for _ in 0..ticks / 2 {
            c.advance();
        }
        assert_eq!(c.time_of_day, Fx::from_px(360));
    }

    #[test]
    fn a_stopped_clock_stays_put() {
        for mut c in [
            DayNightCycle { paused: true, ..at(100) },
            DayNightCycle { day_length_seconds: 0, ..at(100) },
        ] {
            assert_eq!(c.advance(), Crossed::default());
            assert_eq!(c.time_of_day, Fx::from_px(100));
        }
    }

    #[test]
    fn sunrise_and_sunset_each_cross_once_a_day() {
        let mut c = DayNightCycle { day_length_seconds: 3, ..at(0) };
        let (mut rises, mut sets) = (Vec::new(), Vec::new());
        for tick in 0..3 * 2 * TICKS_PER_SECOND {
            let crossed = c.advance();
            if crossed.sunrise {
                rises.push(tick);
            }
            if crossed.sunset {
                sets.push(tick);
            }
        }
        // Two days: one sunrise and one sunset in each, a quarter and three
        // quarters through.
        assert_eq!(rises.len(), 2, "{rises:?}");
        assert_eq!(sets.len(), 2, "{sets:?}");
        assert_eq!(rises[1] - rises[0], 3 * TICKS_PER_SECOND);
        assert_eq!(rises[0], 3 * TICKS_PER_SECOND / 4 - 1);
        assert_eq!(sets[0], 3 * TICKS_PER_SECOND * 3 / 4 - 1);
        // Across midnight too, with a step past it.
        let mut c = DayNightCycle { day_length_seconds: 1, ..at(1439) };
        let crossed = c.advance();
        assert!(!crossed.sunrise && !crossed.sunset);
        assert!(c.time_of_day < Fx::from_px(20));
    }

    #[test]
    fn set_time_wraps_into_a_day() {
        let mut c = at(0);
        c.carry = 5;
        c.set_time(Fx::from_px(1500));
        assert_eq!((c.time_of_day, c.carry), (Fx::from_px(60), 0));
        c.set_time(Fx::from_px(-60));
        assert_eq!(c.time_of_day, Fx::from_px(1380));
    }

    #[test]
    fn the_sun_is_overhead_at_noon_and_under_the_world_at_midnight() {
        let c = DayNightCycle { latitude: Fx::ZERO, ..at(0) };
        let noon = c.sun_direction(720.0);
        assert!(noon.y > 0.999, "{noon:?}");
        assert!(c.sun_direction(0.0).y < -0.999);
        // Rising in +x, setting in -x, on the horizon at 6 and 18.
        let dawn = c.sun_direction(360.0);
        assert!(dawn.x > 0.999 && dawn.y.abs() < 1e-3, "{dawn:?}");
        assert!(c.sun_direction(1080.0).x < -0.999);
        // A latitude tilts the path but keeps the horizon times.
        let tilted = DayNightCycle::default();
        let peak = tilted.sun_direction(720.0);
        assert!((peak.y - 25f32.to_radians().cos()).abs() < 1e-4, "{peak:?}");
        assert!(tilted.sun_direction(360.0).y.abs() < 1e-3);
        assert!(tilted.sun_direction(0.0).y < -0.8);
    }

    #[test]
    fn palettes_blend_without_jumps_through_a_day() {
        let c = DayNightCycle::default();
        let flat = |p: Palette| {
            let mut v = Vec::new();
            for c in [p.sky, p.horizon, p.ground, p.ambient, p.sun, p.glow] {
                v.extend(c);
            }
            v.push(p.glow_strength);
            v
        };
        let mut last = flat(palette(c.sun_direction(0.0).y));
        for step in 1..=1440 * 4 {
            let now = flat(palette(c.sun_direction(step as f32 / 4.0).y));
            for (a, b) in last.iter().zip(&now) {
                assert!((a - b).abs() < 0.02, "a jump at minute {}", step as f32 / 4.0);
            }
            last = now;
        }
        // Noon is bright and blue, midnight dark.
        let (noon, night) = (palette(1.0), palette(-1.0));
        assert!(noon.sky[2] > 0.7 && night.sky[2] < 0.2);
    }

    #[test]
    fn the_light_is_the_sun_by_day_and_a_dim_moon_by_night() {
        let mut scene = Scene::new();
        let id = scene.spawn("Sky");
        scene.insert(id, at(720));
        let mut env = Some(Environment::default());
        let mut noon = Sun::default();
        apply(&scene, &mut noon, &mut env, 0.0);
        assert!(noon.direction.y < -0.8 && noon.intensity > 0.99);
        let celestial = env.unwrap().celestial.unwrap();
        assert_eq!(celestial.stars, 0.0);
        scene.get_mut::<DayNightCycle>(id).unwrap().set_time(Fx::from_px(60));
        let mut night = Sun::default();
        let mut env = Some(Environment::default());
        apply(&scene, &mut night, &mut env, 0.0);
        assert!(night.intensity < 0.4 && night.intensity > 0.0, "{}", night.intensity);
        assert!(night.direction.y < 0.0, "moonlight shines down");
        assert!(night.color.b > night.color.r, "bluish");
        let env = env.unwrap();
        assert!(env.celestial.unwrap().stars > 0.8);
        assert!(env.sky.b < 0.2);
        // Without a cycle nothing changes.
        let (mut sun, mut env) = (Sun::default(), Some(Environment::default()));
        apply(&Scene::new(), &mut sun, &mut env, 0.0);
        assert_eq!((sun, env), (Sun::default(), Some(Environment::default())));
    }

    #[test]
    fn the_clock_replays_to_the_same_world() {
        let run = || {
            let mut scene = Scene::new();
            let id = scene.spawn("Sky");
            scene.insert(id, DayNightCycle { day_length_seconds: 2, ..at(350) });
            let mut world = World::new(scene);
            let (behaviours, schedule) =
                (reign::behaviour::Behaviours::new(), crate::runtime::schedule());
            for _ in 0..500 {
                world.step_with(reign::core::InputFrame::default(), &behaviours, &schedule, None);
            }
            world
        };
        let (a, b) = (run(), run());
        assert_eq!(a, b);
        let hash = |w: &World| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            w.hash(&mut h);
            h.finish()
        };
        assert_eq!(hash(&a), hash(&b));
        let c = scene_cycle(&a.scene).unwrap();
        // 500 ticks of a 240-tick day: 2 days and 20 ticks, 120 minutes.
        assert_eq!(c.time_of_day, Fx::from_px(350 + 120));
    }

    /// Sets the time on its first tick and notes what it reads and hears.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
    #[serde(default)]
    struct Watcher {
        ticks: u32,
        times: Vec<Fx>,
        heard: Vec<String>,
    }

    impl reign::behaviour::Behaviour<World> for Watcher {
        fn fixed_update(ctx: &mut Ctx, me: reign::scene::ObjectId) {
            use crate::runtime::CtxExt;
            if ctx.get::<Self>(me).unwrap().ticks == 0 {
                ctx.set_time_of_day(Fx::from_px(DAY_MINUTES + 350));
            }
            let now = ctx.time_of_day();
            let w = ctx.get_mut::<Self>(me).unwrap();
            w.ticks += 1;
            w.times.push(now);
        }

        fn on_message(
            ctx: &mut Ctx,
            me: reign::scene::ObjectId,
            msg: &reign::behaviour::Envelope<Message>,
        ) {
            use crate::runtime::CtxExt;
            for name in ["Sunrise", "Sunset"] {
                if msg.body.is(name) {
                    ctx.get_mut::<Watcher>(me).unwrap().heard.push(name.to_owned());
                }
            }
        }
    }

    #[test]
    fn scripts_read_and_set_the_time_and_hear_sunrise() {
        let mut scene = Scene::new();
        let id = scene.spawn("Sky");
        // A day a second: 12 minutes a tick.
        scene.insert(id, DayNightCycle { day_length_seconds: 1, ..at(0) });
        scene.insert(id, Watcher::default());
        let mut world = World::new(scene);
        let mut behaviours = reign::behaviour::Behaviours::new();
        behaviours.behaviour::<Watcher>();
        let schedule = crate::runtime::schedule();
        for _ in 0..4 {
            world.step_with(reign::core::InputFrame::default(), &behaviours, &schedule, None);
        }
        let w = world.scene.get::<Watcher>(id).unwrap();
        // Set to 5:50 (wrapped), then the clock runs on 12 minutes a tick.
        let minutes = |m| Fx::from_px(m);
        assert_eq!(w.times, [minutes(350), minutes(362), minutes(374), minutes(386)]);
        assert_eq!(w.heard, ["Sunrise"], "once, as 6:00 passed");
    }

    /// GPU frames of a scene: a camera at `eye` turned `pitch` degrees, a
    /// sun, an environment drawn as the sky, a wide plane, and whatever
    /// `extra` adds. `None` without a GPU.
    mod gpu {
        use super::*;
        use crate::clouds::Clouds;
        use crate::scene3d::{
            Camera3D, DirectionalLight, Environment3D, MeshRenderer, Shape, Transform3D,
        };
        use reign::core::FxVec3;
        use reign::render::wgpu::TextureFormat;
        use reign::render::{Renderer, VIEW_HEIGHT, VIEW_WIDTH};
        use reign::scene::ObjectId;

        fn fx(v: f32) -> Fx {
            Fx::from_raw((v * 256.0).round() as i32)
        }

        fn scene(pitch: f32, ortho: bool, extra: impl FnOnce(&mut Scene, ObjectId)) -> Scene {
            let mut scene = Scene::new();
            let camera = scene.spawn("Camera");
            let at = FxVec3::new(Fx::ZERO, fx(if ortho { 40.0 } else { 2.0 }), Fx::ZERO);
            let rotation = FxVec3::new(fx(pitch), Fx::ZERO, Fx::ZERO);
            scene.insert(camera, Transform3D { position: at, rotation, ..Transform3D::default() });
            let lens = Camera3D {
                orthographic: ortho,
                size: Fx::from_px(120),
                far: Fx::from_px(1000),
                antialiasing: false,
                ..Camera3D::default()
            };
            scene.insert(camera, lens);
            let sun = scene.spawn("Sun");
            let down = FxVec3::new(Fx::ZERO, -Fx::ONE, Fx::ZERO);
            scene.insert(sun, DirectionalLight { direction: down, ..DirectionalLight::default() });
            scene.insert(sun, Environment3D::default());
            let ground = scene.spawn("Ground");
            let wide = FxVec3::new(Fx::from_px(40), Fx::ONE, Fx::from_px(40));
            scene.insert(ground, Transform3D { scale: wide, ..Transform3D::default() });
            scene.insert(ground, MeshRenderer { shape: Shape::Plane, ..MeshRenderer::default() });
            extra(&mut scene, sun);
            scene
        }

        fn draw(scene: &Scene) -> Option<Vec<u8>> {
            let size = (VIEW_WIDTH, VIEW_HEIGHT);
            let mut r =
                match pollster::block_on(Renderer::headless(size, TextureFormat::Rgba8UnormSrgb)) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("No GPU adapter available ({e}): skipping a sky test");
                        return None;
                    }
                };
            let dir = std::env::temp_dir().join(format!("reign-sky-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
            let mut sprites = crate::view::Sprites::default();
            sprites.wind_time = Some(2.0);
            sprites.draw_game(&mut r, scene, Some(&db), Color::BLACK);
            r.read_offscreen()
        }

        fn brightness(rgba: &[u8]) -> u64 {
            rgba.chunks(4).map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2])).sum()
        }

        #[test]
        fn noon_is_brighter_than_midnight() {
            let at_time = |minutes| {
                scene(-10.0, false, |s, sun| {
                    s.insert(sun, at(minutes));
                })
            };
            let Some(noon) = draw(&at_time(720)) else { return };
            let midnight = draw(&at_time(0)).unwrap();
            let (day, night) = (brightness(&noon), brightness(&midnight));
            assert!(day > night * 2, "noon {day}, midnight {night}");
            assert!(night > 0, "the night isn't black");
        }

        #[test]
        fn clouds_show_in_the_sky_only_when_they_cover_some() {
            let looking_up = |clouds: Option<Clouds>| {
                scene(40.0, false, |s, sun| {
                    if let Some(c) = clouds {
                        s.insert(sun, c);
                    }
                })
            };
            let Some(clear) = draw(&looking_up(None)) else { return };
            let none = Clouds { coverage: Fx::ZERO, ..Clouds::default() };
            assert_eq!(draw(&looking_up(Some(none))).unwrap(), clear, "no coverage, no change");
            assert_eq!(draw(&looking_up(None)).unwrap(), clear, "the same frame twice");
            let cloudy = draw(&looking_up(Some(Clouds::default()))).unwrap();
            let changed =
                clear.chunks(4).zip(cloudy.chunks(4)).filter(|(a, b)| a[..3] != b[..3]).count();
            let pixels = clear.len() / 4;
            assert!(changed * 5 > pixels, "{changed} of {pixels} sky pixels changed");
        }

        #[test]
        fn cloud_shadows_darken_some_of_the_ground() {
            let from_above = |clouds: Option<Clouds>| {
                scene(-90.0, true, |s, sun| {
                    if let Some(c) = clouds {
                        s.insert(sun, c);
                    }
                })
            };
            let Some(open) = draw(&from_above(None)) else { return };
            let clouds = Clouds {
                height: Fx::from_px(60),
                scale: Fx::from_px(25),
                shadows: Fx::ONE,
                ..Clouds::default()
            };
            let shaded = draw(&from_above(Some(clouds))).unwrap();
            let (mut darker, mut brighter) = (0, 0);
            for (a, b) in open.chunks(4).zip(shaded.chunks(4)) {
                let (a, b) = (a[1] as i32, b[1] as i32);
                darker += usize::from(b + 8 < a);
                brighter += usize::from(b > a + 1);
            }
            let pixels = open.len() / 4;
            assert!(darker * 10 > pixels, "{darker} of {pixels} ground pixels in shadow");
            assert!(darker * 10 < pixels * 9, "not all of it: {darker} of {pixels}");
            assert_eq!(brighter, 0, "shadows only darken");
        }
    }
}
