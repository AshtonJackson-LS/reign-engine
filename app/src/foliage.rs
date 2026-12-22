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
use reign::scene::{Component, Rgba8, Scene};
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

/// One copy as `seed` has it, before it's put on the ground.
struct Spot {
    x: f32,
    z: f32,
    size: f32,
    turn: f32,
    shade: f32,
    /// How high it stands; `None` where there's no ground.
    y: Option<f32>,
}

/// An object's copies, and what they were placed from: placed again only
/// when the foliage or its object changes, and put on the ground again only
/// where a collider did.
pub struct Placed {
    of: Foliage,
    centre: Vec3,
    /// The [`Ground::version`] they stand on.
    ground: u64,
    spots: Vec<Spot>,
    pub copies: Vec<Placement>,
    /// A sphere round where the copies stand (not round the copies
    /// themselves), and the largest one's size.
    pub around: (Vec3, f32),
    pub largest: f32,
}

impl Placed {
    /// Where `f`'s copies go around `centre` (the object's world position).
    /// With `snap_to_ground`, each is dropped onto the 3D colliders of
    /// `scene`, which `ground` has been brought up to date with.
    pub fn new(f: &Foliage, scene: &Scene, centre: Vec3, ground: &Ground) -> Placed {
        let mut rng = Stream(u64::from(f.seed).wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x5EED);
        let (w, d) = (f.area.x.to_f32().abs(), f.area.y.to_f32().abs());
        let (lo, hi) = (f.min_scale.min(f.max_scale), f.min_scale.max(f.max_scale));
        let variation = f32::from(f.color_variation.min(100)) / 100.0;
        let spots = (0..f.count.min(100_000))
            .map(|_| {
                // Every copy uses the same numbers, placed or not, so
                // dropping one doesn't move the rest.
                let (x, z) = ((rng.next() - 0.5) * w, (rng.next() - 0.5) * d);
                let size = (f32::from(lo) + rng.next() * f32::from(hi - lo)) / 100.0;
                let turn = rng.next() * std::f32::consts::TAU;
                let shade = 1.0 + (rng.next() * 2.0 - 1.0) * variation;
                let (x, z) = (centre.x + x, centre.z + z);
                let turn = if f.random_rotation { turn } else { 0.0 };
                let y =
                    if f.snap_to_ground { drop_to(scene, centre, x, z) } else { Some(centre.y) };
                Spot { x, z, size, turn, shade, y }
            })
            .collect();
        let mut placed = Placed {
            of: f.clone(),
            centre,
            ground: ground.version,
            spots,
            copies: Vec::new(),
            around: (centre, 0.0),
            largest: 0.0,
        };
        placed.stand();
        placed
    }

    /// Whether these are still `f`'s copies around `centre`, once those over
    /// ground that has changed are put back on it.
    pub fn refresh(&mut self, f: &Foliage, scene: &Scene, centre: Vec3, ground: &Ground) -> bool {
        if self.centre != centre || self.of != *f {
            return false;
        }
        if f.snap_to_ground && self.ground != ground.version {
            // It may have missed changes while it wasn't drawn.
            if self.ground != ground.before {
                return false;
            }
            self.ground = ground.version;
            let mut moved = false;
            for s in &mut self.spots {
                if ground.changed.iter().any(|c| c.covers(s.x, s.z)) {
                    let y = drop_to(scene, centre, s.x, s.z);
                    moved |= y != s.y;
                    s.y = y;
                }
            }
            if moved {
                self.stand();
            }
        }
        true
    }

    /// Makes the copies from the spots that have ground.
    fn stand(&mut self) {
        self.copies.clear();
        self.copies.extend(self.spots.iter().filter_map(|s| {
            let at = Vec3::new(s.x, s.y?, s.z);
            let model = Mat4::translation(at)
                * Mat4::rotation_y(s.turn)
                * Mat4::scale(Vec3::new(s.size, s.size, s.size));
            Some(Placement { model, at, shade: s.shade })
        }));
        let (mut lo, mut hi) = (self.centre, self.centre);
        for c in &self.copies {
            lo = Vec3::new(lo.x.min(c.at.x), lo.y.min(c.at.y), lo.z.min(c.at.z));
            hi = Vec3::new(hi.x.max(c.at.x), hi.y.max(c.at.y), hi.z.max(c.at.z));
        }
        let half = (hi - lo) * 0.5;
        self.around = (lo + half, half.length());
        self.largest = self.spots.iter().map(|s| s.size).fold(0.0, f32::max);
    }
}

/// The height of the 3D collider under a copy at `x`, `z`, if there is one.
fn drop_to(scene: &Scene, centre: Vec3, x: f32, z: f32) -> Option<f32> {
    let fx = |v: f32| Fx::from_raw((v * 256.0).round() as i32);
    let from = FxVec3::new(fx(x), fx(centre.y + 100.0), fx(z));
    let down = FxVec3::new(Fx::ZERO, Fx::from_px(-1), Fx::ZERO);
    crate::physics3d::raycast(scene, from, down, Fx::from_px(400), u32::MAX, false)
        .map(|hit| hit.point.y.to_f32())
}

/// A box on the map (x by z).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    lo: (f32, f32),
    hi: (f32, f32),
}

impl Area {
    /// Whether a copy at `x`, `z` may stand on what's here. A little wide:
    /// copies are dropped at `x` and `z` rounded to an [`Fx`].
    fn covers(&self, x: f32, z: f32) -> bool {
        const ROUND: f32 = 0.01;
        x >= self.lo.0 - ROUND
            && x <= self.hi.0 + ROUND
            && z >= self.lo.1 - ROUND
            && z <= self.hi.1 + ROUND
    }
}

/// The 3D colliders copies stand on, and where they have changed.
#[derive(Default)]
pub struct Ground {
    colliders: Vec<crate::physics3d::GroundCollider>,
    /// How far through the scene's changes it is.
    seen: u64,
    /// Goes up when a collider changes; and what it was before that.
    version: u64,
    before: u64,
    /// Where they changed between those two.
    changed: Vec<Area>,
}

impl Ground {
    /// Brings it up to date with the scene.
    pub fn refresh(&mut self, scene: &Scene) {
        let Some(now) = crate::physics3d::ground_colliders(scene, &mut self.seen) else { return };
        let mut changed = Vec::new();
        let mut note = |c: &crate::physics3d::GroundCollider| {
            let b = c.bounds;
            let f = |v| reign::physics::precise::to_fx(v).to_f32();
            changed.push(Area { lo: (f(b.min.x), f(b.min.z)), hi: (f(b.max.x), f(b.max.z)) });
        };
        // Both go by object; one with several has them in a fixed order.
        let mut old = self.colliders.iter().peekable();
        for c in &now {
            while let Some(gone) = old.next_if(|o| o.key < c.key) {
                note(gone);
            }
            match old.next_if(|o| o.key == c.key) {
                Some(was) if was == c => {}
                Some(was) => {
                    note(was);
                    note(c);
                }
                None => note(c),
            }
        }
        old.for_each(&mut note);
        if !changed.is_empty() {
            self.before = self.version;
            self.version += 1;
            self.changed = changed;
            self.colliders = now;
        }
    }
}

/// Where `f`'s copies go around `centre`, in `scene`.
#[cfg(test)]
fn place(f: &Foliage, scene: &Scene, centre: Vec3) -> Vec<Placement> {
    Placed::new(f, scene, centre, &Ground::default()).copies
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

    #[test]
    fn only_copies_over_a_changed_collider_are_dropped_again() {
        let mut scene = Scene::new();
        let slab = |scene: &mut Scene, x: i32, y: i32| {
            let id = scene.spawn("Slab");
            let position = FxVec3::new(Fx::from_px(x), Fx::from_px(y), Fx::ZERO);
            scene.insert(id, Transform3D { position, ..Default::default() });
            let size = FxVec3::new(Fx::from_px(4), Fx::from_px(2), Fx::from_px(10));
            scene.insert(id, BoxCollider3D { size, ..Default::default() });
            id
        };
        let left = slab(&mut scene, -3, 0);
        let right = slab(&mut scene, 3, 0);
        let f = Foliage { count: 300, snap_to_ground: true, ..Foliage::default() };
        let mut ground = Ground::default();
        ground.refresh(&scene);
        let mut placed = Placed::new(&f, &scene, Vec3::ZERO, &ground);

        // Raised, moved over the other half, and taken away: always as if
        // placed afresh.
        let edits: [&dyn Fn(&mut Scene); 4] = [
            &|s| s.get_mut::<Transform3D>(left).unwrap().position.y = Fx::from_px(3),
            &|s| s.get_mut::<Transform3D>(left).unwrap().position.x = Fx::from_px(2),
            &|_| {},
            &|s| {
                s.despawn(right);
            },
        ];
        for (i, edit) in edits.iter().enumerate() {
            edit(&mut scene);
            ground.refresh(&scene);
            assert!(placed.refresh(&f, &scene, Vec3::ZERO, &ground), "edit {i}");
            assert_eq!(placed.copies, place(&f, &scene, Vec3::ZERO), "edit {i}");
        }
        // Other settings, another place, or changes it never saw: again.
        let other = Foliage { seed: 9, ..f.clone() };
        assert!(!placed.refresh(&other, &scene, Vec3::ZERO, &ground));
        assert!(!placed.refresh(&f, &scene, Vec3::new(1.0, 0.0, 0.0), &ground));
        for y in [5, 6] {
            scene.get_mut::<Transform3D>(left).unwrap().position.y = Fx::from_px(y);
            ground.refresh(&scene);
        }
        assert!(!placed.refresh(&f, &scene, Vec3::ZERO, &ground));
    }

    #[test]
    fn the_sphere_holds_every_copy() {
        let f = Foliage { count: 100, area: FxVec2::from_px(6, 2), ..Foliage::default() };
        let placed = Placed::new(&f, &Scene::new(), Vec3::new(4.0, 1.0, 2.0), &Ground::default());
        let (centre, radius) = placed.around;
        assert!(placed.copies.iter().all(|c| (c.at - centre).length() <= radius + 1e-4));
        assert!(radius < 3.3 && placed.largest <= 0.7, "{radius} {}", placed.largest);
    }
}
