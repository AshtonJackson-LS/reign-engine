//! 2D foliage: grass and plants that sway in the wind, part around the
//! bodies that move through them, and can be cut.
//!
//! A [`Grass`] is a strip of blades growing from a ground line: from `x` to
//! `x + w`, rooted at `ground` (world pixels, y down). Each blade is a
//! sprite whose top edge leans while its base stays put, driven by a small
//! spring: the wind sets where it wants to lean, and the bodies near it
//! push it aside. Tell it where the bodies are each frame with
//! [`Grass::touch`] (a rectangle per body, the same as reactive water), cut
//! it with [`Grass::cut`] (a sword's swing: blades in the rectangle drop to
//! stubs and grow back), step it with [`Grass::step`] and draw it in two
//! passes: [`Grass::draw_back`] before the characters and
//! [`Grass::draw_front`] after them, so some blades stand in front.
//!
//! How the blades look is a [`BladeArt`] (a texture and the blade sprites
//! in it) and how they grow, move and react is their [`GrassStyle`].
//! Without art, grass draws a built-in set of tapered blades tinted by the
//! style's colour.
//!
//! For a single plant (a reed, a bush sprite), [`wind_lean`] gives how far
//! it leans in the wind, [`push`] how far a body pushes it, and a [`Spring`]
//! carries it there with a little overshoot.
//!
//! Foliage is presentation only. It steps in real time, never feeds back
//! into the simulation, and makes its own random numbers from its seed, so
//! it can't change what a replay or an online game does.

use reign_render::{Color, Renderer, TextureId};

#[cfg(test)]
mod tests;

/// The farthest a blade leans: its top moves this many times its height
/// sideways. Past 1 it lies nearly flat.
pub const MAX_LEAN: f32 = 1.2;

/// How much of a cut blade is left, as a share of its height.
pub const STUB: f32 = 0.25;

/// How far beyond its edges a body still pushes, as a share of the blade's
/// height: blades lean away before it reaches them.
const REACH: f32 = 0.6;

/// How a plant moves in the wind. The [`Default`] suits grass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plant {
    /// How far the wind bends it. 1 is grass's usual lean.
    pub bend: f32,
    /// How much its tip shivers in gusts. 1 is grass's usual flutter.
    pub flutter: f32,
    /// 0 is limp and quick to lean; 1 is stiff, slow and leans little.
    pub stiffness: f32,
    /// Where in the wind's rocking it starts, 0 to 1, so neighbours don't
    /// move in step. Grass sets one per blade.
    pub phase: f32,
}

impl Default for Plant {
    fn default() -> Self {
        Plant { bend: 1.0, flutter: 1.0, stiffness: 0.4, phase: 0.0 }
    }
}

/// How far a plant at `x` leans in a wind of `wind` (a breeze is about
/// 0.6; negative blows to the left), `time` seconds on: its top's sideways
/// shift as a share of its height. It rocks slowly and its tip shivers;
/// where along x it stands shifts its rhythm.
pub fn wind_lean(wind: f32, x: f32, time: f32, plant: &Plant) -> f32 {
    let strength = wind.abs().min(4.0);
    if strength < 1e-4 {
        return 0.0;
    }
    let way = wind.signum();
    let spot = ((x * 0.0613).sin() * 43758.547).fract().abs();
    let phase = (plant.phase + spot) * std::f32::consts::TAU;
    let s = plant.stiffness.clamp(0.0, 1.0);
    let rate = 1.6 + (0.55 - 1.6) * s;
    let rock = 0.6 * (time * rate + phase).sin() + 0.25 * (time * rate * 2.13 + phase * 1.7).sin();
    let lean = strength * plant.bend * (1.0 - 0.75 * s) * 0.18;
    let quick = time * (7.0 + 4.0 * strength) * (1.0 - 0.3 * s);
    let shiver = 0.6 * (quick + phase).sin() + 0.4 * (quick * 1.73 + phase * 1.31).sin();
    let flutter = plant.flutter * (0.15 + 0.35 * strength) * 0.05 * shiver;
    way * lean * (0.7 + 0.45 * rock) + flutter
}

/// How far a body pushes a plant rooted at (`x`, `base`) and `height`
/// tall: its lean, as in [`wind_lean`], or 0 where the body doesn't reach
/// it. The body is the rectangle (`bx`, `by`, `bw`, `bh`), moving `vx`
/// pixels a second. A plant under a body lies flat away from its middle;
/// one just beyond its edge leans away; a fast body sweeps plants the way
/// it's going.
#[allow(clippy::too_many_arguments)]
pub fn push(x: f32, base: f32, height: f32, bx: f32, by: f32, bw: f32, bh: f32, vx: f32) -> f32 {
    let top = base - height;
    // Only a body down among the blades: from their tips to their roots.
    if by + bh <= top || by >= base + 2.0 || height <= 0.0 {
        return 0.0;
    }
    let half = bw / 2.0;
    let d = x - (bx + half);
    let reach = (height * REACH).max(3.0);
    let from_edge = d.abs() - half;
    if from_edge > reach {
        return 0.0;
    }
    // How far down the blade the body comes: a foot on the ground bends it
    // all the way, a body brushing the tips only a little.
    let depth = ((by + bh - top) / height).clamp(0.0, 1.0);
    let near = if from_edge <= 0.0 { 1.0 } else { 0.6 * (1.0 - from_edge / reach) };
    let side = if d.abs() < 0.5 { if vx < 0.0 { -1.0 } else { 1.0 } } else { d.signum() };
    let sweep = (vx / 240.0).clamp(-0.5, 0.5);
    ((side * 0.95 + sweep) * MAX_LEAN * depth * near).clamp(-MAX_LEAN, MAX_LEAN)
}

/// A lean that springs toward where it's pushed, overshoots a little and
/// settles: a plant's motion. Its first step jumps straight there, so
/// grass doesn't wobble into place when it appears.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    /// How far it leans now, as in [`wind_lean`].
    pub lean: f32,
    /// How fast the lean changes, per second.
    pub speed: f32,
    settled: bool,
}

impl Spring {
    /// Moves `dt` seconds on toward `target`. `stiffness` (0 to 1) is how
    /// quickly it swings back. A step of more than a tenth of a second (a
    /// hitch, a game paused) jumps straight to the target.
    pub fn step(&mut self, target: f32, stiffness: f32, dt: f32) {
        let target = target.clamp(-MAX_LEAN, MAX_LEAN);
        if !self.settled || dt > 0.1 {
            *self = Spring { lean: target, speed: 0.0, settled: true };
            return;
        }
        if dt <= 0.0 {
            return;
        }
        let omega = 10.0 + 20.0 * stiffness.clamp(0.0, 1.0);
        let damping = 2.0 * 0.22 * omega;
        let steps = (dt * 120.0).ceil().max(1.0);
        let h = dt / steps;
        for _ in 0..steps as usize {
            let accel = -omega * omega * (self.lean - target) - damping * self.speed;
            self.speed += accel * h;
            self.lean += self.speed * h;
        }
        if self.lean.abs() > MAX_LEAN {
            self.lean = self.lean.clamp(-MAX_LEAN, MAX_LEAN);
            self.speed = 0.0;
        }
    }

    /// Whether it has taken its first step.
    pub fn settled(&self) -> bool {
        self.settled
    }
}

/// What blades look like: a texture and the blade sprites in it, each a
/// texel rectangle (x, y, w, h) with the blade's root at its bottom edge
/// and its tip at the top. Each blade picks one.
#[derive(Clone, Debug, PartialEq)]
pub struct BladeArt {
    pub texture: TextureId,
    pub sprites: Vec<[f32; 4]>,
}

impl BladeArt {
    /// Blades from `sprites` in `texture`.
    pub fn new(texture: TextureId, sprites: Vec<[f32; 4]>) -> Self {
        BladeArt { texture, sprites }
    }

    /// The built-in blades: three white tapered shapes, wide, middling and
    /// thin, shaded darker at the root. The style's colour tints them.
    pub fn builtin(r: &mut Renderer) -> Self {
        let (rgba, w, h, sprites) = builtin_pixels();
        BladeArt { texture: r.load_texture(&rgba, w, h), sprites }
    }
}

/// The built-in blades' pixels: (RGBA, width, height, sprite rectangles).
fn builtin_pixels() -> (Vec<u8>, u32, u32, Vec<[f32; 4]>) {
    const W: usize = 16;
    const H: usize = 16;
    let mut rgba = vec![0u8; W * H * 4];
    // (cell x, widest, lean of the tip in pixels)
    let shapes = [(0usize, 5.0f32, 1.0f32), (5, 4.0, -1.0), (10, 3.0, 1.5)];
    for &(cx, widest, curl) in &shapes {
        for row in 0..H {
            // t: 0 at the tip (row 0), 1 at the root.
            let t = (row as f32 + 0.5) / H as f32;
            let width = (widest * t.powf(0.8)).max(1.0);
            let centre = widest / 2.0 + curl * (1.0 - t) * (1.0 - t);
            let shade = (0.62 + 0.38 * (1.0 - t)) * 255.0;
            for col in 0..5usize {
                let middle = col as f32 + 0.5;
                if (middle - centre).abs() <= width / 2.0 {
                    let i = (row * W + cx + col) * 4;
                    rgba[i..i + 4].copy_from_slice(&[shade as u8, shade as u8, shade as u8, 255]);
                }
            }
        }
    }
    let sprites = shapes.iter().map(|&(cx, _, _)| [cx as f32, 0.0, 5.0, H as f32]).collect();
    (rgba, W as u32, H as u32, sprites)
}

/// How a strip of grass grows, moves and reacts. The [`Default`] is short
/// green grass for characters a couple of tiles tall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrassStyle {
    /// Blades for every 16 pixels along the strip.
    pub density: f32,
    /// A blade's size in pixels (width, height) before scaling.
    pub blade: (f32, f32),
    /// The smallest and largest a blade grows, as a share of `blade`.
    pub scale: (f32, f32),
    /// The tint every blade takes.
    pub color: Color,
    /// How much darker a blade can be than `color`, 0 to 1, so the strip
    /// isn't one flat colour.
    pub color_variation: f32,
    /// How far roots spread above and below the ground line, in pixels:
    /// blades behind sit higher, blades in front lower.
    pub depth: f32,
    /// The share of blades, 0 to 1, drawn in front of the characters.
    pub front_share: f32,
    /// How the blades move in the wind.
    pub plant: Plant,
    /// Whether bodies push the blades aside.
    pub interactive: bool,
    /// Seconds a cut blade takes to grow back; 0 never does.
    pub regrow: f32,
}

impl Default for GrassStyle {
    fn default() -> Self {
        GrassStyle {
            density: 7.0,
            blade: (4.0, 14.0),
            scale: (0.7, 1.3),
            color: Color::rgb8(92, 156, 68),
            color_variation: 0.25,
            depth: 6.0,
            front_share: 0.3,
            plant: Plant::default(),
            interactive: true,
            regrow: 4.0,
        }
    }
}

/// One blade, where it is and how it's moving.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Blade {
    x: f32,
    base: f32,
    w: f32,
    h: f32,
    sprite: usize,
    flip: bool,
    tint: Color,
    front: bool,
    phase: f32,
    stiffness: f32,
    spring: Spring,
    /// 1 is whole; after a cut it climbs from 0 back to 1.
    growth: f32,
}

/// A blade as [`Grass::blades`] shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BladeInfo {
    /// Where its root is.
    pub x: f32,
    pub base: f32,
    /// How tall it is now (shorter while cut).
    pub height: f32,
    /// How far it leans, as in [`wind_lean`].
    pub lean: f32,
    /// Whether it draws in front of the characters.
    pub front: bool,
    /// Whether it's grown whole (not cut, or grown back).
    pub whole: bool,
}

/// A body touching the grass, tracked across frames for its speed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Body {
    key: u64,
    rect: [f32; 4],
    /// Its middle at the last step, if it was there.
    last: Option<f32>,
    vx: f32,
    fresh: bool,
}

/// A strip of grass. See the [crate docs](crate).
#[derive(Clone, Debug)]
pub struct Grass {
    /// Where the strip starts, in world pixels.
    pub x: f32,
    /// The ground line the blades grow from (y grows downward).
    pub ground: f32,
    /// How long the strip is.
    pub w: f32,
    style: GrassStyle,
    art: Option<BladeArt>,
    seed: u64,
    /// The blades, back to front: in drawing order.
    blades: Vec<Blade>,
    bodies: Vec<Body>,
    wind: f32,
    time: f32,
}

impl Grass {
    /// A strip of grass from `x` to `x + w`, growing from `ground`, in the
    /// default style, art and a breeze.
    pub fn new(x: f32, ground: f32, w: f32) -> Self {
        let mut grass = Grass {
            x,
            ground,
            w,
            style: GrassStyle::default(),
            art: None,
            seed: 0,
            blades: Vec::new(),
            bodies: Vec::new(),
            wind: 0.6,
            time: 0.0,
        };
        grass.grow();
        grass
    }

    /// The same strip in `style`.
    pub fn with_style(mut self, style: GrassStyle) -> Self {
        self.style = style;
        self.grow();
        self
    }

    /// The same strip drawn with `art`.
    pub fn with_art(mut self, art: BladeArt) -> Self {
        self.art = Some(art);
        self.grow();
        self
    }

    /// The same strip grown from another seed: the same style, blades in
    /// other places.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self.grow();
        self
    }

    /// Its style.
    pub fn style(&self) -> &GrassStyle {
        &self.style
    }

    /// Sets the wind it sways in: a breeze is about 0.6, a storm 2 or
    /// more, 0 is still air; negative blows to the left. It takes effect
    /// gradually, as the blades spring toward it.
    pub fn set_wind(&mut self, wind: f32) {
        self.wind = wind;
    }

    /// The wind it sways in.
    pub fn wind(&self) -> f32 {
        self.wind
    }

    /// Lays the blades out afresh from the style, art and seed.
    fn grow(&mut self) {
        let s = self.style;
        let sprites = self.art.as_ref().map_or(3, |a| a.sprites.len().max(1));
        let mut rng = Rng(self.seed ^ 0x9e37_79b9_7f4a_7c15);
        let count = (self.w.max(0.0) / 16.0 * s.density.max(0.0)).round() as usize;
        let mut blades = Vec::with_capacity(count);
        for i in 0..count {
            // Spread evenly, then jittered, so there are no bald patches.
            let x = self.x + (i as f32 + rng.next()) * self.w / count as f32;
            let size = s.scale.0 + (s.scale.1 - s.scale.0) * rng.next();
            let front = rng.next() < s.front_share;
            let depth = rng.next() * s.depth / 2.0;
            let base = if front { self.ground + depth } else { self.ground - depth };
            let shade = 1.0 - s.color_variation.clamp(0.0, 1.0) * rng.next();
            let tint = Color {
                r: s.color.r * shade,
                g: s.color.g * shade,
                b: s.color.b * shade,
                a: s.color.a,
            };
            blades.push(Blade {
                x,
                base,
                w: s.blade.0 * (0.85 + 0.3 * rng.next()),
                h: s.blade.1 * size,
                sprite: (rng.next() * sprites as f32) as usize % sprites,
                flip: rng.next() < 0.5,
                tint,
                front,
                phase: rng.next(),
                stiffness: (s.plant.stiffness + 0.2 * (rng.next() - 0.5)).clamp(0.0, 1.0),
                spring: Spring::default(),
                growth: 1.0,
            });
        }
        // Back to front: higher roots first.
        blades.sort_by(|a, b| a.base.total_cmp(&b.base));
        self.blades = blades;
    }

    /// Tells it a body is at the rectangle (`x`, `y`, `w`, `h`) this frame.
    /// `key` names the body from frame to frame, so it can tell how fast
    /// it's moving; call this for every body near the grass before each
    /// [`Grass::step`]. A body not touched before a step is forgotten.
    pub fn touch(&mut self, key: u64, x: f32, y: f32, w: f32, h: f32) {
        let rect = [x, y, w, h];
        match self.bodies.iter_mut().find(|b| b.key == key) {
            Some(b) => {
                b.rect = rect;
                b.fresh = true;
            }
            None => self.bodies.push(Body { key, rect, last: None, vx: 0.0, fresh: true }),
        }
    }

    /// Cuts the blades in the rectangle (`x`, `y`, `w`, `h`), a sword's
    /// swing say, down to stubs that grow back. How many were cut.
    pub fn cut(&mut self, x: f32, y: f32, w: f32, h: f32) -> usize {
        let mut cut = 0;
        for b in &mut self.blades {
            let height = b.h * height_share(b.growth);
            let reaches = b.base > y && b.base - height < y + h;
            if b.x >= x && b.x <= x + w && reaches && b.growth > STUB + 0.05 {
                b.growth = 0.0;
                cut += 1;
            }
        }
        cut
    }

    /// Moves it on `dt` seconds: the bodies touched since the last step
    /// push the blades, the wind sways them, cut blades grow.
    pub fn step(&mut self, dt: f32) {
        self.time += dt;
        if dt > 0.0 {
            self.bodies.retain(|b| b.fresh);
            for b in &mut self.bodies {
                let middle = b.rect[0] + b.rect[2] / 2.0;
                b.vx = b.last.map_or(0.0, |last| (middle - last) / dt);
                b.last = Some(middle);
                b.fresh = false;
            }
        }
        let style = self.style;
        let regrow = if style.regrow > 0.0 { dt / style.regrow } else { 0.0 };
        for b in &mut self.blades {
            if b.growth < 1.0 {
                b.growth = (b.growth + regrow).min(1.0);
            }
            let plant = Plant { phase: b.phase, stiffness: b.stiffness, ..style.plant };
            let wind = wind_lean(self.wind, b.x, self.time, &plant);
            let height = b.h * height_share(b.growth);
            let mut pushed = 0.0f32;
            if style.interactive {
                for body in &self.bodies {
                    let [bx, by, bw, bh] = body.rect;
                    let p = push(b.x, b.base, height, bx, by, bw, bh, body.vx);
                    if p.abs() > pushed.abs() {
                        pushed = p;
                    }
                }
            }
            // Pushed hard, the wind hardly shows.
            let share = 1.0 - pushed.abs() / MAX_LEAN;
            b.spring.step(wind * share + pushed, b.stiffness, dt);
        }
    }

    /// Draws the blades behind the characters, those rooted between
    /// `from_x` and `to_x` (the view, plus a margin). Draw it before them.
    pub fn draw_back(&mut self, r: &mut Renderer, from_x: f32, to_x: f32) {
        self.draw(r, false, from_x, to_x);
    }

    /// Draws the blades in front of the characters. Draw it after them.
    pub fn draw_front(&mut self, r: &mut Renderer, from_x: f32, to_x: f32) {
        self.draw(r, true, from_x, to_x);
    }

    fn draw(&mut self, r: &mut Renderer, front: bool, from_x: f32, to_x: f32) {
        if self.art.is_none() {
            self.art = Some(BladeArt::builtin(r));
        }
        let Some(art) = &self.art else { return };
        if art.sprites.is_empty() {
            return;
        }
        for b in self.blades.iter().filter(|b| b.front == front) {
            if b.x < from_x || b.x > to_x {
                continue;
            }
            let lean = b.spring.lean;
            let share = height_share(b.growth);
            // A leaning blade's tip comes down, as if it bent.
            let h = b.h * share * (1.0 - 0.3 * lean * lean).max(0.45);
            let src = art.sprites[b.sprite.min(art.sprites.len() - 1)];
            // A stub shows the bottom of the blade, cut across.
            let src = [src[0], src[1] + src[3] * (1.0 - share), src[2], src[3] * share];
            r.sprite(art.texture, src, b.x - b.w / 2.0, b.base - h, b.w, h, b.flip, b.tint);
            r.sway_sprite(lean * h);
        }
    }

    /// Every blade as it is now, back to front.
    pub fn blades(&self) -> impl Iterator<Item = BladeInfo> + '_ {
        self.blades.iter().map(|b| BladeInfo {
            x: b.x,
            base: b.base,
            height: b.h * height_share(b.growth),
            lean: b.spring.lean,
            front: b.front,
            whole: b.growth >= 1.0,
        })
    }
}

/// How tall a blade growing back stands, as a share of its full height:
/// from a stub, easing in.
fn height_share(growth: f32) -> f32 {
    let g = growth.clamp(0.0, 1.0);
    STUB + (1.0 - STUB) * g * g * (3.0 - 2.0 * g)
}

/// Grass's own random numbers: a 64-bit mix, 0 to 1.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}
