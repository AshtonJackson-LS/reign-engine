//! Characters that walk, like Unity's CharacterController: a
//! [`CharacterController3D`] is an upright capsule moved by a script
//! (`ctx.move_character3d`, `ctx.simple_move3d`) rather than by forces,
//! and a [`PlayerController3D`] is a ready-made third- or first-person
//! walker driven by the project's input actions, with a camera that
//! follows.
//!
//! It's simulation, so it's integer maths throughout ([`P`] precision, with
//! what's finer than an `Fx` position kept in the controller for next
//! tick) and replays exactly. A move:
//!
//! - is cut into pieces no longer than half the capsule's radius, each
//!   pushed out of whatever it overlaps (scenery, terrain, bodies, other
//!   controllers; not triggers): straight up off ground no steeper than
//!   `slope_limit` (so it never slides down a slope it can stand on),
//!   sideways off walls and steeper slopes (so it can't climb them, and
//!   gravity slides it down them), and down off ceilings;
//! - when the controller was on the ground, also tries going up by
//!   `step_offset`, across and back down, and keeps that instead if it got
//!   further and landed on walkable ground: stairs and kerbs;
//! - when it was on the ground and isn't moving up, snaps down onto ground
//!   within `step_offset` below, so it walks down slopes and steps without
//!   hopping;
//! - shoves Dynamic [`Rigidbody3D`]s it walks into, by `push_power`.
//!
//! After physics, a controller standing on something that moved (a
//! Kinematic platform, a floating boat, an object a script moved) moves by
//! as much. Other bodies meet the controller as a solid capsule that
//! doesn't give way, and it reports contacts and triggers like any
//! collider.

use reign::core::{Fx, FxVec3, TICK_HZ};
use reign::physics::precise::{self, Basis, ONE, P, P3, div, mul};
use reign::physics::shape3d::{self, Shape3D};
use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};

use super::{Collider, GRAVITY, Rigidbody3D, ancestors, frame, gather, split, surface, times};
use crate::physics::BodyType;
use crate::scene3d::Transform3D;
use crate::{Ctx, CtxExt, Message};

const HZ: i64 = TICK_HZ as i64;
/// A surface facing down at least this much is a ceiling.
const CEILING: P = ONE * 7 / 10;
/// The fastest a [`PlayerController3D`] falls, units a second.
const MAX_FALL: P = 50 * ONE;
/// How far the camera keeps in front of a wall.
const CAMERA_MARGIN: P = ONE / 5;
/// The name of the message a controller gets for each thing it bumps.
pub const CONTROLLER_COLLIDER_HIT: &str = "ControllerColliderHit";

/// An upright capsule that walks: moved by `ctx.move_character3d` (a
/// distance, like Unity's `CharacterController.Move`) or
/// `ctx.simple_move3d` (a speed, with gravity), it slides along walls,
/// climbs steps up to `step_offset` and slopes up to `slope_limit`, and
/// rides on what it stands on. Needs no collider: it is one, a capsule
/// that stays upright whatever the object's rotation and scale. Don't
/// give it a Rigidbody3D too.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct CharacterController3D {
    /// From the bottom of the capsule to the top.
    #[reflect(range(0, 100))]
    pub height: Fx,
    #[reflect(range(0, 50))]
    pub radius: Fx,
    /// Where the capsule's middle is, from the object's position (world
    /// axes). (0, 1, 0) with a height of 2 puts the object's position at
    /// its feet.
    pub center: FxVec3,
    /// The tallest step it walks up onto.
    #[reflect(range(0, 10))]
    pub step_offset: Fx,
    /// The steepest slope it walks up, in degrees. It slides down steeper
    /// ones.
    #[reflect(range(0, 85))]
    pub slope_limit: Fx,
    /// How near the ground counts as standing on it.
    #[reflect(range(0, 1))]
    pub skin_width: Fx,
    /// Multiplies gravity for `ctx.simple_move3d` and a
    /// [`PlayerController3D`].
    pub gravity_scale: Fx,
    /// How hard it shoves Dynamic bodies it walks into: 1 pushes a body of
    /// mass 1 at its own walking speed, heavier ones slower; 0 doesn't.
    #[reflect(range(0, 10))]
    pub push_power: Fx,
    /// Which layer (0-31) its capsule is on.
    #[reflect(range(0, 31), layer)]
    pub layer: u8,
    /// The layers it collides with, one bit each.
    #[reflect(layer_mask)]
    pub mask: u32,
    /// It stood on walkable ground after its last move.
    #[reflect(read_only)]
    pub grounded: bool,
    /// How fast its last move took it, units a second.
    #[reflect(read_only)]
    pub velocity: FxVec3,
    /// What its last move touched: [`Self::SIDES`], [`Self::ABOVE`] and
    /// [`Self::BELOW`], added together (as Unity's CollisionFlags).
    #[reflect(read_only)]
    pub collision_flags: u8,
    #[serde(skip_serializing_if = "ControllerState::is_unset")]
    #[reflect(skip)]
    pub state: ControllerState,
}

/// A controller's state between ticks, which only it changes (public so
/// `..Default::default()` works).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct ControllerState {
    /// What the last move left off its `Fx` position, in 1/65536ths.
    carry: [i16; 3],
    /// `simple_move3d`'s falling speed, 1/65536ths of a unit a second.
    fall: i64,
    /// What it stands on (index, generation), and where that was.
    ground: Option<[u32; 2]>,
    ground_at: [i64; 3],
}

impl ControllerState {
    fn is_unset(&self) -> bool {
        *self == ControllerState::default()
    }
}

impl Default for CharacterController3D {
    fn default() -> Self {
        CharacterController3D {
            height: Fx::from_px(2),
            radius: Fx::from_subpx(0, 128),
            center: FxVec3::ZERO,
            step_offset: Fx::from_raw(77),
            slope_limit: Fx::from_px(45),
            skin_width: Fx::from_raw(20),
            gravity_scale: Fx::ONE,
            push_power: Fx::ONE,
            layer: 0,
            mask: u32::MAX,
            grounded: false,
            velocity: FxVec3::ZERO,
            collision_flags: 0,
            state: ControllerState::default(),
        }
    }
}

impl CharacterController3D {
    /// Its last move hit something at its sides (a wall, a steep slope).
    pub const SIDES: u8 = 1;
    /// Its last move hit something above it.
    pub const ABOVE: u8 = 2;
    /// Its last move ended on walkable ground.
    pub const BELOW: u8 = 4;

    fn radius_p(&self) -> P {
        precise::from_fx(self.radius).max(ONE / 64)
    }

    /// Its capsule with the object at `origin`.
    fn shape(&self, origin: P3) -> Shape3D {
        let r = self.radius_p();
        let half = (precise::from_fx(self.height) / 2 - r).max(0);
        let c = origin + P3::from_fx(self.center);
        Shape3D::Round { a: c - P3::new(0, half, 0), b: c + P3::new(0, half, 0), radius: r }
    }

    /// Up from the capsule's middle to its eyes: half a radius below the
    /// top.
    fn eye(&self) -> P3 {
        let r = self.radius_p();
        P3::from_fx(self.center) + P3::new(0, (precise::from_fx(self.height) / 2 - r / 2).max(0), 0)
    }

    fn cos_limit(&self) -> P {
        precise::from_fx(self.slope_limit.clamp(Fx::ZERO, Fx::from_px(85)).cos_deg()).max(ONE / 16)
    }
}

/// An object's position in the world, with its controller's carry.
fn origin(scene: &Scene, id: ObjectId) -> P3 {
    let own = scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.position);
    let c = scene.get::<CharacterController3D>(id).map_or([0; 3], |c| c.state.carry);
    let mut o = P3::from_fx(own) + P3::new(c[0] as P, c[1] as P, c[2] as P);
    for t in ancestors(scene, id) {
        o = Basis::from_degrees(t.rotation).apply(times(o, P3::from_fx(t.scale)))
            + P3::from_fx(t.position);
    }
    o
}

/// A world move as its object's own (its parents' turns and scales
/// undone).
fn local(scene: &Scene, id: ObjectId, delta: P3) -> P3 {
    let mut d = delta;
    for t in ancestors(scene, id).into_iter().rev() {
        d = Basis::from_degrees(t.rotation).unapply(d);
        let s = P3::from_fx(t.scale);
        let undo = |v: P, s: P| if s == 0 { v } else { div(v, s) };
        d = P3::new(undo(d.x, s.x), undo(d.y, s.y), undo(d.z, s.z));
    }
    d
}

/// Moves a controller's object by `delta` in the world, keeping what's
/// finer than an `Fx` in the controller.
fn place(scene: &mut Scene, id: ObjectId, delta: P3) {
    if delta == P3::ZERO {
        return;
    }
    let d = local(scene, id, delta);
    let own = scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.position);
    let c = scene.get::<CharacterController3D>(id).map_or([0; 3], |c| c.state.carry);
    let to = P3::from_fx(own) + P3::new(c[0] as P, c[1] as P, c[2] as P) + d;
    let (fx, rest) = split(to);
    if scene.get::<Transform3D>(id).is_none() {
        scene.insert(id, Transform3D::default());
    }
    if let Some(t) = scene.get_mut::<Transform3D>(id)
        && t.position != fx
    {
        t.position = fx;
    }
    if let Some(c) = scene.get_mut::<CharacterController3D>(id)
        && c.state.carry != rest
    {
        c.state.carry = rest;
    }
}

/// Sets an object's world position (its parents undone).
fn set_world(scene: &mut Scene, id: ObjectId, at: P3) {
    let now = P3::from_fx(crate::script3d::world_position(scene, id));
    let d = local(scene, id, at - now);
    let own = scene.get::<Transform3D>(id).map_or(FxVec3::ZERO, |t| t.position);
    crate::script3d::set_position(scene, id, (P3::from_fx(own) + d).to_fx());
}

/// A controller's capsule as a collider, for [`gather`].
pub(super) fn collider(scene: &Scene, id: ObjectId, c: &CharacterController3D) -> Collider {
    Collider {
        id,
        shape: c.shape(origin(scene, id)),
        field: None,
        surface: surface(false, c.layer, c.mask, 0, 0),
        moves: true,
    }
}

/// What one slide did.
#[derive(Clone, Debug, Default)]
struct Slide {
    moved: P3,
    flags: u8,
    /// It touched walkable ground.
    landed: bool,
    /// What it touched (first time each), and which way it was pushed off.
    hits: Vec<(ObjectId, P3)>,
}

impl Slide {
    fn then(&mut self, o: Slide) {
        self.moved += o.moved;
        self.flags |= o.flags;
        self.landed = o.landed;
        for h in o.hits {
            if !self.hits.iter().any(|(id, _)| *id == h.0) {
                self.hits.push(h);
            }
        }
    }
}

/// The capsule, and what it can bump into during one move.
struct Mover {
    me: Collider,
    others: Vec<Collider>,
    cos_limit: P,
    room: P,
    /// How high above its feet an edge can be and still be stood on.
    step: P,
}

impl Mover {
    /// What might be met moving `shape` within `reach` of `motion`.
    fn new(scene: &Scene, id: ObjectId, c: &CharacterController3D, motion: P3, reach: P) -> Self {
        let me = collider(scene, id, c);
        let bounds = me.shape.aabb().swept(motion).grown(reach + ONE / 8);
        let others = gather(scene)
            .into_iter()
            .filter(|o| o.id != id && !o.surface.trigger && me.meets(o))
            .filter(|o| o.shape.aabb().overlaps(&bounds))
            .collect();
        let step = precise::from_fx(c.step_offset).max(0) + precise::from_fx(c.skin_width).max(0);
        let room = (c.radius_p() / 2).max(ONE / 64);
        Mover { me, others, cos_limit: c.cos_limit(), room, step }
    }

    fn without(mut self, id: ObjectId) -> Self {
        self.others.retain(|o| o.id != id);
        self
    }

    /// The deepest overlap: with whom, the way out, how deep, and whether
    /// it's ground it can stand on (for `ground_only`, the deepest of
    /// those). Ties go to the lowest object id.
    fn deepest(&self, shape: &Shape3D, ground_only: bool) -> Option<(ObjectId, P3, P, bool)> {
        let mut best: Option<(ObjectId, P3, P, bool)> = None;
        for o in &self.others {
            let Some(t) = self.me.touch_as(shape, o, 0) else { continue };
            let out = -t.normal;
            if t.depth <= 0 || best.is_some_and(|b| t.depth <= b.2) {
                continue;
            }
            let ground = out.y >= self.cos_limit || self.ledge(o, shape, out, t.depth);
            if ground || !ground_only {
                best = Some((o.id, out, t.depth, ground));
            }
        }
        best
    }

    /// Whether a contact `out` of `o` low on the capsule is the edge of
    /// ground (a step's or a kerb's top, which the round bottom meets at
    /// a slant) no higher than a step: what's straight under the point
    /// faces up within the slope limit.
    fn ledge(&self, o: &Collider, shape: &Shape3D, out: P3, depth: P) -> bool {
        let Shape3D::Round { a, radius, .. } = *shape else { return false };
        if out.y <= 0 {
            return false;
        }
        let point = a - out * (radius - depth);
        if point.y - (a.y - radius) > self.step {
            return false;
        }
        let flat = P3::new(out.x, 0, out.z).normalize();
        let from = point - flat.div_int(32) + P3::new(0, ONE / 16, 0);
        let down = P3::new(0, -ONE, 0);
        let hit = match &o.field {
            Some(f) => f.raycast(from, down, ONE / 8),
            None => shape3d::raycast(&o.shape, from, down, ONE / 8),
        };
        hit.is_some_and(|(_, normal)| normal.y >= self.cos_limit)
    }

    /// Moves `shape` by `motion`, pushed out of what it meets.
    fn slide(&self, shape: &mut Shape3D, motion: P3) -> Slide {
        let mut out = Slide::default();
        let steps = ((motion.length() + self.room - 1) / self.room).clamp(1, 64);
        let mut left = motion;
        for i in 0..steps {
            let d = left.div_int(steps - i);
            left -= d;
            *shape = shape.moved(d);
            out.moved += d;
            for _ in 0..6 {
                let Some((id, n, depth, ground)) = self.deepest(shape, false) else { break };
                let push = if ground {
                    // Ground: straight up, so it never slides down.
                    out.flags |= CharacterController3D::BELOW;
                    out.landed = true;
                    left.y = left.y.max(0);
                    P3::new(0, div(depth, n.y.max(ONE / 8)), 0)
                } else if n.y <= -CEILING {
                    out.flags |= CharacterController3D::ABOVE;
                    left.y = left.y.min(0);
                    n * depth
                } else {
                    // A wall or a slope too steep: sideways, so it can't
                    // climb it.
                    out.flags |= CharacterController3D::SIDES;
                    let flat = P3::new(n.x, 0, n.z);
                    let across = flat.length();
                    if across < ONE / 4 {
                        n * depth
                    } else {
                        let h = flat.normalize();
                        let into = mul(left.x, h.x) + mul(left.z, h.z);
                        if into < 0 {
                            left -= h * into;
                        }
                        h * div(depth, across)
                    }
                };
                *shape = shape.moved(push);
                out.moved += push;
                if !out.hits.iter().any(|(h, _)| *h == id) {
                    out.hits.push((id, n));
                }
            }
        }
        out
    }
}

/// What [`move_precise`] did.
#[derive(Clone, Debug, Default)]
pub(crate) struct Outcome {
    pub flags: u8,
    pub grounded: bool,
    pub hits: Vec<(ObjectId, P3)>,
}

/// How far `m` goes along the flat direction `along`.
fn progress(m: P3, along: P3) -> P {
    mul(m.x, along.x) + mul(m.z, along.z)
}

/// Moves a controller by `motion` (a world distance for this tick): steps,
/// slides, snaps to the ground and shoves Dynamic bodies, as the module
/// says. Nothing happens to an object without a [`CharacterController3D`].
pub(crate) fn move_precise(scene: &mut Scene, id: ObjectId, motion: P3) -> Outcome {
    let Some(c) = scene.get::<CharacterController3D>(id).cloned() else {
        return Outcome::default();
    };
    let skin = precise::from_fx(c.skin_width).max(ONE / 256);
    let step = precise::from_fx(c.step_offset).max(0);
    let mover = Mover::new(scene, id, &c, motion, step + skin);
    let start = mover.me.shape;
    let flat = P3::new(motion.x, 0, motion.z);

    let mut shape = start;
    let mut result = mover.slide(&mut shape, motion);
    if c.grounded && step > 0 && flat != P3::ZERO && motion.y <= 0 {
        // Up, across and down again: onto a step the plain move bumped.
        let mut s = start;
        let mut stepped = mover.slide(&mut s, P3::new(0, step + skin, 0));
        let lifted = stepped.moved.y;
        stepped.then(mover.slide(&mut s, flat));
        let down = mover.slide(&mut s, P3::new(0, motion.y - lifted, 0));
        let landed = down.landed;
        stepped.then(down);
        let along = flat.normalize();
        if landed && progress(stepped.moved, along) > progress(result.moved, along) + ONE / 256 {
            result = stepped;
            shape = s;
        }
    }
    let near = motion.y <= 0 && mover.deepest(&shape.moved(P3::new(0, -skin, 0)), true).is_some();
    if motion.y <= 0 && !result.landed && (c.grounded || near) {
        // Walking down a slope or a step, or landing within the skin:
        // down onto the ground.
        let reach = if c.grounded { step + skin } else { skin };
        let mut s = shape;
        let snap = mover.slide(&mut s, P3::new(0, -reach, 0));
        if snap.landed {
            result.then(snap);
            shape = s;
        }
    }
    let probe =
        if motion.y <= 0 { mover.deepest(&shape.moved(P3::new(0, -skin, 0)), true) } else { None };
    let grounded = probe.is_some() || result.landed && motion.y <= 0;
    let ground = probe.map(|p| p.0).or_else(|| {
        let below = result.hits.iter().rev().find(|(_, n)| n.y >= mover.cos_limit);
        grounded.then_some(below.map(|h| h.0)).flatten()
    });
    let mut flags = result.flags;
    if grounded {
        flags |= CharacterController3D::BELOW;
    } else {
        flags &= !CharacterController3D::BELOW;
    }

    place(scene, id, result.moved);
    let ground_at = ground.map_or(P3::ZERO, |g| frame(scene, g).origin);
    if let Some(cc) = scene.get_mut::<CharacterController3D>(id) {
        cc.grounded = grounded;
        cc.collision_flags = flags;
        cc.velocity = (result.moved * (HZ * ONE)).to_fx();
        cc.state.ground = ground.map(|g| [g.index, g.generation]);
        cc.state.ground_at = [ground_at.x, ground_at.y, ground_at.z];
    }
    push_bodies(scene, &c, motion, &result.hits, mover.cos_limit);
    Outcome { flags, grounded, hits: result.hits }
}

/// Shoves the Dynamic bodies a move walked into, along the way it walked.
fn push_bodies(
    scene: &mut Scene,
    c: &CharacterController3D,
    motion: P3,
    hits: &[(ObjectId, P3)],
    cos_limit: P,
) {
    let power = precise::from_fx(c.push_power);
    if power <= 0 {
        return;
    }
    for &(other, n) in hits {
        if n.y >= cos_limit || n.y <= -CEILING {
            continue;
        }
        let Some(rb) = scene.get::<Rigidbody3D>(other) else { continue };
        if rb.body_type != BodyType::Dynamic {
            continue;
        }
        let dir = P3::new(-n.x, 0, -n.z).normalize();
        let speed = progress(motion, dir) * HZ;
        if speed <= 0 || dir == P3::ZERO {
            continue;
        }
        let mass = precise::from_fx(rb.mass).max(ONE);
        let target = mul(speed, div(power, mass)).min(speed);
        let mut v = rb.precise_velocity();
        let now = progress(v, dir);
        if now < target {
            v += dir * (target - now);
            if let Some(rb) = scene.get_mut::<Rigidbody3D>(other) {
                rb.set_precise_velocity(v);
            }
        }
    }
}

/// [`move_precise`] from a script: also tells the controller's object
/// about each thing it hit ("ControllerColliderHit").
pub(crate) fn move_character(ctx: &mut Ctx, id: ObjectId, motion: P3) -> Outcome {
    let out = move_precise(&mut ctx.game.scene, id, motion);
    for &(other, _) in &out.hits {
        ctx.send(id, Message::with(CONTROLLER_COLLIDER_HIT, encode(other)));
    }
    out
}

/// An object id as a message's number.
pub(crate) fn encode(id: ObjectId) -> i64 {
    (i64::from(id.generation) << 32) | i64::from(id.index)
}

/// Undoes [`encode`].
pub(crate) fn decode(value: i64) -> ObjectId {
    ObjectId::new(value as u32, (value >> 32) as u32)
}

/// Unity's `SimpleMove`: walks at `velocity` (units a second; its y is
/// ignored) and falls with gravity. Returns whether it's on the ground.
pub(crate) fn simple_move(ctx: &mut Ctx, id: ObjectId, velocity: FxVec3) -> bool {
    let Some(c) = ctx.game.scene.get::<CharacterController3D>(id).cloned() else { return false };
    let g = mul(GRAVITY, precise::from_fx(c.gravity_scale));
    let mut fall = c.state.fall;
    if c.grounded && fall < 0 {
        fall = 0;
    }
    fall = (fall - g / HZ).max(-MAX_FALL);
    let v = P3::from_fx(velocity);
    let motion = P3::new(v.x / HZ, fall / HZ, v.z / HZ);
    let out = move_character(ctx, id, motion);
    if out.grounded {
        fall = 0;
    }
    if let Some(cc) = ctx.game.scene.get_mut::<CharacterController3D>(id) {
        cc.state.fall = fall;
    }
    out.grounded
}

/// After physics: moves each controller with what it stands on, as far as
/// that moved since the controller last looked.
pub(crate) fn carry(scene: &mut Scene) {
    let ids: Vec<ObjectId> = scene.iter::<CharacterController3D>().map(|(id, _)| id).collect();
    for id in ids {
        let Some(c) = scene.get::<CharacterController3D>(id).cloned() else { continue };
        let Some([index, generation]) = c.state.ground else { continue };
        let ground = ObjectId::new(index, generation);
        if !scene.contains(ground) {
            if let Some(cc) = scene.get_mut::<CharacterController3D>(id) {
                cc.state.ground = None;
                cc.state.ground_at = [0; 3];
            }
            continue;
        }
        let [x, y, z] = c.state.ground_at;
        let now = frame(scene, ground).origin;
        let d = now - P3::new(x, y, z);
        if d == P3::ZERO {
            continue;
        }
        let mover = Mover::new(scene, id, &c, d, 0).without(ground);
        let mut shape = mover.me.shape;
        let slid = mover.slide(&mut shape, d);
        place(scene, id, slid.moved);
        if let Some(cc) = scene.get_mut::<CharacterController3D>(id) {
            cc.state.ground_at = [now.x, now.y, now.z];
        }
    }
}

/// The first static collider or terrain a ray meets (not triggers, nor
/// anything that moves), as a distance: what pulls the camera in.
fn scenery_ray(scene: &Scene, from: P3, dir: P3, max: P) -> Option<P> {
    gather(scene)
        .iter()
        .filter(|c| !c.surface.trigger && !c.moves)
        .filter_map(|c| match &c.field {
            Some(f) => f.raycast(from, dir, max),
            None => shape3d::raycast(&c.shape, from, dir, max),
        })
        .map(|(t, _)| t)
        .min()
}

/// Whether the project has an input action called `name`.
fn has_action(name: &str) -> bool {
    crate::input::current().index(name).is_some()
}

/// How a [`PlayerController3D`] sees and steers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum PlayerMode {
    /// The camera follows behind; moves are relative to the camera and the
    /// character turns to face the way it walks.
    #[default]
    ThirdPerson,
    /// The camera is the character's eyes; moves are relative to the way
    /// it faces. Left and Right turn it (they strafe when the project has
    /// TurnLeft and TurnRight actions, which turn it instead).
    FirstPerson,
}

/// A ready-made player for a 3D game: walks, runs and jumps a
/// [`CharacterController3D`] (added if missing) from the project's input
/// actions, and moves a camera with it.
///
/// Reads Left, Right, Up and Down to move (keys or a gamepad's stick and
/// d-pad, as `input.ron` binds them), Jump, and Run, TurnLeft and
/// TurnRight if the project has them. In third person the camera named by
/// `camera` stays `camera_distance` behind and `camera_height` above the
/// character's head, smoothed, and comes in front of walls between it and
/// the character; it swings round behind the character while it walks
/// forward, or with TurnLeft/TurnRight.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct PlayerController3D {
    pub mode: PlayerMode,
    /// Units a second.
    #[reflect(range(0, 100))]
    pub walk_speed: Fx,
    /// Units a second, while Run is held.
    #[reflect(range(0, 100))]
    pub run_speed: Fx,
    /// How quickly it gets up to speed and stops, units a second squared.
    #[reflect(range(0, 1000))]
    pub acceleration: Fx,
    /// How fast it turns to face where it walks, degrees a second.
    #[reflect(range(0, 3600))]
    pub turn_speed: Fx,
    /// How high a jump goes, in units.
    #[reflect(range(0, 50))]
    pub jump_height: Fx,
    /// Ticks after walking off an edge that Jump still works.
    pub coyote_ticks: u16,
    /// Ticks before landing that a Jump press is remembered.
    pub jump_buffer_ticks: u16,
    /// The name of the object with the [`crate::Camera3D`] to move; empty
    /// leaves the camera alone.
    pub camera: String,
    #[reflect(range(0, 100))]
    pub camera_distance: Fx,
    /// How far above the character's head the camera sits.
    #[reflect(range(-50, 50))]
    pub camera_height: Fx,
    /// Percent: 0 sticks the camera to its place, higher trails it more.
    #[reflect(range(0, 99))]
    pub camera_smoothing: u8,
    /// How fast the camera swings round (and, in first person, Left and
    /// Right turn), degrees a second.
    #[reflect(range(0, 3600))]
    pub camera_turn_speed: Fx,
    /// Which way the camera looks from, in degrees about y.
    #[reflect(read_only)]
    pub camera_yaw: Fx,
    #[serde(skip_serializing_if = "PlayerState::is_unset")]
    #[reflect(skip)]
    pub state: PlayerState,
}

/// A player's state between ticks, which only it changes (public so
/// `..Default::default()` works).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct PlayerState {
    /// Its velocity, 1/65536ths of a unit a second.
    velocity: [i64; 3],
    coyote: u16,
    buffer: u16,
    /// `camera_yaw` has been set from the character.
    started: bool,
    /// The camera has been put in place once.
    placed: bool,
}

impl PlayerState {
    fn is_unset(&self) -> bool {
        *self == PlayerState::default()
    }
}

impl Default for PlayerController3D {
    fn default() -> Self {
        PlayerController3D {
            mode: PlayerMode::ThirdPerson,
            walk_speed: Fx::from_px(4),
            run_speed: Fx::from_px(7),
            acceleration: Fx::from_px(40),
            turn_speed: Fx::from_px(720),
            jump_height: Fx::from_subpx(1, 51),
            coyote_ticks: 12,
            jump_buffer_ticks: 12,
            camera: "Player Camera".to_owned(),
            camera_distance: Fx::from_px(5),
            camera_height: Fx::ONE,
            camera_smoothing: 85,
            camera_turn_speed: Fx::from_px(120),
            camera_yaw: Fx::ZERO,
            state: PlayerState::default(),
        }
    }
}

/// Which way a yaw of `deg` faces, flat: (-sin, 0, -cos).
fn ahead(deg: Fx) -> P3 {
    P3::new(-precise::from_fx(deg.sin_deg()), 0, -precise::from_fx(deg.cos_deg())).normalize()
}

/// `from` turned towards `to` (degrees) the short way, by at most `step`.
fn turn_towards(from: Fx, to: Fx, step: Fx) -> Fx {
    let d = (to - from).wrap_deg().clamp(-step, step);
    (from + d).wrap_deg()
}

impl PlayerController3D {
    /// The speed that rises exactly `jump_height` with this tick's
    /// gravity steps.
    fn jump_speed(&self, g: P) -> P {
        let h = precise::from_fx(self.jump_height).max(0);
        precise::sqrt(2 * mul(g, h)) + g / (2 * HZ)
    }
}

impl reign::behaviour::Behaviour<crate::World> for PlayerController3D {
    fn start(ctx: &mut Ctx, me: ObjectId) {
        if ctx.game.scene.get::<CharacterController3D>(me).is_none() {
            ctx.game.scene.insert(me, CharacterController3D::default());
        }
    }

    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let Some(p) = ctx.game.scene.get::<PlayerController3D>(me).cloned() else { return };
        let Some(c) = ctx.game.scene.get::<CharacterController3D>(me).cloned() else { return };
        let held = |ctx: &Ctx, name: &str| has_action(name) && ctx.action(name);
        let axis = |ctx: &Ctx, neg: &str, pos: &str| held(ctx, pos) as i32 - held(ctx, neg) as i32;
        let x = axis(ctx, "Left", "Right");
        let y = axis(ctx, "Down", "Up");
        let turn_keys = has_action("TurnLeft") || has_action("TurnRight");
        let turn = axis(ctx, "TurnLeft", "TurnRight");
        let run = held(ctx, "Run");
        let jump = has_action("Jump") && ctx.action_pressed("Jump");

        let mut st = p.state;
        let rotation = crate::script3d::rotation(&ctx.game.scene, me);
        let mut yaw = rotation.y;
        let mut camera_yaw = p.camera_yaw;
        if !st.started {
            camera_yaw = yaw;
            st.started = true;
        }
        let swing = p.camera_turn_speed / TICK_HZ as i32;
        // Positive yaw turns left (counter-clockwise from above).
        let (heading, strafe) = match p.mode {
            PlayerMode::ThirdPerson => {
                camera_yaw = (camera_yaw - swing * turn).wrap_deg();
                (camera_yaw, x)
            }
            PlayerMode::FirstPerson => {
                let (spin, strafe) = if turn_keys { (turn, x) } else { (x, 0) };
                yaw = (yaw - swing * spin).wrap_deg();
                camera_yaw = yaw;
                (yaw, strafe)
            }
        };
        let forward = ahead(heading);
        let right = P3::new(-forward.z, 0, forward.x);
        let dir = (right * (strafe as P * ONE) + forward * (y as P * ONE)).normalize();

        // Walk or run, getting there at `acceleration`.
        let speed = precise::from_fx(if run { p.run_speed } else { p.walk_speed });
        let [vx, vy, vz] = st.velocity;
        let flat = P3::new(vx, 0, vz);
        let gap = dir * speed - flat;
        let most = precise::from_fx(p.acceleration).max(0) / HZ;
        let flat = if gap.length() <= most { dir * speed } else { flat + gap.normalize() * most };

        if p.mode == PlayerMode::ThirdPerson && dir != P3::ZERO {
            let face = Fx::atan2_deg_wide(-dir.x, -dir.z);
            yaw = turn_towards(yaw, face, p.turn_speed / TICK_HZ as i32);
            // Walking forward, the camera swings round behind.
            if y > 0 && turn == 0 {
                camera_yaw = turn_towards(camera_yaw, yaw, swing);
            }
        }

        // Jumping and falling.
        let g = mul(GRAVITY, precise::from_fx(c.gravity_scale));
        st.coyote = if c.grounded { p.coyote_ticks } else { st.coyote.saturating_sub(1) };
        st.buffer = if jump { p.jump_buffer_ticks.max(1) } else { st.buffer.saturating_sub(1) };
        let mut vy = if c.grounded && vy < 0 { 0 } else { vy };
        if st.buffer > 0 && (c.grounded || st.coyote > 0) && vy <= 0 {
            vy = p.jump_speed(g);
            st.buffer = 0;
            st.coyote = 0;
        }
        vy = (vy - g / HZ).max(-MAX_FALL);

        if yaw != rotation.y {
            let r = FxVec3::new(rotation.x, yaw, rotation.z);
            crate::script3d::set_rotation(&mut ctx.game.scene, me, r);
        }
        let motion = P3::new(flat.x / HZ, vy / HZ, flat.z / HZ);
        let out = move_character(ctx, me, motion);
        if out.flags & CharacterController3D::ABOVE != 0 && vy > 0 || out.grounded && vy < 0 {
            vy = 0;
        }
        st.velocity = [flat.x, vy, flat.z];
        if let Some(pc) = ctx.game.scene.get_mut::<PlayerController3D>(me) {
            pc.camera_yaw = camera_yaw;
            pc.state = st;
        }
    }

    fn late_update(ctx: &mut Ctx, me: ObjectId) {
        let Some(p) = ctx.game.scene.get::<PlayerController3D>(me).cloned() else { return };
        let Some(c) = ctx.game.scene.get::<CharacterController3D>(me).cloned() else { return };
        if p.camera.is_empty() {
            return;
        }
        let Some(cam) = ctx.find(&p.camera).filter(|&cam| cam != me) else { return };
        let scene = &mut ctx.game.scene;
        let head = origin(scene, me) + c.eye();
        match p.mode {
            PlayerMode::FirstPerson => {
                set_world(scene, cam, head);
                let yaw = crate::script3d::rotation(scene, me).y;
                crate::script3d::set_rotation(scene, cam, FxVec3::new(Fx::ZERO, yaw, Fx::ZERO));
            }
            PlayerMode::ThirdPerson => {
                let behind = -ahead(p.camera_yaw);
                let desired = head
                    + behind * precise::from_fx(p.camera_distance).max(0)
                    + P3::new(0, precise::from_fx(p.camera_height), 0);
                let mut at = if p.state.placed {
                    let now = P3::from_fx(crate::script3d::world_position(scene, cam));
                    let keep = precise::percent(p.camera_smoothing.min(99));
                    now + (desired - now) * (ONE - keep)
                } else {
                    desired
                };
                // In front of any wall between it and the character.
                let to = at - head;
                let len = to.length();
                let dir = to.normalize();
                if dir != P3::ZERO
                    && let Some(t) = scenery_ray(scene, head, dir, len + CAMERA_MARGIN)
                {
                    at = head + dir * (t - CAMERA_MARGIN).max(0).min(len);
                }
                set_world(scene, cam, at);
                crate::script3d::look_at(scene, cam, head.to_fx());
            }
        }
        if !p.state.placed
            && let Some(pc) = ctx.game.scene.get_mut::<PlayerController3D>(me)
        {
            pc.state.placed = true;
        }
    }
}

#[cfg(test)]
#[path = "character3d_tests.rs"]
mod tests;
