//! The scene: game objects in a generational arena, and their components.

use std::hash::{Hash, Hasher};
use std::iter::Peekable;
use std::slice::IterMut;
use std::sync::Arc;

use reign_core::{Fx, FxVec2};

use crate::component::{Bounds, Component, ErasedStorage, Seen, Storage, next_stamp};
use crate::object::{GameObject, ObjectId, Transform};
use crate::reflect::Reflect;
use crate::registry::ComponentInfo;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Slot {
    generation: u32,
    object: Option<GameObject>,
}

/// Game objects and their components.
///
/// A scene is part of the simulation state: it's `Clone` and `Hash`, and
/// everything in it iterates in a fixed order (objects by id, children in
/// order), so rollback and checksums work on it like on any other state.
/// Cloning is cheap: the object table and each component type's storage are
/// shared until one side changes them (copy-on-write), so a snapshot only
/// copies what was edited after it.
///
/// Queries ([`Scene::iter`], [`Scene::iter_mut`], [`Scene::iter2_mut`]) skip
/// inactive objects and everything under them.
#[derive(Clone, Default)]
pub struct Scene {
    /// Shared twice over: the table, and each slot, so a snapshot copies
    /// only the slots changed after it.
    slots: Arc<Vec<Arc<Slot>>>,
    /// For each slot, a value that changes whenever its object may have:
    /// see [`Scene::object_stamps`]. Not content.
    stamps: Arc<Vec<u64>>,
    /// The newest of `stamps`, or 0.
    newest: u64,
    /// Free slot indices, highest first: the last (lowest) is reused
    /// first, so objects spawned one after another get ascending ids and
    /// iterate in the order they were made.
    free: Vec<u32>,
    roots: Vec<ObjectId>,
    /// One storage per component type, sorted by name.
    components: Vec<(&'static str, Arc<dyn ErasedStorage>)>,
    /// Counts structural changes (spawns, despawns, components added or
    /// removed, objects touched through `object_mut`). Not content: left out of `Hash` and `Eq`. Lets callers
    /// skip work when nothing was added since they last looked.
    revision: u64,
}

impl Hash for Scene {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.slots.hash(state);
        self.free.hash(state);
        self.roots.hash(state);
        // Empty storages are skipped: a type that was added and removed
        // again leaves the scene equal to one that never had it.
        for (_, storage) in self.components.iter().filter(|(_, s)| s.len() > 0) {
            storage.hash_into(state);
        }
    }
}

/// Quick for a scene and a clone of it: only the objects and storages one of
/// them has changed since are compared.
impl PartialEq for Scene {
    fn eq(&self, other: &Self) -> bool {
        fn filled(s: &Scene) -> Vec<&(&'static str, Arc<dyn ErasedStorage>)> {
            s.components.iter().filter(|(_, c)| c.len() > 0).collect()
        }
        let (a, b) = (filled(self), filled(other));
        self.slots == other.slots
            && self.free == other.free
            && self.roots == other.roots
            && a.len() == b.len()
            && a.iter().zip(&b).all(|((na, sa), (nb, sb))| {
                // Still shared by both, as after a clone: nothing to compare.
                na == nb && (Arc::ptr_eq(sa, sb) || sa.eq_dyn(&**sb))
            })
    }
}

/// Components hold no floats, so equality is reflexive.
impl Eq for Scene {}

impl std::fmt::Debug for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scene")
            .field("objects", &self.len())
            .field("components", &self.components.iter().map(|(n, _)| n).collect::<Vec<_>>())
            .finish()
    }
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    /// Live objects.
    pub fn len(&self) -> usize {
        // Every empty slot is free.
        self.slots.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Bumped by every spawn, despawn and added or removed component.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// For each object, at its id's `index`: a value that changes whenever
    /// it was spawned, despawned or borrowed mutably (its parent, children,
    /// active flag, name or 2D transform may have changed), and never comes
    /// back. Components have [`Scene::content_stamp`]. Tells a renderer
    /// which objects to look at again when [`Scene::revision`] has moved.
    pub fn object_stamps(&self) -> &[u64] {
        &self.stamps
    }

    /// A value that changes whenever any of [`Scene::object_stamps`] does,
    /// and never comes back.
    pub fn objects_stamp(&self) -> u64 {
        self.newest
    }

    /// Gives the slot at `index` a new stamp.
    fn touch(&mut self, index: usize) {
        let stamps = Arc::make_mut(&mut self.stamps);
        if stamps.len() <= index {
            stamps.resize_with(index + 1, next_stamp);
        }
        self.newest = next_stamp();
        stamps[index] = self.newest;
    }

    /// A value that changes whenever any `T` in the scene may have changed
    /// (and never comes back), or 0 if the scene has never had a `T`. With
    /// [`Scene::revision`], lets a renderer keep what it worked out from
    /// these components until they change.
    pub fn content_stamp<T: Component>(&self) -> u64 {
        self.typed_index::<T>().map_or(0, |i| self.components[i].1.stamp())
    }

    /// Calls `changed` with each object whose `T` was added, removed or may
    /// have been written since `seen` was last given here (with this scene
    /// or any other), in id order, and brings `seen` up to date. Whether
    /// any was added or removed. For keeping something worked out from many
    /// components while a few of them change.
    pub fn changes<T: Component>(&self, seen: &mut Seen, changed: impl FnMut(ObjectId)) -> bool {
        seen.update(self.storage::<T>(), changed)
    }

    /// Every object with a `T`, active or not, by id.
    pub fn ids_with<T: Component>(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.storage::<T>().into_iter().flat_map(|s| s.items.iter().map(|(id, _)| *id))
    }

    /// Whether `id` names a live object (not a despawned one, nor whatever
    /// later took its slot).
    pub fn contains(&self, id: ObjectId) -> bool {
        self.object(id).is_some()
    }

    pub fn object(&self, id: ObjectId) -> Option<&GameObject> {
        let slot = self.slots.get(id.index as usize)?;
        slot.object.as_ref().filter(|_| slot.generation == id.generation)
    }

    /// The object whose id has this `index`, if there is one now.
    pub fn object_in_slot(&self, index: usize) -> Option<&GameObject> {
        self.slots.get(index)?.object.as_ref()
    }

    pub fn object_mut(&mut self, id: ObjectId) -> Option<&mut GameObject> {
        self.contains(id).then_some(())?;
        // It may become active: count it as a structural change.
        self.revision += 1;
        self.touch(id.index as usize);
        Arc::make_mut(&mut Arc::make_mut(&mut self.slots)[id.index as usize]).object.as_mut()
    }

    pub fn name(&self, id: ObjectId) -> Option<&str> {
        self.object(id).map(|o| o.name.as_str())
    }

    pub fn transform(&self, id: ObjectId) -> Option<&Transform> {
        self.object(id).map(|o| &o.transform)
    }

    pub fn transform_mut(&mut self, id: ObjectId) -> Option<&mut Transform> {
        self.object_mut(id).map(|o| &mut o.transform)
    }

    /// Top-level objects, in order.
    pub fn roots(&self) -> &[ObjectId] {
        &self.roots
    }

    pub fn parent(&self, id: ObjectId) -> Option<ObjectId> {
        self.object(id)?.parent
    }

    pub fn children(&self, id: ObjectId) -> &[ObjectId] {
        self.object(id).map_or(&[], |o| &o.children)
    }

    /// Every live object, parents before children, siblings in order.
    pub fn walk(&self) -> Vec<ObjectId> {
        let mut out = Vec::with_capacity(self.len());
        let mut stack: Vec<ObjectId> = self.roots.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            out.push(id);
            stack.extend(self.children(id).iter().rev());
        }
        out
    }

    /// Every live object, by id.
    pub fn ids(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| s.object.as_ref().map(|_| ObjectId::new(i as u32, s.generation)))
    }

    /// Active, and so is every ancestor.
    pub fn is_active(&self, id: ObjectId) -> bool {
        active_in(&self.slots, id)
    }

    /// The object's position in the world: its own, turned and scaled by
    /// every ancestor's, plus theirs. Without any rotation or scale above it
    /// that's just its own plus every ancestor's.
    pub fn world_position(&self, id: ObjectId) -> FxVec2 {
        self.world_transform(id).position
    }

    /// Where the object is in the world, which way it's turned and how big
    /// it is, through every ancestor. A missing object is at the origin.
    pub fn world_transform(&self, id: ObjectId) -> WorldTransform {
        match self.object(id) {
            Some(object) => {
                let parent =
                    object.parent.map_or(WorldTransform::IDENTITY, |p| self.world_transform(p));
                parent.then(&object.transform)
            }
            None => WorldTransform::IDENTITY,
        }
    }

    /// How far the object is turned in the world, in degrees clockwise on
    /// screen: its own rotation plus its ancestors'.
    pub fn world_rotation(&self, id: ObjectId) -> Fx {
        self.world_transform(id).rotation
    }

    /// How big the object is in the world: its own scale times its
    /// ancestors' (Unity's `lossyScale`).
    pub fn world_scale(&self, id: ObjectId) -> FxVec2 {
        self.world_transform(id).scale
    }

    /// Moves the object so its world position is `position`.
    pub fn set_world_position(&mut self, id: ObjectId, position: FxVec2) {
        let parent = self.parent(id).map_or(WorldTransform::IDENTITY, |p| self.world_transform(p));
        if let Some(t) = self.transform_mut(id) {
            t.position = parent.to_local(position);
        }
    }

    /// Turns and scales the object so its world rotation and scale are
    /// these, as near as its parent's allow.
    pub fn set_world_rotation_and_scale(&mut self, id: ObjectId, rotation: Fx, scale: FxVec2) {
        let parent = self.parent(id).map_or(WorldTransform::IDENTITY, |p| self.world_transform(p));
        if let Some(t) = self.transform_mut(id) {
            t.rotation = parent.local_rotation(rotation);
            t.scale = parent.local_scale(scale);
        }
    }

    // Spawning and the hierarchy.

    /// A new empty object at the top level.
    pub fn spawn(&mut self, name: impl Into<String>) -> ObjectId {
        let id = self.allocate(GameObject::new(name.into(), None));
        self.roots.push(id);
        id
    }

    /// A new empty object under `parent`, after its other children. A
    /// missing parent makes it a top-level object.
    pub fn spawn_child(&mut self, parent: ObjectId, name: impl Into<String>) -> ObjectId {
        if !self.contains(parent) {
            return self.spawn(name);
        }
        let id = self.allocate(GameObject::new(name.into(), Some(parent)));
        self.object_mut(parent).expect("checked").children.push(id);
        id
    }

    fn allocate(&mut self, object: GameObject) -> ObjectId {
        self.revision += 1;
        let index = self.free.last().map_or(self.slots.len(), |&i| i as usize);
        self.touch(index);
        let slots = Arc::make_mut(&mut self.slots);
        match self.free.pop() {
            Some(index) => {
                let slot = Arc::make_mut(&mut slots[index as usize]);
                slot.object = Some(object);
                ObjectId::new(index, slot.generation)
            }
            None => {
                slots.push(Arc::new(Slot { generation: 0, object: Some(object) }));
                ObjectId::new(slots.len() as u32 - 1, 0)
            }
        }
    }

    /// Removes the object, everything under it and all their components.
    /// False if it was already gone.
    pub fn despawn(&mut self, id: ObjectId) -> bool {
        if !self.contains(id) {
            return false;
        }
        self.detach(id);
        self.revision += 1;
        let mut doomed = vec![id];
        let mut i = 0;
        while i < doomed.len() {
            doomed.extend_from_slice(self.children(doomed[i]));
            i += 1;
        }
        for (_, storage) in &mut self.components {
            if doomed.iter().any(|d| storage.contains(*d)) {
                let storage = unique(storage);
                for d in &doomed {
                    storage.remove(*d);
                }
            }
        }
        for d in &doomed {
            self.touch(d.index as usize);
        }
        let slots = Arc::make_mut(&mut self.slots);
        for d in doomed.iter().rev() {
            let slot = Arc::make_mut(&mut slots[d.index as usize]);
            slot.object = None;
            slot.generation = slot.generation.wrapping_add(1);
            let at = self.free.partition_point(|&f| f > d.index);
            self.free.insert(at, d.index);
        }
        true
    }

    /// Takes `id` out of its parent's children, or the roots.
    fn detach(&mut self, id: ObjectId) {
        match self.parent(id) {
            Some(parent) => {
                let parent = self.object_mut(parent).expect("parents are live");
                parent.children.retain(|c| *c != id);
            }
            None => self.roots.retain(|r| *r != id),
        }
    }

    /// Whether `ancestor` is `id` or above it.
    pub fn is_ancestor(&self, ancestor: ObjectId, id: ObjectId) -> bool {
        let mut at = Some(id);
        while let Some(a) = at {
            if a == ancestor {
                return true;
            }
            at = self.parent(a);
        }
        false
    }

    /// Moves `id` under `parent` (or to the top level), at `index` among its
    /// new siblings or last. Its local position is kept. Refused (false) if
    /// either is gone or `parent` is `id` or below it.
    pub fn set_parent(
        &mut self,
        id: ObjectId,
        parent: Option<ObjectId>,
        index: Option<usize>,
    ) -> bool {
        if !self.contains(id) || parent.is_some_and(|p| !self.contains(p)) {
            return false;
        }
        if parent.is_some_and(|p| self.is_ancestor(id, p)) {
            return false;
        }
        self.detach(id);
        self.object_mut(id).expect("checked").parent = parent;
        let siblings = match parent {
            Some(p) => &mut self.object_mut(p).expect("checked").children,
            None => &mut self.roots,
        };
        let at = index.unwrap_or(siblings.len()).min(siblings.len());
        siblings.insert(at, id);
        true
    }

    /// [`Scene::set_parent`], keeping the object where it is in the world.
    pub fn set_parent_keep_world(
        &mut self,
        id: ObjectId,
        parent: Option<ObjectId>,
        index: Option<usize>,
    ) -> bool {
        let world = self.world_transform(id);
        let done = self.set_parent(id, parent, index);
        if done {
            self.set_world_position(id, world.position);
            let now = self.world_transform(id);
            if now.rotation != world.rotation || now.scale != world.scale {
                self.set_world_rotation_and_scale(id, world.rotation, world.scale);
            }
        }
        done
    }

    /// Copies the object, its components and everything under it, placing
    /// the copy right after the original. Returns the copy.
    pub fn duplicate(&mut self, id: ObjectId) -> Option<ObjectId> {
        let copy = self.copy_tree(id, self.parent(id))?;
        // copy_tree appended it; move it next to the original.
        let siblings = match self.parent(id) {
            Some(p) => self.children(p),
            None => self.roots(),
        };
        let after = siblings.iter().position(|s| *s == id).map(|i| i + 1);
        self.set_parent(copy, self.parent(id), after);
        Some(copy)
    }

    fn copy_tree(&mut self, id: ObjectId, parent: Option<ObjectId>) -> Option<ObjectId> {
        let original = self.object(id)?.clone();
        let copy = match parent {
            Some(p) => self.spawn_child(p, original.name.clone()),
            None => self.spawn(original.name.clone()),
        };
        let object = self.object_mut(copy).expect("just made");
        object.tag = original.tag;
        object.active = original.active;
        object.transform = original.transform;
        object.dont_save = original.dont_save;
        for (_, storage) in &mut self.components {
            if storage.contains(id) {
                unique(storage).duplicate(id, copy);
            }
        }
        for child in original.children {
            self.copy_tree(child, Some(copy));
        }
        Some(copy)
    }

    /// Copies `from`'s components from another scene onto `to`, replacing
    /// any of the same types.
    pub fn copy_components_from(&mut self, to: ObjectId, src: &Scene, from: ObjectId) {
        for (_, storage) in &src.components {
            if storage.contains(from) {
                storage.copy_to_scene(from, self, to);
            }
        }
    }

    /// Copies `from`'s component called `name` from another scene onto
    /// `to`, replacing one of the same type. False if `from` has none.
    pub fn copy_component_from(
        &mut self,
        to: ObjectId,
        src: &Scene,
        from: ObjectId,
        name: &str,
    ) -> bool {
        let Ok(i) = src.storage_index(name) else { return false };
        let storage = &src.components[i].1;
        if !storage.contains(from) || !self.contains(to) {
            return false;
        }
        storage.copy_to_scene(from, self, to);
        true
    }

    /// Copies object `from` of another scene, and everything under it,
    /// into new objects here under `parent` (or at the top level). Names,
    /// tags, active flags, transforms and components come along. Returns
    /// `(source id, new id)` pairs, parents first. Ids inside components
    /// are left as they were; remap them with the pairs.
    pub fn copy_tree_from(
        &mut self,
        src: &Scene,
        from: ObjectId,
        parent: Option<ObjectId>,
    ) -> Vec<(ObjectId, ObjectId)> {
        let mut pairs = Vec::new();
        let mut stack = vec![(from, parent)];
        while let Some((at, parent)) = stack.pop() {
            let Some(original) = src.object(at) else { continue };
            let copy = match parent {
                Some(p) => self.spawn_child(p, original.name.clone()),
                None => self.spawn(original.name.clone()),
            };
            let object = self.object_mut(copy).expect("just made");
            object.tag.clone_from(&original.tag);
            object.active = original.active;
            object.transform = original.transform;
            object.dont_save = original.dont_save;
            self.copy_components_from(copy, src, at);
            pairs.push((at, copy));
            stack.extend(original.children.iter().rev().map(|c| (*c, Some(copy))));
        }
        pairs
    }

    // Components.

    fn storage_index(&self, name: &str) -> Result<usize, usize> {
        self.components.binary_search_by(|(n, _)| (*n).cmp(name))
    }

    /// A typed lookup: names are usually the same `&'static str`, so a
    /// pointer scan finds them without comparing text.
    fn typed_index<T: Component>(&self) -> Option<usize> {
        let name = T::NAME;
        self.components
            .iter()
            .position(|(n, _)| std::ptr::eq(n.as_ptr(), name.as_ptr()) && n.len() == name.len())
            .or_else(|| self.storage_index(name).ok())
    }

    fn storage<T: Component>(&self) -> Option<&Storage<T>> {
        let i = self.typed_index::<T>()?;
        Some(downcast(&*self.components[i].1))
    }

    fn storage_mut<T: Component>(&mut self) -> Option<&mut Storage<T>> {
        let i = self.typed_index::<T>()?;
        Some(downcast_mut(unique(&mut self.components[i].1)))
    }

    fn typed_storage_or_insert<T: Component>(&mut self) -> &mut Storage<T> {
        let i = match self.storage_index(T::NAME) {
            Ok(i) => i,
            Err(i) => {
                self.components.insert(i, (T::NAME, Arc::new(Storage::<T>::new())));
                i
            }
        };
        downcast_mut(unique(&mut self.components[i].1))
    }

    pub(crate) fn storage_or_insert(&mut self, info: &ComponentInfo) -> &mut dyn ErasedStorage {
        self.revision += 1;
        let i = match self.storage_index(info.name) {
            Ok(i) => i,
            Err(i) => {
                self.components.insert(i, (info.name, (info.new_storage)()));
                i
            }
        };
        unique(&mut self.components[i].1)
    }

    /// Adds `value` to the object, replacing and returning any `T` it had.
    /// Does nothing to a despawned object.
    pub fn insert<T: Component>(&mut self, id: ObjectId, value: T) -> Option<T> {
        if !self.contains(id) {
            return None;
        }
        let old = self.typed_storage_or_insert::<T>().insert(id, value);
        if old.is_none() {
            self.revision += 1;
        }
        old
    }

    pub fn remove<T: Component>(&mut self, id: ObjectId) -> Option<T> {
        self.storage::<T>()?.get(id)?;
        self.revision += 1;
        self.storage_mut::<T>()?.remove(id)
    }

    pub fn get<T: Component>(&self, id: ObjectId) -> Option<&T> {
        self.storage::<T>()?.get(id)
    }

    pub fn get_mut<T: Component>(&mut self, id: ObjectId) -> Option<&mut T> {
        let i = self.typed_index::<T>()?;
        let at = downcast::<T>(&*self.components[i].1).find(id).ok()?;
        Some(downcast_mut::<T>(unique(&mut self.components[i].1)).at_mut(at))
    }

    /// How many objects have a `T` (active or not).
    pub fn count<T: Component>(&self) -> usize {
        self.storage::<T>().map_or(0, |s| s.items.len())
    }

    pub fn has<T: Component>(&self, id: ObjectId) -> bool {
        self.get::<T>(id).is_some()
    }

    /// Every active object with a `T`, by id.
    pub fn iter<T: Component>(&self) -> impl Iterator<Item = (ObjectId, &T)> + '_ {
        let items = self.storage::<T>().map_or(&[][..], |s| &s.items[..]);
        items.iter().filter(|(id, _)| self.is_active(*id)).map(|(id, c)| (*id, c))
    }

    /// Every active object with a `T`, by id, mutably.
    pub fn iter_mut<T: Component>(&mut self) -> impl Iterator<Item = (ObjectId, &mut T)> + '_ {
        let index = self.typed_index::<T>();
        let Scene { slots, components, .. } = self;
        let items = match index {
            Some(i) => downcast_mut::<T>(unique(&mut components[i].1)).all_mut(),
            None => &mut [][..],
        };
        let slots = &**slots;
        items.iter_mut().filter(move |(id, _)| active_in(slots, *id)).map(|(id, c)| (*id, c))
    }

    /// Borrows several distinct component stores at once, without moving values.
    /// Each view visits active objects in ascending `ObjectId` order. Views
    /// support independent iteration and lookup, including cross-object systems.
    /// Duplicate types (or registered names) panic before any mutable borrow.
    pub fn query_mut<Q: QueryMut>(&mut self) -> Q::Views<'_> {
        Q::borrow(self)
    }

    /// Every active object with a `T`, with its transform.
    pub fn iter_with_transform<T: Component>(
        &self,
    ) -> impl Iterator<Item = (ObjectId, &Transform, &T)> + '_ {
        self.iter::<T>().map(|(id, c)| (id, &self.object(id).expect("live").transform, c))
    }

    /// Every active object with both an `A` and a `B`, by id. `A` and `B`
    /// must be different types.
    pub fn iter2_mut<A: Component, B: Component>(
        &mut self,
    ) -> impl Iterator<Item = (ObjectId, &mut A, &mut B)> + '_ {
        assert_ne!(A::NAME, B::NAME, "iter2_mut needs two different component types");
        self.typed_storage_or_insert::<A>();
        self.typed_storage_or_insert::<B>();
        let ia = self.storage_index(A::NAME).expect("inserted");
        let ib = self.storage_index(B::NAME).expect("inserted");
        let Scene { slots, components, .. } = self;
        let (sa, sb) = if ia < ib {
            let (lo, hi) = components.split_at_mut(ib);
            (&mut lo[ia].1, &mut hi[0].1)
        } else {
            let (lo, hi) = components.split_at_mut(ia);
            (&mut hi[0].1, &mut lo[ib].1)
        };
        Join2 {
            a: downcast_mut::<A>(unique(sa)).all_mut().iter_mut().peekable(),
            b: downcast_mut::<B>(unique(sb)).all_mut().iter_mut().peekable(),
            slots,
        }
    }

    /// The registered names of the object's components, sorted.
    pub fn component_names(&self, id: ObjectId) -> Vec<&'static str> {
        self.components.iter().filter(|(_, s)| s.contains(id)).map(|(n, _)| *n).collect()
    }

    pub fn has_component(&self, id: ObjectId, name: &str) -> bool {
        self.storage_index(name).is_ok_and(|i| self.components[i].1.contains(id))
    }

    /// The object's `name` component, for reflection.
    pub fn component_mut(&mut self, id: ObjectId, name: &str) -> Option<&mut dyn Reflect> {
        let i = self.storage_index(name).ok()?;
        if !self.components[i].1.contains(id) {
            return None;
        }
        unique(&mut self.components[i].1).reflect_mut(id)
    }

    pub fn remove_component(&mut self, id: ObjectId, name: &str) -> bool {
        let Ok(i) = self.storage_index(name) else { return false };
        self.revision += 1;
        self.components[i].1.contains(id) && unique(&mut self.components[i].1).remove(id)
    }

    /// Where the editor lets you click the object, relative to its position:
    /// the first component (by name) that says.
    pub fn bounds(&self, id: ObjectId) -> Option<Bounds> {
        self.components.iter().find_map(|(_, s)| s.bounds(id))
    }

    pub(crate) fn serialize_component(
        &self,
        id: ObjectId,
        name: &str,
    ) -> Option<&dyn erased_serde::Serialize> {
        let i = self.storage_index(name).ok()?;
        self.components[i].1.serialize(id)
    }

    /// The free slots, as the ids their next objects would have had, most
    /// recently freed last.
    pub(crate) fn free_slots(&self) -> Vec<ObjectId> {
        self.free.iter().map(|&i| ObjectId::new(i, self.slots[i as usize].generation)).collect()
    }

    /// Loading: puts an object in exactly the slot `id` names, after its
    /// parent's other children (or the other roots).
    pub(crate) fn fill_slot(
        &mut self,
        id: ObjectId,
        name: String,
        parent: Option<ObjectId>,
        active: bool,
        transform: Transform,
    ) {
        let index = id.index as usize;
        self.touch(index);
        let slots = Arc::make_mut(&mut self.slots);
        if slots.len() <= index {
            slots.resize(index + 1, Arc::new(Slot { generation: 0, object: None }));
        }
        let mut object = GameObject::new(name, parent);
        object.active = active;
        object.transform = transform;
        slots[index] = Arc::new(Slot { generation: id.generation, object: Some(object) });
        match parent {
            Some(p) => self.object_mut(p).expect("checked by the loader").children.push(id),
            None => self.roots.push(id),
        }
    }

    /// Loading: restores the free slots' generations. Every empty slot is
    /// free, reused lowest index first.
    pub(crate) fn finish_load(&mut self, free: Vec<ObjectId>) {
        let slots = Arc::make_mut(&mut self.slots);
        for id in &free {
            let index = id.index as usize;
            if slots.len() <= index {
                slots.resize(index + 1, Arc::new(Slot { generation: 0, object: None }));
            }
            if slots[index].object.is_none() {
                Arc::make_mut(&mut slots[index]).generation = id.generation;
            }
        }
        self.free =
            (0..slots.len() as u32).rev().filter(|&i| slots[i as usize].object.is_none()).collect();
    }

    /// Runs the queued commands in order.
    pub fn apply(&mut self, commands: &mut Commands) {
        let mut spawned = Vec::new();
        for op in commands.ops.drain(..) {
            match op {
                Op::Spawn { name, parent } => {
                    let id = match parent.map(|p| p.resolve(&spawned)) {
                        Some(Some(parent)) => self.spawn_child(parent, name),
                        _ => self.spawn(name),
                    };
                    spawned.push(id);
                }
                Op::Despawn(target) => {
                    if let Some(id) = target.resolve(&spawned) {
                        self.despawn(id);
                    }
                }
                Op::Run(f) => f(self, &spawned),
            }
        }
    }
}

/// A split borrow of one component store. Structural changes must wait until
/// all views have been dropped; component values are edited in place.
pub struct ComponentViewMut<'a, T> {
    items: &'a mut [(ObjectId, T)],
    slots: &'a [Arc<Slot>],
}

impl<T> ComponentViewMut<'_, T> {
    pub fn iter(&self) -> impl Iterator<Item = (ObjectId, &T)> {
        self.items.iter().filter(|(id, _)| active_in(self.slots, *id)).map(|(id, c)| (*id, c))
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (ObjectId, &mut T)> {
        let slots = self.slots;
        self.items.iter_mut().filter(move |(id, _)| active_in(slots, *id)).map(|(id, c)| (*id, c))
    }

    /// Like `Scene::get`, direct lookup includes inactive objects.
    pub fn get(&self, id: ObjectId) -> Option<&T> {
        self.items.binary_search_by_key(&id, |(id, _)| *id).ok().map(|i| &self.items[i].1)
    }

    pub fn get_mut(&mut self, id: ObjectId) -> Option<&mut T> {
        self.items.binary_search_by_key(&id, |(id, _)| *id).ok().map(|i| &mut self.items[i].1)
    }
}

/// Tuple of component types accepted by `Scene::query_mut` (one to eight).
/// The tuple's views borrow disjoint stores, enforced by safe slice APIs.
pub trait QueryMut {
    type Views<'a>;
    fn borrow(scene: &mut Scene) -> Self::Views<'_>;
}

macro_rules! query_tuple {
    ($($t:ident:$i:tt),+) => {
        impl<$($t: Component),+> QueryMut for ($($t,)+) {
            type Views<'a> = ($(ComponentViewMut<'a, $t>,)+);

            fn borrow(scene: &mut Scene) -> Self::Views<'_> {
                let names = [$($t::NAME),+];
                for (i, name) in names.iter().enumerate() {
                    assert!(!names[..i].contains(name), "query_mut needs distinct component types");
                }
                $(scene.typed_storage_or_insert::<$t>();)+
                let indices = [$(scene.typed_index::<$t>().expect("inserted")),+];
                let stores = scene.components.get_disjoint_mut(indices).expect("distinct stores");
                // Array destructuring moves each unique borrow exactly once.
                #[allow(non_snake_case)]
                let [$($t),+] = stores;
                ($(ComponentViewMut {
                    items: downcast_mut::<$t>(unique(&mut $t.1)).all_mut(),
                    slots: &scene.slots,
                },)+)
            }
        }
    };
}

query_tuple!(A:0);
query_tuple!(A:0, B:1);
query_tuple!(A:0, B:1, C:2);
query_tuple!(A:0, B:1, C:2, D:3);
query_tuple!(A:0, B:1, C:2, D:3, E:4);
query_tuple!(A:0, B:1, C:2, D:3, E:4, F:5);
query_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6);
query_tuple!(A:0, B:1, C:2, D:3, E:4, F:5, G:6, H:7);

/// Checks `id` and its ancestors are active.
fn active_in(slots: &[Arc<Slot>], id: ObjectId) -> bool {
    let mut at = Some(id);
    while let Some(id) = at {
        let Some(object) = slots
            .get(id.index as usize)
            .filter(|s| s.generation == id.generation)
            .and_then(|s| s.object.as_ref())
        else {
            return false;
        };
        if !object.active {
            return false;
        }
        at = object.parent;
    }
    true
}

/// Makes a storage unshared, copying it if a clone of the scene still
/// holds it, and returns it.
/// It gets a new change stamp, as the caller may write to it.
fn unique(storage: &mut Arc<dyn ErasedStorage>) -> &mut dyn ErasedStorage {
    if Arc::get_mut(storage).is_none() {
        *storage = storage.clone_arc();
    }
    let storage = Arc::get_mut(storage).expect("just made unique");
    storage.touch();
    storage
}

fn downcast<T: Component>(storage: &dyn ErasedStorage) -> &Storage<T> {
    storage.as_any().downcast_ref().unwrap_or_else(|| {
        panic!("two component types are both named {:?}", T::NAME);
    })
}

fn downcast_mut<T: Component>(storage: &mut dyn ErasedStorage) -> &mut Storage<T> {
    storage.as_any_mut().downcast_mut().unwrap_or_else(|| {
        panic!("two component types are both named {:?}", T::NAME);
    })
}

struct Join2<'a, A, B> {
    a: Peekable<IterMut<'a, (ObjectId, A)>>,
    b: Peekable<IterMut<'a, (ObjectId, B)>>,
    slots: &'a [Arc<Slot>],
}

impl<'a, A, B> Iterator for Join2<'a, A, B> {
    type Item = (ObjectId, &'a mut A, &'a mut B);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let ia = self.a.peek()?.0;
            let ib = self.b.peek()?.0;
            if ia < ib {
                self.a.next();
            } else if ib < ia {
                self.b.next();
            } else {
                let (id, a) = self.a.next()?;
                let (_, b) = self.b.next()?;
                if active_in(self.slots, *id) {
                    return Some((*id, a, b));
                }
            }
        }
    }
}

/// An object a queued command acts on: one that exists, or one an earlier
/// command in the same buffer spawns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Id(ObjectId),
    /// The `n`th object this buffer spawns.
    Spawned(usize),
}

impl Target {
    fn resolve(self, spawned: &[ObjectId]) -> Option<ObjectId> {
        match self {
            Target::Id(id) => Some(id),
            Target::Spawned(n) => spawned.get(n).copied(),
        }
    }
}

impl From<ObjectId> for Target {
    fn from(id: ObjectId) -> Self {
        Target::Id(id)
    }
}

type Deferred = Box<dyn FnOnce(&mut Scene, &[ObjectId]) + Send + Sync>;

enum Op {
    Spawn { name: String, parent: Option<Target> },
    Despawn(Target),
    Run(Deferred),
}

/// Spawns, despawns and component changes queued during a tick and applied
/// together, in order, with [`Scene::apply`], so nothing changes under a
/// query that is still running.
#[derive(Default)]
pub struct Commands {
    ops: Vec<Op>,
    spawns: usize,
}

impl Commands {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn spawn(&mut self, name: impl Into<String>) -> Target {
        self.ops.push(Op::Spawn { name: name.into(), parent: None });
        self.spawns += 1;
        Target::Spawned(self.spawns - 1)
    }

    pub fn spawn_child(&mut self, parent: impl Into<Target>, name: impl Into<String>) -> Target {
        self.ops.push(Op::Spawn { name: name.into(), parent: Some(parent.into()) });
        self.spawns += 1;
        Target::Spawned(self.spawns - 1)
    }

    pub fn despawn(&mut self, target: impl Into<Target>) {
        self.ops.push(Op::Despawn(target.into()));
    }

    pub fn insert<T: Component>(&mut self, target: impl Into<Target>, value: T) {
        let target = target.into();
        self.run(move |scene, spawned| {
            if let Some(id) = target.resolve(spawned) {
                scene.insert(id, value);
            }
        });
    }

    pub fn remove<T: Component>(&mut self, target: impl Into<Target>) {
        let target = target.into();
        self.run(move |scene, spawned| {
            if let Some(id) = target.resolve(spawned) {
                scene.remove::<T>(id);
            }
        });
    }

    pub fn set_position(&mut self, target: impl Into<Target>, position: FxVec2) {
        let target = target.into();
        self.run(move |scene, spawned| {
            if let Some(t) = target.resolve(spawned).and_then(|id| scene.transform_mut(id)) {
                t.position = position;
            }
        });
    }

    /// Queues any change to the scene. `f` gets the scene and the ids of
    /// the objects this buffer has spawned so far, in order.
    pub fn run(&mut self, f: impl FnOnce(&mut Scene, &[ObjectId]) + Send + Sync + 'static) {
        self.ops.push(Op::Run(Box::new(f)));
    }

    /// Existing objects this buffer despawns, in order (not ones it spawns
    /// itself). The Behaviour runtime calls their `on_destroy` first.
    pub fn despawned(&self) -> Vec<ObjectId> {
        self.ops
            .iter()
            .filter_map(|op| match op {
                Op::Despawn(Target::Id(id)) => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// Moves `other`'s commands to the end of this buffer. Its `Spawned`
    /// targets keep counting from this buffer's spawns.
    pub fn append(&mut self, other: &mut Commands) {
        let offset = self.spawns;
        for op in other.ops.drain(..) {
            let shift = |t: Target| match t {
                Target::Spawned(n) => Target::Spawned(n + offset),
                id => id,
            };
            self.ops.push(match op {
                Op::Spawn { name, parent } => Op::Spawn { name, parent: parent.map(shift) },
                Op::Despawn(t) => Op::Despawn(shift(t)),
                Op::Run(f) => Op::Run(Box::new(move |scene, spawned| {
                    f(scene, spawned.get(offset..).unwrap_or(&[]))
                })),
            });
        }
        self.spawns += std::mem::take(&mut other.spawns);
    }
}

/// Where an object is in the world, which way it's turned (degrees,
/// clockwise on screen) and how big: its [`Transform`] combined with every
/// ancestor's, from [`Scene::world_transform`].
///
/// Rotation and scale combine as Unity's `lossyScale` does: exact unless a
/// parent is scaled unevenly and a child turned inside it, which would skew.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WorldTransform {
    pub position: FxVec2,
    pub rotation: Fx,
    pub scale: FxVec2,
}

impl Default for WorldTransform {
    fn default() -> Self {
        WorldTransform::IDENTITY
    }
}

impl WorldTransform {
    /// At the origin, unturned, at its own size.
    pub const IDENTITY: WorldTransform =
        WorldTransform { position: FxVec2::ZERO, rotation: Fx::ZERO, scale: FxVec2::ONE };

    /// Whether it turns or scales anything.
    pub fn is_turned_or_scaled(&self) -> bool {
        self.rotation != Fx::ZERO || self.scale != FxVec2::ONE
    }

    /// Whether it mirrors: one axis scaled negatively, not both.
    pub fn mirrors(&self) -> bool {
        (self.scale.x < Fx::ZERO) != (self.scale.y < Fx::ZERO)
    }

    /// A point given in this transform's own space (scaled, then turned,
    /// then moved), in the world.
    pub fn to_world(&self, local: FxVec2) -> FxVec2 {
        self.position + self.to_world_vector(local)
    }

    /// A direction or offset in this transform's own space, in the world:
    /// scaled and turned, not moved.
    pub fn to_world_vector(&self, local: FxVec2) -> FxVec2 {
        local.scaled(self.scale).rotated_deg(self.rotation)
    }

    /// A world point in this transform's own space. An axis scaled to zero
    /// maps to zero.
    pub fn to_local(&self, world: FxVec2) -> FxVec2 {
        let d = (world - self.position).rotated_deg(-self.rotation);
        FxVec2::new(
            d.x.checked_div(self.scale.x).unwrap_or(Fx::ZERO),
            d.y.checked_div(self.scale.y).unwrap_or(Fx::ZERO),
        )
    }

    /// The local rotation a child needs to be turned `world` degrees.
    pub fn local_rotation(&self, world: Fx) -> Fx {
        if self.mirrors() { self.rotation - world } else { world - self.rotation }
    }

    /// The local scale a child needs to be `world` big. An axis scaled to
    /// zero keeps one.
    pub fn local_scale(&self, world: FxVec2) -> FxVec2 {
        FxVec2::new(
            world.x.checked_div(self.scale.x).unwrap_or(Fx::ONE),
            world.y.checked_div(self.scale.y).unwrap_or(Fx::ONE),
        )
    }

    /// A child's transform, `local` to this one, in the world.
    pub fn then(&self, local: &Transform) -> WorldTransform {
        WorldTransform {
            position: self.to_world(local.position),
            rotation: if self.mirrors() {
                self.rotation - local.rotation
            } else {
                self.rotation + local.rotation
            },
            scale: local.scale.scaled(self.scale),
        }
    }
}
