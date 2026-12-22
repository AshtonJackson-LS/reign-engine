//! AI navigation in 3D, like Unity's NavMesh and NavMeshAgent: a
//! [`NavMeshSurface`] bakes where agents can walk, and a [`NavAgent3D`]
//! walks there, round walls and over hills.
//!
//! It's simulation, so it's integer maths throughout and the same on every
//! machine:
//!
//! - **Baking** makes a walkable grid over the surface's box (one height
//!   a cell: where several floors stack, the highest wins). A cell's
//!   ground is the highest top of the terrain or a solid collider that
//!   doesn't move, found by casting down; it's walkable when that ground
//!   is no steeper than `max_slope`, an upright capsule of the agent's
//!   radius and height standing on it (from `step_height` up) touches
//!   nothing, and it isn't under an [`Ocean3D`](crate::Ocean3D)'s calm
//!   sea. Cells join their 8 neighbours when the climb between them is
//!   small enough (and, diagonally, both cells beside the corner are
//!   walkable too).
//! - The bake is a cache, not game state: it's made from the scene alone
//!   (the surface's settings, the colliders and terrains that don't move,
//!   the seas), kept while those stay the same and made again when they
//!   change. Moving bodies and agents themselves aren't baked in.
//! - **Paths** are A* over the grid in whole-number costs (10 straight,
//!   14 diagonal), ties broken by cell index; then corners that can see
//!   past one another are dropped (line of sight over walkable cells), so
//!   a path is a few straight legs.
//! - **Agents** steer along their path's corners at their speed and
//!   acceleration, push apart from other agents in object order, move with
//!   [`physics3d::move_and_slide`] (so they collide), and stay on the
//!   ground: a Dynamic [`Rigidbody3D`] falls with gravity, anything else
//!   is set on the ground under it.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::{Arc, Mutex};

use reign::core::{Fx, FxVec3, TICK_HZ};
use reign::physics::precise::{self, ONE, P, P3, div, mul};
use reign::physics::shape3d::{self, Heightfield, Shape3D};
use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};

use crate::physics::BodyType;
use crate::physics3d::{self, Rigidbody3D};

/// The most cells along one side of a surface.
pub const MAX_CELLS: usize = 1024;
/// The most cells one path search looks at before giving up.
pub const MAX_SEARCH: usize = 1 << 20;
/// Path cost of a step to a side neighbour.
const STRAIGHT: u32 = 10;
/// Path cost of a diagonal step (about 10 times the square root of 2).
const DIAGONAL: u32 = 14;
/// How near a corner (that isn't the last) counts as reached.
const CORNER_REACH: P = ONE / 4;
/// How near the end counts as there, on top of `stopping_distance`.
const ARRIVE: P = ONE / 10;
/// Ticks of barely moving before an agent looks for a new path.
const STUCK_TICKS: u16 = 90;
/// How far a `target` moves before its agent finds a new path to it.
const FOLLOW_SLACK: P = ONE / 2;
/// Agents closer than their radii and this push apart.
const AVOID_MARGIN: P = ONE / 4;

/// The area agents can walk, baked from the scene: a box round its object
/// (world axes; the object's turn and scale don't change it). Put one on
/// an empty object over the level.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct NavMeshSurface {
    /// The box to bake, in units, centred on the object.
    pub size: FxVec3,
    /// How wide one cell of the walkable grid is. Smaller fits tighter
    /// gaps but bakes and searches slower (a side has at most 1024).
    pub cell_size: Fx,
    /// How far agents keep from walls and obstacles.
    pub agent_radius: Fx,
    /// How tall agents are: they don't walk under anything lower.
    pub agent_height: Fx,
    /// The steepest ground agents walk on, in degrees.
    #[reflect(range(0, 89))]
    pub max_slope: Fx,
    /// The tallest step agents climb (and the lowest obstacle that stops
    /// them).
    pub step_height: Fx,
    /// The collider layers that count as ground and obstacles.
    #[reflect(layer_mask)]
    pub layers: u32,
}

impl Default for NavMeshSurface {
    fn default() -> Self {
        NavMeshSurface {
            size: FxVec3::from_units(20, 10, 20),
            cell_size: Fx::from_subpx(0, 64),
            agent_radius: Fx::from_subpx(0, 128),
            agent_height: Fx::from_px(2),
            max_slope: Fx::from_px(45),
            step_height: Fx::from_subpx(0, 102),
            layers: u32::MAX,
        }
    }
}

/// What a [`NavAgent3D`] is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum NavStatus {
    /// No destination.
    #[default]
    Idle,
    /// On its way.
    Moving,
    /// It got there (and was sent `DestinationReached`).
    Arrived,
    /// There's no way there (and it was sent `PathFailed`).
    Failed,
}

/// Walks its object to a destination on a [`NavMeshSurface`], round
/// obstacles, like Unity's NavMeshAgent. Set the destination from a
/// script (`ctx.set_destination3d(me, point)`) or name an object in
/// `target` to follow. Give it a capsule collider and a Rigidbody3D:
/// Dynamic falls with gravity; Kinematic (or none) is kept on the ground.
/// Its object hears `DestinationReached` when it gets there and
/// `PathFailed` when there's no way.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct NavAgent3D {
    /// Top speed, in units a second.
    pub speed: Fx,
    /// How quickly it speeds up and slows down, in units a second, each
    /// second. Zero changes speed at once.
    pub acceleration: Fx,
    /// How fast it turns to face the way it goes, in degrees a second.
    /// Zero never turns it.
    pub angular_speed: Fx,
    /// How far from the destination it stops.
    pub stopping_distance: Fx,
    /// How wide it is, for keeping apart from other agents.
    pub radius: Fx,
    /// Steers round other agents.
    pub avoidance: bool,
    /// The name of an object to walk to (and follow when it moves); empty
    /// for none.
    pub target: String,
    /// Where it's going, in the world.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[reflect(read_only)]
    pub destination: Option<FxVec3>,
    /// What it's doing.
    #[reflect(read_only)]
    pub status: NavStatus,
    /// How it's moving, in units a second.
    #[reflect(read_only)]
    pub velocity: FxVec3,
    /// The corners still to reach, in the world; the last is the end.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[reflect(skip)]
    pub path: Vec<FxVec3>,
    /// Which of `path` it's heading for.
    #[serde(skip_serializing_if = "is_zero")]
    #[reflect(skip)]
    pub corner: u16,
    /// The destination its path was found for.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[reflect(skip)]
    pathed_to: Option<FxVec3>,
    /// Ticks it has barely moved.
    #[serde(skip_serializing_if = "is_zero")]
    #[reflect(skip)]
    stuck: u16,
}

fn is_zero(v: &u16) -> bool {
    *v == 0
}

impl Default for NavAgent3D {
    fn default() -> Self {
        NavAgent3D {
            speed: Fx::from_subpx(3, 128),
            acceleration: Fx::from_px(8),
            angular_speed: Fx::from_px(360),
            stopping_distance: Fx::ZERO,
            radius: Fx::from_subpx(0, 128),
            avoidance: true,
            target: String::new(),
            destination: None,
            status: NavStatus::Idle,
            velocity: FxVec3::ZERO,
            path: Vec::new(),
            corner: 0,
            pathed_to: None,
            stuck: 0,
        }
    }
}

impl NavAgent3D {
    /// Sends it to `point` (a new path is found even if it's the same
    /// place).
    pub fn set_destination(&mut self, point: FxVec3) {
        self.destination = Some(point);
        self.pathed_to = None;
    }

    /// Stops it where it is and forgets its destination.
    pub fn stop(&mut self) {
        self.destination = None;
        self.pathed_to = None;
        self.path.clear();
        self.corner = 0;
        self.velocity = FxVec3::ZERO;
        self.status = NavStatus::Idle;
        self.stuck = 0;
    }
}

// ---------------------------------------------------------------------------
// Baking.

/// A surface's settings in precise units.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Settings {
    centre: P3,
    half: P3,
    cell: P,
    radius: P,
    height: P,
    step: P,
    /// The least a walkable ground's normal points up: cos(max_slope).
    min_up: P,
    /// tan(max_slope): how much a slope rises along one unit.
    rise: P,
}

/// Everything a bake is made from. Equal keys bake equal grids.
#[derive(Clone, Debug)]
struct BakeKey {
    settings: Settings,
    solids: Vec<Shape3D>,
    fields: Vec<Arc<Heightfield>>,
    /// Each ocean's calm level and where it stops.
    seas: Vec<(P, Option<[P; 4]>)>,
}

impl PartialEq for BakeKey {
    fn eq(&self, o: &Self) -> bool {
        self.settings == o.settings
            && self.solids == o.solids
            && self.seas == o.seas
            && self.fields.len() == o.fields.len()
            && self.fields.iter().zip(&o.fields).all(|(a, b)| Arc::ptr_eq(a, b) || a == b)
    }
}

/// A baked [`NavMeshSurface`]: a grid of cells, a row along x at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavGrid {
    /// The corner of cell (0, 0) with the smallest x and z.
    pub origin: (P, P),
    /// One cell's width.
    pub cell: P,
    /// Cells along x.
    pub nx: usize,
    /// Cells along z.
    pub nz: usize,
    /// Each cell's ground height (where it has any).
    pub heights: Vec<P>,
    /// Which cells agents can stand in.
    pub walkable: Vec<bool>,
    /// Which cells reach which: equal numbers are joined, 0 is unwalkable.
    pub regions: Vec<u32>,
    /// The most a straight step between cells climbs.
    climb: P,
    /// The most a diagonal step climbs.
    climb_diagonal: P,
    step: P,
    /// What agents stand on, to keep them on the ground.
    solids: Vec<Shape3D>,
    fields: Vec<Arc<Heightfield>>,
}

/// Side neighbours, then diagonals.
const NEIGHBOURS: [(i64, i64); 8] =
    [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];

impl NavGrid {
    /// The index of cell (`i`, `j`).
    pub fn index(&self, i: usize, j: usize) -> usize {
        j * self.nx + i
    }

    /// The middle of cell `k` (x, z).
    pub fn centre(&self, k: usize) -> (P, P) {
        let (i, j) = ((k % self.nx) as P, (k / self.nx) as P);
        (
            self.origin.0 + self.cell * i + self.cell / 2,
            self.origin.1 + self.cell * j + self.cell / 2,
        )
    }

    /// The middle of cell `k` on its ground.
    pub fn point(&self, k: usize) -> P3 {
        let (x, z) = self.centre(k);
        P3::new(x, self.heights[k], z)
    }

    /// The cell over world (`x`, `z`), or `None` off the grid.
    pub fn cell_at(&self, x: P, z: P) -> Option<usize> {
        let (i, j) =
            ((x - self.origin.0).div_euclid(self.cell), (z - self.origin.1).div_euclid(self.cell));
        (i >= 0 && j >= 0 && (i as usize) < self.nx && (j as usize) < self.nz)
            .then(|| self.index(i as usize, j as usize))
    }

    /// Whether world (`x`, `z`) is over the grid.
    fn covers(&self, x: P, z: P) -> bool {
        self.cell_at(x, z).is_some()
    }

    /// The neighbour of `k` by (`di`, `dj`) if an agent can step there,
    /// and what the step costs.
    fn link(&self, k: usize, di: i64, dj: i64) -> Option<(usize, u32)> {
        let (i, j) = ((k % self.nx) as i64, (k / self.nx) as i64);
        let (ni, nj) = (i + di, j + dj);
        if ni < 0 || nj < 0 || ni >= self.nx as i64 || nj >= self.nz as i64 {
            return None;
        }
        let m = self.index(ni as usize, nj as usize);
        if !self.walkable[k] || !self.walkable[m] {
            return None;
        }
        let diagonal = di != 0 && dj != 0;
        if diagonal
            && (!self.walkable[self.index(ni as usize, j as usize)]
                || !self.walkable[self.index(i as usize, nj as usize)])
        {
            return None;
        }
        let climb = if diagonal { self.climb_diagonal } else { self.climb };
        ((self.heights[m] - self.heights[k]).abs() <= climb)
            .then_some((m, if diagonal { DIAGONAL } else { STRAIGHT }))
    }

    /// The cells an agent in `k` can step to, and what each step costs.
    pub fn neighbours(&self, k: usize) -> impl Iterator<Item = (usize, u32)> + '_ {
        NEIGHBOURS.iter().filter_map(move |&(di, dj)| self.link(k, di, dj))
    }

    /// The walkable cell nearest world (`x`, `z`) (ties to the lowest
    /// index), or `None` if no cell is walkable.
    pub fn nearest(&self, x: P, z: P) -> Option<usize> {
        let clamp = |v: P, o: P, n: usize| (v - o).div_euclid(self.cell).clamp(0, n as P - 1);
        let (ci, cj) = (clamp(x, self.origin.0, self.nx), clamp(z, self.origin.1, self.nz));
        let here = self.index(ci as usize, cj as usize);
        if self.walkable[here] && self.cell_at(x, z) == Some(here) {
            return Some(here);
        }
        let mut best: Option<(i128, usize)> = None;
        let far = self.nx.max(self.nz) as P;
        for ring in 0..=far {
            if let Some((d, _)) = best {
                let gap = ((ring - 1).max(0) * self.cell) as i128;
                if gap * gap > d {
                    break;
                }
            }
            for dj in -ring..=ring {
                for di in -ring..=ring {
                    if di.abs() != ring && dj.abs() != ring {
                        continue;
                    }
                    let (i, j) = (ci + di, cj + dj);
                    if i < 0 || j < 0 || i >= self.nx as P || j >= self.nz as P {
                        continue;
                    }
                    let k = self.index(i as usize, j as usize);
                    if !self.walkable[k] {
                        continue;
                    }
                    let (cx, cz) = self.centre(k);
                    let (dx, dz) = ((cx - x) as i128, (cz - z) as i128);
                    let d = dx * dx + dz * dz;
                    if best.is_none_or(|(bd, bk)| (d, k) < (bd, bk)) {
                        best = Some((d, k));
                    }
                }
            }
        }
        best.map(|(_, k)| k)
    }

    /// The cells of the cheapest way from cell `from` to cell `to` (both
    /// ends included), by A*, or `None` if there's none.
    pub fn search(&self, from: usize, to: usize) -> Option<Vec<usize>> {
        let (r, s) = (self.regions[from], self.regions[to]);
        if r == 0 || r != s {
            return None;
        }
        if from == to {
            return Some(vec![from]);
        }
        let n = self.walkable.len();
        let (gi, gj) = ((to % self.nx) as i64, (to / self.nx) as i64);
        // Octile distance: the cost with nothing in the way.
        let guess = |k: usize| -> u32 {
            let dx = ((k % self.nx) as i64 - gi).unsigned_abs() as u32;
            let dz = ((k / self.nx) as i64 - gj).unsigned_abs() as u32;
            STRAIGHT * dx.max(dz) + (DIAGONAL - STRAIGHT) * dx.min(dz)
        };
        let mut cost = vec![u32::MAX; n];
        let mut came = vec![u32::MAX; n];
        let mut done = vec![false; n];
        let mut open = BinaryHeap::new();
        cost[from] = 0;
        open.push(Reverse((guess(from), guess(from), from)));
        let mut looked = 0;
        while let Some(Reverse((_, _, k))) = open.pop() {
            if done[k] {
                continue;
            }
            done[k] = true;
            if k == to {
                let mut cells = vec![to];
                let mut at = to;
                while at != from {
                    at = came[at] as usize;
                    cells.push(at);
                }
                cells.reverse();
                return Some(cells);
            }
            looked += 1;
            if looked > MAX_SEARCH {
                return None;
            }
            for (m, step) in self.neighbours(k) {
                if done[m] {
                    continue;
                }
                let c = cost[k] + step;
                if c < cost[m] {
                    cost[m] = c;
                    came[m] = k as u32;
                    let h = guess(m);
                    open.push(Reverse((c + h, h, m)));
                }
            }
        }
        None
    }

    /// What a path through `cells` costs.
    pub fn cost(&self, cells: &[usize]) -> u32 {
        cells
            .windows(2)
            .map(|w| {
                if w[0] % self.nx != w[1] % self.nx && w[0] / self.nx != w[1] / self.nx {
                    DIAGONAL
                } else {
                    STRAIGHT
                }
            })
            .sum()
    }

    /// Whether an agent can walk straight from `a` to `b` (x, z): every
    /// cell the line crosses is walkable and joined to the one before.
    pub fn clear(&self, a: (P, P), b: (P, P)) -> bool {
        let Some(mut prev) = self.cell_at(a.0, a.1) else { return false };
        if !self.walkable[prev] {
            return false;
        }
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        // Four samples a cell, so no cell is skipped.
        let steps = (dx.abs().max(dz.abs()) * 4 / self.cell + 1).min(1 << 16) as i128;
        for s in 1..=steps {
            let x = a.0 + (dx as i128 * s / steps) as P;
            let z = a.1 + (dz as i128 * s / steps) as P;
            let Some(k) = self.cell_at(x, z) else { return false };
            if k == prev {
                continue;
            }
            let di = (k % self.nx) as i64 - (prev % self.nx) as i64;
            let dj = (k / self.nx) as i64 - (prev / self.nx) as i64;
            if di.abs() > 1 || dj.abs() > 1 || self.link(prev, di, dj).is_none() {
                return false;
            }
            prev = k;
        }
        true
    }

    /// The way from `from` to `to` in the world: its corners, from (the
    /// walkable point nearest) `from` to (the one nearest) `to`, each on
    /// the ground. `None` if there's no way.
    pub fn path(&self, from: P3, to: P3) -> Option<Vec<P3>> {
        let a = self.nearest(from.x, from.z)?;
        let b = self.nearest(to.x, to.z)?;
        let cells = self.search(a, b)?;
        let snap = |k: usize, p: P3| {
            if self.cell_at(p.x, p.z) == Some(k) {
                P3::new(p.x, self.heights[k], p.z)
            } else {
                self.point(k)
            }
        };
        let mut points = vec![snap(a, from)];
        // Nothing is between the ends when they're in one cell or two.
        let between = cells.get(1..cells.len() - 1).unwrap_or_default();
        points.extend(between.iter().map(|&k| self.point(k)));
        points.push(snap(b, to));
        Some(self.smooth(&points))
    }

    /// `points` with each corner that the one before can see past dropped.
    pub fn smooth(&self, points: &[P3]) -> Vec<P3> {
        let Some(&first) = points.first() else { return Vec::new() };
        let mut out = vec![first];
        let last = points.len() - 1;
        let mut at = 0;
        while at < last {
            let mut to = at + 1;
            let from = (points[at].x, points[at].z);
            while to < last && self.clear(from, (points[to + 1].x, points[to + 1].z)) {
                to += 1;
            }
            out.push(points[to]);
            at = to;
        }
        out
    }

    /// The highest ground at world (`x`, `z`) no higher than `below`.
    pub fn ground(&self, x: P, z: P, below: P) -> Option<P> {
        let down = P3::new(0, -ONE, 0);
        let start = P3::new(x, below, z);
        let solid = self
            .solids
            .iter()
            .filter_map(|s| shape3d::raycast(s, start, down, ONE * 1000).map(|(t, _)| below - t));
        let terrain = self
            .fields
            .iter()
            .filter_map(|f| f.surface(x, z).map(|(h, _)| h).filter(|&h| h <= below));
        solid.chain(terrain).max()
    }

    /// The borders of the walkable area, as lines on the ground: for a
    /// gizmo.
    pub fn edges(&self) -> Vec<(FxVec3, FxVec3)> {
        let mut out = Vec::new();
        let lift = ONE / 20;
        for k in (0..self.walkable.len()).filter(|&k| self.walkable[k]) {
            let (cx, cz) = self.centre(k);
            let (h, y) = (self.cell / 2, self.heights[k] + lift);
            let sides = [
                ((1, 0), (cx + h, cz - h), (cx + h, cz + h)),
                ((-1, 0), (cx - h, cz - h), (cx - h, cz + h)),
                ((0, 1), (cx - h, cz + h), (cx + h, cz + h)),
                ((0, -1), (cx - h, cz - h), (cx + h, cz - h)),
            ];
            for ((di, dj), a, b) in sides {
                if self.link(k, di, dj).is_none() {
                    out.push((P3::new(a.0, y, a.1).to_fx(), P3::new(b.0, y, b.1).to_fx()));
                }
            }
        }
        out
    }
}

/// `degrees` (0 to 89) as cos and tan.
fn slope(degrees: Fx) -> (P, P) {
    let d = degrees.clamp(Fx::ZERO, Fx::from_px(89));
    let (s, c) = (precise::from_fx(d.sin_deg()), precise::from_fx(d.cos_deg()).max(ONE / 64));
    (c, div(s, c))
}

fn settings(scene: &Scene, id: ObjectId, s: &NavMeshSurface) -> Settings {
    let (min_up, rise) = slope(s.max_slope);
    let p = |v: Fx| precise::from_fx(v).abs();
    Settings {
        centre: physics3d::frame(scene, id).origin,
        half: P3::new(p(s.size.x) / 2, p(s.size.y) / 2, p(s.size.z) / 2),
        cell: p(s.cell_size).max(ONE / 16),
        radius: p(s.agent_radius),
        height: p(s.agent_height),
        step: p(s.step_height),
        min_up,
        rise,
    }
}

fn key(scene: &Scene, id: ObjectId, s: &NavMeshSurface) -> BakeKey {
    let settings = settings(scene, id, s);
    let on = |layer: u8| s.layers & (1 << (layer & 31)) != 0;
    let grow = settings.radius + settings.cell;
    let (lo, hi) = (settings.centre - settings.half, settings.centre + settings.half);
    let near = |sh: &Shape3D| {
        let b = sh.aabb();
        b.max.x >= lo.x - grow
            && b.min.x <= hi.x + grow
            && b.max.z >= lo.z - grow
            && b.min.z <= hi.z + grow
            && b.max.y >= lo.y
            && b.min.y <= hi.y + settings.height
    };
    let solids = physics3d::solids(scene)
        .into_iter()
        .filter(|(oid, sh, layer, moves)| {
            !moves && on(*layer) && !scene.has::<NavAgent3D>(*oid) && near(sh)
        })
        .map(|(_, sh, _, _)| sh)
        .collect();
    let fields = crate::terrain::colliders(scene)
        .into_iter()
        .filter(|(_, t, _)| on(t.layer))
        .map(|(_, _, f)| f)
        .collect();
    let seas = scene
        .iter::<crate::Ocean3D>()
        .map(|(oid, o)| {
            let w = crate::ocean::WaveSet::of(scene, oid, o, 0);
            (w.sea_level, w.bounds)
        })
        .collect();
    BakeKey { settings, solids, fields, seas }
}

fn bake_key(key: &BakeKey) -> NavGrid {
    let s = &key.settings;
    let cell = s.cell;
    let count = |half: P| (((2 * half + cell - 1) / cell).clamp(1, MAX_CELLS as P)) as usize;
    let (nx, nz) = (count(s.half.x), count(s.half.z));
    let origin = (s.centre.x - cell * nx as P / 2, s.centre.z - cell * nz as P / 2);
    let (bottom, top) = (s.centre.y - s.half.y, s.centre.y + s.half.y);
    let climb = s.step.max(mul(cell, s.rise)) + ONE / 64;
    let climb_diagonal = s.step.max(mul(cell * 181 / 128, s.rise)) + ONE / 64;
    let mut grid = NavGrid {
        origin,
        cell,
        nx,
        nz,
        heights: vec![0; nx * nz],
        walkable: vec![false; nx * nz],
        regions: vec![0; nx * nz],
        climb,
        climb_diagonal,
        step: s.step,
        solids: key.solids.clone(),
        fields: key.fields.clone(),
    };
    // The cells under an axis-aligned box (x, z), grown by `by`.
    let span = |min: P3, max: P3, by: P| {
        let lo = |v: P, o: P| ((v - by - o).div_euclid(cell)).max(0) as usize;
        let hi = |v: P, o: P, n: usize| ((v + by - o).div_euclid(cell)).min(n as P - 1);
        let (i0, j0) = (lo(min.x, origin.0), lo(min.z, origin.1));
        let (i1, j1) = (hi(max.x, origin.0, nx), hi(max.z, origin.1, nz));
        (i0, j0, i1, j1)
    };

    // The ground: the highest surface in each column, and how much it
    // faces up.
    let mut ground: Vec<Option<(P, P)>> = vec![None; nx * nz];
    let mut higher = |k: usize, h: P, up: P| {
        if ground[k].is_none_or(|(g, _)| h > g) {
            ground[k] = Some((h, up));
        }
    };
    for f in &key.fields {
        for k in 0..nx * nz {
            let (x, z) = grid.centre(k);
            if let Some((h, n)) = f.surface(x, z)
                && (bottom..=top).contains(&h)
            {
                higher(k, h, n.y);
            }
        }
    }
    let start = top + ONE / 8;
    let reach = start - bottom;
    let down = P3::new(0, -ONE, 0);
    for shape in &key.solids {
        let b = shape.aabb();
        let (i0, j0, i1, j1) = span(b.min, b.max, 0);
        for j in j0 as P..=j1 {
            for i in i0 as P..=i1 {
                let k = grid.index(i as usize, j as usize);
                let (x, z) = grid.centre(k);
                if let Some((t, n)) = shape3d::raycast(shape, P3::new(x, start, z), down, reach) {
                    higher(k, start - t, n.y);
                }
            }
        }
    }

    // Steep ground, flooded ground.
    let mut ok: Vec<bool> = vec![false; nx * nz];
    for k in 0..nx * nz {
        let Some((h, up)) = ground[k] else { continue };
        grid.heights[k] = h;
        let (x, z) = grid.centre(k);
        let flooded = key.seas.iter().any(|(level, bounds)| {
            h < *level
                && bounds
                    .is_none_or(|[x0, z0, x1, z1]| (x0..=x1).contains(&x) && (z0..=z1).contains(&z))
        });
        ok[k] = up >= s.min_up && !flooded;
    }
    // Room for the agent: an upright capsule on the ground, from the step
    // up to its height, touching nothing.
    let r = s.radius;
    let body = |k: usize| {
        let (x, z) = grid.centre(k);
        let h = grid.heights[k];
        let low = h + s.step + r;
        let high = (h + s.height - r).max(low);
        Shape3D::Round { a: P3::new(x, low, z), b: P3::new(x, high, z), radius: r }
    };
    let hits = |a: &Shape3D, b: &Shape3D| shape3d::touch(a, b, 0).is_some_and(|t| t.depth > 0);
    for shape in &key.solids {
        let b = shape.aabb();
        let (i0, j0, i1, j1) = span(b.min, b.max, r);
        for j in j0 as P..=j1 {
            for i in i0 as P..=i1 {
                let k = grid.index(i as usize, j as usize);
                if ok[k] && hits(&body(k), shape) {
                    ok[k] = false;
                }
            }
        }
    }
    for f in &key.fields {
        for (k, walkable) in ok.iter_mut().enumerate().take(nx * nz) {
            if *walkable && f.touch(&body(k), 0).is_some_and(|t| t.depth > 0) {
                *walkable = false;
            }
        }
    }
    grid.walkable = ok;

    // Regions: which cells reach which.
    let mut next = 0;
    let mut queue = Vec::new();
    for k in 0..nx * nz {
        if !grid.walkable[k] || grid.regions[k] != 0 {
            continue;
        }
        next += 1;
        grid.regions[k] = next;
        queue.push(k);
        while let Some(c) = queue.pop() {
            let found: Vec<usize> = grid.neighbours(c).map(|(m, _)| m).collect();
            for m in found {
                if grid.regions[m] == 0 {
                    grid.regions[m] = next;
                    queue.push(m);
                }
            }
        }
    }
    grid
}

/// Recent bakes, newest last: a surface is baked again only when what it's
/// made from changes.
static BAKES: Mutex<Vec<(BakeKey, Arc<NavGrid>)>> = Mutex::new(Vec::new());
const KEEP: usize = 8;

fn cached(key: BakeKey) -> Arc<NavGrid> {
    {
        let mut list = BAKES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = list.iter().position(|(k, _)| *k == key) {
            let entry = list.remove(at);
            let grid = entry.1.clone();
            list.push(entry);
            return grid;
        }
    }
    // Baked outside the lock, so other threads' lookups don't wait.
    let grid = Arc::new(bake_key(&key));
    let mut list = BAKES.lock().unwrap_or_else(|e| e.into_inner());
    if list.len() >= KEEP {
        list.remove(0);
    }
    list.push((key, grid.clone()));
    grid
}

/// The [`NavMeshSurface`] on `id`, baked (or the bake from before, if
/// nothing it's made from has changed).
pub fn bake(scene: &Scene, id: ObjectId) -> Option<Arc<NavGrid>> {
    let s = scene.get::<NavMeshSurface>(id)?;
    Some(cached(key(scene, id, s)))
}

/// Every active surface in the scene, baked, in object order.
pub fn surfaces(scene: &Scene) -> Vec<Arc<NavGrid>> {
    scene.iter::<NavMeshSurface>().map(|(id, s)| cached(key(scene, id, s))).collect()
}

/// The surface over (`x`, `z`), else the first.
fn grid_for(grids: &[Arc<NavGrid>], x: P, z: P) -> Option<&Arc<NavGrid>> {
    grids.iter().find(|g| g.covers(x, z)).or(grids.first())
}

/// The way from `from` to `to` over the scene's surfaces (the one under
/// `from`): its corners, both ends included. `None` if there's no way.
pub fn find_path(scene: &Scene, from: FxVec3, to: FxVec3) -> Option<Vec<FxVec3>> {
    let grids = surfaces(scene);
    let (a, b) = (P3::from_fx(from), P3::from_fx(to));
    let grid = grid_for(&grids, a.x, a.z)?;
    Some(grid.path(a, b)?.into_iter().map(P3::to_fx).collect())
}

/// The walkable point nearest `point` on the scene's surfaces (the one
/// under it), on the ground. `None` without a walkable cell.
pub fn nearest_walkable(scene: &Scene, point: FxVec3) -> Option<FxVec3> {
    let grids = surfaces(scene);
    let p = P3::from_fx(point);
    let grid = grid_for(&grids, p.x, p.z)?;
    let k = grid.nearest(p.x, p.z)?;
    let at = if grid.cell_at(p.x, p.z) == Some(k) {
        P3::new(p.x, grid.heights[k], p.z)
    } else {
        grid.point(k)
    };
    Some(at.to_fx())
}

// ---------------------------------------------------------------------------
// Agents.

/// Only along the ground.
fn flat(v: P3) -> P3 {
    P3::new(v.x, 0, v.z)
}

/// One tick of every [`NavAgent3D`], in object order. Gives back the
/// messages to send: `DestinationReached` and `PathFailed`.
pub fn tick(scene: &mut Scene) -> Vec<(ObjectId, &'static str)> {
    let ids: Vec<ObjectId> = scene.iter::<NavAgent3D>().map(|(id, _)| id).collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let grids = surfaces(scene);
    // Where every agent is as the tick starts, for keeping apart.
    let others: Vec<(ObjectId, P3, P)> = ids
        .iter()
        .map(|&id| {
            let r = scene.get::<NavAgent3D>(id).map_or(0, |a| precise::from_fx(a.radius).abs());
            (id, physics3d::frame(scene, id).origin, r)
        })
        .collect();
    // How far below each agent's origin its feet are.
    let solids = physics3d::solids(scene);
    let mut out = Vec::new();
    for id in ids {
        let origin = physics3d::frame(scene, id).origin;
        let feet = solids
            .iter()
            .filter(|(oid, ..)| *oid == id)
            .map(|(_, sh, ..)| sh.aabb().min.y - origin.y)
            .min()
            .unwrap_or(0);
        step(scene, id, &grids, &others, feet, &mut out);
    }
    out
}

fn step(
    scene: &mut Scene,
    id: ObjectId,
    grids: &[Arc<NavGrid>],
    others: &[(ObjectId, P3, P)],
    feet: P,
    out: &mut Vec<(ObjectId, &'static str)>,
) {
    let Some(mut a) = scene.get::<NavAgent3D>(id).cloned() else { return };
    let before = a.clone();
    let pos = physics3d::frame(scene, id).origin;
    let grid = grid_for(grids, pos.x, pos.z);

    // Follow the target.
    if !a.target.is_empty()
        && let Some(t) = scene.walk().into_iter().find(|o| scene.name(*o) == Some(&a.target))
        && t != id
    {
        let at = P3::from_fx(crate::script3d::world_position(scene, t));
        let near =
            a.destination.is_some_and(|d| flat(P3::from_fx(d) - at).length() <= FOLLOW_SLACK);
        if !near {
            a.destination = Some(at.to_fx());
        }
    }

    // A new destination: a new path.
    if a.destination != a.pathed_to {
        a.pathed_to = a.destination;
        a.path.clear();
        a.corner = 0;
        a.stuck = 0;
        match a.destination {
            None => a.status = NavStatus::Idle,
            Some(d) => match grid.and_then(|g| g.path(pos, P3::from_fx(d))) {
                Some(points) => {
                    a.path = points.into_iter().skip(1).map(P3::to_fx).collect();
                    a.status = NavStatus::Moving;
                }
                None => {
                    if a.status != NavStatus::Failed {
                        out.push((id, "PathFailed"));
                    }
                    a.status = NavStatus::Failed;
                }
            },
        }
    }

    let hz = TICK_HZ as i64;
    let speed = precise::from_fx(a.speed).max(0);
    let accel = precise::from_fx(a.acceleration).max(0);
    let mut desired = P3::ZERO;
    if a.status == NavStatus::Moving {
        loop {
            let Some(&corner) = a.path.get(usize::from(a.corner)) else {
                a.status = NavStatus::Arrived;
                out.push((id, "DestinationReached"));
                break;
            };
            let to = flat(P3::from_fx(corner) - pos);
            let dist = to.length();
            let last = usize::from(a.corner) + 1 >= a.path.len();
            if last {
                let stop = precise::from_fx(a.stopping_distance).max(0);
                if dist <= stop + ARRIVE {
                    a.status = NavStatus::Arrived;
                    a.path.clear();
                    a.corner = 0;
                    out.push((id, "DestinationReached"));
                    break;
                }
                // Slow down to stop there.
                let brake =
                    if accel == 0 { speed } else { precise::sqrt(2 * mul(accel, dist - stop)) };
                desired = to.normalize().scale(speed.min(brake));
                break;
            }
            if dist <= CORNER_REACH {
                a.corner += 1;
                continue;
            }
            desired = to.normalize().scale(speed);
            break;
        }
    }

    // Keep apart from other agents, and pass the ones ahead on the right.
    if a.avoidance && desired != P3::ZERO {
        let me = precise::from_fx(a.radius).abs();
        let ahead_way = desired.normalize();
        let right = P3::new(-ahead_way.z, 0, ahead_way.x);
        let mut push = P3::ZERO;
        for &(other, at, r) in others {
            if other == id {
                continue;
            }
            let reach = me + r + AVOID_MARGIN;
            let away = flat(pos - at);
            let dist = away.length();
            if dist < reach {
                let way = if dist == 0 {
                    if id > other { P3::X } else { -P3::X }
                } else {
                    away.normalize()
                };
                push += way.scale(div(reach - dist, reach.max(1)));
            }
            let toward = -away;
            let along = toward.dot(ahead_way);
            let across = toward.dot(right);
            if along > 0 && along < reach * 2 && across.abs() < reach {
                push += right.scale(div(reach * 2 - along, reach * 4));
            }
        }
        desired += push.scale(speed);
        let len = desired.length();
        if len > speed && len > 0 {
            desired = desired.normalize().scale(speed);
        }
    }

    // Speed up or slow down towards it.
    let mut v = flat(P3::from_fx(a.velocity));
    if a.status != NavStatus::Moving {
        desired = P3::ZERO;
    }
    let change = desired - v;
    let most = accel / hz;
    v = if accel == 0 || change.length() <= most {
        desired
    } else {
        v + change.normalize().scale(most)
    };

    let body = scene.get::<Rigidbody3D>(id).map(|b| b.body_type);
    if body != Some(BodyType::Static) && (v != P3::ZERO || a.status == NavStatus::Moving) {
        // Off the ground by a step while it moves (as a character
        // controller does), so slopes and low steps don't hold it back,
        // then down onto the ground again.
        let lift = match (body, grid) {
            (Some(BodyType::Dynamic), _) | (_, None) => 0,
            (_, Some(g)) => g.step,
        };
        physics3d::move_by(scene, id, P3::new(0, lift, 0));
        let moved = physics3d::move_and_slide(scene, id, v.to_fx());
        v = flat(P3::from_fx(moved.velocity));
        match body {
            Some(BodyType::Dynamic) => {
                // Gravity is physics' job; going sideways is ours.
                if let Some(b) = scene.get_mut::<Rigidbody3D>(id) {
                    let bv = b.precise_velocity();
                    b.set_precise_velocity(P3::new(0, bv.y, 0));
                }
            }
            _ => {
                if let Some(g) = grid {
                    let now = physics3d::frame(scene, id).origin;
                    let foot = now.y + feet;
                    let drop = match g.ground(now.x, now.z, foot + ONE / 16) {
                        Some(h) => h - foot,
                        None => -lift,
                    };
                    physics3d::move_by(scene, id, P3::new(0, drop, 0));
                }
            }
        }
        let after = physics3d::frame(scene, id).origin;
        // Barely moving when it should: find another way.
        let went = flat(after - pos).length() * hz;
        let wanted = desired.length();
        if a.status == NavStatus::Moving && wanted > ONE / 4 && went * 4 < wanted {
            a.stuck += 1;
            if a.stuck >= STUCK_TICKS {
                a.stuck = 0;
                a.pathed_to = None;
            }
        } else {
            a.stuck = 0;
        }
    }
    a.velocity = v.to_fx();

    // Face the way it goes.
    let turn = a.angular_speed.abs() / TICK_HZ as i32;
    if turn > Fx::ZERO && v.length() > ONE / 8 {
        let fv = v.to_fx();
        let want = Fx::atan2_deg(-fv.x, -fv.z);
        let rot = crate::script3d::rotation(scene, id);
        let by = (want - rot.y).wrap_deg().clamp(-turn, turn);
        if by != Fx::ZERO {
            crate::script3d::set_rotation(scene, id, FxVec3::new(rot.x, rot.y + by, rot.z));
        }
    }

    if a != before
        && let Some(slot) = scene.get_mut::<NavAgent3D>(id)
    {
        *slot = a;
    }
}
