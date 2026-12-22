//! 3D rigidbodies and colliders: [`Rigidbody3D`], [`BoxCollider3D`],
//! [`SphereCollider3D`] and [`CapsuleCollider3D`].
//!
//! Deterministic, like the 2D physics: everything is integer maths in
//! [`P`] precision (16 fractional bits, see [`reign::physics::precise`]),
//! and what a tick moves a body by less than an [`Fx`] can hold is kept in
//! the body and carried into the next tick, so slow bodies move exactly.
//!
//! - An object with a 3D collider and no [`Rigidbody3D`] is static
//!   scenery: it blocks, but never moves.
//! - A **Dynamic** rigidbody falls with gravity, collides, bounces and
//!   slides with friction.
//! - A **Kinematic** rigidbody moves by its velocity alone, through
//!   anything, and pushes dynamic bodies out of its way (carrying the ones
//!   on top of it).
//! - A **Static** rigidbody never moves.
//!
//! A [`crate::Terrain3D`] is static scenery too: its heightfield blocks
//! balls, capsules and boxes and stops rays (see
//! [`Heightfield::touch`] for how each shape is tested against it).
//!
//! By default bodies don't spin: a collision changes how a body moves, not
//! how it's turned (Unity's Freeze Rotation). Colliders still take the
//! object's rotation and scale, so a turned box is a turned box. With
//! `freeze_rotation` off a body turns too: contacts push at points (up to
//! four per pair, from [`shape3d::manifold`]) with lever arms against an
//! inertia from its first collider's shape, so crates tumble onto a face and
//! balls roll. Its exact orientation is a fixed-point [`Quat`] kept in the
//! body, written back to the Transform3D's degrees each tick (and read
//! from them again when a script or the editor turns it). A turning body
//! that rests on something steady barely moving for half a second falls
//! asleep until something moves it harder.
//!
//! Each tick runs in up to [`MAX_SUBSTEPS`] substeps (more for faster
//! bodies, so they don't pass through thin walls). Each substep pulls
//! dynamic bodies down, finds the pairs touching or about to touch (an
//! axis-aligned broad phase, then exact box, sphere and capsule tests),
//! solves their velocities with impulses ([`ITERATIONS`] passes, in object
//! order), moves the bodies and pushes apart whatever still overlaps.

use reign::core::{Fx, FxVec3, TICK_HZ};
use reign::physics::precise::{self, Basis, ONE, P, P3, PI_Q40, Quat, div, mul};
use reign::physics::shape3d::{self, ContactPoint, Heightfield, Shape3D, Touch};
use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::physics::{BodyType, Contact};
use crate::scene3d::Transform3D;

#[path = "joints3d.rs"]
pub mod joints3d;
pub use joints3d::{Joint3D, JointGizmo, JointKind};

#[path = "character3d.rs"]
pub mod character3d;
pub use character3d::{CharacterController3D, PlayerController3D, PlayerMode};

/// Downward pull in units per second squared (one unit is a metre, as in
/// Unity), before a body's `gravity_scale`.
pub const GRAVITY: P = ONE * 981 / 100;
/// The most substeps one tick is cut into.
pub const MAX_SUBSTEPS: i64 = 8;
/// Velocity passes over the contacts each substep.
pub const ITERATIONS: usize = 8;
/// Overlap left alone, so resting bodies don't jitter.
const SLOP: P = ONE / 200;
/// Solid colliders this close count as touching (for messages and
/// `grounded`).
const SKIN: P = ONE / 100;
/// Bounces slower than this (units a second) come to rest instead.
const REST_SPEED: P = ONE;
/// How much of an overlap is pushed apart each substep.
const PUSH: P = ONE * 8 / 10;
/// A surface whose normal points up at least this much is ground (about
/// 45 degrees).
const GROUND: P = ONE * 7 / 10;

/// Makes an object with a [`Transform3D`] move under 3D physics. Needs a
/// 3D collider to collide.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Rigidbody3D {
    pub body_type: BodyType,
    /// How heavy it is, against the other bodies it hits. Zero counts as
    /// one.
    pub mass: Fx,
    /// Multiplies gravity: 0 floats, 2 falls twice as hard, -1 rises.
    pub gravity_scale: Fx,
    /// How quickly it slows by itself, per second: 0 never, 1 loses about
    /// a third of its speed a second.
    pub drag: Fx,
    /// Units per second; set it to launch the body.
    pub velocity: FxVec3,
    /// How fast it spins, in degrees per second about the world's x, y
    /// and z (right-handed: positive y turns it counter-clockwise seen from
    /// above). Only with `freeze_rotation` off; set it to spin the body.
    pub angular_velocity: FxVec3,
    /// How quickly its spin slows by itself, per second (like `drag`).
    pub angular_drag: Fx,
    /// Collisions never turn it (the default): it only moves. Turn it off
    /// so crates tumble and balls roll.
    pub freeze_rotation: bool,
    /// With `freeze_rotation` off: never turns about the world's x axis.
    pub freeze_rotation_x: bool,
    /// With `freeze_rotation` off: never turns about the world's y axis.
    pub freeze_rotation_y: bool,
    /// With `freeze_rotation` off: never turns about the world's z axis.
    pub freeze_rotation_z: bool,
    /// Resting on something: it touched ground this tick. Set by physics
    /// each tick, for scripts to read.
    #[reflect(read_only)]
    pub grounded: bool,
    /// What the last tick moved position and velocity by beyond an `Fx`
    /// (in 1/65536ths), carried into the next. Saved with the scene, so
    /// a saved game moves on exactly as the running one would.
    #[serde(skip_serializing_if = "no_carry")]
    #[reflect(skip)]
    carry: [i16; 6],
    /// A turning body's exact orientation and spin, finer than the
    /// Transform3D's degrees and `angular_velocity` hold. Saved with the
    /// scene once it has turned.
    #[serde(skip_serializing_if = "Spin::is_unset")]
    #[reflect(skip)]
    spin: Spin,
}

/// Unity's default angular drag, 0.05 (as near as an `Fx` gets).
const ANGULAR_DRAG: Fx = Fx::from_raw(13);

impl Default for Rigidbody3D {
    fn default() -> Self {
        Rigidbody3D {
            body_type: BodyType::Dynamic,
            mass: Fx::ONE,
            gravity_scale: Fx::ONE,
            drag: Fx::ZERO,
            velocity: FxVec3::ZERO,
            angular_velocity: FxVec3::ZERO,
            angular_drag: ANGULAR_DRAG,
            freeze_rotation: true,
            freeze_rotation_x: false,
            freeze_rotation_y: false,
            freeze_rotation_z: false,
            grounded: false,
            carry: [0; 6],
            spin: Spin::default(),
        }
    }
}

/// Hashes what a body had before it could turn exactly as before, and the
/// turning settings and state only when they aren't the defaults, so a
/// scene of frozen bodies has the same `state_hash` it always had.
impl Hash for Rigidbody3D {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.body_type.hash(state);
        self.mass.hash(state);
        self.gravity_scale.hash(state);
        self.drag.hash(state);
        self.velocity.hash(state);
        self.grounded.hash(state);
        self.carry.hash(state);
        let d = Rigidbody3D::default();
        let turning = (
            self.angular_velocity,
            self.angular_drag,
            self.freeze_rotation,
            [self.freeze_rotation_x, self.freeze_rotation_y, self.freeze_rotation_z],
            self.spin,
        );
        let default = (d.angular_velocity, d.angular_drag, d.freeze_rotation, [false; 3], d.spin);
        if turning != default {
            turning.hash(state);
        }
    }
}

/// The exact state of a body that turns (see [`Rigidbody3D`]'s `spin`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
struct Spin {
    /// Its orientation relative to its parent, a quaternion with 30
    /// fractional bits (w, x, y, z); all zero until it first turns.
    q: [i32; 4],
    /// The Transform3D rotation last worked out from `q`: a different one
    /// there means a script or the editor turned it.
    rotation: FxVec3,
    /// Its spin in radians a second about the world's axes, with 16
    /// fractional bits.
    omega: [i32; 3],
    /// The `angular_velocity` last worked out from `omega`.
    written: FxVec3,
    /// Ticks it has barely moved for: from [`SLEEP_TICKS`] on it's asleep,
    /// and moves too small to wake it are dropped.
    still: u16,
}

impl Spin {
    fn is_unset(&self) -> bool {
        *self == Spin::default()
    }
}

impl Rigidbody3D {
    /// A body of this type with the other settings as default.
    pub fn of(body_type: BodyType) -> Self {
        Rigidbody3D { body_type, ..Default::default() }
    }

    /// A Dynamic body that collisions turn (`freeze_rotation` off): a
    /// crate that tumbles, a ball that rolls.
    pub fn turning() -> Self {
        Rigidbody3D { freeze_rotation: false, ..Default::default() }
    }

    pub(crate) fn precise_velocity(&self) -> P3 {
        let c = &self.carry;
        P3::from_fx(self.velocity) + P3::new(c[3] as P, c[4] as P, c[5] as P)
    }

    pub(crate) fn set_precise_velocity(&mut self, v: P3) {
        let (fx, rest) = split(v);
        self.velocity = fx;
        self.carry[3..6].copy_from_slice(&rest);
    }

    /// It moves and collisions turn it: Dynamic or Kinematic, with
    /// `freeze_rotation` off and not every axis frozen.
    pub fn turns(&self) -> bool {
        self.body_type != BodyType::Static
            && !self.freeze_rotation
            && !(self.freeze_rotation_x && self.freeze_rotation_y && self.freeze_rotation_z)
    }

    /// Which of the world's axes it may not turn about.
    fn locks(&self) -> [bool; 3] {
        [self.freeze_rotation_x, self.freeze_rotation_y, self.freeze_rotation_z]
    }

    /// Its spin in radians a second (16 fractional bits): the exact one
    /// physics left, unless `angular_velocity` was changed since.
    pub(crate) fn precise_spin(&self) -> P3 {
        let s = &self.spin;
        if s.written == self.angular_velocity {
            P3::new(s.omega[0] as P, s.omega[1] as P, s.omega[2] as P)
        } else {
            let v = self.angular_velocity;
            P3::new(radians(v.x), radians(v.y), radians(v.z))
        }
    }

    pub(crate) fn set_precise_spin(&mut self, w: P3) {
        let clamp = |v: P| v.clamp(-MAX_SPIN, MAX_SPIN) as i32;
        self.spin.omega = [clamp(w.x), clamp(w.y), clamp(w.z)];
        let w = P3::new(self.spin.omega[0] as P, self.spin.omega[1] as P, self.spin.omega[2] as P);
        let v = FxVec3::new(degrees(w.x), degrees(w.y), degrees(w.z));
        self.angular_velocity = v;
        self.spin.written = v;
    }

    /// Its exact orientation relative to its parent, if physics has turned
    /// it and nothing has turned its Transform3D since.
    fn orientation(&self, rotation: FxVec3) -> Option<Quat> {
        let [w, x, y, z] = self.spin.q.map(i64::from);
        (self.spin.q != [0; 4] && self.spin.rotation == rotation).then_some(Quat { w, x, y, z })
    }
}

/// A turning body slower than this (units a second) and spinning slower
/// than [`SLEEP_SPIN`] (radians a second) for [`SLEEP_TICKS`] ticks falls
/// asleep: it stays put until something moves it faster, so a resting
/// crate never creeps or jitters.
const SLEEP_SPEED: P = ONE / 20;
const SLEEP_SPIN: P = ONE / 20;
const SLEEP_TICKS: u16 = 60;

/// The fastest a body may spin, in radians a second (as Unity's
/// `maxAngularVelocity`, which PhysX defaults to 50).
const MAX_SPIN: P = 50 * ONE;

/// Degrees (an `Fx`) as radians with 16 fractional bits.
fn radians(deg: Fx) -> P {
    ((deg.raw() as i128 * PI_Q40) / (180 << 32)) as P
}

/// Radians with 16 fractional bits as degrees, to the nearest `Fx`.
fn degrees(rad: P) -> Fx {
    let num = rad as i128 * (180 << 32);
    let den = PI_Q40;
    let half = if num < 0 { -den / 2 } else { den / 2 };
    Fx::from_raw(((num + half) / den).clamp(i32::MIN as i128, i32::MAX as i128) as i32)
}

fn no_carry(c: &[i16; 6]) -> bool {
    *c == [0; 6]
}

/// `v` as the nearest `FxVec3` and what rounding left off.
fn split(v: P3) -> (FxVec3, [i16; 3]) {
    let fx = v.to_fx();
    let rest = v - P3::from_fx(fx);
    (fx, [rest.x as i16, rest.y as i16, rest.z as i16])
}

/// What every 3D collider has: whether it's a trigger, its layer and mask,
/// and its surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Surface {
    trigger: bool,
    layer: u8,
    mask: u32,
    friction: P,
    bounce: P,
}

/// A solid box centred on the object (plus `offset`), turned and scaled
/// with it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct BoxCollider3D {
    /// Its size on each axis, before the object's scale.
    pub size: FxVec3,
    /// Where its centre is, in the object's own space.
    pub offset: FxVec3,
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
    /// Percent: how much it grips what slides on it. The two colliders'
    /// frictions are averaged.
    #[reflect(range(0, 100))]
    pub friction: u8,
    /// Percent of speed kept when something hits it. The two colliders'
    /// bounciness is averaged.
    #[reflect(range(0, 100))]
    pub bounciness: u8,
}

impl Default for BoxCollider3D {
    fn default() -> Self {
        BoxCollider3D {
            size: FxVec3::ONE,
            offset: FxVec3::ZERO,
            is_trigger: false,
            layer: 0,
            mask: u32::MAX,
            friction: 60,
            bounciness: 0,
        }
    }
}

/// A solid ball centred on the object (plus `offset`). Its radius grows
/// with the object's largest scale.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct SphereCollider3D {
    pub radius: Fx,
    /// Where its centre is, in the object's own space.
    pub offset: FxVec3,
    /// Blocks nothing; reports overlaps as trigger events instead.
    pub is_trigger: bool,
    /// Which layer (0-31) this collider is on.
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

impl Default for SphereCollider3D {
    fn default() -> Self {
        SphereCollider3D {
            radius: Fx::from_subpx(0, 128),
            offset: FxVec3::ZERO,
            is_trigger: false,
            layer: 0,
            mask: u32::MAX,
            friction: 60,
            bounciness: 0,
        }
    }
}

/// Which of the object's own axes a capsule runs along.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum CapsuleAxis {
    X,
    /// Upright, like a standing character.
    #[default]
    Y,
    Z,
}

/// A pill shape: a cylinder with a half ball on each end, `height` from
/// end to end along `axis`. Good for characters, since it slides
/// over edges and steps.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct CapsuleCollider3D {
    pub radius: Fx,
    /// From end to end, the round ends included.
    pub height: Fx,
    pub axis: CapsuleAxis,
    /// Where its centre is, in the object's own space.
    pub offset: FxVec3,
    /// Blocks nothing; reports overlaps as trigger events instead.
    pub is_trigger: bool,
    /// Which layer (0-31) this collider is on.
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

impl Default for CapsuleCollider3D {
    fn default() -> Self {
        CapsuleCollider3D {
            radius: Fx::from_subpx(0, 128),
            height: Fx::from_px(2),
            axis: CapsuleAxis::Y,
            offset: FxVec3::ZERO,
            is_trigger: false,
            layer: 0,
            mask: u32::MAX,
            friction: 60,
            bounciness: 0,
        }
    }
}

/// Where an object is in the world, as physics sees it: its origin, its
/// turn and its overall scale (each ancestor's multiplied in).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub origin: P3,
    pub basis: Basis,
    pub scale: P3,
}

/// The ancestors of `id` that have a [`Transform3D`], nearest first.
fn ancestors(scene: &Scene, id: ObjectId) -> Vec<&Transform3D> {
    let mut out = Vec::new();
    let mut at = scene.parent(id);
    while let Some(p) = at {
        out.extend(scene.get::<Transform3D>(p));
        at = scene.parent(p);
    }
    out
}

/// An object's own position in precise units, with its body's carry.
fn local_position(scene: &Scene, id: ObjectId) -> P3 {
    let p = scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.position);
    let carry = scene.get::<Rigidbody3D>(id).map_or([0; 6], |b| b.carry);
    P3::from_fx(p) + P3::new(carry[0] as P, carry[1] as P, carry[2] as P)
}

fn times(a: P3, b: P3) -> P3 {
    P3::new(mul(a.x, b.x), mul(a.y, b.y), mul(a.z, b.z))
}

/// The orientation, relative to its parent, of a body that turns: exact
/// from its last tick, or from its Transform3D's degrees if those changed.
/// `None` for anything else.
fn turning_orientation(scene: &Scene, id: ObjectId) -> Option<Quat> {
    let rb = scene.get::<Rigidbody3D>(id).filter(|b| b.turns())?;
    let rotation = scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.rotation);
    Some(rb.orientation(rotation).unwrap_or_else(|| Quat::from_degrees(rotation)))
}

/// The turn of an object's ancestors, all together.
fn parent_basis(scene: &Scene, id: ObjectId) -> Basis {
    ancestors(scene, id)
        .into_iter()
        .fold(Basis::IDENTITY, |b, t| b.then(Basis::from_degrees(t.rotation)))
}

pub fn frame(scene: &Scene, id: ObjectId) -> Frame {
    let own = scene.get::<Transform3D>(id).cloned().unwrap_or_default();
    let mut origin = local_position(scene, id);
    let mut basis = match turning_orientation(scene, id) {
        Some(q) => q.basis(),
        None => Basis::from_degrees(own.rotation),
    };
    let mut scale = P3::from_fx(own.scale);
    for t in ancestors(scene, id) {
        let turn = Basis::from_degrees(t.rotation);
        let s = P3::from_fx(t.scale);
        origin = turn.apply(times(origin, s)) + P3::from_fx(t.position);
        basis = basis.then(turn);
        scale = times(scale, s);
    }
    Frame { origin, basis, scale: scale.abs() }
}

/// Moves an object by `delta` in the world: its own position changes by
/// the same move as its parents see it. A [`Rigidbody3D`] keeps what's too
/// fine for its `Fx` position for next time.
pub fn move_by(scene: &mut Scene, id: ObjectId, delta: P3) {
    if delta == P3::ZERO {
        return;
    }
    let mut d = delta;
    for t in ancestors(scene, id).into_iter().rev() {
        d = Basis::from_degrees(t.rotation).unapply(d);
        let s = P3::from_fx(t.scale);
        let undo = |v: P, s: P| if s == 0 { v } else { div(v, s) };
        d = P3::new(undo(d.x, s.x), undo(d.y, s.y), undo(d.z, s.z));
    }
    let to = local_position(scene, id) + d;
    let (fx, rest) = split(to);
    if scene.get::<Transform3D>(id).is_none() {
        scene.insert(id, Transform3D::default());
    }
    if let Some(t) = scene.get_mut::<Transform3D>(id) {
        t.position = fx;
    }
    if let Some(b) = scene.get_mut::<Rigidbody3D>(id) {
        b.carry[0..3].copy_from_slice(&rest);
    }
}

/// One 3D collider this tick, in world space.
#[derive(Clone, Debug)]
struct Collider {
    id: ObjectId,
    /// Its shape; for a terrain, a box round it (for the broad phase).
    shape: Shape3D,
    /// A terrain's ground.
    field: Option<Arc<Heightfield>>,
    surface: Surface,
    /// Its object has a Rigidbody3D that moves (Dynamic or Kinematic).
    moves: bool,
}

impl Collider {
    fn meets(&self, other: &Collider) -> bool {
        let (a, b) = (&self.surface, &other.surface);
        a.mask & (1 << (b.layer & 31)) != 0 && b.mask & (1 << (a.layer & 31)) != 0
    }

    /// How this collider, as `shape` (its own, or moved), meets `other`:
    /// push `other` along the normal by the depth to part them.
    fn touch_as(&self, shape: &Shape3D, other: &Collider, margin: P) -> Option<Touch> {
        match (&self.field, &other.field) {
            (None, None) => shape3d::touch(shape, &other.shape, margin),
            (Some(f), None) => f.touch(&other.shape, margin),
            (None, Some(f)) => {
                f.touch(shape, margin).map(|t| Touch { normal: -t.normal, depth: t.depth })
            }
            (Some(_), Some(_)) => None,
        }
    }

    fn touch(&self, other: &Collider, margin: P) -> Option<Touch> {
        self.touch_as(&self.shape, other, margin)
    }

    /// Where this collider meets `other`, as up to four points (normals
    /// towards `other`), for a body that turns.
    fn manifold(&self, other: &Collider, margin: P) -> Vec<ContactPoint> {
        match (&self.field, &other.field) {
            (None, None) => shape3d::manifold(&self.shape, &other.shape, margin),
            (Some(f), None) => f.contacts(&other.shape, margin),
            (None, Some(f)) => f
                .contacts(&self.shape, margin)
                .into_iter()
                .map(|c| ContactPoint { normal: -c.normal, ..c })
                .collect(),
            (Some(_), Some(_)) => Vec::new(),
        }
    }

    /// How thin the shape is: half its smallest size.
    fn thickness(&self) -> P {
        match self.shape {
            Shape3D::Round { radius, .. } => radius,
            Shape3D::Box { half, .. } => half.x.min(half.y).min(half.z),
        }
    }
}

fn surface(trigger: bool, layer: u8, mask: u32, friction: u8, bounciness: u8) -> Surface {
    Surface {
        trigger,
        layer,
        mask,
        friction: precise::percent(friction),
        bounce: precise::percent(bounciness),
    }
}

/// Every active 3D collider's world shape and whether it's a trigger, in
/// object order: what the Scene view outlines. Terrains aren't listed.
pub fn colliders(scene: &Scene) -> Vec<(ObjectId, Shape3D, bool)> {
    gather(scene)
        .into_iter()
        .filter(|c| c.field.is_none())
        .map(|c| (c.id, c.shape, c.surface.trigger))
        .collect()
}

/// Every solid (not trigger) 3D collider's world shape and layer, and
/// whether its object moves (a Dynamic or Kinematic [`Rigidbody3D`]), in
/// object order. Terrains aren't listed. What navigation bakes from.
pub(crate) fn solids(scene: &Scene) -> Vec<(ObjectId, Shape3D, u8, bool)> {
    gather(scene)
        .into_iter()
        .filter(|c| c.field.is_none() && !c.surface.trigger)
        .map(|c| (c.id, c.shape, c.surface.layer, c.moves))
        .collect()
}

/// A collider things can stand on, for [`crate::Foliage`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GroundCollider {
    /// Its object, and which of that object's colliders it is.
    pub key: (ObjectId, usize),
    pub bounds: shape3d::Aabb3,
    shape: Shape3D,
    field: Option<Arc<Heightfield>>,
}

/// Every solid 3D collider and terrain, by [`GroundCollider::key`].
pub(crate) fn ground_colliders(scene: &Scene) -> Vec<GroundCollider> {
    let mut out: Vec<GroundCollider> = Vec::new();
    for c in gather(scene).into_iter().filter(|c| !c.surface.trigger) {
        let n = out.last().filter(|l| l.key.0 == c.id).map_or(0, |l| l.key.1 + 1);
        out.push(GroundCollider {
            key: (c.id, n),
            bounds: c.shape.aabb(),
            shape: c.shape,
            field: c.field,
        });
    }
    out
}

/// Every active 3D collider in the scene, in object order (boxes, then
/// spheres, then capsules for an object with more than one).
fn gather(scene: &Scene) -> Vec<Collider> {
    let _t = reign::profile::scope("physics: list colliders");
    let mut out = Vec::new();
    let moves = |id| scene.get::<Rigidbody3D>(id).is_some_and(|b| b.body_type != BodyType::Static);
    let centre =
        |f: &Frame, offset: FxVec3| f.origin + f.basis.apply(times(P3::from_fx(offset), f.scale));
    for (id, c) in scene.iter::<BoxCollider3D>() {
        let f = frame(scene, id);
        let half = times(P3::from_fx(c.size).abs(), f.scale).div_int(2);
        out.push(Collider {
            id,
            shape: Shape3D::Box { centre: centre(&f, c.offset), axes: f.basis, half },
            field: None,
            surface: surface(c.is_trigger, c.layer, c.mask, c.friction, c.bounciness),
            moves: moves(id),
        });
    }
    for (id, c) in scene.iter::<SphereCollider3D>() {
        let f = frame(scene, id);
        let radius = mul(precise::from_fx(c.radius).abs(), f.scale.max_element());
        out.push(Collider {
            id,
            shape: Shape3D::sphere(centre(&f, c.offset), radius),
            field: None,
            surface: surface(c.is_trigger, c.layer, c.mask, c.friction, c.bounciness),
            moves: moves(id),
        });
    }
    for (id, c) in scene.iter::<CapsuleCollider3D>() {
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
        out.push(Collider {
            id,
            shape: Shape3D::Round { a: mid - along, b: mid + along, radius },
            field: None,
            surface: surface(c.is_trigger, c.layer, c.mask, c.friction, c.bounciness),
            moves: moves(id),
        });
    }
    // A character controller is its own upright capsule.
    for (id, c) in scene.iter::<CharacterController3D>() {
        out.push(character3d::collider(scene, id, c));
    }
    for (id, t, field) in crate::terrain::colliders(scene) {
        let bb = field.aabb();
        let half = (bb.max - bb.min).div_int(2);
        out.push(Collider {
            id,
            shape: Shape3D::Box { centre: bb.min + half, axes: Basis::IDENTITY, half },
            field: Some(field),
            surface: surface(false, t.layer, t.mask, t.friction, t.bounciness),
            moves: false,
        });
    }
    out.sort_by_key(|c| c.id);
    out
}

/// A rigidbody during a tick.
struct Body {
    id: ObjectId,
    kind: BodyType,
    inv_mass: P,
    /// Where it has moved to so far this tick.
    moved: P3,
    velocity: P3,
    gravity: P,
    drag: P,
    grounded: bool,
    /// It turns (see [`Rigidbody3D::turns`]); the rest is only used then.
    turns: bool,
    /// Its origin in the world when the tick began.
    origin: P3,
    /// Its orientation relative to its parent, its parent's turn, and its
    /// turn in the world now.
    q: Quat,
    start_q: Quat,
    parent: Basis,
    basis: Basis,
    /// Its spin, radians a second about the world's axes.
    omega: P3,
    angular_drag: P,
    /// One over its inertia about its own axes (zero for kinematic).
    local_inv: P3,
    locks: [bool; 3],
    /// One over its inertia in the world, as rows.
    inv_inertia: [P3; 3],
    /// How far its colliders reach from its origin.
    reach: P,
    /// Ticks it has barely moved for (see [`SLEEP_TICKS`]).
    still: u16,
    /// Its colliders are all balls and capsules, which rest steadily on a
    /// single point.
    round: bool,
    /// Where it touched things in the last substep.
    support: Vec<P3>,
}

/// Whether some three of `points` make a triangle (rather than all lying
/// on a line, like a box balanced on an edge): somewhere a body that isn't
/// round can rest.
fn steady(points: &[P3]) -> bool {
    let n = points.len();
    (0..n).any(|i| {
        (i + 1..n).any(|j| {
            (j + 1..n)
                .any(|k| (points[j] - points[i]).cross(points[k] - points[i]).length() > ONE / 64)
        })
    })
}

/// One over a body's inertia in the world, `R I⁻¹ Rᵀ` (as rows), for a
/// body turned by `basis` with `local_inv` about its own axes; the locked
/// world axes take no turn at all.
fn world_inverse_inertia(basis: Basis, local_inv: P3, locks: [bool; 3]) -> [P3; 3] {
    let r = |i: usize, k: usize| basis.0[k].get(i);
    let mut rows = [P3::ZERO; 3];
    for (i, row) in rows.iter_mut().enumerate() {
        let e = |j: usize| (0..3).map(|k| mul(mul(r(i, k), local_inv.get(k)), r(j, k))).sum::<P>();
        *row = P3::new(e(0), e(1), e(2));
    }
    for (a, locked) in locks.into_iter().enumerate() {
        if locked {
            rows[a] = P3::ZERO;
            for row in &mut rows {
                *row = unlocked(*row, [a == 0, a == 1, a == 2]);
            }
        }
    }
    rows
}

/// `w` with the `locks`ed parts zeroed.
fn unlocked(w: P3, locks: [bool; 3]) -> P3 {
    let [x, y, z] = locks;
    P3::new(if x { 0 } else { w.x }, if y { 0 } else { w.y }, if z { 0 } else { w.z })
}

fn times_rows(m: &[P3; 3], v: P3) -> P3 {
    P3::new(m[0].dot(v), m[1].dot(v), m[2].dot(v))
}

impl Body {
    fn update_inertia(&mut self) {
        self.inv_inertia = world_inverse_inertia(self.basis, self.local_inv, self.locks);
    }

    /// How much an angular impulse (about the world's axes) changes its
    /// spin.
    fn spin_from(&self, angular: P3) -> P3 {
        times_rows(&self.inv_inertia, angular)
    }

    /// Its spin with the locked axes zeroed.
    fn locked(&self, w: P3) -> P3 {
        unlocked(w, self.locks)
    }
}

/// One over a body's inertia about its own axes, from `shape` (its first
/// collider, in the world) and its mass: a solid box, ball or capsule.
fn inverse_inertia(shape: &Shape3D, basis: Basis, mass: P) -> P3 {
    let sq = |v: P| mul(v, v);
    let inertia = match *shape {
        Shape3D::Box { half, .. } => {
            let (x, y, z) = (sq(half.x), sq(half.y), sq(half.z));
            P3::new(y + z, x + z, x + y).div_int(3)
        }
        Shape3D::Round { a, b, radius } => {
            let r2 = sq(radius);
            let ball = r2 * 2 / 5;
            let length = (b - a).length();
            if length == 0 {
                P3::new(ball, ball, ball)
            } else {
                // A cylinder and the ball its ends make, sharing the mass
                // by volume.
                let local = basis.unapply(b - a).abs();
                let axis = (0..3).max_by_key(|&i| (local.get(i), 3 - i)).unwrap_or(1);
                let cylinder = div(length, length + radius * 4 / 3);
                let rest = ONE - cylinder;
                let along = mul(cylinder, r2 / 2) + mul(rest, ball);
                let across = mul(cylinder, r2 / 4 + sq(length) / 12)
                    + mul(rest, ball + sq(length) / 4 + mul(length, radius) * 3 / 8);
                let mut i = P3::new(across, across, across);
                match axis {
                    0 => i.x = along,
                    1 => i.y = along,
                    _ => i.z = along,
                }
                i
            }
        }
    };
    let inv = |v: P| div(ONE, mul(v, mass).max(ONE / 4096));
    P3::new(inv(inertia.x), inv(inertia.y), inv(inertia.z))
}

/// How far a shape reaches from `origin`.
fn reach_from(shape: &Shape3D, origin: P3) -> P {
    match *shape {
        Shape3D::Round { a, b, radius } => {
            (a - origin).length().max((b - origin).length()) + radius
        }
        Shape3D::Box { centre, half, .. } => (centre - origin).length() + half.length(),
    }
}

/// `v`, shortened to `max` if it's longer.
fn clamp_length(v: P3, max: P) -> P3 {
    let len = v.length();
    if len > max { v.normalize() * max } else { v }
}

/// One contact point of a pair with a body that turns.
struct Point {
    /// From each body's origin to the point.
    ra: P3,
    rb: P3,
    normal: P3,
    tangents: [P3; 2],
    target: P,
    /// One over how hard the point is to push along the normal and each
    /// tangent.
    mass_n: P,
    mass_t: [P; 2],
    pushed: P,
    gripped: [P; 2],
}

/// Two solid colliders touching, or about to, this substep.
struct Pair {
    a: usize,
    b: usize,
    /// The bodies they belong to.
    body_a: Option<usize>,
    body_b: Option<usize>,
    normal: P3,
    friction: P,
    /// The normal speed it should end with at least.
    target: P,
    pushed: P,
    /// The friction impulse so far, against sliding.
    gripped: P3,
    /// With a body that turns: the points it's solved at instead.
    points: Vec<Point>,
}

/// Pairs of colliders whose bounding boxes come within `margin`, lowest
/// index first, sorted: sweep and prune along x.
fn broad_phase(colliders: &[Collider], margin: P) -> Vec<(usize, usize)> {
    let boxes: Vec<_> = colliders.iter().map(|c| c.shape.aabb().grown(margin)).collect();
    let mut order: Vec<usize> = (0..colliders.len()).collect();
    order.sort_by_key(|&i| (boxes[i].min.x, i));
    let mut out = Vec::new();
    for (n, &i) in order.iter().enumerate() {
        for &j in &order[n + 1..] {
            if boxes[j].min.x > boxes[i].max.x {
                break;
            }
            if boxes[i].overlaps(&boxes[j]) {
                out.push((i.min(j), i.max(j)));
            }
        }
    }
    out.sort();
    out
}

fn velocity_of(bodies: &[Body], b: Option<usize>) -> P3 {
    b.map_or(P3::ZERO, |b| bodies[b].velocity)
}

fn inv_mass_of(bodies: &[Body], b: Option<usize>) -> P {
    b.map_or(0, |b| bodies[b].inv_mass)
}

/// How fast the point `r` from a body's origin moves.
fn point_velocity(bodies: &[Body], b: Option<usize>, r: P3) -> P3 {
    b.map_or(P3::ZERO, |b| {
        let body = &bodies[b];
        if body.turns { body.velocity + body.omega.cross(r) } else { body.velocity }
    })
}

/// The part of `1 / effective mass` a body adds for a push along `dir` at
/// `r`: one over its mass, and how much the push turns it.
fn resistance(bodies: &[Body], b: Option<usize>, r: P3, dir: P3) -> P {
    b.map_or(0, |b| {
        let body = &bodies[b];
        let rn = r.cross(dir);
        body.inv_mass + if body.turns { rn.dot(body.spin_from(rn)) } else { 0 }
    })
}

/// Gives the bodies of a contact an impulse at their points: `j` to the
/// second, the opposite to the first.
fn apply(bodies: &mut [Body], a: Option<usize>, ra: P3, b: Option<usize>, rb: P3, j: P3) {
    for (o, r, sign) in [(a, ra, -ONE), (b, rb, ONE)] {
        let Some(o) = o else { continue };
        let body = &mut bodies[o];
        let j = j * sign;
        body.velocity += j * body.inv_mass;
        if body.turns {
            body.omega += body.spin_from(r.cross(j));
        }
    }
}

/// One pass of the velocity solver over a pair solved at points.
fn solve_points(bodies: &mut [Body], p: &mut Pair) {
    let (a, b) = (p.body_a, p.body_b);
    for pt in &mut p.points {
        let rel = point_velocity(bodies, b, pt.rb) - point_velocity(bodies, a, pt.ra);
        let vn = rel.dot(pt.normal);
        let push = (pt.pushed + mul(pt.target - vn, pt.mass_n)).max(0);
        let change = push - pt.pushed;
        pt.pushed = push;
        apply(bodies, a, pt.ra, b, pt.rb, pt.normal * change);
        // Friction along both tangents, together no more than the push
        // times the friction.
        let rel = point_velocity(bodies, b, pt.rb) - point_velocity(bodies, a, pt.ra);
        let mut g = [0; 2];
        for (k, grip) in g.iter_mut().enumerate() {
            *grip = pt.gripped[k] - mul(rel.dot(pt.tangents[k]), pt.mass_t[k]);
        }
        let limit = mul(pt.pushed, p.friction);
        let len = P3::new(g[0], g[1], 0).length();
        if len > limit {
            g = g.map(|v| div(mul(v, limit), len));
        }
        let j = pt.tangents[0] * (g[0] - pt.gripped[0]) + pt.tangents[1] * (g[1] - pt.gripped[1]);
        pt.gripped = g;
        apply(bodies, a, pt.ra, b, pt.rb, j);
    }
}

/// Extra velocity passes over pairs with a body that turns, after the
/// shared ones: stacks of turning boxes need more to settle.
const TURN_ITERATIONS: usize = 8;

/// Advances every 3D rigidbody by one fixed tick, and returns who touches
/// whom afterwards (lowest id first, sorted).
pub fn step(scene: &mut Scene) -> Vec<Contact> {
    step_with_breaks(scene).0
}

/// [`step`], and which objects' [`Joint3D`]s broke this tick (with the
/// force that broke each, in whole units), in object order.
pub fn step_with_breaks(scene: &mut Scene) -> (Vec<Contact>, Vec<(ObjectId, i64)>) {
    let mut colliders = gather(scene);
    let mut bodies: Vec<Body> = scene
        .iter::<Rigidbody3D>()
        .filter(|(_, b)| b.body_type != BodyType::Static)
        .map(|(id, b)| {
            let mass = precise::from_fx(b.mass);
            let turns = b.turns();
            let (q, parent, origin) = if turns {
                let q = turning_orientation(scene, id).unwrap_or(Quat::IDENTITY);
                (q, parent_basis(scene, id), frame(scene, id).origin)
            } else {
                (Quat::IDENTITY, Basis::IDENTITY, P3::ZERO)
            };
            let mut body = Body {
                id,
                kind: b.body_type,
                inv_mass: match b.body_type {
                    BodyType::Dynamic => div(ONE, if mass > 0 { mass } else { ONE }),
                    _ => 0,
                },
                moved: P3::ZERO,
                velocity: b.precise_velocity(),
                gravity: precise::from_fx(b.gravity_scale),
                drag: precise::from_fx(b.drag).max(0),
                grounded: false,
                turns,
                origin,
                q,
                start_q: q,
                parent,
                basis: q.basis().then(parent),
                omega: P3::ZERO,
                angular_drag: precise::from_fx(b.angular_drag).max(0),
                local_inv: P3::ZERO,
                locks: b.locks(),
                inv_inertia: [P3::ZERO; 3],
                reach: 0,
                still: b.spin.still,
                round: true,
                support: Vec::new(),
            };
            if turns {
                body.omega = body.locked(b.precise_spin());
            }
            body
        })
        .collect();
    let owner: Vec<Option<usize>> = colliders
        .iter()
        .map(|c| c.field.is_none().then(|| bodies.iter().position(|b| b.id == c.id)).flatten())
        .collect();
    // The colliders of bodies that turn, in their body's own space, to be
    // put back in the world as it turns.
    let own: Vec<Option<Shape3D>> = colliders
        .iter()
        .zip(&owner)
        .map(|(c, o)| {
            let b = &bodies[(*o)?];
            b.turns.then(|| c.shape.local_to(b.origin, b.basis))
        })
        .collect();
    for (bi, b) in bodies.iter_mut().enumerate() {
        if !b.turns {
            continue;
        }
        let mine = || colliders.iter().zip(&owner).filter(|(_, o)| **o == Some(bi));
        b.reach = mine().map(|(c, _)| reach_from(&c.shape, b.origin)).max().unwrap_or(0);
        b.round = mine().all(|(c, _)| matches!(c.shape, Shape3D::Round { .. }));
        if b.kind == BodyType::Dynamic {
            let mass = div(ONE, b.inv_mass);
            let unit = Shape3D::Box {
                centre: b.origin,
                axes: b.basis,
                half: P3::units(1, 1, 1).div_int(2),
            };
            let first = mine().map(|(c, _)| c.shape).next().unwrap_or(unit);
            b.local_inv = inverse_inertia(&first, b.basis, mass);
            b.update_inertia();
        }
    }

    // Enough substeps that no dynamic body moves more than half its
    // thinnest collider in one.
    let hz = TICK_HZ as i64;
    let substeps = colliders
        .iter()
        .zip(&owner)
        .filter_map(|(c, o)| o.map(|b| (c, &bodies[b])))
        .filter(|(_, b)| b.kind == BodyType::Dynamic)
        .map(|(c, b)| {
            let mut travel = b.velocity.length() / hz;
            if b.turns {
                travel += mul(b.omega.length(), b.reach) / hz;
            }
            let room = (c.thickness() / 2).max(ONE / 64);
            (travel + room - 1) / room
        })
        .max()
        .unwrap_or(1)
        .clamp(1, MAX_SUBSTEPS);
    let mut joints = joints3d::gather(scene, &bodies);
    let unjoined = joints3d::ignored(&joints);
    let substeps =
        if joints.is_empty() { substeps } else { substeps.max(joints3d::JOINT_SUBSTEPS) };
    let rate = hz * substeps;

    for _ in 0..substeps {
        for b in bodies.iter_mut().filter(|b| b.kind == BodyType::Dynamic) {
            b.velocity.y -= mul(GRAVITY, b.gravity) / rate;
            if b.drag > 0 {
                let slow = (b.drag / rate).min(ONE);
                b.velocity -= b.velocity * slow;
            }
            if b.turns && b.angular_drag > 0 {
                let slow = (b.angular_drag / rate).min(ONE);
                b.omega -= b.omega * slow;
            }
        }
        let speed = |b: &Body| {
            let v = b.velocity.length();
            if b.turns { v + mul(b.omega.length(), b.reach) } else { v }
        };
        let fastest = bodies.iter().map(speed).max().unwrap_or(0);
        for b in &mut bodies {
            b.support.clear();
        }
        let margin = 2 * fastest / rate + SKIN;
        let mut pairs = Vec::new();
        for (a, b) in broad_phase(&colliders, margin) {
            let (ca, cb) = (&colliders[a], &colliders[b]);
            let (oa, ob) = (owner[a], owner[b]);
            let dynamic = |o: Option<usize>| o.is_some_and(|o| bodies[o].kind == BodyType::Dynamic);
            if ca.surface.trigger || cb.surface.trigger || oa == ob && oa.is_some() {
                continue;
            }
            if !(dynamic(oa) || dynamic(ob)) || !ca.meets(cb) {
                continue;
            }
            if !unjoined.is_empty()
                && unjoined.binary_search(&(ca.id.min(cb.id), ca.id.max(cb.id))).is_ok()
            {
                continue;
            }
            let Some(t) = ca.touch(cb, margin) else { continue };
            if t.depth < -margin {
                continue;
            }
            let rel = velocity_of(&bodies, ob) - velocity_of(&bodies, oa);
            let approach = rel.dot(t.normal);
            let bounce = (ca.surface.bounce + cb.surface.bounce) / 2;
            let target = if t.depth < 0 {
                // A gap: it may close, but only this substep's share.
                t.depth * rate
            } else if approach < -REST_SPEED {
                -mul(approach, bounce)
            } else {
                0
            };
            if t.depth > -SKIN {
                for (o, up) in [(oa, -t.normal.y), (ob, t.normal.y)] {
                    if let Some(o) = o
                        && up >= GROUND
                    {
                        bodies[o].grounded = true;
                    }
                }
            }
            let turning = |o: Option<usize>| o.is_some_and(|o| bodies[o].turns);
            let points = if turning(oa) || turning(ob) {
                let found = ca.manifold(cb, margin);
                for o in [oa, ob].into_iter().flatten() {
                    let b = &mut bodies[o];
                    b.support.extend(found.iter().filter(|c| c.depth > -SKIN).map(|c| c.point));
                }
                let origin = |o: Option<usize>| {
                    o.map_or(P3::ZERO, |o| {
                        let b = &bodies[o];
                        b.origin + b.moved
                    })
                };
                found
                    .into_iter()
                    .map(|c| {
                        let (ra, rb) = (c.point - origin(oa), c.point - origin(ob));
                        let n = c.normal;
                        let rel = point_velocity(&bodies, ob, rb) - point_velocity(&bodies, oa, ra);
                        let approach = rel.dot(n);
                        let target = if c.depth < 0 {
                            c.depth * rate
                        } else if approach < -REST_SPEED {
                            -mul(approach, bounce)
                        } else {
                            0
                        };
                        let t1 = shape3d::perpendicular(n);
                        let t2 = n.cross(t1).normalize();
                        let mass = |dir: P3| {
                            let k =
                                resistance(&bodies, oa, ra, dir) + resistance(&bodies, ob, rb, dir);
                            if k > 0 { div(ONE, k) } else { 0 }
                        };
                        Point {
                            ra,
                            rb,
                            normal: n,
                            tangents: [t1, t2],
                            target,
                            mass_n: mass(n),
                            mass_t: [mass(t1), mass(t2)],
                            pushed: 0,
                            gripped: [0; 2],
                        }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            pairs.push(Pair {
                a,
                b,
                body_a: oa,
                body_b: ob,
                normal: t.normal,
                friction: (ca.surface.friction + cb.surface.friction) / 2,
                target,
                pushed: 0,
                gripped: P3::ZERO,
                points,
            });
        }

        for j in &mut joints {
            j.begin(&mut bodies, rate);
        }
        for _ in 0..ITERATIONS {
            for p in &mut pairs {
                if !p.points.is_empty() {
                    solve_points(&mut bodies, p);
                    continue;
                }
                let (ia, ib) = (inv_mass_of(&bodies, p.body_a), inv_mass_of(&bodies, p.body_b));
                let total = ia + ib;
                if total == 0 {
                    continue;
                }
                let rel = velocity_of(&bodies, p.body_b) - velocity_of(&bodies, p.body_a);
                let vn = rel.dot(p.normal);
                let push = (p.pushed + div(p.target - vn, total)).max(0);
                let change = push - p.pushed;
                p.pushed = push;
                // Friction against sliding, up to the normal push times
                // the friction.
                // Accumulated over the passes, like the push, so it never
                // grips harder than the friction allows in all.
                let slide = rel - p.normal * vn;
                let mut gripped = p.gripped
                    + P3::new(div(slide.x, total), div(slide.y, total), div(slide.z, total));
                let limit = mul(p.pushed, p.friction);
                if gripped.length() > limit {
                    gripped = gripped.normalize() * limit;
                }
                let grip = gripped - p.gripped;
                p.gripped = gripped;
                let impulse = p.normal * change - grip;
                if let Some(a) = p.body_a {
                    bodies[a].velocity -= impulse * ia;
                }
                if let Some(b) = p.body_b {
                    bodies[b].velocity += impulse * ib;
                }
            }
            for j in &mut joints {
                j.solve(&mut bodies, rate);
            }
        }
        if pairs.iter().any(|p| !p.points.is_empty()) {
            for _ in 0..TURN_ITERATIONS {
                for p in pairs.iter_mut().filter(|p| !p.points.is_empty()) {
                    solve_points(&mut bodies, p);
                }
            }
        }
        if !joints.is_empty() {
            for _ in 0..joints3d::JOINT_ITERATIONS {
                for j in &mut joints {
                    j.solve(&mut bodies, rate);
                }
            }
            for j in &mut joints {
                j.end_substep();
            }
        }

        // Move.
        for (bi, b) in bodies.iter_mut().enumerate() {
            let d = b.velocity.div_int(rate);
            b.moved += d;
            for (c, o) in colliders.iter_mut().zip(&owner) {
                if *o == Some(bi) {
                    c.shape = c.shape.moved(d);
                }
            }
        }
        // Turn.
        for (bi, b) in bodies.iter_mut().enumerate() {
            if !b.turns || b.omega == P3::ZERO {
                continue;
            }
            b.omega = clamp_length(b.locked(b.omega), MAX_SPIN);
            b.q = b.q.turned(b.parent.unapply(b.omega), rate);
            b.basis = b.q.basis().then(b.parent);
            if b.kind == BodyType::Dynamic {
                b.update_inertia();
            }
            let at = b.origin + b.moved;
            for ((c, o), local) in colliders.iter_mut().zip(&owner).zip(&own) {
                if *o == Some(bi)
                    && let Some(local) = local
                {
                    c.shape = local.placed(at, b.basis);
                }
            }
        }

        // Push apart what still overlaps, by the bodies' share.
        for p in &pairs {
            let (ca, cb) = (&colliders[p.a], &colliders[p.b]);
            let Some(t) = ca.touch(cb, 0) else { continue };
            if t.depth <= SLOP {
                continue;
            }
            let (ia, ib) = (inv_mass_of(&bodies, p.body_a), inv_mass_of(&bodies, p.body_b));
            let total = ia + ib;
            if total == 0 {
                continue;
            }
            let fix = t.normal * mul(t.depth - SLOP, PUSH);
            for (o, share, sign) in [(p.body_a, ia, -1), (p.body_b, ib, 1)] {
                let Some(o) = o else { continue };
                let d = fix * div(share, total) * (sign * ONE);
                bodies[o].moved += d;
                for (c, ow) in colliders.iter_mut().zip(&owner) {
                    if *ow == Some(o) {
                        c.shape = c.shape.moved(d);
                    }
                }
            }
        }
    }

    for b in bodies.iter_mut().filter(|b| b.turns && b.kind == BodyType::Dynamic) {
        let resting = if b.round { !b.support.is_empty() } else { steady(&b.support) };
        let calm = resting && b.velocity.length() < SLEEP_SPEED && b.omega.length() < SLEEP_SPIN;
        b.still = if calm { b.still.saturating_add(1) } else { 0 };
        if b.still >= SLEEP_TICKS {
            // Asleep: what little moved it this tick is dropped.
            b.moved = P3::ZERO;
            b.velocity = P3::ZERO;
            b.omega = P3::ZERO;
            b.q = b.start_q;
        }
    }
    for b in &bodies {
        move_by(scene, b.id, b.moved);
        if let Some(rb) = scene.get_mut::<Rigidbody3D>(b.id) {
            rb.set_precise_velocity(b.velocity);
            rb.grounded = b.grounded;
            if b.turns {
                rb.set_precise_spin(b.omega);
                rb.spin.still = b.still;
            }
        }
        if b.turns {
            write_orientation(scene, b.id, b.q, b.q != b.start_q);
        }
    }
    let broke = joints3d::finish(scene, &joints);
    let mut touching = contacts(&colliders);
    if !unjoined.is_empty() {
        touching.retain(|c| c.trigger || unjoined.binary_search(&(c.a, c.b)).is_err());
    }
    (touching, broke)
}

/// Stores a turning body's exact orientation, and when it has turned
/// (`changed`), the degrees it comes to in its Transform3D.
fn write_orientation(scene: &mut Scene, id: ObjectId, q: Quat, changed: bool) {
    let rotation = scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.rotation);
    let Some(rb) = scene.get::<Rigidbody3D>(id) else { return };
    let known = rb.orientation(rotation).is_some();
    if !changed && known {
        return;
    }
    let degrees = if changed { q.to_degrees() } else { rotation };
    if changed {
        if scene.get::<Transform3D>(id).is_none() {
            scene.insert(id, Transform3D::default());
        }
        if let Some(t) = scene.get_mut::<Transform3D>(id) {
            t.rotation = degrees;
        }
    }
    if let Some(rb) = scene.get_mut::<Rigidbody3D>(id) {
        rb.spin.q = [q.w, q.x, q.y, q.z].map(|v| v as i32);
        rb.spin.rotation = degrees;
    }
}

/// Pushes a Dynamic body from outside a tick (a script, the ocean):
/// `impulse` (mass times units a second) through its origin, and
/// `angular` (about the world's axes) to spin it if it turns. Nothing
/// happens to other bodies.
pub(crate) fn kick(scene: &mut Scene, id: ObjectId, impulse: P3, angular: P3) {
    let Some(rb) = scene.get::<Rigidbody3D>(id).filter(|b| b.body_type == BodyType::Dynamic) else {
        return;
    };
    let mass = precise::from_fx(rb.mass);
    let mass = if mass > 0 { mass } else { ONE };
    let turns = rb.turns() && angular != P3::ZERO;
    let spin = turns.then(|| {
        let f = frame(scene, id);
        let unit =
            Shape3D::Box { centre: f.origin, axes: f.basis, half: P3::units(1, 1, 1).div_int(2) };
        let shape = gather(scene)
            .into_iter()
            .find(|c| c.id == id && c.field.is_none())
            .map_or(unit, |c| c.shape);
        let m = world_inverse_inertia(f.basis, inverse_inertia(&shape, f.basis, mass), rb.locks());
        times_rows(&m, angular)
    });
    let Some(rb) = scene.get_mut::<Rigidbody3D>(id) else { return };
    if impulse != P3::ZERO {
        let v = rb.precise_velocity() + impulse * div(ONE, mass);
        rb.set_precise_velocity(v);
    }
    if let Some(dw) = spin {
        let w = unlocked(rb.precise_spin() + dw, rb.locks());
        rb.set_precise_spin(w);
    }
}

/// `impulse` given to a Dynamic body at the world `point`: it speeds up,
/// and (if it turns) spins by how far off its origin the push is.
pub(crate) fn kick_at(scene: &mut Scene, id: ObjectId, impulse: P3, point: P3) {
    let origin = frame(scene, id).origin;
    kick(scene, id, impulse, (point - origin).cross(impulse));
}

/// Pushes a Dynamic body with `force` (mass times units a second squared)
/// for one tick, through its origin.
pub fn add_force(scene: &mut Scene, id: ObjectId, force: FxVec3) {
    kick(scene, id, P3::from_fx(force).div_int(TICK_HZ as i64), P3::ZERO);
}

/// Pushes a Dynamic body with `force` for one tick at the world `point`:
/// off its origin, it turns it too (if it turns).
pub fn add_force_at(scene: &mut Scene, id: ObjectId, force: FxVec3, point: FxVec3) {
    kick_at(scene, id, P3::from_fx(force).div_int(TICK_HZ as i64), P3::from_fx(point));
}

/// Twists a Dynamic body that turns with `torque` (about the world's x, y
/// and z, right-handed) for one tick: a heavier or bigger body spins up
/// slower, and a long one slower end over end than about its length.
pub fn add_torque(scene: &mut Scene, id: ObjectId, torque: FxVec3) {
    kick(scene, id, P3::ZERO, P3::from_fx(torque).div_int(TICK_HZ as i64));
}

/// Who touches whom: solid colliders within [`SKIN`] of each other, and
/// triggers overlapping anything. At least one of each pair has a moving
/// Rigidbody3D, so scenery never reports touching scenery.
fn contacts(colliders: &[Collider]) -> Vec<Contact> {
    let mut out = Vec::new();
    for (i, j) in broad_phase(colliders, SKIN) {
        let (a, b) = (&colliders[i], &colliders[j]);
        if a.id == b.id || !(a.moves || b.moves) || !a.meets(b) {
            continue;
        }
        let trigger = a.surface.trigger || b.surface.trigger;
        let Some(t) = a.touch(b, SKIN) else { continue };
        let touching = if trigger { t.depth > 0 } else { t.depth > -SKIN };
        if touching {
            let (lo, hi) = if a.id < b.id { (a.id, b.id) } else { (b.id, a.id) };
            out.push(Contact { a: lo, b: hi, trigger });
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Where a ray hit a 3D collider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RaycastHit3D {
    /// The object whose collider it hit.
    pub object: ObjectId,
    /// Where it hit, in the world.
    pub point: FxVec3,
    /// The way the surface faces there (length one).
    pub normal: FxVec3,
    /// How far along the ray.
    pub distance: Fx,
}

/// The first 3D collider on `layers` (one bit per layer) that a ray from
/// `origin` along `direction` meets within `max_distance`. Colliders the
/// ray starts inside don't count, nor do triggers unless
/// `include_triggers`. Ties go to the lowest object id.
pub fn raycast(
    scene: &Scene,
    origin: FxVec3,
    direction: FxVec3,
    max_distance: Fx,
    layers: u32,
    include_triggers: bool,
) -> Option<RaycastHit3D> {
    let dir = P3::from_fx(direction).normalize();
    if dir == P3::ZERO {
        return None;
    }
    let from = P3::from_fx(origin);
    let max = precise::from_fx(max_distance);
    if max <= 0 {
        return None;
    }
    gather(scene)
        .iter()
        .filter(|c| {
            (include_triggers || !c.surface.trigger) && layers & (1 << (c.surface.layer & 31)) != 0
        })
        .filter_map(|c| {
            let (t, normal) = match &c.field {
                Some(f) => f.raycast(from, dir, max)?,
                None => shape3d::raycast(&c.shape, from, dir, max)?,
            };
            Some((t, c.id, normal))
        })
        .min_by_key(|&(t, id, _)| (t, id))
        .map(|(t, object, normal)| RaycastHit3D {
            object,
            point: (from + dir * t).to_fx(),
            normal: normal.to_fx(),
            distance: precise::to_fx(t),
        })
}

/// What [`move_and_slide`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MoveResult3D {
    /// The velocity left after sliding: the part into whatever it hit is
    /// gone. Keep it for next tick (so a fall stops on landing).
    pub velocity: FxVec3,
    /// It stood on ground (a surface facing up within about 45 degrees).
    pub grounded: bool,
    /// It hit a wall.
    pub wall: bool,
    /// It hit something above it.
    pub ceiling: bool,
}

/// Moves an object by `velocity` (units a second) for one tick, stopping
/// against solid 3D colliders and sliding along them, as a character
/// controller does. Uses the object's own colliders (all of them; none
/// just moves it) and their layers and masks; triggers don't stop it.
/// Give the object a Kinematic [`Rigidbody3D`] (velocity left at zero)
/// so moves finer than an `Fx` a tick add up exactly.
pub fn move_and_slide(scene: &mut Scene, id: ObjectId, velocity: FxVec3) -> MoveResult3D {
    let all = gather(scene);
    let (mine, others): (Vec<Collider>, Vec<Collider>) = all.into_iter().partition(|c| c.id == id);
    let mine: Vec<Collider> =
        mine.into_iter().filter(|c| !c.surface.trigger && c.field.is_none()).collect();
    let others: Vec<Collider> = others
        .into_iter()
        .filter(|o| !o.surface.trigger && mine.iter().any(|m| m.meets(o)))
        .collect();
    let hz = TICK_HZ as i64;
    let mut v = P3::from_fx(velocity);
    let thin = mine.iter().map(Collider::thickness).min().unwrap_or(ONE).max(ONE / 64);
    let travel = v.length() / hz;
    let room = (thin / 2).max(ONE / 64);
    let substeps = ((travel + room - 1) / room).clamp(1, 16);
    let mut out = MoveResult3D::default();
    let mut shapes: Vec<Shape3D> = mine.iter().map(|c| c.shape).collect();
    let mut moved = P3::ZERO;
    for _ in 0..substeps {
        let d = v.div_int(hz * substeps);
        moved += d;
        for s in &mut shapes {
            *s = s.moved(d);
        }
        for _ in 0..4 {
            let mut deepest: Option<shape3d::Touch> = None;
            for (s, m) in shapes.iter().zip(&mine) {
                for o in &others {
                    if let Some(t) = m.touch_as(s, o, 0)
                        && t.depth > 0
                        && deepest.is_none_or(|b| t.depth > b.depth)
                    {
                        deepest = Some(t);
                    }
                }
            }
            let Some(t) = deepest else { break };
            // Out of the obstacle: against the normal from us to it.
            let out_way = -t.normal;
            let fix = out_way * t.depth;
            moved += fix;
            for s in &mut shapes {
                *s = s.moved(fix);
            }
            if out_way.y >= GROUND {
                out.grounded = true;
            } else if out_way.y <= -GROUND {
                out.ceiling = true;
            } else {
                out.wall = true;
            }
            let into = v.dot(out_way);
            if into < 0 {
                v -= out_way * into;
            }
        }
    }
    move_by(scene, id, moved);
    out.velocity = v.to_fx();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor(scene: &mut Scene) -> ObjectId {
        let id = scene.spawn("Floor");
        scene.insert(id, Transform3D::at(FxVec3::from_units(0, -1, 0)));
        scene.insert(
            id,
            BoxCollider3D { size: FxVec3::from_units(20, 2, 20), ..Default::default() },
        );
        id
    }

    fn ball(scene: &mut Scene, at: FxVec3) -> ObjectId {
        let id = scene.spawn("Ball");
        scene.insert(id, Transform3D::at(at));
        scene.insert(id, SphereCollider3D::default());
        scene.insert(id, Rigidbody3D::default());
        id
    }

    fn crate_at(scene: &mut Scene, at: FxVec3) -> ObjectId {
        let id = scene.spawn("Crate");
        scene.insert(id, Transform3D::at(at));
        scene.insert(id, BoxCollider3D::default());
        scene.insert(id, Rigidbody3D::default());
        id
    }

    fn run(scene: &mut Scene, ticks: u32) -> Vec<Contact> {
        let mut last = Vec::new();
        for _ in 0..ticks {
            last = step(scene);
        }
        last
    }

    fn y(scene: &Scene, id: ObjectId) -> f32 {
        scene.get::<Transform3D>(id).unwrap().position.y.to_f32()
    }

    #[test]
    fn a_ball_falls_like_gravity_says() {
        let mut scene = Scene::new();
        let b = ball(&mut scene, FxVec3::from_units(0, 100, 0));
        run(&mut scene, 120);
        // One second: v = 9.81, fallen about 4.9 (Euler steps fall a touch
        // further).
        let v = scene.get::<Rigidbody3D>(b).unwrap().velocity.y.to_f32();
        assert!((v + 9.81).abs() < 0.01, "{v}");
        let fell = 100.0 - y(&scene, b);
        assert!((fell - 4.95).abs() < 0.05, "{fell}");
    }

    #[test]
    fn slow_bodies_still_move() {
        let mut scene = Scene::new();
        let b = ball(&mut scene, FxVec3::ZERO);
        let rb = scene.get_mut::<Rigidbody3D>(b).unwrap();
        rb.gravity_scale = Fx::ZERO;
        // 0.1 units a second: under one Fx a tick.
        rb.velocity = FxVec3::new(Fx::from_raw(26), Fx::ZERO, Fx::ZERO);
        run(&mut scene, 1200);
        let x = scene.get::<Transform3D>(b).unwrap().position.x.to_f32();
        assert!((x - 1.0156).abs() < 0.01, "{x}");
    }

    #[test]
    fn balls_and_crates_land_and_rest() {
        let mut scene = Scene::new();
        let f = floor(&mut scene);
        let b = ball(&mut scene, FxVec3::from_units(0, 5, 0));
        let c = crate_at(&mut scene, FxVec3::from_units(3, 8, 0));
        let contacts = run(&mut scene, 480);
        assert!((y(&scene, b) - 0.5).abs() < 0.02, "{}", y(&scene, b));
        assert!((y(&scene, c) - 0.5).abs() < 0.02, "{}", y(&scene, c));
        for id in [b, c] {
            let rb = scene.get::<Rigidbody3D>(id).unwrap();
            assert!(rb.grounded, "resting on the floor");
            assert!(rb.velocity.y.abs() < Fx::from_raw(8), "{:?}", rb.velocity);
        }
        assert!(contacts.contains(&Contact { a: f, b, trigger: false }));
        assert!(contacts.contains(&Contact { a: f, b: c, trigger: false }));
    }

    #[test]
    fn crates_stack() {
        let mut scene = Scene::new();
        floor(&mut scene);
        let low = crate_at(&mut scene, FxVec3::from_units(0, 1, 0));
        let high = crate_at(&mut scene, FxVec3::new(Fx::from_raw(40), Fx::from_px(3), Fx::ZERO));
        run(&mut scene, 600);
        assert!((y(&scene, low) - 0.5).abs() < 0.03, "{}", y(&scene, low));
        assert!((y(&scene, high) - 1.5).abs() < 0.05, "{}", y(&scene, high));
    }

    #[test]
    fn bouncy_balls_bounce_then_settle() {
        let mut scene = Scene::new();
        floor(&mut scene);
        let b = ball(&mut scene, FxVec3::from_units(0, 4, 0));
        scene.get_mut::<SphereCollider3D>(b).unwrap().bounciness = 80;
        let mut rose = false;
        for _ in 0..1200 {
            let before = y(&scene, b);
            step(&mut scene);
            rose |= y(&scene, b) > before + 0.001;
        }
        assert!(rose, "it bounced");
        assert!((y(&scene, b) - 0.5).abs() < 0.02, "and came to rest: {}", y(&scene, b));
    }

    #[test]
    fn friction_stops_a_sliding_crate() {
        let mut scene = Scene::new();
        floor(&mut scene);
        let c = crate_at(&mut scene, FxVec3::new(Fx::ZERO, Fx::from_subpx(0, 128), Fx::ZERO));
        scene.get_mut::<Rigidbody3D>(c).unwrap().velocity = FxVec3::from_units(4, 0, 0);
        run(&mut scene, 240);
        let rb = scene.get::<Rigidbody3D>(c).unwrap();
        assert_eq!(rb.velocity.x, Fx::ZERO);
        // v^2 / (2 mu g) = 16 / (2 * 0.6 * 9.81), about 1.36.
        let x = scene.get::<Transform3D>(c).unwrap().position.x.to_f32();
        assert!((x - 1.36).abs() < 0.1, "{x}");
    }

    #[test]
    fn fast_bodies_dont_pass_through_thin_walls() {
        let mut scene = Scene::new();
        let wall = scene.spawn("Wall");
        scene.insert(wall, Transform3D::at(FxVec3::from_units(5, 0, 0)));
        let thin = FxVec3::new(Fx::from_raw(26), Fx::from_px(10), Fx::from_px(10));
        scene.insert(wall, BoxCollider3D { size: thin, ..Default::default() });
        let b = ball(&mut scene, FxVec3::ZERO);
        let rb = scene.get_mut::<Rigidbody3D>(b).unwrap();
        rb.gravity_scale = Fx::ZERO;
        rb.velocity = FxVec3::from_units(60, 0, 0);
        run(&mut scene, 60);
        let x = scene.get::<Transform3D>(b).unwrap().position.x.to_f32();
        assert!(x < 4.5, "stopped at the wall, at {x}");
    }

    #[test]
    fn kinematic_bodies_push_dynamic_ones() {
        let mut scene = Scene::new();
        let pusher = scene.spawn("Pusher");
        scene.insert(pusher, Transform3D::at(FxVec3::from_units(-2, 0, 0)));
        scene.insert(pusher, BoxCollider3D::default());
        let rb = Rigidbody3D {
            velocity: FxVec3::from_units(2, 0, 0),
            ..Rigidbody3D::of(BodyType::Kinematic)
        };
        scene.insert(pusher, rb);
        let b = ball(&mut scene, FxVec3::ZERO);
        scene.get_mut::<Rigidbody3D>(b).unwrap().gravity_scale = Fx::ZERO;
        run(&mut scene, 240);
        let px = scene.get::<Transform3D>(pusher).unwrap().position.x.to_f32();
        let bx = scene.get::<Transform3D>(b).unwrap().position.x.to_f32();
        assert!((px - 2.0).abs() < 0.01, "{px}");
        assert!(bx >= px + 0.95, "pushed ahead: {bx} vs {px}");
    }

    #[test]
    fn triggers_report_but_dont_block() {
        let mut scene = Scene::new();
        let zone = scene.spawn("Zone");
        scene.insert(zone, Transform3D::at(FxVec3::from_units(0, 3, 0)));
        scene.insert(zone, BoxCollider3D { is_trigger: true, ..Default::default() });
        let b = ball(&mut scene, FxVec3::from_units(0, 5, 0));
        let mut seen = false;
        for _ in 0..180 {
            seen |= step(&mut scene).contains(&Contact { a: zone, b, trigger: true });
        }
        assert!(seen);
        assert!(y(&scene, b) < 0.0, "fell through");
    }

    #[test]
    fn layers_that_dont_meet_pass_through() {
        let mut scene = Scene::new();
        let f = floor(&mut scene);
        scene.get_mut::<BoxCollider3D>(f).unwrap().layer = 3;
        let b = ball(&mut scene, FxVec3::from_units(0, 2, 0));
        scene.get_mut::<SphereCollider3D>(b).unwrap().mask = !(1 << 3);
        run(&mut scene, 120);
        assert!(y(&scene, b) < -1.0);
    }

    #[test]
    fn turned_boxes_are_slopes() {
        let mut scene = Scene::new();
        let ramp = scene.spawn("Ramp");
        let t = Transform3D { rotation: FxVec3::from_units(0, 0, 30), ..Default::default() };
        scene.insert(ramp, t);
        scene.insert(
            ramp,
            BoxCollider3D { size: FxVec3::from_units(20, 1, 4), ..Default::default() },
        );
        let b = ball(&mut scene, FxVec3::from_units(0, 3, 0));
        scene.get_mut::<SphereCollider3D>(b).unwrap().friction = 0;
        scene.get_mut::<BoxCollider3D>(ramp).unwrap().friction = 0;
        run(&mut scene, 120);
        // Down a ramp rising to the right: it slides left.
        let p = scene.get::<Transform3D>(b).unwrap().position;
        assert!(p.x.to_f32() < -0.5, "{p:?}");
    }

    #[test]
    fn raycasts_find_the_nearest_collider() {
        let mut scene = Scene::new();
        let f = floor(&mut scene);
        let b = ball(&mut scene, FxVec3::from_units(0, 3, 0));
        let down = FxVec3::from_units(0, -1, 0);
        let hit =
            raycast(&scene, FxVec3::from_units(0, 10, 0), down, Fx::from_px(20), u32::MAX, false)
                .unwrap();
        assert_eq!(hit.object, b);
        assert_eq!(hit.normal, FxVec3::UP);
        assert!((hit.distance.to_f32() - 6.5).abs() < 0.01);
        // From inside the ball, it isn't hit: the floor is.
        let hit =
            raycast(&scene, FxVec3::from_units(0, 3, 0), down, Fx::from_px(20), u32::MAX, false)
                .unwrap();
        assert_eq!(hit.object, f);
        assert_eq!(hit.point, FxVec3::ZERO);
        assert!(
            raycast(&scene, FxVec3::from_units(0, 10, 0), down, Fx::from_px(2), u32::MAX, false)
                .is_none()
        );
        assert!(
            raycast(&scene, FxVec3::from_units(0, 10, 0), down, Fx::from_px(20), 0, false)
                .is_none()
        );
    }

    #[test]
    fn move_and_slide_walks_along_walls_and_stands() {
        let mut scene = Scene::new();
        floor(&mut scene);
        let wall = scene.spawn("Wall");
        scene.insert(wall, Transform3D::at(FxVec3::from_units(2, 1, 0)));
        scene.insert(
            wall,
            BoxCollider3D { size: FxVec3::from_units(1, 2, 40), ..Default::default() },
        );
        let me = scene.spawn("Player");
        scene.insert(me, Transform3D::at(FxVec3::from_units(0, 1, 0)));
        scene.insert(me, CapsuleCollider3D::default());
        // A kinematic body keeps what's finer than an Fx for next tick.
        scene.insert(me, Rigidbody3D::of(BodyType::Kinematic));
        let mut v = FxVec3::ZERO;
        let mut last = MoveResult3D::default();
        for _ in 0..240 {
            // Walk diagonally into the wall, with gravity.
            v = FxVec3::new(Fx::from_px(3), v.y - Fx::from_raw(21), Fx::from_px(3));
            last = move_and_slide(&mut scene, me, v);
            v = last.velocity;
        }
        let p = scene.get::<Transform3D>(me).unwrap().position;
        assert!(last.grounded && last.wall, "{last:?}");
        assert!((p.y.to_f32() - 1.0).abs() < 0.02, "standing on the floor: {p:?}");
        assert!((p.x.to_f32() - 1.0).abs() < 0.02, "against the wall: {p:?}");
        // Two seconds at 3 a second along it.
        assert!((p.z.to_f32() - 6.0).abs() < 0.05, "slid along it: {p:?}");
    }

    #[test]
    fn the_same_scene_always_ends_the_same() {
        let build = || {
            let mut scene = Scene::new();
            floor(&mut scene);
            for i in 0..6 {
                let at = FxVec3::new(
                    Fx::from_raw(i * 37 - 90),
                    Fx::from_px(2 + i * 2),
                    Fx::from_raw(i * 11),
                );
                let id = if i % 2 == 0 { ball(&mut scene, at) } else { crate_at(&mut scene, at) };
                scene.get_mut::<Rigidbody3D>(id).unwrap().velocity =
                    FxVec3::new(Fx::from_raw(i * 50), Fx::ZERO, Fx::ZERO);
            }
            run(&mut scene, 400);
            scene
        };
        assert!(build() == build());
    }
}

#[cfg(test)]
#[path = "physics3d_rotation_tests.rs"]
mod rotation_tests;
