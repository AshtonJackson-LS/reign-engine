//! Terrain: a [`Terrain3D`] is a hilly ground mesh made from a heightmap
//! image or from fractal noise, drawn with grass on the flat and rock on
//! the steep, and solid to 3D physics, so bodies roll and rest on it,
//! characters walk over it, rays hit it and [`crate::Foliage`] with
//! `snap_to_ground` grows on it.
//!
//! The heights physics uses are integers ([`P`]), worked out from the
//! image's bytes or from integer noise, so collisions are the same on every
//! machine. The drawn mesh is made from the same heights.
//!
//! The terrain is centred on its object in x and z, and its lowest possible
//! ground (height 0) is at the object's y. Only the object's position and
//! scale count; its rotation (and its parents') is ignored.

use std::sync::{Arc, Mutex};

use reign::assets::{AssetDb, Guid, Handle, Material, RgbaImage, Texture};
use reign::core::{Fx, FxVec3};
use reign::physics::precise::{self, ONE, P, P_BITS, P3, div, mul};
use reign::physics::shape3d::Heightfield;
use reign::render::{Color, MeshData, Vec3, Vertex3D};
use reign::scene::{Component, ObjectId, Rgba8, Scene};
use serde::{Deserialize, Serialize};

/// A hilly ground, `size.x` by `size.z` units centred on the object, up to
/// `size.y` high above it. Its shape comes from `heightmap` (the red
/// channel: black is low, white is high) or, without one, from noise
/// picked by `seed`. It collides like any static 3D collider.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Terrain3D {
    /// Width (x), greatest height (y) and depth (z), in units.
    pub size: FxVec3,
    /// Grid cells along each side: more is finer and slower.
    #[reflect(range(2, 256))]
    pub resolution: u16,
    /// A greyscale image whose red channel is the height; empty makes
    /// hills from `seed`.
    pub heightmap: Handle<Texture>,
    /// Picks the hills when there's no heightmap: change it for others.
    pub seed: u32,
    /// Roughly how many hills across: bigger makes more, smaller hills.
    #[reflect(range(1, 32))]
    pub hills: u8,
    /// Layers of ever smaller bumps on the hills.
    #[reflect(range(1, 8))]
    pub octaves: u8,
    /// Percent: how strong each smaller layer of bumps is.
    #[reflect(range(0, 100))]
    pub roughness: u8,
    /// A `.material.ron`; empty is plain Lit. Its texture repeats `tiling`
    /// times across the terrain.
    pub material: Handle<Material>,
    #[reflect(range(1, 256))]
    pub tiling: u16,
    /// The colour of flat ground (grass).
    pub color: Rgba8,
    /// The colour of slopes steeper than `cliff_angle` (rock).
    pub cliff_color: Rgba8,
    /// Degrees: slopes about this steep turn from `color` to `cliff_color`.
    #[reflect(range(0, 90))]
    pub cliff_angle: u8,
    pub cast_shadows: bool,
    pub receive_shadows: bool,
    /// Solid to 3D physics and rays.
    pub collide: bool,
    /// Which layer (0-31) the ground is on.
    #[reflect(range(0, 31), layer)]
    pub layer: u8,
    /// The layers it collides with, one bit each.
    #[reflect(layer_mask)]
    pub mask: u32,
    /// Percent: how much it grips what slides on it.
    #[reflect(range(0, 100))]
    pub friction: u8,
    /// Percent of speed kept when something hits it.
    #[reflect(range(0, 100))]
    pub bounciness: u8,
}

impl Default for Terrain3D {
    fn default() -> Self {
        Terrain3D {
            size: FxVec3::from_units(64, 8, 64),
            resolution: 64,
            heightmap: Handle::NONE,
            seed: 1,
            hills: 3,
            octaves: 5,
            roughness: 45,
            material: Handle::NONE,
            tiling: 16,
            color: Rgba8::rgb(92, 140, 58),
            cliff_color: Rgba8::rgb(122, 112, 100),
            cliff_angle: 35,
            cast_shadows: true,
            receive_shadows: true,
            collide: true,
            layer: 0,
            mask: u32::MAX,
            friction: 60,
            bounciness: 0,
        }
    }
}

impl Terrain3D {
    /// Cells along each side, kept in range.
    pub fn cells(&self) -> usize {
        usize::from(self.resolution.clamp(2, 256))
    }
}

/// Heights from 0 (lowest) to [`ONE`] (`size.y`), `(cells + 1)²` of them, a
/// row along x at a time.
pub type Grid = Vec<P>;

/// The red channel of `image` at each of `cells + 1` points a side,
/// sampled bilinearly (the image's left column is the terrain's `-x` edge,
/// its top row the `-z` edge), from 0 to [`ONE`].
pub fn sample_image(image: &RgbaImage, cells: usize) -> Grid {
    let (w, h) = (image.width.max(1) as i64, image.height.max(1) as i64);
    let red = |x: i64, y: i64| {
        let at = ((y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) * 4) as usize;
        P::from(image.rgba.get(at).copied().unwrap_or(0)) * ONE / 255
    };
    let n = cells.max(1) as i64;
    let mut out = Vec::with_capacity((cells + 1) * (cells + 1));
    for j in 0..=n {
        let v = j * (h - 1) * ONE / n;
        let (y0, fy) = (v >> P_BITS, v & (ONE - 1));
        for i in 0..=n {
            let u = i * (w - 1) * ONE / n;
            let (x0, fx) = (u >> P_BITS, u & (ONE - 1));
            let lerp = |a: P, b: P, f: P| a + mul(b - a, f);
            let top = lerp(red(x0, y0), red(x0 + 1, y0), fx);
            let bottom = lerp(red(x0, y0 + 1), red(x0 + 1, y0 + 1), fx);
            out.push(lerp(top, bottom, fy));
        }
    }
    out
}

/// A random number from 0 to [`ONE`] for a lattice point (SplitMix64).
fn lattice(seed: u32, octave: u32, x: i64, z: i64) -> P {
    let mut v = (u64::from(seed) << 32 | u64::from(octave))
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (z as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    v = (v ^ (v >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    v = (v ^ (v >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    v ^= v >> 31;
    (v >> 48) as P
}

/// Smooth value noise at `(u, v)` lattice units, from 0 to [`ONE`].
fn value_noise(seed: u32, octave: u32, u: P, v: P) -> P {
    let (x, z) = (u >> P_BITS, v >> P_BITS);
    let ease = |f: P| mul(mul(f, f), 3 * ONE - 2 * f);
    let (fx, fz) = (ease(u & (ONE - 1)), ease(v & (ONE - 1)));
    let lerp = |a: P, b: P, f: P| a + mul(b - a, f);
    let near = lerp(lattice(seed, octave, x, z), lattice(seed, octave, x + 1, z), fx);
    let far = lerp(lattice(seed, octave, x, z + 1), lattice(seed, octave, x + 1, z + 1), fx);
    lerp(near, far, fz)
}

/// Fractal noise hills for `t`, stretched to fill 0 to [`ONE`]: the same
/// for the same settings everywhere.
pub fn noise_grid(t: &Terrain3D) -> Grid {
    let n = t.cells() as i64;
    let octaves = u32::from(t.octaves.clamp(1, 8));
    let keep = precise::percent(t.roughness);
    let hills = i64::from(t.hills.clamp(1, 32));
    let mut out = Vec::with_capacity(((n + 1) * (n + 1)) as usize);
    for j in 0..=n {
        for i in 0..=n {
            let (mut total, mut weights, mut amp, mut freq) = (0, 0, ONE, hills);
            for o in 0..octaves {
                let (u, v) = (i * freq * ONE / n, j * freq * ONE / n);
                total += mul(amp, value_noise(t.seed, o, u, v));
                weights += amp;
                amp = mul(amp, keep);
                freq *= 2;
            }
            out.push(div(total, weights.max(1)));
        }
    }
    let (lo, hi) = (out.iter().copied().min().unwrap_or(0), out.iter().copied().max().unwrap_or(0));
    for h in &mut out {
        let f = if hi > lo { div(*h - lo, hi - lo) } else { 0 };
        // Wider valleys, rounder tops.
        *h = mul(f, (f + ONE) / 2);
    }
    out
}

/// What a grid is made from.
type GridKey = (usize, Guid, u32, u32, u8, u8, u8);

/// Recently made grids and heightfields, newest last: they're made again
/// only when what they're made from changes.
static GRIDS: Mutex<Vec<(GridKey, Arc<Grid>)>> = Mutex::new(Vec::new());
static FIELDS: Mutex<Vec<(FieldKey, Arc<Heightfield>)>> = Mutex::new(Vec::new());
const KEEP: usize = 16;

#[cfg(test)]
thread_local! {
    /// Heightmaps for tests, which have no asset database.
    static TEST_IMAGES: std::cell::RefCell<Vec<(Guid, RgbaImage)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn cached<K: PartialEq, V>(
    cache: &Mutex<Vec<(K, Arc<V>)>>,
    key: K,
    make: impl FnOnce() -> V,
) -> Arc<V> {
    let mut list = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = list.iter().position(|(k, _)| *k == key) {
        let entry = list.remove(at);
        let value = entry.1.clone();
        list.push(entry);
        return value;
    }
    let value = Arc::new(make());
    if list.len() >= KEEP {
        list.remove(0);
    }
    list.push((key, value.clone()));
    value
}

/// `t`'s heights: from its heightmap in `db` (flat if it won't load) or
/// from noise.
pub fn grid(t: &Terrain3D, db: Option<&AssetDb>) -> Arc<Grid> {
    let cells = t.cells();
    let guid = t.heightmap.guid;
    let version = if t.heightmap.is_none() { 0 } else { db.map_or(0, |db| db.version(guid)) };
    let key = if t.heightmap.is_none() {
        (cells, guid, version, t.seed, t.hills, t.octaves, t.roughness)
    } else {
        (cells, guid, version, 0, 0, 0, 0)
    };
    cached(&GRIDS, key, || {
        if t.heightmap.is_none() {
            return noise_grid(t);
        }
        #[cfg(test)]
        if let Some(image) = TEST_IMAGES
            .with(|t| t.borrow().iter().find(|(g, _)| *g == guid).map(|(_, i)| i.clone()))
        {
            return sample_image(&image, cells);
        }
        match db.map(|db| db.load(t.heightmap)) {
            Some(Ok(texture)) => sample_image(&texture.image, cells),
            Some(Err(e)) => {
                log::warn!("terrain heightmap {guid}: {e}");
                vec![0; (cells + 1) * (cells + 1)]
            }
            None => vec![0; (cells + 1) * (cells + 1)],
        }
    })
}

/// What a heightfield is made from: the grid's key, the world size and
/// where the terrain's corner is.
type FieldKey = (GridKey, P3, P3);

/// `id`'s terrain as physics sees it, in the world.
pub fn heightfield(scene: &Scene, id: ObjectId, t: &Terrain3D) -> Arc<Heightfield> {
    let db = crate::DB.get();
    let frame = crate::physics3d::frame(scene, id);
    let size = P3::new(
        mul(precise::from_fx(t.size.x).abs(), frame.scale.x),
        mul(precise::from_fx(t.size.y).abs(), frame.scale.y),
        mul(precise::from_fx(t.size.z).abs(), frame.scale.z),
    );
    let corner = frame.origin - P3::new(size.x / 2, 0, size.z / 2);
    let grid = grid(t, db);
    let cells = t.cells();
    let version =
        if t.heightmap.is_none() { 0 } else { db.map_or(0, |d| d.version(t.heightmap.guid)) };
    let grid_key = (cells, t.heightmap.guid, version, t.seed, t.hills, t.octaves, t.roughness);
    cached(&FIELDS, (grid_key, size, corner), || {
        Heightfield::new(
            corner,
            ((size.x / cells as P).max(1), (size.z / cells as P).max(1)),
            cells,
            grid.iter().map(|&h| mul(h, size.y)).collect(),
        )
    })
}

/// Every solid terrain in the scene, in object order.
pub fn colliders(scene: &Scene) -> Vec<(ObjectId, &Terrain3D, Arc<Heightfield>)> {
    scene
        .iter::<Terrain3D>()
        .filter(|(_, t)| t.collide)
        .map(|(id, t)| (id, t, heightfield(scene, id, t)))
        .collect()
}

/// The height of the highest solid terrain at world `(x, z)`, or `None`
/// where there's none.
pub fn height_at(scene: &Scene, x: Fx, z: Fx) -> Option<Fx> {
    let (x, z) = (precise::from_fx(x), precise::from_fx(z));
    colliders(scene)
        .iter()
        .filter_map(|(_, _, f)| f.surface(x, z).map(|(h, _)| h))
        .max()
        .map(precise::to_fx)
}

/// The mesh `t` is drawn with, in its object's space (before the object's
/// scale): the same triangles physics uses, smooth-shaded, coloured by
/// slope and height.
pub fn mesh(t: &Terrain3D, grid: &Grid) -> MeshData {
    let n = t.cells();
    let side = n + 1;
    let [sx, sy, sz] = t.size.to_f32().map(f32::abs);
    let (cx, cz) = (sx / n as f32, sz / n as f32);
    let height =
        |i: usize, j: usize| grid.get(j * side + i).map_or(0.0, |&h| h as f32 / ONE as f32) * sy;
    let tiling = f32::from(t.tiling.max(1));
    let rgb = |c: Rgba8| [c.r, c.g, c.b].map(f32::from);
    let (flat, cliff) = (rgb(t.color), rgb(t.cliff_color));
    // Slopes within 8 degrees either side of the cliff angle blend.
    let angle = f32::from(t.cliff_angle.min(90));
    let steep_from = (angle - 8.0).max(0.0).to_radians().cos();
    let steep_to = (angle + 8.0).min(90.0).to_radians().cos();
    let mut mesh = MeshData::default();
    mesh.vertices.reserve(side * side);
    for j in 0..side {
        for i in 0..side {
            let h = height(i, j);
            let dx = height((i + 1).min(n), j) - height(i.saturating_sub(1), j);
            let dz = height(i, (j + 1).min(n)) - height(i, j.saturating_sub(1));
            let wx = cx * ((i + 1).min(n) - i.saturating_sub(1)) as f32;
            let wz = cz * ((j + 1).min(n) - j.saturating_sub(1)) as f32;
            let normal = Vec3::new(-dx / wx, 1.0, -dz / wz).normalize();
            let position = Vec3::new(i as f32 * cx - sx / 2.0, h, j as f32 * cz - sz / 2.0);
            let steep = if steep_from > steep_to {
                ((steep_from - normal.y) / (steep_from - steep_to)).clamp(0.0, 1.0)
            } else if normal.y < steep_from {
                1.0
            } else {
                0.0
            };
            // A touch lighter up high, darker down low.
            let shade = 0.9 + 0.2 * if sy > 0.0 { h / sy } else { 0.5 };
            let mix =
                |k: usize| ((flat[k] + (cliff[k] - flat[k]) * steep) * shade).clamp(0.0, 255.0);
            let color = Color::rgba8(mix(0) as u8, mix(1) as u8, mix(2) as u8, 255);
            let uv = [i as f32 / n as f32 * tiling, j as f32 / n as f32 * tiling];
            mesh.vertices.push(Vertex3D { position, normal, uv, color });
        }
    }
    mesh.indices.reserve(n * n * 6);
    for j in 0..n {
        for i in 0..n {
            let at = |i: usize, j: usize| (j * side + i) as u32;
            let (p00, p10, p01, p11) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
            // As `Heightfield` cuts a cell, wound to face up.
            mesh.indices.extend([p00, p11, p10, p00, p01, p11]);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics3d::{Rigidbody3D, SphereCollider3D};
    use crate::scene3d::Transform3D;

    fn image(w: u32, h: u32, red: &[u8]) -> RgbaImage {
        let rgba = red.iter().flat_map(|&r| [r, 0, 0, 255]).collect();
        RgbaImage { rgba, width: w, height: h }
    }

    #[test]
    fn heightmaps_are_sampled_bilinearly() {
        // Black on the left, white on the right, sampled at 3 points a side.
        let g = sample_image(&image(2, 2, &[0, 255, 0, 255]), 2);
        assert_eq!(g, vec![0, ONE / 2, ONE, 0, ONE / 2, ONE, 0, ONE / 2, ONE]);
        // Four corners: the middle is their average.
        let g = sample_image(&image(2, 2, &[0, 255, 255, 0]), 2);
        assert_eq!(g[4], ONE / 2);
        assert_eq!(g[1], ONE / 2);
        assert_eq!(g[0], 0);
        assert_eq!(g[2], ONE);
    }

    #[test]
    fn noise_is_the_same_for_the_same_seed() {
        let t = Terrain3D { resolution: 32, ..Default::default() };
        let a = noise_grid(&t);
        assert_eq!(a.len(), 33 * 33);
        assert_eq!(a, noise_grid(&t));
        assert_ne!(a, noise_grid(&Terrain3D { seed: 2, ..t.clone() }));
        assert_eq!(a.iter().copied().min(), Some(0));
        assert_eq!(a.iter().copied().max(), Some(ONE));
        // Hills, not spikes: neighbours stay close.
        for j in 0..33 {
            for i in 0..32 {
                let d = (a[j * 33 + i] - a[j * 33 + i + 1]).abs();
                assert!(d < ONE / 4, "{i},{j}: {d}");
            }
        }
    }

    fn land(scene: &mut Scene, t: Terrain3D) -> ObjectId {
        let id = scene.spawn("Land");
        scene.insert(id, Transform3D::default());
        scene.insert(id, t);
        id
    }

    #[test]
    fn heightfields_follow_the_object() {
        let mut scene = Scene::new();
        let id = land(&mut scene, Terrain3D::default());
        scene.get_mut::<Transform3D>(id).unwrap().position = FxVec3::from_units(10, 2, -4);
        let f = heightfield(&scene, id, scene.get::<Terrain3D>(id).unwrap());
        assert_eq!(f.origin, P3::units(10 - 32, 2, -4 - 32));
        assert_eq!(f.cell, (ONE, ONE));
        let top = f.heights.iter().copied().max().unwrap();
        assert_eq!(top, 8 * ONE);
        let h = height_at(&scene, Fx::from_px(10), Fx::from_px(-4)).unwrap();
        assert!(h >= Fx::from_px(2) && h <= Fx::from_px(10), "{h:?}");
        assert!(height_at(&scene, Fx::from_px(100), Fx::ZERO).is_none());
    }

    #[test]
    fn rays_land_on_the_terrain() {
        let mut scene = Scene::new();
        land(&mut scene, Terrain3D::default());
        let down = FxVec3::new(Fx::ZERO, Fx::from_px(-1), Fx::ZERO);
        for (x, z) in [(0, 0), (5, -7), (-20, 13), (31, 31)] {
            let from = FxVec3::from_units(x, 50, z);
            let hit =
                crate::physics3d::raycast(&scene, from, down, Fx::from_px(100), u32::MAX, false)
                    .unwrap();
            let h = height_at(&scene, Fx::from_px(x), Fx::from_px(z)).unwrap();
            assert!((hit.point.y - h).abs() <= Fx::from_raw(2), "{hit:?} {h:?}");
            assert!(hit.normal.y > Fx::ZERO);
        }
        // Off the edge: nothing.
        let from = FxVec3::from_units(40, 50, 0);
        assert!(
            crate::physics3d::raycast(&scene, from, down, Fx::from_px(100), u32::MAX, false)
                .is_none()
        );
        // Not solid, not hit.
        let mut scene = Scene::new();
        land(&mut scene, Terrain3D { collide: false, ..Default::default() });
        let from = FxVec3::from_units(0, 50, 0);
        assert!(
            crate::physics3d::raycast(&scene, from, down, Fx::from_px(100), u32::MAX, false)
                .is_none()
        );
    }

    fn ball(scene: &mut Scene, at: FxVec3) -> ObjectId {
        let id = scene.spawn("Ball");
        scene.insert(id, Transform3D::at(at));
        scene.insert(id, SphereCollider3D::default());
        scene.insert(id, Rigidbody3D::default());
        id
    }

    #[test]
    fn a_ball_lands_on_a_hill_and_never_falls_through() {
        let mut scene = Scene::new();
        land(&mut scene, Terrain3D::default());
        let b = ball(&mut scene, FxVec3::from_units(3, 20, 5));
        let mut lowest_gap = Fx::from_px(100);
        for _ in 0..600 {
            crate::physics3d::step(&mut scene);
            let p = scene.get::<Transform3D>(b).unwrap().position;
            let ground = height_at(&scene, p.x, p.z).expect("still over the terrain");
            lowest_gap = lowest_gap.min(p.y - ground);
        }
        let p = scene.get::<Transform3D>(b).unwrap().position;
        let ground = height_at(&scene, p.x, p.z).unwrap();
        // Resting on it (radius 0.5), never sunk more than a little.
        assert!(lowest_gap > Fx::from_subpx(0, 64), "sank to {lowest_gap:?} above the ground");
        assert!((p.y - ground) < Fx::from_px(1), "{p:?} over {ground:?}");
        assert!(scene.get::<Rigidbody3D>(b).unwrap().grounded);
    }

    /// A terrain sloping up along x, from its object's height at the `-x`
    /// edge to `rise` at the `+x` edge, 32 units square.
    fn ramp(scene: &mut Scene, rise: i32, guid: u128) -> ObjectId {
        let heightmap = Handle::new(Guid(guid));
        TEST_IMAGES.with(|t| t.borrow_mut().push((heightmap.guid, image(2, 1, &[0, 255]))));
        let size = FxVec3::from_units(32, rise, 32);
        land(scene, Terrain3D { size, resolution: 32, heightmap, ..Default::default() })
    }

    fn ground_under(scene: &Scene, p: FxVec3) -> Fx {
        height_at(scene, p.x, p.z).expect("still over the terrain")
    }

    #[test]
    fn a_ball_rests_on_a_gentle_slope() {
        let mut scene = Scene::new();
        ramp(&mut scene, 8, 0x7e57_0001);
        let b = ball(&mut scene, FxVec3::from_units(0, 10, 0));
        for tick in 0..600 {
            crate::physics3d::step(&mut scene);
            let p = scene.get::<Transform3D>(b).unwrap().position;
            assert!(p.y - ground_under(&scene, p) > Fx::from_subpx(0, 64), "tick {tick}: {p:?}");
        }
        // 14 degrees: friction holds it, half a unit above the slope along
        // its normal.
        let rb = scene.get::<Rigidbody3D>(b).unwrap();
        assert!(rb.grounded);
        assert!(rb.velocity.length() < Fx::from_subpx(0, 16), "{:?}", rb.velocity);
        let p = scene.get::<Transform3D>(b).unwrap().position;
        let gap = p.y - ground_under(&scene, p);
        assert!(gap > Fx::from_subpx(0, 120) && gap < Fx::from_subpx(0, 150), "{gap:?}");
    }

    #[test]
    fn a_ball_slides_down_a_steep_slope() {
        let mut scene = Scene::new();
        ramp(&mut scene, 32, 0x7e57_0002);
        let b = ball(&mut scene, FxVec3::from_units(4, 30, 0));
        let mut landed = None;
        for tick in 0..360 {
            crate::physics3d::step(&mut scene);
            let p = scene.get::<Transform3D>(b).unwrap().position;
            assert!(p.y - ground_under(&scene, p) > Fx::from_subpx(0, 64), "tick {tick}: {p:?}");
            if landed.is_none() && scene.get::<Rigidbody3D>(b).unwrap().grounded {
                landed = Some(p);
            }
        }
        // 45 degrees is past what 60% friction holds: it slides down -x.
        let landed = landed.expect("it landed");
        let end = scene.get::<Transform3D>(b).unwrap().position;
        assert!(end.x < landed.x - Fx::from_px(3), "{landed:?} -> {end:?}");
        assert!(end.z.abs() < Fx::from_subpx(0, 16), "{end:?}");
    }

    #[test]
    fn a_character_walks_over_bumps() {
        let mut scene = Scene::new();
        land(&mut scene, Terrain3D::default());
        let me = scene.spawn("Walker");
        scene.insert(me, Transform3D::at(FxVec3::from_units(-20, 20, 3)));
        scene.insert(me, crate::physics3d::CapsuleCollider3D::default());
        scene.insert(me, Rigidbody3D::of(crate::physics::BodyType::Kinematic));
        let mut v = FxVec3::ZERO;
        let mut grounded_ticks = 0;
        for tick in 0..1200 {
            // 4 units a second along +x, falling at most 20.
            v.x = Fx::from_px(4);
            v.z = Fx::ZERO;
            v.y = (v.y - Fx::from_subpx(0, 21)).max(Fx::from_px(-20));
            let r = crate::physics3d::move_and_slide(&mut scene, me, v);
            v = r.velocity;
            grounded_ticks += i32::from(r.grounded);
            let p = scene.get::<Transform3D>(me).unwrap().position;
            // The capsule's bottom (a unit below its centre) stays on top.
            let ground = ground_under(&scene, p);
            assert!(
                p.y - Fx::ONE > ground - Fx::from_subpx(0, 32),
                "tick {tick}: {p:?} {ground:?}"
            );
        }
        let p = scene.get::<Transform3D>(me).unwrap().position;
        // Ten seconds at 4 a second, slowed a little by the climbs.
        assert!(p.x > Fx::from_px(10), "{p:?}");
        assert!(grounded_ticks > 800, "{grounded_ticks}");
    }

    #[test]
    fn a_crate_lands_on_the_terrain() {
        let mut scene = Scene::new();
        ramp(&mut scene, 8, 0x7e57_0003);
        let c = scene.spawn("Crate");
        scene.insert(c, Transform3D::at(FxVec3::from_units(-6, 10, 2)));
        scene.insert(c, crate::physics3d::BoxCollider3D::default());
        scene.insert(c, Rigidbody3D::default());
        for tick in 0..600 {
            crate::physics3d::step(&mut scene);
            let p = scene.get::<Transform3D>(c).unwrap().position;
            assert!(p.y - ground_under(&scene, p) > Fx::from_subpx(0, 64), "tick {tick}: {p:?}");
        }
        let rb = scene.get::<Rigidbody3D>(c).unwrap();
        assert!(rb.grounded && rb.velocity.length() < Fx::from_subpx(0, 16), "{rb:?}");
        // A corner on the slope holds it up: the centre is between half a
        // unit (lying flat) and a unit (its lowest corner downhill) above.
        let p = scene.get::<Transform3D>(c).unwrap().position;
        let gap = p.y - ground_under(&scene, p);
        assert!(gap > Fx::from_subpx(0, 100) && gap < Fx::ONE, "{gap:?}");
    }

    #[test]
    fn foliage_grows_on_the_terrain() {
        use crate::foliage::{Foliage, Ground, Placed};
        let mut scene = Scene::new();
        let id = land(&mut scene, Terrain3D::default());
        let f = Foliage {
            count: 200,
            area: reign::core::FxVec2::from_px(40, 40),
            snap_to_ground: true,
            ..Foliage::default()
        };
        let mut ground = Ground::default();
        ground.refresh(&scene);
        let mut placed = Placed::new(&f, &scene, Vec3::ZERO, &ground);
        assert_eq!(placed.copies.len(), 200);
        for c in &placed.copies {
            let h = height_at(
                &scene,
                Fx::from_raw((c.at.x * 256.0) as i32),
                Fx::from_raw((c.at.z * 256.0) as i32),
            )
            .unwrap()
            .to_f32();
            assert!((c.at.y - h).abs() < 0.05, "{c:?} {h}");
        }
        // Other hills, other places.
        let before = placed.copies.clone();
        scene.get_mut::<Terrain3D>(id).unwrap().seed = 9;
        ground.refresh(&scene);
        assert!(placed.refresh(&f, &scene, Vec3::ZERO, &ground));
        assert_ne!(before, placed.copies);
    }

    #[test]
    fn terrain_physics_is_deterministic() {
        let run = || {
            let mut scene = Scene::new();
            land(&mut scene, Terrain3D { seed: 7, ..Default::default() });
            for k in 0..6 {
                ball(&mut scene, FxVec3::from_units(k * 3 - 8, 15 + k, k - 3));
            }
            for _ in 0..360 {
                crate::physics3d::step(&mut scene);
            }
            let mut out = Vec::new();
            for (id, t) in scene.iter::<Transform3D>() {
                out.push((id, t.position, scene.get::<Rigidbody3D>(id).map(|b| b.velocity)));
            }
            out
        };
        assert_eq!(run(), run());
    }
}
