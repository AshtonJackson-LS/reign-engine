//! Rigidbodies, box and circle colliders between scene objects.
//!
//! Deterministic, like the rest of the simulation: positions and velocities
//! are fixed-point, and each tick moves bodies one whole pixel at a time
//! (x, then y) and stops at the first pixel that would overlap another
//! collider, so nothing tunnels through thin geometry.
//!
//! - An object with a [`BoxCollider`] or [`CircleCollider`] and no
//!   [`Rigidbody`] is static scenery: it blocks, but never moves.
//! - A **Dynamic** rigidbody falls with gravity, keeps its velocity, and
//!   stops (or bounces) when it hits a collider.
//! - A **Kinematic** rigidbody moves by its velocity alone, through
//!   anything, and pushes nothing, but dynamic bodies collide with it.
//! - A **Static** rigidbody never moves.
//!
//! A collider on a child object without a Rigidbody of its own belongs to
//! the nearest ancestor that has one, like a compound collider in Unity:
//! it moves with that body, its hits stop that body, and it never collides
//! with the body's other colliders. Contacts name the child; the runtime
//! also tells the body (see `physics_system` in `runtime.rs`).
//!
//! Surfaces: `friction` and `bounciness` are percents, on the Rigidbody
//! and on each collider. Where two surfaces meet, the larger value of each
//! wins (Unity's "Maximum" combine), so the defaults (0) leave a body's own
//! `bounciness` in charge and bodies sliding as they always have. Friction
//! slows a body standing on something by `friction`% of its gravity: at
//! 100 it loses 640 px/s of sideways speed per second.
//!
//! Circles roll: a circle resting on a corner, another circle or a slope
//! slides off it, downhill, rather than balancing there.
//!
//! Colliders stretch with their object's world scale (a circle by its
//! larger axis), and their offsets turn with it, but boxes stay upright:
//! a box turned a quarter turn swaps its width and height, and other angles
//! don't turn it. Tilemap colliders ignore rotation and scale.
//!
//! Moving bodies only test the colliders near them: a grid of 64-pixel
//! cells (see `physics_broad.rs`) finds what each body could reach this
//! tick, and what each collider could touch afterwards, so a scene's cost
//! grows with how crowded it is, not with its size.
//!
//! Dynamic bodies move in object-id order, each seeing the others where
//! they already are this tick, so stacks settle the same way every time.
//!
//! A [`TilemapCollider`] makes the tilemap of the object's
//! [`TilemapRenderer`] solid: the asset's collision layer, on a grid of
//! [`TILE`]-pixel cells with its top-left at the object's position. `#`
//! cells block like box colliders; `-` cells are one-way platforms, solid
//! only to a body coming down onto their top edge (unless it's dropping
//! through, see [`Rigidbody::drop_through`]). `/` and `\` are 45° slopes:
//! the floor rises to the right in `/` and to the left in `\`, and bodies
//! walk up and down them.

use std::collections::BTreeMap;
use std::sync::Arc;

use reign::assets::{Handle, Tilemap};
use reign::core::{Fx, FxVec2, TICK_HZ};
use reign::scene::{Bounds, Component, ObjectId, Reflect, Scene, WorldTransform};
use serde::{Deserialize, Serialize};

use crate::DB;
use crate::components::TilemapRenderer;

#[path = "physics_broad.rs"]
mod broad;
use broad::Broad;

/// A tilemap cell's width and height in world pixels.
pub const TILE: i32 = reign::physics::TILE;

/// Downward pull in world pixels per second squared, before a body's
/// `gravity_scale`.
pub const GRAVITY: i32 = 640;
/// How many ticks `ctx.drop_through` lets a body fall through one-way
/// platforms: a quarter of a second.
pub const DROP_THROUGH_TICKS: u16 = (TICK_HZ / 4) as u16;
/// A collider with no size and nothing to fit is this big.
const DEFAULT_SIZE: [i32; 2] = [16, 16];
/// Bounces slower than this (px/s) come to rest instead.
const REST_SPEED: i32 = 24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum BodyType {
    /// Falls, collides and bounces.
    #[default]
    Dynamic,
    /// Moves by its velocity only; blocks dynamic bodies.
    Kinematic,
    /// Never moves.
    Static,
}

/// Makes an object move under physics. Needs a collider to collide: a
/// [`BoxCollider`] or [`CircleCollider`] on it or on a child object.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Rigidbody {
    pub body_type: BodyType,
    /// Multiplies gravity: 0 floats, 2 falls twice as hard, -1 rises.
    pub gravity_scale: Fx,
    /// World pixels per second; set it to launch the body.
    pub velocity: FxVec2,
    /// Percent of speed kept when it hits something. The surface's own
    /// bounciness counts if it's higher.
    #[reflect(range(0, 100))]
    pub bounciness: u8,
    /// Percent: how hard it grips what it stands on. 0 slides forever; 100
    /// loses 640 px/s of sideways speed a second. The surface's own
    /// friction counts if it's higher.
    #[reflect(range(0, 100))]
    pub friction: u8,
    /// Standing on something: its last fall this tick was stopped. Set by
    /// physics each tick, for scripts to read.
    #[reflect(read_only)]
    pub grounded: bool,
    /// Ticks left in which one-way platforms don't catch it. Set by
    /// `ctx.drop_through`; counts down each tick.
    #[reflect(read_only)]
    pub drop_through: u16,
}

impl Default for Rigidbody {
    fn default() -> Self {
        Rigidbody {
            body_type: BodyType::Dynamic,
            gravity_scale: Fx::ONE,
            velocity: FxVec2::ZERO,
            bounciness: 0,
            friction: 0,
            grounded: false,
            drop_through: 0,
        }
    }
}

/// A solid box centred on the object's position (plus `offset`). A size
/// of 0 fits the object's sprite.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
#[component(bounds = "BoxCollider::bounds_hint")]
pub struct BoxCollider {
    pub size: [u16; 2],
    pub offset: [i16; 2],
    /// Blocks nothing; reports overlaps as trigger events instead.
    pub is_trigger: bool,
    /// Which layer (0-31) this collider is on. Name layers in Project
    /// Settings.
    #[reflect(range(0, 31), layer)]
    pub layer: u8,
    /// The layers it collides with, one bit each (bit 0 is layer 0). Two
    /// colliders interact only if each one's mask has the other's layer.
    #[reflect(layer_mask)]
    pub mask: u32,
    /// A platform: solid only to a body coming down onto its top edge, and
    /// not to one dropping through (`ctx.drop_through`).
    pub one_way: bool,
    /// Percent: how hard bodies standing on it grip it (the larger of its
    /// and theirs counts).
    #[reflect(range(0, 100))]
    pub friction: u8,
    /// Percent of speed a body keeps when it hits this (the larger of its
    /// and the body's counts).
    #[reflect(range(0, 100))]
    pub bounciness: u8,
}

impl Default for BoxCollider {
    fn default() -> Self {
        BoxCollider {
            size: [0, 0],
            offset: [0, 0],
            is_trigger: false,
            layer: 0,
            mask: u32::MAX,
            one_way: false,
            friction: 0,
            bounciness: 0,
        }
    }
}

impl BoxCollider {
    /// Sized, offset or otherwise like the default.
    pub fn sized(w: u16, h: u16) -> Self {
        BoxCollider { size: [w, h], ..BoxCollider::default() }
    }

    fn bounds_hint(&self) -> Option<Bounds> {
        let [w, h] = self.size.map(i32::from);
        let [ox, oy] = self.offset.map(i32::from);
        (w > 0 && h > 0).then(|| Bounds::new(ox - w / 2, oy - h / 2, w, h))
    }
}

/// A solid circle centred on the object's position (plus `offset`). A
/// radius of 0 fits half the sprite's smaller side. Circles roll off
/// corners, other circles and slopes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
#[component(bounds = "CircleCollider::bounds_hint")]
pub struct CircleCollider {
    /// In world pixels.
    pub radius: u16,
    pub offset: [i16; 2],
    /// Blocks nothing; reports overlaps as trigger events instead.
    pub is_trigger: bool,
    /// Which layer (0-31) this collider is on. Name layers in Project
    /// Settings.
    #[reflect(range(0, 31), layer)]
    pub layer: u8,
    /// The layers it collides with, one bit each (bit 0 is layer 0).
    #[reflect(layer_mask)]
    pub mask: u32,
    /// Percent: how hard bodies standing on it grip it (the larger of its
    /// and theirs counts).
    #[reflect(range(0, 100))]
    pub friction: u8,
    /// Percent of speed a body keeps when it hits this (the larger of its
    /// and the body's counts).
    #[reflect(range(0, 100))]
    pub bounciness: u8,
}

impl Default for CircleCollider {
    fn default() -> Self {
        CircleCollider {
            radius: 0,
            offset: [0, 0],
            is_trigger: false,
            layer: 0,
            mask: u32::MAX,
            friction: 0,
            bounciness: 0,
        }
    }
}

impl CircleCollider {
    /// This radius, otherwise like the default.
    pub fn radius(r: u16) -> Self {
        CircleCollider { radius: r, ..CircleCollider::default() }
    }

    fn bounds_hint(&self) -> Option<Bounds> {
        let r = i32::from(self.radius);
        let [ox, oy] = self.offset.map(i32::from);
        (r > 0).then(|| Bounds::new(ox - r, oy - r, 2 * r, 2 * r))
    }
}

/// Makes the tilemap drawn by the object's [`TilemapRenderer`] solid:
/// `#` tiles block rigidbodies, `-` tiles are one-way platforms, `/` and
/// `\` are slopes. A rigidbody touching it gets CollisionEnter/Exit with
/// this object.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct TilemapCollider {
    /// Blocks nothing; reports bodies overlapping any collision tile as
    /// trigger events instead.
    pub is_trigger: bool,
    /// Which layer (0-31) the tiles are on. Name layers in Project Settings.
    #[reflect(range(0, 31), layer)]
    pub layer: u8,
    /// The layers it collides with, one bit each (bit 0 is layer 0).
    #[reflect(layer_mask)]
    pub mask: u32,
    /// Percent: how hard bodies standing on the tiles grip them (the
    /// larger of this and theirs counts).
    #[reflect(range(0, 100))]
    pub friction: u8,
    /// Percent of speed a body keeps when it hits the tiles (the larger of
    /// this and the body's counts).
    #[reflect(range(0, 100))]
    pub bounciness: u8,
}

impl Default for TilemapCollider {
    fn default() -> Self {
        TilemapCollider { is_trigger: false, layer: 0, mask: u32::MAX, friction: 0, bounciness: 0 }
    }
}

/// A collider's box in world pixels, top-left origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn overlaps(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    fn moved(self, dx: i32, dy: i32) -> Rect {
        Rect { x: self.x + dx, y: self.y + dy, ..self }
    }
}

/// Two objects touching (or overlapping, for triggers) after a tick,
/// lowest id first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Contact {
    pub a: ObjectId,
    pub b: ObjectId,
    /// One of them is a trigger: they overlap rather than collide.
    pub trigger: bool,
}

impl Contact {
    /// The object in the contact that isn't `me`.
    pub fn other(&self, me: ObjectId) -> Option<ObjectId> {
        if self.a == me {
            Some(self.b)
        } else if self.b == me {
            Some(self.a)
        } else {
            None
        }
    }
}

/// The object whose [`Rigidbody`] a collider on `id` belongs to: `id`
/// itself if it has one, otherwise its nearest ancestor that does.
pub fn body_of(scene: &Scene, id: ObjectId) -> Option<ObjectId> {
    let mut at = Some(id);
    while let Some(o) = at {
        if scene.get::<Rigidbody>(o).is_some() {
            return Some(o);
        }
        at = scene.parent(o);
    }
    None
}

/// Whether two colliders' layers and masks let them interact.
fn layers_meet(layer_a: u8, mask_a: u32, layer_b: u8, mask_b: u32) -> bool {
    mask_a & (1 << (layer_b & 31)) != 0 && mask_b & (1 << (layer_a & 31)) != 0
}

/// What a surface does to bodies that meet it, in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Surface {
    friction: u8,
    bounciness: u8,
}

impl Surface {
    /// Two surfaces meeting: the larger of each.
    fn max(self, o: Surface) -> Surface {
        Surface {
            friction: self.friction.max(o.friction),
            bounciness: self.bounciness.max(o.bounciness),
        }
    }
}

/// A collider's shape in world pixels. Circles are centred on a whole
/// pixel; both shapes' edges are on pixel boundaries, so two shapes that
/// only touch don't overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Geom {
    Box(Rect),
    Circle { x: i32, y: i32, r: i32 },
}

impl Geom {
    fn moved(self, dx: i32, dy: i32) -> Geom {
        match self {
            Geom::Box(r) => Geom::Box(r.moved(dx, dy)),
            Geom::Circle { x, y, r } => Geom::Circle { x: x + dx, y: y + dy, r },
        }
    }

    fn bounds(self) -> Rect {
        match self {
            Geom::Box(r) => r,
            Geom::Circle { x, y, r } => Rect { x: x - r, y: y - r, w: 2 * r, h: 2 * r },
        }
    }

    fn bottom(self) -> i32 {
        let b = self.bounds();
        b.y + b.h
    }

    fn overlaps_rect(self, o: Rect) -> bool {
        match self {
            Geom::Box(r) => r.overlaps(&o),
            Geom::Circle { x, y, r } => {
                let dx = (x - x.clamp(o.x, o.x + o.w)) as i64;
                let dy = (y - y.clamp(o.y, o.y + o.h)) as i64;
                r > 0 && o.w > 0 && o.h > 0 && dx * dx + dy * dy < (r as i64) * (r as i64)
            }
        }
    }

    fn overlaps(self, o: Geom) -> bool {
        match (self, o) {
            (_, Geom::Box(b)) => self.overlaps_rect(b),
            (Geom::Box(a), _) => o.overlaps_rect(a),
            (Geom::Circle { x, y, r }, Geom::Circle { x: ox, y: oy, r: or }) => {
                let (dx, dy, rr) = ((x - ox) as i64, (y - oy) as i64, (r + or) as i64);
                r > 0 && or > 0 && dx * dx + dy * dy < rr * rr
            }
        }
    }

    /// Overlaps the solid part of a tile `kind` filling `cell`.
    fn overlaps_cell(self, cell: Rect, kind: TileKind) -> bool {
        match kind {
            TileKind::Empty => false,
            TileKind::Solid | TileKind::OneWay => self.overlaps_rect(cell),
            TileKind::SlopeUp | TileKind::SlopeDown => match self {
                Geom::Box(r) => {
                    // The furthest the box reaches into the cell, against
                    // the diagonal.
                    let u_min = r.x.max(cell.x) - cell.x;
                    let reach_x = (r.x + r.w).min(cell.x + TILE) - cell.x;
                    let reach_y = (r.y + r.h).min(cell.y + TILE) - cell.y;
                    r.overlaps(&cell)
                        && if kind == TileKind::SlopeUp {
                            reach_x + reach_y > TILE
                        } else {
                            reach_y - u_min > 0
                        }
                }
                Geom::Circle { x, y, r } => circle_in_triangle(x, y, r, slope_triangle(cell, kind)),
            },
        }
    }

    /// Which side of `other` this shape is on, for rolling: -1 left, 1
    /// right, 0 squarely above or below (or a box, which doesn't roll).
    fn side_of(self, other: Geom) -> i32 {
        let Geom::Circle { x, .. } = self else { return 0 };
        match other {
            Geom::Box(r) => (x - x.clamp(r.x, r.x + r.w)).signum(),
            Geom::Circle { x: ox, .. } => (x - ox).signum(),
        }
    }

    /// [`Geom::side_of`] a tile: down a slope, unless past its high end.
    fn side_of_cell(self, cell: Rect, kind: TileKind) -> i32 {
        let Geom::Circle { x, .. } = self else { return 0 };
        match kind {
            TileKind::SlopeUp if x < cell.x + TILE => -1,
            TileKind::SlopeDown if x > cell.x => 1,
            _ => self.side_of(Geom::Box(cell)),
        }
    }
}

/// A slope tile's solid half as a triangle: `/` rises to the right, `\`
/// to the left.
fn slope_triangle(c: Rect, kind: TileKind) -> [(i64, i64); 3] {
    let (l, t, r, b) = (c.x as i64, c.y as i64, (c.x + TILE) as i64, (c.y + TILE) as i64);
    if kind == TileKind::SlopeUp { [(l, b), (r, t), (r, b)] } else { [(l, t), (r, b), (l, b)] }
}

/// Whether the circle at (`x`, `y`) with radius `r` overlaps the triangle.
fn circle_in_triangle(x: i32, y: i32, r: i32, tri: [(i64, i64); 3]) -> bool {
    if r <= 0 {
        return false;
    }
    let p = (x as i64, y as i64);
    let cross = |a: (i64, i64), b: (i64, i64), p: (i64, i64)| {
        (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
    };
    let c = [cross(tri[0], tri[1], p), cross(tri[1], tri[2], p), cross(tri[2], tri[0], p)];
    if c.iter().all(|&v| v >= 0) || c.iter().all(|&v| v <= 0) {
        return true;
    }
    let r2 = (r as i64) * (r as i64);
    // Closer than r to an edge, exactly: no square roots.
    let near = |a: (i64, i64), b: (i64, i64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let (px, py) = (p.0 - a.0, p.1 - a.1);
        let t = px * dx + py * dy;
        let len2 = dx * dx + dy * dy;
        if t <= 0 {
            px * px + py * py < r2
        } else if t >= len2 {
            let (qx, qy) = (p.0 - b.0, p.1 - b.1);
            qx * qx + qy * qy < r2
        } else {
            let c = px * dy - py * dx;
            c * c < r2 * len2
        }
    };
    near(tri[0], tri[1]) || near(tri[1], tri[2]) || near(tri[2], tri[0])
}

/// One collider this tick.
#[derive(Clone, Copy)]
struct Shape {
    id: ObjectId,
    /// The object whose Rigidbody this collider belongs to: its own, or
    /// its nearest ancestor's.
    body: Option<ObjectId>,
    geom: Geom,
    trigger: bool,
    layer: u8,
    mask: u32,
    /// Its body can move (Dynamic or Kinematic).
    moves: bool,
    /// Solid only from above.
    one_way: bool,
    surface: Surface,
}

impl Shape {
    fn interacts(&self, other: &Shape) -> bool {
        layers_meet(self.layer, self.mask, other.layer, other.mask)
    }

    /// Blocks `other` from moving into it.
    fn blocks(&self, other: &Shape) -> bool {
        !self.trigger && !other.trigger && self.interacts(other)
    }

    /// Part of the same body as `other`.
    fn same_body(&self, other: &Shape) -> bool {
        self.body.is_some() && self.body == other.body
    }

    /// `other` stands on this one-way shape's top edge.
    fn carries(&self, other: &Shape) -> bool {
        other.geom.bottom() == self.geom.bounds().y && other.geom.moved(0, 1).overlaps(self.geom)
    }
}

/// What a collision-layer cell does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileKind {
    Empty,
    /// Blocks from every side (`#`).
    Solid,
    /// Blocks only a body coming down onto its top edge (`-`).
    OneWay,
    /// A 45° slope rising to the right (`/`): solid below the diagonal.
    SlopeUp,
    /// A 45° slope rising to the left (`\`): solid below the diagonal.
    SlopeDown,
}

impl TileKind {
    /// Solid from every side, over all or part of the cell.
    fn blocks_all(self) -> bool {
        matches!(self, TileKind::Solid | TileKind::SlopeUp | TileKind::SlopeDown)
    }

    fn is_slope(self) -> bool {
        matches!(self, TileKind::SlopeUp | TileKind::SlopeDown)
    }
}

/// One tilemap collider this tick.
#[derive(Clone)]
struct Grid {
    id: ObjectId,
    /// The map's top-left corner in world pixels.
    x: i32,
    y: i32,
    /// Size in cells.
    w: i32,
    h: i32,
    map: Arc<Tilemap>,
    trigger: bool,
    layer: u8,
    mask: u32,
    moves: bool,
    surface: Surface,
}

impl Grid {
    fn kind(&self, tx: i32, ty: i32) -> TileKind {
        if tx < 0 || ty < 0 {
            return TileKind::Empty;
        }
        let Some(row) = self.map.collision.get(ty as usize) else { return TileKind::Empty };
        let c = if row.is_ascii() {
            row.as_bytes().get(tx as usize).map(|&b| b as char)
        } else {
            row.chars().nth(tx as usize)
        };
        match c {
            Some('#') => TileKind::Solid,
            Some('/') => TileKind::SlopeUp,
            Some('\\') => TileKind::SlopeDown,
            Some('-') => TileKind::OneWay,
            _ => TileKind::Empty,
        }
    }

    /// The cell's top edge in world pixels.
    fn top(&self, ty: i32) -> i32 {
        self.y + ty * TILE
    }

    fn cell_rect(&self, tx: i32, ty: i32) -> Rect {
        Rect { x: self.x + tx * TILE, y: self.top(ty), w: TILE, h: TILE }
    }

    /// The non-empty cells `r` covers.
    fn cells(&self, r: Rect) -> impl Iterator<Item = (i32, i32, TileKind)> + '_ {
        let tx0 = (r.x - self.x).div_euclid(TILE).max(0);
        let tx1 = (r.x + r.w - 1 - self.x).div_euclid(TILE).min(self.w - 1);
        let ty0 = (r.y - self.y).div_euclid(TILE).max(0);
        let ty1 = (r.y + r.h - 1 - self.y).div_euclid(TILE).min(self.h - 1);
        (ty0..=ty1)
            .flat_map(move |ty| (tx0..=tx1).map(move |tx| (tx, ty)))
            .map(|(tx, ty)| (tx, ty, self.kind(tx, ty)))
            .filter(|&(_, _, k)| k != TileKind::Empty)
    }

    /// Any slope cell inside `r`.
    fn has_slope(&self, r: Rect) -> bool {
        self.cells(r).any(|(_, _, k)| k.is_slope())
    }

    fn interacts(&self, s: &Shape) -> bool {
        layers_meet(self.layer, self.mask, s.layer, s.mask)
    }

    /// Stops `s` from moving into it.
    fn blocks(&self, s: &Shape) -> bool {
        !self.trigger && !s.trigger && self.interacts(s)
    }

    /// The cells that stop a shape at `now` moving one pixel to `next`:
    /// solid ones `next` enters and `now` isn't already inside (so stuck
    /// bodies can work free), and one-way ones it comes down onto the top
    /// of, unless it's dropping through.
    fn stopping(
        &self,
        next: Geom,
        now: Geom,
        drop: bool,
    ) -> impl Iterator<Item = (Rect, TileKind)> + '_ {
        let down = next.bottom() > now.bottom();
        self.cells(next.bounds()).filter_map(move |(tx, ty, kind)| {
            let cell = self.cell_rect(tx, ty);
            let stops = match kind {
                TileKind::OneWay => {
                    !drop && down && now.bottom() <= self.top(ty) && next.overlaps_cell(cell, kind)
                }
                TileKind::Empty => false,
                _ => next.overlaps_cell(cell, kind) && !now.overlaps_cell(cell, kind),
            };
            stops.then_some((cell, kind))
        })
    }

    /// `g` overlaps a collision cell (as a trigger sees it), or touches
    /// it: edge to edge with a solid cell, or standing on a one-way one.
    fn touches(&self, g: Geom, trigger: bool) -> bool {
        let hits = |q: Geom, test: &dyn Fn(i32, TileKind) -> bool| {
            self.cells(q.bounds())
                .any(|(tx, ty, k)| test(ty, k) && q.overlaps_cell(self.cell_rect(tx, ty), k))
        };
        if trigger {
            return hits(g, &|_, _| true);
        }
        let solid = |_: i32, k: TileKind| k.blocks_all();
        [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|&(dx, dy)| hits(g.moved(dx, dy), &solid))
            || hits(g.moved(0, 1), &|ty, k| k == TileKind::OneWay && g.bottom() == self.top(ty))
    }
}

/// Loads the tilemap asset behind a handle, if it loads.
pub trait TilemapSource: Fn(Handle<Tilemap>) -> Option<Arc<Tilemap>> {}
impl<F: Fn(Handle<Tilemap>) -> Option<Arc<Tilemap>>> TilemapSource for F {}

/// The project's tilemaps, from the asset database.
pub fn project_tilemaps(handle: Handle<Tilemap>) -> Option<Arc<Tilemap>> {
    DB.get()?.load(handle).ok()
}

fn grids(scene: &Scene, tilemaps: &impl TilemapSource) -> Vec<Grid> {
    scene
        .iter::<TilemapCollider>()
        .filter_map(|(id, c)| {
            let map = tilemaps(scene.get::<TilemapRenderer>(id)?.tilemap)?;
            let p = scene.world_position(id);
            Some(Grid {
                id,
                x: p.x.round_px(),
                y: p.y.round_px(),
                w: map.width() as i32,
                h: map.height() as i32,
                map,
                trigger: c.is_trigger,
                layer: c.layer,
                mask: c.mask,
                moves: scene.get::<Rigidbody>(id).is_some_and(|b| b.body_type != BodyType::Static),
                surface: Surface { friction: c.friction, bounciness: c.bounciness },
            })
        })
        .collect()
}

/// Where a scene's solid tilemap colliders are, for things that aren't
/// bodies: particles that hit the level. Solid tiles (and the solid half
/// of slopes) stop them, the top row of one-way tiles catches them falling
/// from above, and trigger tilemaps don't count.
pub struct SolidTiles(Vec<Grid>);

impl SolidTiles {
    pub fn of(scene: &Scene) -> Self {
        SolidTiles::with(scene, &project_tilemaps)
    }

    pub(crate) fn with(scene: &Scene, tilemaps: &impl TilemapSource) -> Self {
        SolidTiles(grids(scene, tilemaps).into_iter().filter(|g| !g.trigger).collect())
    }

    /// Whether the world pixel at (`x`, `y`) is in a solid tile.
    pub fn solid(&self, x: f32, y: f32) -> bool {
        let t = TILE as f32;
        self.any(x, y, |(u, v), kind| match kind {
            TileKind::Solid => true,
            TileKind::SlopeUp => u + v >= t,
            TileKind::SlopeDown => v >= u,
            _ => false,
        })
    }

    /// Whether the world pixel at (`x`, `y`) is in the top row of a
    /// one-way tile.
    pub fn one_way(&self, x: f32, y: f32) -> bool {
        self.any(x, y, |(_, v), kind| kind == TileKind::OneWay && v < 1.0)
    }

    /// Whether any grid's cell at the pixel passes `test`, given where in
    /// the cell the pixel is (from its top-left) and the cell's kind.
    fn any(&self, x: f32, y: f32, test: impl Fn((f32, f32), TileKind) -> bool) -> bool {
        self.0.iter().any(|g| {
            let tx = ((x - g.x as f32) / TILE as f32).floor() as i32;
            let ty = ((y - g.y as f32) / TILE as f32).floor() as i32;
            let left = (g.x + tx * TILE) as f32;
            tx < g.w && ty < g.h && test((x - left, y - g.top(ty) as f32), g.kind(tx, ty))
        })
    }
}

impl reign::particles::Ground for SolidTiles {
    fn solid(&self, x: f32, y: f32) -> bool {
        SolidTiles::solid(self, x, y)
    }

    fn one_way(&self, x: f32, y: f32) -> bool {
        SolidTiles::one_way(self, x, y)
    }
}

/// Outlines of every tilemap collider's tiles inside `view`, as one-pixel
/// rectangles: the outer edges of solid areas (slopes' diagonals as a
/// staircase of single pixels), and the top edge of each one-way tile
/// (`true`).
pub fn tile_outlines(scene: &Scene, view: Rect) -> Vec<(Rect, bool)> {
    outlines(scene, view, &project_tilemaps)
}

fn outlines(scene: &Scene, view: Rect, tilemaps: &impl TilemapSource) -> Vec<(Rect, bool)> {
    let mut out = Vec::new();
    for g in grids(scene, tilemaps) {
        for (tx, ty, kind) in g.cells(view) {
            let c = g.cell_rect(tx, ty);
            let open = |dx, dy| g.kind(tx + dx, ty + dy) != TileKind::Solid;
            let top = Rect { h: 1, ..c };
            let bottom = Rect { y: c.y + c.h - 1, h: 1, ..c };
            let left = Rect { w: 1, ..c };
            let right = Rect { x: c.x + c.w - 1, w: 1, ..c };
            match kind {
                TileKind::OneWay => out.push((top, true)),
                TileKind::Solid => {
                    for (edge, dx, dy) in
                        [(top, 0, -1), (bottom, 0, 1), (left, -1, 0), (right, 1, 0)]
                    {
                        if open(dx, dy) {
                            out.push((edge, false));
                        }
                    }
                }
                TileKind::SlopeUp | TileKind::SlopeDown => {
                    let up = kind == TileKind::SlopeUp;
                    for i in 0..TILE {
                        let y = if up { c.y + TILE - 1 - i } else { c.y + i };
                        out.push((Rect { x: c.x + i, y, w: 1, h: 1 }, false));
                    }
                    if open(0, 1) {
                        out.push((bottom, false));
                    }
                    let (side, dx) = if up { (right, 1) } else { (left, -1) };
                    if open(dx, 0) {
                        out.push((side, false));
                    }
                }
                TileKind::Empty => {}
            }
        }
    }
    out
}

fn shapes(scene: &Scene, fit: &impl Fn(&Scene, ObjectId) -> Option<[i32; 2]>) -> Vec<Shape> {
    let moves = |body: Option<ObjectId>| {
        body.and_then(|b| scene.get::<Rigidbody>(b))
            .is_some_and(|b| b.body_type != BodyType::Static)
    };
    // The offset turns and stretches with the object, so the collider
    // stays where it is on the sprite.
    let centre = |world: &WorldTransform, offset: [i16; 2]| {
        let p = world.to_world(FxVec2::from_px(offset[0] as i32, offset[1] as i32));
        (p.x.round_px(), p.y.round_px())
    };
    let boxes = scene.iter::<BoxCollider>().map(|(id, c)| {
        let world = scene.world_transform(id);
        let fitted = fit(scene, id).unwrap_or(DEFAULT_SIZE);
        let w = if c.size[0] > 0 { c.size[0] as i32 } else { fitted[0] };
        let h = if c.size[1] > 0 { c.size[1] as i32 } else { fitted[1] };
        let [w, h] = scaled_box([w, h], &world);
        let (x, y) = centre(&world, c.offset);
        let body = body_of(scene, id);
        Shape {
            id,
            body,
            geom: Geom::Box(Rect { x: x - w / 2, y: y - h / 2, w, h }),
            trigger: c.is_trigger,
            layer: c.layer,
            mask: c.mask,
            moves: moves(body),
            one_way: c.one_way,
            surface: Surface { friction: c.friction, bounciness: c.bounciness },
        }
    });
    let circles = scene.iter::<CircleCollider>().map(|(id, c)| {
        let world = scene.world_transform(id);
        let r = if c.radius > 0 {
            c.radius as i32
        } else {
            let [w, h] = fit(scene, id).unwrap_or(DEFAULT_SIZE);
            w.min(h) / 2
        };
        let r = scaled_radius(r, world.scale);
        let (x, y) = centre(&world, c.offset);
        let body = body_of(scene, id);
        Shape {
            id,
            body,
            geom: Geom::Circle { x, y, r },
            trigger: c.is_trigger,
            layer: c.layer,
            mask: c.mask,
            moves: moves(body),
            one_way: false,
            surface: Surface { friction: c.friction, bounciness: c.bounciness },
        }
    });
    boxes.chain(circles).collect()
}

/// A box collider's size `[w, h]` in world pixels on an object with this
/// world transform: stretched by its scale (a mirroring negative scale
/// counts as positive), and with width and height swapped when it's turned
/// a quarter or three quarters of the way round. Boxes stay upright: other
/// rotations don't turn them.
pub fn scaled_box([w, h]: [i32; 2], world: &WorldTransform) -> [i32; 2] {
    let stretch = |v: i32, s: Fx| (Fx::from_px(v) * s.abs()).round_px();
    let (w, h) = (stretch(w, world.scale.x), stretch(h, world.scale.y));
    let quarter = Fx::from_px(90).raw();
    let r = world.rotation.raw();
    if r % quarter == 0 && (r / quarter) % 2 != 0 { [h, w] } else { [w, h] }
}

/// A circle collider's radius in world pixels on an object with this
/// scale: stretched by the larger of its two axes.
pub fn scaled_radius(r: i32, scale: FxVec2) -> i32 {
    if scale == FxVec2::ONE {
        return r;
    }
    (Fx::from_px(r) * scale.x.abs().max(scale.y.abs())).round_px()
}

/// Every active box collider's box. `fit` gives an object's sprite size,
/// for colliders sized 0.
pub fn colliders(
    scene: &Scene,
    fit: &impl Fn(&Scene, ObjectId) -> Option<[i32; 2]>,
) -> Vec<(ObjectId, Rect)> {
    shapes(scene, fit)
        .into_iter()
        .filter_map(|s| match s.geom {
            Geom::Box(r) => Some((s.id, r)),
            Geom::Circle { .. } => None,
        })
        .collect()
}

/// Every active circle collider: its centre and radius in world pixels.
/// `fit` gives an object's sprite size, for radius 0.
pub fn circle_colliders(
    scene: &Scene,
    fit: &impl Fn(&Scene, ObjectId) -> Option<[i32; 2]>,
) -> Vec<(ObjectId, [i32; 2], i32)> {
    shapes(scene, fit)
        .into_iter()
        .filter_map(|s| match s.geom {
            Geom::Circle { x, y, r } => Some((s.id, [x, y], r)),
            Geom::Box(_) => None,
        })
        .collect()
}

/// Who touches whom: solid colliders touching edge to edge (or
/// overlapping), one-way boxes and what stands on them, and triggers
/// overlapping anything. At least one of each pair has a moving Rigidbody,
/// so scenery never reports touching scenery, and a body's own colliders
/// never touch each other.
fn contacts(shapes: &[Shape], grids: &[Grid], broad: bool) -> Vec<Contact> {
    let mut out = Vec::new();
    for g in grids {
        for s in shapes {
            if s.id == g.id || s.body == Some(g.id) || !(s.moves || g.moves) || !g.interacts(s) {
                continue;
            }
            let trigger = s.trigger || g.trigger;
            if g.touches(s.geom, trigger) {
                let (lo, hi) = if s.id < g.id { (s.id, g.id) } else { (g.id, s.id) };
                out.push(Contact { a: lo, b: hi, trigger });
            }
        }
    }
    // Touching edge to edge counts, so a pixel round each box.
    let cells = Broad::new(shapes.iter().map(|s| broad::grown(s.geom.bounds(), 1)));
    for (i, a) in shapes.iter().enumerate() {
        let near = if broad {
            cells.near(broad::grown(a.geom.bounds(), 1))
        } else {
            (0..shapes.len()).collect()
        };
        for b in near.iter().filter(|&&j| j > i).map(|&j| &shapes[j]) {
            if !(a.moves || b.moves) || !a.interacts(b) || a.same_body(b) {
                continue;
            }
            let trigger = a.trigger || b.trigger;
            let touching = if trigger {
                a.geom.overlaps(b.geom)
            } else if a.one_way || b.one_way {
                (a.one_way && a.carries(b)) || (b.one_way && b.carries(a))
            } else {
                a.geom.overlaps(b.geom)
                    || [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|&(dx, dy)| a.geom.moved(dx, dy).overlaps(b.geom))
            };
            if touching {
                let (lo, hi) = if a.id < b.id { (a.id, b.id) } else { (b.id, a.id) };
                out.push(Contact { a: lo, b: hi, trigger });
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The body being moved: its colliders, and every collider they could
/// meet this tick (from the broad phase).
struct Mover<'a> {
    id: ObjectId,
    mine: &'a [usize],
    near: &'a [usize],
}

/// Calls `found` with the surface of everything that stops `me`'s
/// colliders moving by (`dx`, `dy`), and which side of it the
/// collider is on (see [`Geom::side_of`]). Only things a collider isn't
/// already inside stop it, so overlapping objects can separate; triggers,
/// other layers and the body's own colliders never do.
fn blockers(
    shapes: &[Shape],
    grids: &[Grid],
    me: &Mover,
    (dx, dy): (i32, i32),
    drop: bool,
    found: &mut impl FnMut(Surface, i32),
) {
    let id = me.id;
    for &i in me.mine {
        let m = &shapes[i];
        let (now, next) = (m.geom, m.geom.moved(dx, dy));
        for s in me.near.iter().map(|&j| &shapes[j]) {
            if s.body == Some(id) || !s.blocks(m) {
                continue;
            }
            let stops = if s.one_way {
                !drop && dy > 0 && now.bottom() <= s.geom.bounds().y && next.overlaps(s.geom)
            } else {
                next.overlaps(s.geom) && !now.overlaps(s.geom)
            };
            if stops {
                found(s.surface, now.side_of(s.geom));
            }
        }
        for g in grids {
            if g.id == id || !g.blocks(m) {
                continue;
            }
            for (cell, kind) in g.stopping(next, now, drop) {
                found(g.surface, now.side_of_cell(cell, kind));
            }
        }
    }
}

/// What stops body `me` moving by `d`, if anything: the meeting surfaces'
/// largest friction and bounciness.
fn blocker(
    shapes: &[Shape],
    grids: &[Grid],
    me: &Mover,
    d: (i32, i32),
    drop: bool,
) -> Option<Surface> {
    let mut out: Option<Surface> = None;
    blockers(shapes, grids, me, d, drop, &mut |s, _| {
        out = Some(out.map_or(s, |o| o.max(s)));
    });
    out
}

/// Which way a body with circles rolls when it can't move one pixel down:
/// away from everything it rests on, if that's all on one side.
fn roll(shapes: &[Shape], grids: &[Grid], me: &Mover, drop: bool) -> Option<i32> {
    let (mut left, mut right, mut flat) = (false, false, false);
    blockers(shapes, grids, me, (0, 1), drop, &mut |_, side| match side {
        -1 => left = true,
        1 => right = true,
        _ => flat = true,
    });
    match (left, right, flat) {
        (true, false, false) => Some(-1),
        (false, true, false) => Some(1),
        _ => None,
    }
}

fn shift(shapes: &mut [Shape], mine: &[usize], dx: i32, dy: i32) {
    for &i in mine {
        shapes[i].geom = shapes[i].geom.moved(dx, dy);
    }
}

/// Whether a slope is where body `id`'s colliders would be moved by `dx`
/// (or a pixel to either side), or up to `depth` pixels below that.
fn slope_near(
    shapes: &[Shape],
    grids: &[Grid],
    mine: &[usize],
    id: ObjectId,
    dx: i32,
    depth: i32,
) -> bool {
    mine.iter().any(|&i| {
        let b = shapes[i].geom.bounds();
        // A pixel wider each side: just stepped off a slope counts.
        let under = Rect { x: b.x + dx - 1, w: b.w + 2, h: b.h + depth, ..b };
        grids.iter().any(|g| g.id != id && g.blocks(&shapes[i]) && g.has_slope(under))
    })
}

/// Advances every rigidbody by one fixed tick, and returns who touches
/// whom afterwards. Tilemaps load from the project's assets.
pub fn step(
    scene: &mut Scene,
    fit: &impl Fn(&Scene, ObjectId) -> Option<[i32; 2]>,
) -> Vec<Contact> {
    step_with(scene, fit, &project_tilemaps)
}

/// [`step`], with tilemaps from `tilemaps` instead of the project.
pub fn step_with(
    scene: &mut Scene,
    fit: &impl Fn(&Scene, ObjectId) -> Option<[i32; 2]>,
    tilemaps: &impl TilemapSource,
) -> Vec<Contact> {
    step_checked(scene, fit, tilemaps, true)
}

/// [`step_with`]; with `broad` false, every collider is tested against
/// every other, to check the broad phase leaves nothing out.
fn step_checked(
    scene: &mut Scene,
    fit: &impl Fn(&Scene, ObjectId) -> Option<[i32; 2]>,
    tilemaps: &impl TilemapSource,
    broad: bool,
) -> Vec<Contact> {
    let mut shapes = shapes(scene, fit);
    let mut grids = grids(scene, tilemaps);
    let bodies: Vec<(ObjectId, Rigidbody)> =
        scene.iter::<Rigidbody>().map(|(id, b)| (id, b.clone())).collect();
    let hz = TICK_HZ as i32;
    let any_friction = shapes.iter().any(|s| s.surface.friction > 0)
        || grids.iter().any(|g| g.surface.friction > 0);

    // Each body's colliders, and how far they could move this tick.
    let mut owned: BTreeMap<ObjectId, Vec<usize>> = BTreeMap::new();
    for (i, s) in shapes.iter().enumerate() {
        if let Some(b) = s.body {
            owned.entry(b).or_default().push(i);
        }
    }
    let reaches: BTreeMap<ObjectId, i32> =
        bodies.iter().map(|(id, b)| (*id, broad::reach(b, GRAVITY))).collect();
    let reach_of = |s: &Shape| s.body.and_then(|b| reaches.get(&b).copied()).unwrap_or(0);
    let cells = Broad::new(shapes.iter().map(|s| broad::grown(s.geom.bounds(), reach_of(s))));

    for (id, mut body) in bodies {
        let mine = owned.remove(&id).unwrap_or_default();
        // Everything this body's colliders could meet this tick.
        let near = match mine.iter().map(|&i| shapes[i].geom.bounds()).reduce(union) {
            _ if body.body_type != BodyType::Dynamic => Vec::new(),
            Some(r) if broad => cells.near(broad::grown(r, reaches[&id])),
            Some(_) => (0..shapes.len()).collect(),
            None => Vec::new(),
        };
        let me = Mover { id, mine: &mine, near: &near };
        match body.body_type {
            BodyType::Static => continue,
            BodyType::Kinematic => {
                let from = scene.world_position(id);
                let to = from + FxVec2::new(body.velocity.x / hz, body.velocity.y / hz);
                scene.set_world_position(id, to);
                let (dx, dy) =
                    (to.x.round_px() - from.x.round_px(), to.y.round_px() - from.y.round_px());
                shift(&mut shapes, &mine, dx, dy);
                if let Some(g) = grids.iter_mut().find(|g| g.id == id) {
                    g.x += dx;
                    g.y += dy;
                }
                continue;
            }
            BodyType::Dynamic => {}
        }

        let was_grounded = body.grounded;
        let falls = body.gravity_scale > Fx::ZERO;
        let drop = body.drop_through > 0;
        body.drop_through = body.drop_through.saturating_sub(1);
        let own = mine
            .iter()
            .fold(Surface { friction: body.friction, bounciness: body.bounciness }, |s, &i| {
                s.max(shapes[i].surface)
            });

        // Friction from what it stands on, before it moves.
        if falls
            && body.velocity.x != Fx::ZERO
            && (own.friction > 0 || any_friction)
            && let Some(under) = blocker(&shapes, &grids, &me, (0, 1), drop)
        {
            let grip = own.friction.max(under.friction) as i32;
            if grip > 0 {
                let slow = Fx::from_px(GRAVITY) * body.gravity_scale * grip / 100 / hz;
                body.velocity.x = body.velocity.x.approach(Fx::ZERO, slow);
            }
        }

        body.velocity.y += Fx::from_px(GRAVITY) * body.gravity_scale / hz;
        body.grounded = false;
        let mut pos = scene.world_position(id);
        let rolls = mine.iter().any(|&i| matches!(shapes[i].geom, Geom::Circle { .. }));

        for axis in [0, 1] {
            let v = if axis == 0 { body.velocity.x } else { body.velocity.y };
            let start = if axis == 0 { pos.x } else { pos.y };
            let target = start + v / hz;
            let pixels = target.round_px() - start.round_px();
            let mut hit: Option<Surface> = None;
            let mut moved = 0;
            // Pixels moved on the other axis: up and down slopes, rolling.
            let mut aside = 0;
            let mut rolled = 0;
            if !mine.is_empty() {
                let step = if pixels != 0 { pixels.signum() } else { v.signum() };
                let along = |n: i32| if axis == 0 { (n, 0) } else { (0, n) };
                let mut done = 0;
                // Resting against something: even a sub-pixel push into it
                // is a hit, so bodies settle on whole pixels.
                let mut probe = pixels == 0 && v != Fx::ZERO;
                let mut crept = false;
                while hit.is_none() && (done < pixels.abs() || probe) {
                    let (dx, dy) = along(step);
                    let Some(surface) = blocker(&shapes, &grids, &me, (dx, dy), drop) else {
                        if probe {
                            break;
                        }
                        shift(&mut shapes, &mine, dx, dy);
                        moved += step;
                        done += 1;
                        // Walking down a slope: keep to it instead of
                        // skipping off into the air.
                        if axis == 0
                            && falls
                            && was_grounded
                            && body.velocity.y >= Fx::ZERO
                            && slope_near(&shapes, &grids, &mine, id, 0, 3)
                        {
                            // Down onto it, by at most two pixels.
                            let mut fell = 0;
                            while fell < 2 && blocker(&shapes, &grids, &me, (0, 1), drop).is_none()
                            {
                                shift(&mut shapes, &mine, 0, 1);
                                fell += 1;
                            }
                            if blocker(&shapes, &grids, &me, (0, 1), drop).is_some() {
                                aside += fell;
                            } else {
                                shift(&mut shapes, &mine, 0, -fell);
                            }
                        }
                        continue;
                    };
                    // Up a slope: a pixel up for each one across (two over a
                    // circle's rounded edge).
                    let climb =
                        if axis == 0 && falls && slope_near(&shapes, &grids, &mine, id, step, 1) {
                            (1..=2).find(|&up| {
                                blocker(&shapes, &grids, &me, (step, -up), drop).is_none()
                            })
                        } else {
                            None
                        };
                    if let Some(up) = climb {
                        if probe {
                            break;
                        }
                        shift(&mut shapes, &mine, step, -up);
                        moved += step;
                        aside -= up;
                        done += 1;
                        continue;
                    }
                    if axis == 1
                        && step > 0
                        && rolls
                        && let Some(side) = roll(&shapes, &grids, &me, drop)
                    {
                        if body.velocity.x.signum() == -side {
                            // Heading uphill: it stays on the ground, and
                            // gravity slows it, half as hard as a fall.
                            let pull = Fx::from_px(GRAVITY) * body.gravity_scale / (2 * hz);
                            body.velocity.x += pull * side;
                            hit = Some(surface);
                            break;
                        }
                        if blocker(&shapes, &grids, &me, (side, 1), drop).is_none() {
                            shift(&mut shapes, &mine, side, 1);
                            moved += 1;
                            aside += side;
                            rolled += side;
                            done += 1;
                            probe = false;
                            continue;
                        }
                        if !crept && blocker(&shapes, &grids, &me, (side, 0), drop).is_none() {
                            // Perched near the top of a curve: ease over.
                            shift(&mut shapes, &mine, side, 0);
                            aside += side;
                            crept = true;
                            body.grounded = true;
                            probe = false;
                            continue;
                        }
                    }
                    hit = Some(surface);
                }
            }
            let end = if hit.is_some() || moved != pixels {
                Fx::from_px(start.round_px() + moved)
            } else {
                target
            };
            if axis == 0 {
                pos.x = end;
                if aside != 0 {
                    pos.y = Fx::from_px(pos.y.round_px() + aside);
                }
            } else {
                pos.y = end;
                if aside != 0 {
                    pos.x = Fx::from_px(pos.x.round_px() + aside);
                }
            }
            if axis == 1 && rolled != 0 {
                // Rolling down: falling turns into speed along the ground.
                body.grounded = true;
                let side = rolled.signum();
                let along = body.velocity.y.abs() * 7 / 10;
                let kept =
                    if body.velocity.x.signum() == side { body.velocity.x.abs() } else { Fx::ZERO };
                let speed = if kept > along { kept } else { along };
                body.velocity.x = speed * side;
            }
            if let Some(surface) = hit {
                if axis == 1 && v > Fx::ZERO {
                    body.grounded = true;
                }
                let bounce = own.bounciness.max(surface.bounciness) as i32;
                let bounced = -v * bounce / 100;
                let bounced =
                    if bounced.abs() < Fx::from_px(REST_SPEED) { Fx::ZERO } else { bounced };
                if axis == 0 { body.velocity.x = bounced } else { body.velocity.y = bounced }
            }
        }

        scene.set_world_position(id, pos);
        if let Some(rb) = scene.get_mut::<Rigidbody>(id) {
            rb.velocity = body.velocity;
            rb.grounded = body.grounded;
            rb.drop_through = body.drop_through;
        }
    }
    contacts(&shapes, &grids, broad)
}

/// The smallest box holding both.
fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    let right = (a.x + a.w).max(b.x + b.w);
    let bottom = (a.y + a.h).max(b.y + b.h);
    Rect { x, y, w: right - x, h: bottom - y }
}

#[cfg(test)]
#[path = "tilemap_tests.rs"]
mod tilemap_tests;

#[cfg(test)]
#[path = "physics2d_tests.rs"]
mod physics2d_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn fit16(_: &Scene, _: ObjectId) -> Option<[i32; 2]> {
        Some([16, 16])
    }

    fn ground(scene: &mut Scene, y: i32) -> ObjectId {
        let id = scene.spawn("Ground");
        scene.set_world_position(id, FxVec2::from_px(0, y));
        scene.insert(id, BoxCollider::sized(400, 16));
        id
    }

    fn crate_at(scene: &mut Scene, x: i32, y: i32) -> ObjectId {
        let id = scene.spawn("Box");
        scene.set_world_position(id, FxVec2::from_px(x, y));
        scene.insert(id, BoxCollider::default());
        scene.insert(id, Rigidbody::default());
        id
    }

    fn run(scene: &mut Scene, ticks: u32) {
        for _ in 0..ticks {
            step(scene, &fit16);
        }
    }

    #[test]
    fn colliders_stretch_and_their_offsets_turn_with_the_object() {
        let mut scene = Scene::new();
        let parent = scene.spawn("Parent");
        let t = scene.transform_mut(parent).unwrap();
        t.position = FxVec2::from_px(100, 50);
        t.scale = FxVec2::from_px(2, 2);
        let wall = scene.spawn_child(parent, "Wall");
        let t = scene.transform_mut(wall).unwrap();
        t.rotation = Fx::from_px(90);
        t.scale = FxVec2::new(Fx::ONE, Fx::from_px(-3));
        scene.insert(wall, BoxCollider { offset: [5, 0], ..BoxCollider::sized(10, 4) });
        let ball = scene.spawn_child(parent, "Ball");
        scene.transform_mut(ball).unwrap().scale = FxVec2::new(Fx::from_subpx(0, 128), Fx::ONE);
        scene.insert(ball, CircleCollider::radius(6));
        // The wall is 10 x 4, stretched to 20 x 24 (the negative scale
        // counts as positive), then turned a quarter: 24 wide, 20 tall. Its
        // offset of 5 along its own x points down after the turn, doubled.
        let boxes = colliders(&scene, &fit16);
        assert_eq!(boxes, [(wall, Rect { x: 88, y: 50, w: 24, h: 20 })]);
        // The ball's radius grows by its larger axis: 2 from the parent.
        assert_eq!(circle_colliders(&scene, &fit16), [(ball, [100, 50], 12)]);
        // Nothing turned or stretched: sizes as they always were.
        let mut plain = Scene::new();
        let b = crate_at(&mut plain, 3, 4);
        assert_eq!(colliders(&plain, &fit16), [(b, Rect { x: -5, y: -4, w: 16, h: 16 })]);
    }

    #[test]
    fn a_box_falls_and_lands_on_the_ground() {
        let mut scene = Scene::new();
        ground(&mut scene, 100);
        let b = crate_at(&mut scene, 0, 0);
        run(&mut scene, 240);
        // Ground's top is 92; the box's centre sits 8 above that.
        assert_eq!(scene.world_position(b), FxVec2::from_px(0, 84));
        assert_eq!(scene.get::<Rigidbody>(b).unwrap().velocity.y, Fx::ZERO);
        assert!(scene.get::<Rigidbody>(b).unwrap().grounded, "resting on the ground");
    }

    #[test]
    fn boxes_stack() {
        let mut scene = Scene::new();
        ground(&mut scene, 100);
        let low = crate_at(&mut scene, 0, 40);
        let high = crate_at(&mut scene, 4, 0);
        run(&mut scene, 300);
        assert_eq!(scene.world_position(low).y, Fx::from_px(84));
        assert_eq!(scene.world_position(high).y, Fx::from_px(68));
    }

    #[test]
    fn walls_stop_sideways_motion() {
        let mut scene = Scene::new();
        let wall = scene.spawn("Wall");
        scene.set_world_position(wall, FxVec2::from_px(100, 0));
        scene.insert(wall, BoxCollider::sized(16, 200));
        let b = crate_at(&mut scene, 0, 0);
        let rb = scene.get_mut::<Rigidbody>(b).unwrap();
        rb.gravity_scale = Fx::ZERO;
        rb.velocity = FxVec2::from_px(600, 0);
        run(&mut scene, 60);
        // Wall's left edge is 92; the box's right edge stops there.
        assert_eq!(scene.world_position(b).x, Fx::from_px(84));
    }

    #[test]
    fn bouncy_boxes_bounce_then_settle() {
        let mut scene = Scene::new();
        ground(&mut scene, 100);
        let b = crate_at(&mut scene, 0, 0);
        scene.get_mut::<Rigidbody>(b).unwrap().bounciness = 70;
        let mut rose = false;
        for _ in 0..600 {
            let before = scene.world_position(b).y;
            step(&mut scene, &fit16);
            rose |= scene.world_position(b).y < before;
        }
        assert!(rose, "it bounced");
        assert_eq!(scene.world_position(b).y, Fx::from_px(84), "and came to rest");
    }

    #[test]
    fn kinematic_bodies_ignore_gravity_and_collisions() {
        let mut scene = Scene::new();
        ground(&mut scene, 100);
        let k = crate_at(&mut scene, 0, 0);
        let rb = scene.get_mut::<Rigidbody>(k).unwrap();
        rb.body_type = BodyType::Kinematic;
        rb.velocity = FxVec2::from_px(0, 240);
        run(&mut scene, 120);
        assert_eq!(scene.world_position(k).y, Fx::from_px(240));
    }

    #[test]
    fn the_same_scene_always_ends_the_same() {
        let build = || {
            let mut scene = Scene::new();
            ground(&mut scene, 200);
            for i in 0..6 {
                let b = crate_at(&mut scene, i * 7 - 20, -i * 30);
                scene.get_mut::<Rigidbody>(b).unwrap().bounciness = (i * 15) as u8;
            }
            run(&mut scene, 500);
            scene
        };
        assert!(build() == build());
    }
}
