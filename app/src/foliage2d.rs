//! 2D grass that sways, parts around what walks through it and can be cut:
//! the [`Foliage2D`] component, drawn with [`reign::foliage`].
//!
//! A strip of blades grows along the object's x, rooted at its y. Some
//! blades draw behind the characters (at the object's `z`) and some in
//! front (at `front_z`). Non-static bodies with a solid collider, and 2D
//! [`FoliageBender`]s, push the blades aside; with `cut_on_trigger`, a
//! trigger collider sweeping through (a sword's hitbox) cuts them to stubs
//! that grow back. A [`WindSway`] sprite with `interactive` set springs
//! aside the same way.
//!
//! All of it is drawing: the grass is never game state, steps in real time
//! and is in floats on purpose.

use std::collections::HashMap;

use reign::assets::{Handle, SpriteSheet};
use reign::core::Fx;
use reign::foliage::{BladeArt, Grass, GrassStyle, Plant, Spring};
use reign::render::{Color, Renderer, TextureId, Wind};
use reign::scene::{Component, ObjectId, Rgba8, Scene};
use serde::{Deserialize, Serialize};

use crate::physics::{BodyType, BoxCollider, CircleCollider, Rigidbody};
use crate::wind::{FoliageBender, WindSway};

/// A strip of grass along the object: `width` pixels wide, centred on it,
/// growing from its y. It sways in the scene's wind ([`crate::WindZone`]s,
/// or a breeze), parts around moving bodies and [`FoliageBender`]s, and
/// with `cut_on_trigger` is cut by trigger colliders sweeping through.
/// Blades are the sheet's sprites whose names start with `sprite`, or the
/// built-in tapered blades without a sheet. Only drawn: the game never
/// feels it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Foliage2D {
    /// Blades from this sheet; none draws the built-in blades.
    pub sheet: Handle<SpriteSheet>,
    /// Blades are the sheet's sprites whose names start with this; empty
    /// uses them all. Each sprite's root is its bottom edge.
    pub sprite: String,
    /// A blade's size in pixels; 0 keeps the sprite's own (the built-in
    /// blades are 4 by 14).
    pub blade_size: [u16; 2],
    /// The smallest and largest a blade grows, in percent of its size.
    #[reflect(range(10, 400))]
    pub min_scale: u16,
    #[reflect(range(10, 400))]
    pub max_scale: u16,
    /// The tint every blade takes. With a sheet, white keeps its colours.
    pub color: Rgba8,
    /// How much darker a blade can be, in percent, so the strip isn't one
    /// flat colour.
    #[reflect(range(0, 100))]
    pub color_variation: u8,
    /// How wide the strip is, in pixels.
    #[reflect(range(0, 4096))]
    pub width: u16,
    /// How many blades grow along it.
    #[reflect(range(0, 4000))]
    pub count: u16,
    /// How far roots spread above and below the object's y, in pixels.
    #[reflect(range(0, 64))]
    pub depth: u8,
    /// The share of blades, in percent, drawn in front of the characters.
    #[reflect(range(0, 100))]
    pub front_share: u8,
    /// The `z` the front blades draw at: above the characters.
    pub front_z: i32,
    /// How far the wind bends the blades, in percent.
    #[reflect(range(0, 400))]
    pub wind: u16,
    /// How much the tips shiver in gusts, in percent.
    #[reflect(range(0, 400))]
    pub flutter: u16,
    /// Stiffer blades lean less and swing back quicker, in percent.
    #[reflect(range(0, 100))]
    pub stiffness: u8,
    /// Pushed aside by moving bodies and [`FoliageBender`]s.
    pub interactive: bool,
    /// Trigger colliders sweeping through cut the blades.
    pub cut_on_trigger: bool,
    /// Seconds a cut blade takes to grow back; 0 never does.
    #[reflect(range(0, 600))]
    pub regrow: Fx,
    /// Grows the blades in other places.
    pub seed: u32,
}

impl Default for Foliage2D {
    fn default() -> Self {
        Foliage2D {
            sheet: Handle::NONE,
            sprite: String::new(),
            blade_size: [0, 0],
            min_scale: 70,
            max_scale: 130,
            color: Rgba8 { r: 92, g: 156, b: 68, a: 255 },
            color_variation: 25,
            width: 128,
            count: 60,
            depth: 6,
            front_share: 30,
            front_z: 10,
            wind: 100,
            flutter: 100,
            stiffness: 40,
            interactive: true,
            cut_on_trigger: false,
            regrow: Fx::from_px(4),
            seed: 0,
        }
    }
}

impl Foliage2D {
    /// Its style, for blades `size` pixels before scaling.
    fn style(&self, size: (f32, f32)) -> GrassStyle {
        let [w, h] = self.blade_size.map(f32::from);
        let blade = (if w > 0.0 { w } else { size.0 }, if h > 0.0 { h } else { size.1 });
        let low = f32::from(self.min_scale) / 100.0;
        let high = (f32::from(self.max_scale) / 100.0).max(low);
        let c = self.color;
        let width = f32::from(self.width).max(1.0);
        GrassStyle {
            density: f32::from(self.count) / width * 16.0,
            blade,
            scale: (low, high),
            color: Color::rgba8(c.r, c.g, c.b, c.a),
            color_variation: f32::from(self.color_variation) / 100.0,
            depth: f32::from(self.depth),
            front_share: f32::from(self.front_share) / 100.0,
            plant: Plant {
                bend: f32::from(self.wind) / 100.0,
                flutter: f32::from(self.flutter) / 100.0,
                stiffness: f32::from(self.stiffness) / 100.0,
                phase: 0.0,
            },
            interactive: self.interactive,
            regrow: self.regrow.to_f32(),
        }
    }
}

/// The blades a [`Foliage2D`] draws: a texture and its sprites' texel
/// rectangles, or `None` for the built-in blades.
pub type Blades = Option<(TextureId, Vec<[f32; 4]>)>;

/// The sprites of `sheet` a [`Foliage2D`] picks: those whose names start
/// with `prefix`, or all of them.
pub fn blade_rects(sheet: &SpriteSheet, prefix: &str) -> Vec<[f32; 4]> {
    sheet
        .sprites
        .iter()
        .filter(|s| s.name.starts_with(prefix))
        .map(|s| s.rect.map(|v| v as f32))
        .collect()
}

/// One strip, and what it was grown from.
struct Strip {
    from: Foliage2D,
    at: (f32, f32),
    blades: Blades,
    grass: Grass,
}

/// Something that pushes grass this frame.
#[derive(Clone, Copy, Debug)]
struct Pusher {
    key: u64,
    rect: [f32; 4],
    vx: f32,
}

/// The drawing state of every [`Foliage2D`] and interactive [`WindSway`]
/// sprite: blades, springs and the bodies seen last frame.
#[derive(Default)]
pub struct Foliage2DState {
    strips: HashMap<ObjectId, Strip>,
    springs: HashMap<ObjectId, Spring>,
    /// Where each pusher's and trigger's middle was last frame.
    last: HashMap<ObjectId, (f32, f32)>,
    pushers: Vec<Pusher>,
    /// Triggers that moved since last frame: what cuts.
    cutters: Vec<[f32; 4]>,
    time: Option<f32>,
    dt: f32,
}

/// The rectangle (x, y, w, h) of `id`'s solid or trigger collider at
/// `pos`, whichever `trigger` asks for.
fn collider_rect(scene: &Scene, id: ObjectId, pos: (f32, f32), trigger: bool) -> Option<[f32; 4]> {
    if let Some(b) = scene.get::<BoxCollider>(id).filter(|b| b.is_trigger == trigger) {
        let [w, h] = b.size.map(f32::from);
        let [ox, oy] = b.offset.map(f32::from);
        return Some([pos.0 + ox - w / 2.0, pos.1 + oy - h / 2.0, w, h]);
    }
    if let Some(c) = scene.get::<CircleCollider>(id).filter(|c| c.is_trigger == trigger) {
        let r = f32::from(c.radius);
        let [ox, oy] = c.offset.map(f32::from);
        return Some([pos.0 + ox - r, pos.1 + oy - r, 2.0 * r, 2.0 * r]);
    }
    None
}

/// The signed 2D wind at `x`: its strength along x (a breeze about 0.6),
/// as [`reign::foliage::wind_lean`] takes it.
pub fn wind_along(wind: &Wind, x: f32, time: f32) -> f32 {
    crate::wind::wind_2d(wind, x, time)
}

impl Foliage2DState {
    /// Whether the scene has anything this draws or steps.
    pub fn wanted(scene: &Scene) -> bool {
        scene.iter::<Foliage2D>().next().is_some()
            || scene.iter::<WindSway>().any(|(_, s)| s.interactive)
    }

    /// Starts a frame at wind clock `time`: what pushes and cuts, and how
    /// long since the last frame. Drawing the same frame twice (two views)
    /// moves nothing the second time.
    pub fn begin(&mut self, scene: &Scene, time: f32) {
        self.dt = self.time.map_or(0.0, |t| time - t).clamp(0.0, 0.25);
        self.time = Some(time);
        let mut seen = HashMap::new();
        let mut pushers = Vec::new();
        let mut cutters = Vec::new();
        let middle = |r: [f32; 4]| (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        for (id, rb) in scene.iter::<Rigidbody>() {
            if rb.body_type == BodyType::Static {
                continue;
            }
            let p = scene.world_position(id);
            let pos = (p.x.to_f32(), p.y.to_f32());
            if let Some(rect) = collider_rect(scene, id, pos, false) {
                pushers.push((id, rect));
            }
        }
        for (id, b) in scene.iter::<FoliageBender>() {
            if scene.get::<crate::Transform3D>(id).is_some() {
                continue;
            }
            let p = scene.world_position(id);
            let r = b.radius.to_f32() * 16.0;
            pushers.push((id, [p.x.to_f32() - r, p.y.to_f32() - r, 2.0 * r, 2.0 * r]));
        }
        let dt = self.dt;
        self.pushers = pushers
            .into_iter()
            .map(|(id, rect)| {
                let now = middle(rect);
                let vx = match self.last.get(&id) {
                    Some(&(x, _)) if dt > 0.0 => (now.0 - x) / dt,
                    _ => 0.0,
                };
                seen.insert(id, now);
                Pusher { key: (u64::from(id.generation) << 32) | u64::from(id.index), rect, vx }
            })
            .collect();
        let cut = scene.iter::<Foliage2D>().any(|(_, f)| f.cut_on_trigger);
        if cut {
            for (id, _) in scene.iter::<Rigidbody>() {
                let p = scene.world_position(id);
                let pos = (p.x.to_f32(), p.y.to_f32());
                if let Some(rect) = collider_rect(scene, id, pos, true) {
                    let now = middle(rect);
                    let moved = self.last.get(&id).is_some_and(|&(x, y)| x != now.0 || y != now.1);
                    if moved {
                        cutters.push(rect);
                    }
                    seen.insert(id, now);
                }
            }
            // Triggers without a body: a hitbox a script moves.
            for (id, _) in scene.iter::<BoxCollider>().filter(|(_, b)| b.is_trigger) {
                if scene.get::<Rigidbody>(id).is_some() {
                    continue;
                }
                let p = scene.world_position(id);
                if let Some(rect) = collider_rect(scene, id, (p.x.to_f32(), p.y.to_f32()), true) {
                    let now = middle(rect);
                    let moved = self.last.get(&id).is_some_and(|&(x, y)| x != now.0 || y != now.1);
                    if moved {
                        cutters.push(rect);
                    }
                    seen.insert(id, now);
                }
            }
        }
        self.cutters = cutters;
        // A second view of the same frame keeps last frame's positions.
        if dt > 0.0 || self.last.is_empty() {
            self.last = seen;
        }
    }

    /// Grows `id`'s strip afresh if it or its blades changed, then moves
    /// it on a frame in `wind` (signed, as [`wind_along`] gives it).
    pub fn step(&mut self, id: ObjectId, f: &Foliage2D, at: (f32, f32), blades: Blades, wind: f32) {
        let fresh = match self.strips.get(&id) {
            Some(s) => s.from != *f || s.at != at || s.blades != blades,
            None => true,
        };
        if fresh {
            let size =
                blades.as_ref().and_then(|(_, r)| r.first()).map_or((4.0, 14.0), |r| (r[2], r[3]));
            let half = f32::from(f.width) / 2.0;
            let mut grass = Grass::new(at.0 - half, at.1, f32::from(f.width))
                .with_style(f.style(size))
                .with_seed(u64::from(f.seed));
            if let Some((texture, rects)) = &blades
                && !rects.is_empty()
            {
                grass = grass.with_art(BladeArt::new(*texture, rects.clone()));
            }
            let strip = Strip { from: f.clone(), at, blades, grass };
            self.strips.insert(id, strip);
        }
        let Some(strip) = self.strips.get_mut(&id) else { return };
        let grass = &mut strip.grass;
        grass.set_wind(wind);
        let (left, right) = (grass.x - 32.0, grass.x + grass.w + 32.0);
        for p in &self.pushers {
            if p.rect[0] + p.rect[2] >= left && p.rect[0] <= right {
                grass.touch(p.key, p.rect[0], p.rect[1], p.rect[2], p.rect[3]);
            }
        }
        if f.cut_on_trigger {
            for c in &self.cutters {
                grass.cut(c[0], c[1], c[2], c[3]);
            }
        }
        // The first frame settles it where it stands.
        grass.step(if fresh { 1.0 / 120.0 } else { self.dt });
    }

    /// Forgets strips and springs whose objects are gone.
    pub fn retain(&mut self, scene: &Scene) {
        self.strips.retain(|&id, _| scene.get::<Foliage2D>(id).is_some());
        self.springs.retain(|&id, _| scene.get::<WindSway>(id).is_some());
    }

    /// Draws `id`'s blades behind the characters, or in front, those
    /// within the view's x range.
    pub fn draw(&mut self, r: &mut Renderer, id: ObjectId, front: bool, view: [f32; 4]) {
        if let Some(strip) = self.strips.get_mut(&id) {
            let (from, to) = (view[0] - 16.0, view[0] + view[2] + 16.0);
            if front {
                strip.grass.draw_front(r, from, to);
            } else {
                strip.grass.draw_back(r, from, to);
            }
        }
    }

    /// How far an interactive [`WindSway`] sprite rooted at (`x`, `base`)
    /// and `height` tall leans this frame, in pixels at its top: `wind`
    /// (its lean in the wind alone, in pixels) plus what pushes it, carried
    /// by a spring.
    pub fn lean(
        &mut self,
        id: ObjectId,
        x: f32,
        base: f32,
        height: f32,
        wind: f32,
        stiffness: f32,
    ) -> f32 {
        if height <= 0.0 {
            return 0.0;
        }
        let mut pushed = 0.0f32;
        for p in &self.pushers {
            let [bx, by, bw, bh] = p.rect;
            let push = reign::foliage::push(x, base, height, bx, by, bw, bh, p.vx);
            if push.abs() > pushed.abs() {
                pushed = push;
            }
        }
        let share = 1.0 - pushed.abs() / reign::foliage::MAX_LEAN;
        let target = wind / height * share + pushed;
        let spring = self.springs.entry(id).or_default();
        spring.step(target, stiffness, if spring.settled() { self.dt } else { 0.0 });
        // A sprite can't shorten as it bends, so it leans less far than grass.
        spring.lean.clamp(-0.8, 0.8) * height
    }
}
