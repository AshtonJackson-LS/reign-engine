//! Foliage: many copies of one mesh (grass by default) scattered over an
//! area around an object and drawn as instanced batches, like the details
//! Unity paints onto a terrain. Copies sway in the wind, vary in size, turn
//! and shade, fade out past a draw distance, and can stand on the 3D
//! colliders below them (a [`crate::Terrain3D`] among them).
//!
//! It's only drawn: the game never sees the copies, so they cost nothing in
//! the simulation and nothing in rollback. Where each copy goes comes from
//! `seed`, so it's the same every run.

use reign::assets::{Handle, Material, Mesh};
use reign::core::{Fx, FxVec2, FxVec3};
use reign::render::{Mat4, Vec3};
use reign::scene::{Component, ObjectId, Rgba8, Scene};
use serde::{Deserialize, Serialize};

use crate::scene3d::Shape;

/// Scatters copies of a mesh over `area` (x by z, in units) centred on the
/// object, at its height or (with `snap_to_ground`) on the 3D colliders
/// below. Each copy gets a size between `min_scale` and `max_scale`
/// percent, a turn if `random_rotation`, and a shade within
/// `color_variation` percent of `color`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Foliage {
    /// A `.obj`, `.gltf` or `.glb` model; empty scatters `shape`.
    pub mesh: Handle<Mesh>,
    /// What's scattered when `mesh` is empty: grass tufts by default.
    pub shape: Shape,
    /// A `.material.ron`; empty is plain Lit in `color`.
    pub material: Handle<Material>,
    pub color: Rgba8,
    /// How much lighter or darker each copy may be, in percent.
    #[reflect(range(0, 100))]
    pub color_variation: u8,
    /// Width (x) and depth (z) of the area, in units.
    pub area: FxVec2,
    /// How many copies.
    #[reflect(range(0, 100000))]
    pub count: u32,
    /// Picks where the copies go: change it for another arrangement.
    pub seed: u32,
    /// The smallest and largest copy, in percent of the mesh's size.
    #[reflect(range(1, 1000))]
    pub min_scale: u16,
    #[reflect(range(1, 1000))]
    pub max_scale: u16,
    /// Each copy turned a random way round the vertical.
    pub random_rotation: bool,
    /// Copies stand on the 3D colliders below them (a floor, a hill)
    /// instead of at the object's height; where there's none, they aren't
    /// placed.
    pub snap_to_ground: bool,
    /// Copies farther than this from the camera aren't drawn, in units; 0
    /// draws them all.
    pub draw_distance: Fx,
    /// How much they sway, in percent: how far the wind (a
    /// [`crate::WindZone`]) bends them.
    #[reflect(range(0, 100))]
    pub wind: u8,
    /// Copies part round what moves through them: a
    /// [`crate::FoliageBender`], or any moving `Rigidbody3D` with a
    /// collider.
    pub interactive: bool,
    pub cast_shadows: bool,
    pub receive_shadows: bool,
}

impl Default for Foliage {
    fn default() -> Self {
        Foliage {
            mesh: Handle::NONE,
            shape: Shape::Grass,
            material: Handle::NONE,
            color: Rgba8::rgb(96, 150, 62),
            color_variation: 20,
            area: FxVec2::from_px(10, 10),
            count: 800,
            seed: 1,
            min_scale: 35,
            max_scale: 70,
            random_rotation: true,
            snap_to_ground: false,
            draw_distance: Fx::from_px(60),
            wind: 40,
            interactive: true,
            cast_shadows: false,
            receive_shadows: true,
        }
    }
}

/// One placed copy: its matrix and its shade (1 is `color` itself).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub model: Mat4,
    pub at: Vec3,
    pub shade: f32,
}

/// A small, fast random number stream (SplitMix64): the same numbers for
/// the same seed everywhere.
struct Stream(u64);

impl Stream {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Where `f`'s copies go around `centre` (the object's world position).
/// With `snap_to_ground`, each is dropped onto the 3D colliders of `scene`.
pub fn place(f: &Foliage, scene: &Scene, centre: Vec3) -> Vec<Placement> {
    let mut rng = Stream(u64::from(f.seed).wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x5EED);
    let (w, d) = (f.area.x.to_f32().abs(), f.area.y.to_f32().abs());
    let (lo, hi) = (f.min_scale.min(f.max_scale), f.min_scale.max(f.max_scale));
    let variation = f32::from(f.color_variation.min(100)) / 100.0;
    let mut copies = Vec::with_capacity(f.count.min(100_000) as usize);
    for _ in 0..f.count.min(100_000) {
        // Every copy uses the same numbers, placed or not, so dropping one
        // doesn't move the rest.
        let (x, z) = ((rng.next() - 0.5) * w, (rng.next() - 0.5) * d);
        let size = (f32::from(lo) + rng.next() * f32::from(hi - lo)) / 100.0;
        let turn = rng.next() * std::f32::consts::TAU;
        let shade = 1.0 + (rng.next() * 2.0 - 1.0) * variation;
        let mut at = Vec3::new(centre.x + x, centre.y, centre.z + z);
        if f.snap_to_ground {
            let fx = |v: f32| Fx::from_raw((v * 256.0).round() as i32);
            let from = FxVec3::new(fx(at.x), fx(centre.y + 100.0), fx(at.z));
            let down = FxVec3::new(Fx::ZERO, Fx::from_px(-1), Fx::ZERO);
            match crate::physics3d::raycast(scene, from, down, Fx::from_px(400), u32::MAX, false) {
                Some(hit) => at.y = hit.point.y.to_f32(),
                None => continue,
            }
        }
        let turn = if f.random_rotation { turn } else { 0.0 };
        let model = Mat4::translation(at)
            * Mat4::rotation_y(turn)
            * Mat4::scale(Vec3::new(size, size, size));
        copies.push(Placement { model, at, shade });
    }
    copies
}

/// What [`place`] last made for an object, and what it was made from, so
/// copies are placed again only when the foliage or its object moves.
pub type Placed = (u64, Vec<Placement>);

/// A key for what `place` depends on: the foliage's settings and where its
/// object is (and, snapping to the ground, every 3D collider's place and
/// every terrain's ground).
pub fn key(f: &Foliage, centre: Vec3, scene: &Scene, id: ObjectId) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (f, id).hash(&mut h);
    centre.to_array().map(f32::to_bits).hash(&mut h);
    if f.snap_to_ground {
        for (shape_id, shape, _) in crate::physics3d::colliders(scene) {
            (shape_id, format!("{shape:?}")).hash(&mut h);
        }
        for (terrain_id, t, field) in crate::terrain::colliders(scene) {
            (terrain_id, t.layer, &*field).hash(&mut h);
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physics3d::BoxCollider3D;
    use crate::scene3d::Transform3D;

    #[test]
    fn copies_land_in_the_area_the_same_every_time() {
        let f = Foliage { count: 200, area: FxVec2::from_px(4, 2), ..Foliage::default() };
        let scene = Scene::new();
        let a = place(&f, &scene, Vec3::new(10.0, 1.0, -5.0));
        assert_eq!(a.len(), 200);
        for c in &a {
            assert!((8.0..=12.0).contains(&c.at.x) && (-6.0..=-4.0).contains(&c.at.z), "{c:?}");
            assert_eq!(c.at.y, 1.0);
            assert!((0.8..=1.2).contains(&c.shade));
        }
        assert_eq!(a, place(&f, &scene, Vec3::new(10.0, 1.0, -5.0)));
        let other = place(&Foliage { seed: 2, ..f }, &scene, Vec3::new(10.0, 1.0, -5.0));
        assert_ne!(a[0].at, other[0].at, "another seed, another arrangement");
    }

    #[test]
    fn snapping_puts_copies_on_the_ground_and_drops_the_rest() {
        let mut scene = Scene::new();
        let floor = scene.spawn("Floor");
        // A 4 x 4 floor whose top is at y = 2, in a 10 x 10 area.
        let at = FxVec3::new(Fx::ZERO, Fx::from_px(1), Fx::ZERO);
        scene.insert(floor, Transform3D { position: at, ..Default::default() });
        let size = FxVec3::new(Fx::from_px(4), Fx::from_px(2), Fx::from_px(4));
        scene.insert(floor, BoxCollider3D { size, ..Default::default() });
        let f = Foliage { count: 300, snap_to_ground: true, ..Foliage::default() };
        let copies = place(&f, &scene, Vec3::ZERO);
        assert!(!copies.is_empty() && copies.len() < 300, "{}", copies.len());
        for c in &copies {
            assert!((c.at.y - 2.0).abs() < 0.02, "{c:?}");
            assert!(c.at.x.abs() <= 2.01 && c.at.z.abs() <= 2.01);
        }
    }
}
