//! The scene's 3D colliders in the world, worked out once and shared by
//! everything that asks: physics, rays, characters, agents, navigation and
//! foliage.
//!
//! Each thread keeps the list it last made. Before each use it asks the scene
//! what was written since ([`Scene::changes`]) and works out again only the
//! colliders that could have changed, so a ray or a moving agent costs what
//! it meets, not what the scene holds. The list is always exactly what
//! starting over would give (`checked` compares them in the tests), and isn't
//! part of the simulation's state.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use reign::physics::precise::{ONE, P, P3, mul};
use reign::physics::shape3d::{self, Aabb3, Shape3D};
use reign::physics::tree3d::Tree3D;
use reign::scene::{Component, ObjectId, Scene, Seen};

use super::*;
use crate::Terrain3D;

/// Which of an object's components a collider comes from, in the order an
/// object with several has them.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Box,
    Sphere,
    Capsule,
    Character,
    Terrain,
}

/// Every active 3D collider in the scene.
#[derive(Default)]
pub(super) struct Colliders {
    /// In object order (boxes, then spheres, then capsules for an object
    /// with more than one).
    pub list: Vec<Collider>,
    kinds: Vec<Kind>,
    /// All of them but the terrains, by place in `list`.
    tree: Tree3D,
    terrains: Vec<u32>,
    /// A value that changes when any collider does, and never comes back.
    pub version: u64,
    /// What each collider was made from: an object's slot and the
    /// collider's place in `list` ([`INACTIVE`] for one that isn't there),
    /// sorted. Its own object and all of that one's parents.
    from: Vec<(u32, u32)>,
    objects: Vec<u64>,
    newest: u64,
    shapes: [Seen; 5],
    places: [Seen; 2],
    assets: u64,
}

const INACTIVE: u32 = u32::MAX;

fn next_version() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

thread_local! {
    static LAST: RefCell<Option<Box<Colliders>>> = const { RefCell::new(None) };
}

/// Calls `f` with the scene's colliders.
pub(super) fn with<R>(scene: &Scene, f: impl FnOnce(&Colliders) -> R) -> R {
    // Taken out while it's used: a call inside `f` would make its own.
    let mut colliders = LAST.with(|l| l.borrow_mut().take()).unwrap_or_default();
    colliders.refresh(scene);
    #[cfg(test)]
    colliders.checked(scene);
    let out = f(&colliders);
    LAST.with(|l| *l.borrow_mut() = Some(colliders));
    out
}

/// `id`'s collider of `kind`, in the world.
fn make(scene: &Scene, id: ObjectId, kind: Kind) -> Option<Collider> {
    let moves = scene.get::<Rigidbody3D>(id).is_some_and(|b| b.body_type != BodyType::Static);
    let centre =
        |f: &Frame, offset: FxVec3| f.origin + f.basis.apply(times(P3::from_fx(offset), f.scale));
    Some(match kind {
        Kind::Box => {
            let c = scene.get::<BoxCollider3D>(id)?;
            let f = frame(scene, id);
            let half = times(P3::from_fx(c.size).abs(), f.scale).div_int(2);
            Collider {
                id,
                shape: Shape3D::Box { centre: centre(&f, c.offset), axes: f.basis, half },
                field: None,
                surface: surface(c.is_trigger, c.layer, c.mask, c.friction, c.bounciness),
                moves,
            }
        }
        Kind::Sphere => {
            let c = scene.get::<SphereCollider3D>(id)?;
            let f = frame(scene, id);
            let radius = mul(precise::from_fx(c.radius).abs(), f.scale.max_element());
            Collider {
                id,
                shape: Shape3D::sphere(centre(&f, c.offset), radius),
                field: None,
                surface: surface(c.is_trigger, c.layer, c.mask, c.friction, c.bounciness),
                moves,
            }
        }
        Kind::Capsule => {
            let c = scene.get::<CapsuleCollider3D>(id)?;
            let f = frame(scene, id);
            let axis = match c.axis {
                CapsuleAxis::X => 0,
                CapsuleAxis::Y => 1,
                CapsuleAxis::Z => 2,
            };
            let across = (0..3).filter(|&i| i != axis).map(|i| f.scale.get(i)).max().unwrap_or(ONE);
            let radius = mul(precise::from_fx(c.radius).abs(), across);
            let length = mul(precise::from_fx(c.height).abs(), f.scale.get(axis));
            let reach = (length / 2 - radius).max(0);
            let mid = centre(&f, c.offset);
            let along = f.basis.0[axis] * reach;
            Collider {
                id,
                shape: Shape3D::Round { a: mid - along, b: mid + along, radius },
                field: None,
                surface: surface(c.is_trigger, c.layer, c.mask, c.friction, c.bounciness),
                moves,
            }
        }
        // A character controller is its own upright capsule.
        Kind::Character => {
            character3d::collider(scene, id, scene.get::<CharacterController3D>(id)?)
        }
        Kind::Terrain => {
            let t = scene.get::<Terrain3D>(id).filter(|t| t.collide)?;
            let field = crate::terrain::heightfield(scene, id, t);
            let bb = field.aabb();
            let half = (bb.max - bb.min).div_int(2);
            Collider {
                id,
                shape: Shape3D::Box { centre: bb.min + half, axes: Basis::IDENTITY, half },
                field: Some(field),
                surface: surface(false, t.layer, t.mask, t.friction, t.bounciness),
                moves: false,
            }
        }
    })
}

impl Colliders {
    /// Brings it up to date with `scene` (which may be another scene than
    /// last time).
    fn refresh(&mut self, scene: &Scene) {
        let mut slots: Vec<u32> = Vec::new();
        let mut new = self.version == 0;
        {
            // A collider added or removed changes the list itself.
            let mut note = |id: ObjectId| slots.push(id.index);
            let [a, b, c, d, e] = &mut self.shapes;
            new |= scene.changes::<BoxCollider3D>(a, &mut note);
            new |= scene.changes::<SphereCollider3D>(b, &mut note);
            new |= scene.changes::<CapsuleCollider3D>(c, &mut note);
            new |= scene.changes::<CharacterController3D>(d, &mut note);
            // Whether a terrain collides at all is one of its values.
            let before = slots.len();
            let mut note = |id: ObjectId| slots.push(id.index);
            new |= scene.changes::<Terrain3D>(e, &mut note);
            new |= slots.len() > before;
            let mut note = |id: ObjectId| slots.push(id.index);
            let [a, b] = &mut self.places;
            scene.changes::<Transform3D>(a, &mut note);
            scene.changes::<Rigidbody3D>(b, &mut note);
        }
        if self.newest != scene.objects_stamp() {
            self.newest = scene.objects_stamp();
            let now = scene.object_stamps();
            // Whether it's active, and what its parents are.
            new |= (0..now.len().max(self.objects.len()))
                .any(|i| now.get(i) != self.objects.get(i) && !self.made_from(i as u32).is_empty());
            self.objects.clear();
            self.objects.extend_from_slice(now);
        }
        let assets = crate::DB.get().map_or(0, |db| db.generation());
        if self.assets != assets {
            self.assets = assets;
            new |= !self.terrains.is_empty();
        }
        if new {
            self.start_over(scene);
            return;
        }
        if slots.is_empty() {
            return;
        }
        let mut again: Vec<u32> = Vec::new();
        for slot in slots {
            again.extend(self.made_from(slot).iter().map(|f| f.1).filter(|&i| i != INACTIVE));
        }
        again.sort_unstable();
        again.dedup();
        let mut changed = false;
        for i in again {
            let at = i as usize;
            let Some(c) = make(scene, self.list[at].id, self.kinds[at]) else {
                self.start_over(scene);
                return;
            };
            if c == self.list[at] {
                continue;
            }
            changed = true;
            if c.field.is_none() {
                self.tree.update(i, c.shape.aabb());
            }
            self.list[at] = c;
        }
        if changed {
            self.version = next_version();
        }
    }

    /// The entries of `from` for an object's slot.
    fn made_from(&self, slot: u32) -> &[(u32, u32)] {
        let start = self.from.partition_point(|f| f.0 < slot);
        let len = self.from[start..].partition_point(|f| f.0 == slot);
        &self.from[start..start + len]
    }

    fn start_over(&mut self, scene: &Scene) {
        let _t = reign::profile::scope("physics: list colliders");
        fn add<T: Component>(all: &mut Vec<(ObjectId, Kind)>, scene: &Scene, kind: Kind) {
            all.extend(scene.ids_with::<T>().map(|id| (id, kind)));
        }
        let mut all = Vec::new();
        add::<BoxCollider3D>(&mut all, scene, Kind::Box);
        add::<SphereCollider3D>(&mut all, scene, Kind::Sphere);
        add::<CapsuleCollider3D>(&mut all, scene, Kind::Capsule);
        add::<CharacterController3D>(&mut all, scene, Kind::Character);
        add::<Terrain3D>(&mut all, scene, Kind::Terrain);
        all.sort_by_key(|(id, _)| *id);
        self.list.clear();
        self.kinds.clear();
        self.terrains.clear();
        self.from.clear();
        let mut boxes = Vec::new();
        for (id, kind) in all {
            let made = if scene.is_active(id) { make(scene, id, kind) } else { None };
            let place = if made.is_some() { self.list.len() as u32 } else { INACTIVE };
            let mut at = Some(id);
            while let Some(o) = at {
                self.from.push((o.index, place));
                at = scene.parent(o);
            }
            let Some(c) = made else { continue };
            if c.field.is_some() {
                self.terrains.push(place);
            } else {
                boxes.push((place, c.shape.aabb()));
            }
            self.list.push(c);
            self.kinds.push(kind);
        }
        self.from.sort_unstable();
        self.tree = Tree3D::new(&boxes);
        self.version = next_version();
    }

    /// `id`'s own.
    pub fn of(&self, id: ObjectId) -> &[Collider] {
        let start = self.list.partition_point(|c| c.id < id);
        let len = self.list[start..].partition_point(|c| c.id == id);
        &self.list[start..start + len]
    }

    /// Those whose bounding box overlaps `bounds`, and every terrain, in
    /// the list's order.
    pub fn near(&self, bounds: &Aabb3) -> impl Iterator<Item = &Collider> + use<'_> {
        let mut found = self.terrains.clone();
        self.tree.overlapping(bounds, &mut found);
        found.sort_unstable();
        found.into_iter().map(|i| &self.list[i as usize])
    }

    /// The first that `counts` a ray meets: how far along, which and the way
    /// it faces. Ties go to the lowest object id, then the list's order.
    pub fn ray(
        &self,
        from: P3,
        dir: P3,
        max: P,
        counts: impl Fn(&Collider) -> bool,
    ) -> Option<(P, ObjectId, P3)> {
        let mut best: Option<(P, u32, P3)> = None;
        let mut look = |i: u32| {
            let c = &self.list[i as usize];
            let hit = counts(c).then(|| match &c.field {
                Some(f) => f.raycast(from, dir, max),
                None => shape3d::raycast(&c.shape, from, dir, max),
            });
            if let Some((t, normal)) = hit.flatten()
                && best.is_none_or(|b| (t, i) < (b.0, b.1))
            {
                best = Some((t, i, normal));
            }
            best.map_or(max, |b| b.0)
        };
        for &i in &self.terrains {
            look(i);
        }
        self.tree.along(from, dir, max, look);
        best.map(|(t, i, normal)| (t, self.list[i as usize].id, normal))
    }

    /// Panics unless it's what starting over gives.
    #[cfg(test)]
    fn checked(&self, scene: &Scene) {
        let mut new = Colliders::default();
        new.start_over(scene);
        assert_eq!(self.list, new.list, "the kept colliders aren't the scene's");
        assert_eq!(self.from, new.from);
        let everywhere =
            Aabb3 { min: P3::new(P::MIN, P::MIN, P::MIN), max: P3::new(P::MAX, P::MAX, P::MAX) };
        assert_eq!(self.near(&everywhere).count(), self.list.len());
        for c in &self.list {
            assert!(self.near(&c.shape.aabb()).any(|n| n == c), "{c:?} isn't where it should be");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reign::scene::Scene;

    /// Every kind of change shows, and nothing else makes a new list
    /// (`with` compares it with a fresh one each time).
    #[test]
    fn keeps_up_with_the_scene() {
        let version = |scene: &Scene| with(scene, |c| c.version);
        let mut scene = Scene::new();
        let empty = version(&scene);
        let parent = scene.spawn("Parent");
        scene.insert(parent, Transform3D::default());
        let mut ids = Vec::new();
        for i in 0..20 {
            let id = scene.spawn_child(parent, "Crate");
            scene.insert(id, Transform3D::at(FxVec3::from_units(i * 3, 0, 0)));
            scene.insert(id, BoxCollider3D::default());
            ids.push(id);
        }
        let mut last = version(&scene);
        assert_ne!(last, empty);
        assert_eq!(version(&scene), last, "nothing changed");
        let other = scene.spawn("No collider");
        scene.insert(other, Transform3D::default());
        scene.get_mut::<Transform3D>(other).unwrap().position = FxVec3::from_units(1, 2, 3);
        assert_eq!(version(&scene), last, "nor did any collider");

        let snapshot = scene.clone();
        type Change = fn(&mut Scene, ObjectId, ObjectId);
        let changes: [Change; 11] = [
            |s, id, _| s.get_mut::<Transform3D>(id).unwrap().position = FxVec3::from_units(9, 9, 9),
            |s, _, p| s.get_mut::<Transform3D>(p).unwrap().rotation = FxVec3::from_units(0, 45, 0),
            |s, id, _| s.get_mut::<BoxCollider3D>(id).unwrap().is_trigger = true,
            |s, id, _| assert!(s.insert(id, Rigidbody3D::default()).is_none()),
            |s, id, _| s.get_mut::<Rigidbody3D>(id).unwrap().body_type = BodyType::Static,
            |s, id, _| assert!(s.insert(id, SphereCollider3D::default()).is_none()),
            |s, id, _| assert!(s.remove::<BoxCollider3D>(id).is_some()),
            |s, _, p| s.object_mut(p).unwrap().active = false,
            |s, _, p| s.object_mut(p).unwrap().active = true,
            |s, id, _| assert!(s.remove::<Transform3D>(id).is_some()),
            |s, id, _| assert!(s.despawn(id)),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            change(&mut scene, ids[7], parent);
            let now = version(&scene);
            assert_ne!(now, last, "change {n} shows");
            last = now;
        }
        // Rolling back, and going between scenes.
        assert_eq!(with(&snapshot, |c| c.list.len()), 20);
        assert_eq!(with(&scene, |c| c.list.len()), 19);
        assert_eq!(with(&Scene::new(), |c| c.list.len()), 0);
    }

    #[test]
    fn a_velocity_alone_changes_no_collider() {
        let mut scene = Scene::new();
        let id = scene.spawn("Ball");
        scene.insert(id, SphereCollider3D::default());
        scene.insert(id, Rigidbody3D::default());
        let before = with(&scene, |c| c.version);
        scene.get_mut::<Rigidbody3D>(id).unwrap().velocity = FxVec3::from_units(1, 0, 0);
        assert_eq!(with(&scene, |c| c.version), before);
    }
}
