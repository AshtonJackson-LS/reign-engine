//! 3D joints, like Unity's: a [`Joint3D`] ties its object's
//! [`Rigidbody3D`](super::Rigidbody3D) to another body (named by
//! `connected_body`) or to a point in the world.
//!
//! - **Fixed** welds them: they move and turn as one.
//! - **Hinge** lets them turn about one `axis` only, like a door or a
//!   wheel, with optional limits, a motor and a spring.
//! - **Ball** keeps the anchors together and lets them turn any way, like a
//!   shoulder (with `use_limits`, no further than `max_angle` from where
//!   they started).
//! - **Spring** pulls the anchors to between `min_distance` and
//!   `max_distance` apart, softly.
//! - **Distance** keeps them between `min_distance` and `max_distance`
//!   apart, hard: a rope, or (with both equal) a rod.
//!
//! The solver works on velocities, in the same passes as the contacts
//! (sequential impulses, integer maths): each joint is a few rows (three
//! for the anchors meeting, two or three for the turn, one each for a
//! limit, a motor or a spring) that push both bodies by equal and opposite
//! impulses, with what's left of an error fed back a fifth at a time
//! (Baumgarte). Springs are soft constraints, so a stiff one never blows
//! up. A body with `freeze_rotation` on only moves, so the turning rows
//! leave it alone. Joints are solved in object order, and a scene with
//! joints runs at least [`JOINT_SUBSTEPS`] substeps a tick.

use reign::core::{Fx, FxVec3, TICK_HZ};
use reign::physics::precise::{self, Basis, ONE, P, P3, div, mul};
use reign::physics::shape3d;
use reign::scene::{Component, ObjectId, Reflect, Scene};
use serde::{Deserialize, Serialize};

use super::{Body, apply, frame, point_velocity, radians, resistance, times};

/// The fewest substeps a tick with joints is cut into: chains need small
/// steps to hold together.
pub(super) const JOINT_SUBSTEPS: i64 = 4;
/// Extra velocity passes over the joints alone, after the shared ones.
pub(super) const JOINT_ITERATIONS: usize = 8;
/// How much of a joint's error is put right each substep.
const BETA: P = ONE / 5;
/// The fastest an error is put right, in units (or radians) a second, so
/// a badly placed joint pulls together rather than flinging.
const MAX_FIX: P = 20 * ONE;

/// What a [`Joint3D`] lets its bodies do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Reflect)]
pub enum JointKind {
    /// Welded: they move and turn as one.
    Fixed,
    /// Turns only about `axis`: a door, a lever, a wheel.
    #[default]
    Hinge,
    /// A ball and socket: the anchors stay together, any turn is free.
    Ball,
    /// A spring between the anchors, with `spring` and `damper`.
    Spring,
    /// Keeps the anchors between `min_distance` and `max_distance` apart.
    Distance,
}

/// Ties this object's Rigidbody3D to another body, or to the world (see
/// the [module](self) for each kind). Anchors are in each object's own
/// space; angles are in degrees.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
pub struct Joint3D {
    pub kind: JointKind,
    /// The name of the object it's tied to. Empty: the world, at
    /// `connected_anchor`.
    pub connected_body: String,
    /// Where it holds this object, in the object's own space.
    pub anchor: FxVec3,
    /// Fixed, Hinge and Ball: work out `connected_anchor` when it starts,
    /// from where `anchor` is then (as Unity does).
    pub auto_connected_anchor: bool,
    /// Where it holds the connected body, in that body's own space (or in
    /// the world, with no connected body).
    pub connected_anchor: FxVec3,
    /// Hinge: the axis it turns about, in this object's own space. Ball:
    /// the direction `max_angle` is measured from.
    pub axis: FxVec3,
    /// Hinge: keep the angle between `min_angle` and `max_angle`. Ball:
    /// keep within `max_angle` of where it started.
    pub use_limits: bool,
    #[reflect(range(-180, 180))]
    pub min_angle: Fx,
    #[reflect(range(-180, 180))]
    pub max_angle: Fx,
    /// Spring and Distance, in units: how close and how far apart the
    /// anchors may be. Both zero: as far apart as they start.
    pub min_distance: Fx,
    pub max_distance: Fx,
    /// Hinge: a spring turning it towards `target_angle`.
    pub use_spring: bool,
    /// How stiff the spring is (Spring, and Hinge with `use_spring`).
    pub spring: Fx,
    /// How much the spring's motion is damped.
    pub damper: Fx,
    /// Hinge: the angle its spring turns it to.
    pub target_angle: Fx,
    /// Hinge: drive it round at `motor_speed`.
    pub use_motor: bool,
    /// Degrees a second.
    pub motor_speed: Fx,
    /// The most torque the motor gives.
    pub motor_force: Fx,
    /// It breaks when it pulls harder than this (0 never). The object gets
    /// a "JointBreak" message, carrying the force in whole units.
    pub break_force: Fx,
    /// It breaks when it twists harder than this (0 never).
    pub break_torque: Fx,
    /// The two bodies collide with each other (off: they pass through).
    pub enable_collision: bool,
    /// It broke (or a script broke it): it holds nothing any more.
    #[reflect(read_only)]
    pub broken: bool,
    /// The force it put on this body last tick.
    #[reflect(read_only)]
    pub force: FxVec3,
    /// The torque it put on this body last tick.
    #[reflect(read_only)]
    pub torque: FxVec3,
    /// How the bodies sat when it started. Saved with the scene once set.
    #[serde(skip_serializing_if = "Rest::is_unset")]
    #[reflect(skip)]
    rest: Rest,
}

impl Default for Joint3D {
    fn default() -> Self {
        Joint3D {
            kind: JointKind::Hinge,
            connected_body: String::new(),
            anchor: FxVec3::ZERO,
            auto_connected_anchor: true,
            connected_anchor: FxVec3::ZERO,
            axis: FxVec3::from_units(1, 0, 0),
            use_limits: false,
            min_angle: Fx::from_px(-90),
            max_angle: Fx::from_px(90),
            min_distance: Fx::ZERO,
            max_distance: Fx::ZERO,
            use_spring: false,
            spring: Fx::from_px(10),
            damper: Fx::from_raw(51),
            target_angle: Fx::ZERO,
            use_motor: false,
            motor_speed: Fx::ZERO,
            motor_force: Fx::ZERO,
            break_force: Fx::ZERO,
            break_torque: Fx::ZERO,
            enable_collision: false,
            broken: false,
            force: FxVec3::ZERO,
            torque: FxVec3::ZERO,
            rest: Rest::default(),
        }
    }
}

impl Joint3D {
    /// A joint of `kind` to the object called `connected` ("" for the
    /// world), the other settings as default.
    pub fn new(kind: JointKind, connected: &str) -> Self {
        Joint3D { kind, connected_body: connected.into(), ..Default::default() }
    }

    /// Whether `connected_anchor` is worked out when it starts.
    fn auto(&self) -> bool {
        self.auto_connected_anchor
            && matches!(self.kind, JointKind::Fixed | JointKind::Hinge | JointKind::Ball)
    }
}

/// How a joint's bodies sat when it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
struct Rest {
    set: bool,
    /// The connected body's (or the world's) axes in this body's own
    /// space, with 16 fractional bits.
    turn: [[i32; 3]; 3],
    /// How far apart the anchors were, with 16 fractional bits.
    length: i64,
}

impl Rest {
    fn is_unset(&self) -> bool {
        !self.set
    }

    fn basis(&self) -> Basis {
        Basis(self.turn.map(|[x, y, z]| P3::new(x as P, y as P, z as P)))
    }
}

/// The object called `name`, parents before children ("" is the world).
fn find(scene: &Scene, name: &str) -> Option<ObjectId> {
    scene.walk().into_iter().find(|&id| scene.name(id) == Some(name))
}

/// Where the connected side is: its frame, or the world's.
fn other_frame(scene: &Scene, other: Option<ObjectId>) -> super::Frame {
    match other {
        Some(o) => frame(scene, o),
        None => {
            super::Frame { origin: P3::ZERO, basis: Basis::IDENTITY, scale: P3::units(1, 1, 1) }
        }
    }
}

/// The connected side of a joint: `None` for the world, and `Err` when the
/// name matches no object (or the joint's own), so it does nothing.
fn connected(scene: &Scene, id: ObjectId, joint: &Joint3D) -> Result<Option<ObjectId>, ()> {
    if joint.connected_body.is_empty() {
        return Ok(None);
    }
    match find(scene, &joint.connected_body) {
        Some(o) if o != id => Ok(Some(o)),
        _ => Err(()),
    }
}

fn unscale(v: P3, s: P3) -> P3 {
    let f = |v: P, s: P| if s == 0 { v } else { div(v, s) };
    P3::new(f(v.x, s.x), f(v.y, s.y), f(v.z, s.z))
}

/// Records how each new joint's bodies sit (and its connected anchor, if
/// it's worked out), the first tick it runs.
fn capture_rest(scene: &mut Scene) {
    let new: Vec<ObjectId> = scene
        .iter::<Joint3D>()
        .filter(|(_, j)| !j.rest.set && !j.broken)
        .map(|(id, _)| id)
        .collect();
    for id in new {
        let joint = scene.get::<Joint3D>(id).cloned().unwrap_or_default();
        let Ok(other) = connected(scene, id, &joint) else { continue };
        let fa = frame(scene, id);
        let fb = other_frame(scene, other);
        let pa = fa.origin + fa.basis.apply(times(P3::from_fx(joint.anchor), fa.scale));
        let anchor_b = if joint.auto() {
            unscale(fb.basis.unapply(pa - fb.origin), fb.scale).to_fx()
        } else {
            joint.connected_anchor
        };
        let pb = fb.origin + fb.basis.apply(times(P3::from_fx(anchor_b), fb.scale));
        let turn = fb.basis.0.map(|axis| {
            let v = fa.basis.unapply(axis);
            [v.x, v.y, v.z].map(|c| c as i32)
        });
        if let Some(j) = scene.get_mut::<Joint3D>(id) {
            j.connected_anchor = anchor_b;
            j.rest = Rest { set: true, turn, length: (pb - pa).length() };
        }
    }
}

/// One side of a joint this tick.
#[derive(Clone, Copy)]
struct Side {
    /// Its body, if it has one that moves.
    body: Option<usize>,
    /// Where it was and how it was turned when the tick began.
    origin: P3,
    basis: Basis,
    /// The anchor in its own space, scaled.
    anchor: P3,
}

impl Side {
    /// Where its origin is and how it's turned now.
    fn pose(&self, bodies: &[Body]) -> (P3, Basis) {
        match self.body {
            Some(i) => {
                let b = &bodies[i];
                (self.origin + b.moved, if b.turns { b.basis } else { self.basis })
            }
            None => (self.origin, self.basis),
        }
    }
}

/// One row of a joint: a direction its bodies' relative motion is held
/// along, and the impulse it has pushed with so far this substep.
#[derive(Clone, Copy, Default)]
struct Row {
    /// Along the anchors' relative velocity (true) or their relative spin.
    linear: bool,
    dir: P3,
    /// One over how hard it is to change the motion along `dir` (with a
    /// spring's softness).
    mass: P,
    /// The speed along `dir` it aims for.
    target: P,
    /// A spring's softness: the more it has pushed, the less it aims to.
    gamma: P,
    lo: P,
    hi: P,
    pushed: P,
}

/// A joint during a tick.
pub(super) struct Joint {
    id: ObjectId,
    /// The other object, if it's one (for skipping their contacts).
    other: Option<ObjectId>,
    kind: JointKind,
    a: Side,
    b: Side,
    /// The axis in this body's own space, a direction square to it, and
    /// both in the connected body's space (as they sat at rest).
    axis_a: P3,
    ref_a: P3,
    axis_b: P3,
    ref_b: P3,
    /// The connected side's axes in this body's space, at rest.
    rest: Basis,
    length: P,
    joint: Joint3D,
    /// This substep: the anchors from each body's origin.
    ra: P3,
    rb: P3,
    /// The anchors meeting: their error, the impulse matrix's columns and
    /// the impulse so far (kept from substep to substep).
    point: Option<([P3; 3], P3)>,
    point_pushed: P3,
    /// The turn held still (Fixed).
    lock: Option<([P3; 3], P3)>,
    lock_pushed: P3,
    /// The single rows: two keeping a hinge's axis, a lower and upper
    /// limit, a motor and a spring.
    rows: [Option<Row>; 6],
    kept: [P; 6],
    /// Impulse on this body over the tick, pushing and twisting.
    impulse: P3,
    angular: P3,
}

/// Every working joint, in object order, for a tick whose bodies are
/// `bodies`; captures new joints' rest first.
pub(super) fn gather(scene: &mut Scene, bodies: &[Body]) -> Vec<Joint> {
    if scene.count::<Joint3D>() == 0 {
        return Vec::new();
    }
    capture_rest(scene);
    let body_of = |id: ObjectId| bodies.iter().position(|b| b.id == id);
    let mut out = Vec::new();
    let mut all: Vec<(ObjectId, Joint3D)> = scene
        .iter::<Joint3D>()
        .filter(|(_, j)| !j.broken && j.rest.set)
        .map(|(id, j)| (id, j.clone()))
        .collect();
    all.sort_by_key(|(id, j)| (*id, j.kind as u8));
    for (id, joint) in all {
        let Ok(other) = connected(scene, id, &joint) else { continue };
        let (fa, fb) = (frame(scene, id), other_frame(scene, other));
        let a = Side {
            body: body_of(id),
            origin: fa.origin,
            basis: fa.basis,
            anchor: times(P3::from_fx(joint.anchor), fa.scale),
        };
        let b = Side {
            body: other.and_then(body_of),
            origin: fb.origin,
            basis: fb.basis,
            anchor: times(P3::from_fx(joint.connected_anchor), fb.scale),
        };
        if a.body.is_none() && b.body.is_none() {
            continue;
        }
        let rest = joint.rest.basis();
        let axis_a = match P3::from_fx(joint.axis).normalize() {
            v if v == P3::ZERO => P3::X,
            v => v,
        };
        let ref_a = shape3d::perpendicular(axis_a);
        out.push(Joint {
            id,
            other,
            kind: joint.kind,
            a,
            b,
            axis_a,
            ref_a,
            axis_b: rest.unapply(axis_a),
            ref_b: rest.unapply(ref_a),
            rest,
            length: joint.rest.length,
            joint,
            ra: P3::ZERO,
            rb: P3::ZERO,
            point: None,
            point_pushed: P3::ZERO,
            lock: None,
            lock_pushed: P3::ZERO,
            rows: [None; 6],
            kept: [0; 6],
            impulse: P3::ZERO,
            angular: P3::ZERO,
        });
    }
    out
}

/// The object pairs whose contacts the joints switch off, sorted.
pub(super) fn ignored(joints: &[Joint]) -> Vec<(ObjectId, ObjectId)> {
    let mut out: Vec<_> = joints
        .iter()
        .filter(|j| !j.joint.enable_collision)
        .filter_map(|j| j.other.map(|o| (j.id.min(o), j.id.max(o))))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A body's spin, if it turns.
fn spin(bodies: &[Body], b: Option<usize>) -> P3 {
    b.map_or(P3::ZERO, |b| if bodies[b].turns { bodies[b].omega } else { P3::ZERO })
}

/// How an angular impulse changes a body's spin (nothing if it doesn't
/// turn).
fn spin_from(bodies: &[Body], b: Option<usize>, angular: P3) -> P3 {
    b.map_or(P3::ZERO, |b| if bodies[b].turns { bodies[b].spin_from(angular) } else { P3::ZERO })
}

/// Twists the bodies: `angular` to the second, the opposite to the first.
fn twist(bodies: &mut [Body], a: Option<usize>, b: Option<usize>, angular: P3) {
    for (o, sign) in [(a, -ONE), (b, ONE)] {
        if let Some(o) = o
            && bodies[o].turns
        {
            let dw = bodies[o].spin_from(angular * sign);
            bodies[o].omega += dw;
        }
    }
}

/// How the point `r` from a body's origin speeds up when pushed by `j`.
fn response(bodies: &[Body], b: Option<usize>, r: P3, j: P3) -> P3 {
    b.map_or(P3::ZERO, |b| {
        let body = &bodies[b];
        let v = j * body.inv_mass;
        if body.turns { v + body.spin_from(r.cross(j)).cross(r) } else { v }
    })
}

/// Solves `K x = rhs` for the 3×3 matrix whose columns are `k`, exactly
/// (Cramer's rule in 128 bits); a matrix with no inverse (a locked axis)
/// is solved axis by axis instead.
fn solve3(k: &[P3; 3], rhs: P3) -> P3 {
    let raw = |v: P3| [v.x as i128, v.y as i128, v.z as i128];
    let cross = |a: [i128; 3], b: [i128; 3]| {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    };
    let dot = |a: [i128; 3], b: [i128; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let det3 = |c0: [i128; 3], c1: [i128; 3], c2: [i128; 3]| dot(c0, cross(c1, c2));
    let [c0, c1, c2] = k.map(raw);
    let r = raw(rhs);
    let det = det3(c0, c1, c2);
    // Small next to its entries: nearly singular, so go axis by axis.
    let scale = [c0, c1, c2].iter().flatten().map(|v| v.abs()).max().unwrap_or(0);
    if det == 0 || det.abs() < scale * scale * scale / (1 << 20) {
        let f = |v: P, d: P| if d > 0 { div(v, d) } else { 0 };
        return P3::new(f(rhs.x, k[0].x), f(rhs.y, k[1].y), f(rhs.z, k[2].z));
    }
    let x = |d: i128| ((d << precise::P_BITS) / det).clamp(i64::MIN as i128, i64::MAX as i128) as P;
    P3::new(x(det3(r, c1, c2)), x(det3(c0, r, c2)), x(det3(c0, c1, r)))
}

/// A Baumgarte correction: the speed that puts `error` right, a fifth a
/// substep, no faster than [`MAX_FIX`].
fn fix(error: P, rate: i64) -> P {
    (mul(BETA, error) * rate).clamp(-MAX_FIX, MAX_FIX)
}

fn fix3(error: P3, rate: i64) -> P3 {
    P3::new(fix(error.x, rate), fix(error.y, rate), fix(error.z, rate))
}

/// The angle a turn of `from` to `to` makes about `axis` (all unit
/// vectors), in radians.
fn angle_about(from: P3, to: P3, axis: P3) -> P {
    precise::atan2(from.cross(to).dot(axis), from.dot(to))
}

impl Joint {
    /// Sets up the rows for a substep, at the bodies' poses now, and gives
    /// the impulses kept from the last substep straight away (warm
    /// starting).
    pub(super) fn begin(&mut self, bodies: &mut [Body], rate: i64) {
        let (oa, ba) = self.a.pose(bodies);
        let (ob, bb) = self.b.pose(bodies);
        let (ia, ib) = (self.a.body, self.b.body);
        self.ra = ba.apply(self.a.anchor);
        self.rb = bb.apply(self.b.anchor);
        let (ra, rb) = (self.ra, self.rb);
        let gap = (ob + rb) - (oa + ra);
        let j = self.joint.clone();
        let turns = |o: Option<usize>| o.is_some_and(|o| bodies[o].turns);
        let turning = turns(ia) || turns(ib);
        let mut rows: [Option<Row>; 6] = [None; 6];

        // The anchors meet.
        self.point = None;
        if matches!(self.kind, JointKind::Fixed | JointKind::Hinge | JointKind::Ball) {
            let k = [P3::X, P3::Y, P3::Z]
                .map(|e| response(bodies, ia, ra, e) + response(bodies, ib, rb, e));
            self.point = Some((k, gap));
        } else {
            self.point_pushed = P3::ZERO;
        }

        // The turn held still.
        self.lock = None;
        if self.kind == JointKind::Fixed && turning {
            let mut error = P3::ZERO;
            for i in 0..3 {
                let target = ba.apply(self.rest.0[i]);
                error += target.cross(bb.0[i]);
            }
            let k =
                [P3::X, P3::Y, P3::Z].map(|e| spin_from(bodies, ia, e) + spin_from(bodies, ib, e));
            self.lock = Some((k, error.div_int(2)));
        } else {
            self.lock_pushed = P3::ZERO;
        }

        let angular_mass = |dir: P3, gamma: P| {
            let k = dir.dot(spin_from(bodies, ia, dir)) + dir.dot(spin_from(bodies, ib, dir));
            if k > 0 { div(ONE, k + gamma) } else { 0 }
        };
        let linear_mass = |dir: P3, gamma: P| {
            let k = resistance(bodies, ia, ra, dir) + resistance(bodies, ib, rb, dir);
            if k > 0 { div(ONE, k + gamma) } else { 0 }
        };
        let big = P::MAX / 4;
        // One-sided: the motion along `dir` may close `room` (or open it
        // up), but once it's negative it's pushed back.
        let limit = |linear: bool, dir: P3, room: P, mass: P| Row {
            linear,
            dir,
            mass,
            target: if room < 0 { -fix(room, rate) } else { -room * rate },
            gamma: 0,
            lo: 0,
            hi: big,
            pushed: 0,
        };
        // A soft constraint: Catto's spring, stable however stiff.
        let soft = |stiff: P, damp: P| {
            let denom = damp * rate + stiff;
            if denom <= 0 {
                return None;
            }
            let gamma = div(rate * rate * ONE, denom);
            let bias = div(stiff, damp + stiff / rate);
            Some((gamma, bias))
        };
        let stiff = precise::from_fx(j.spring).max(0);
        let damp = precise::from_fx(j.damper).max(0);

        match self.kind {
            JointKind::Hinge if turning => {
                let ha = ba.apply(self.axis_a);
                let hb = bb.apply(self.axis_b);
                let t1 = shape3d::perpendicular(ha);
                let t2 = ha.cross(t1).normalize();
                let error = ha.cross(hb);
                for (slot, t) in [(0, t1), (1, t2)] {
                    rows[slot] = Some(Row {
                        linear: false,
                        dir: t,
                        mass: angular_mass(t, 0),
                        target: -fix(error.dot(t), rate),
                        lo: -big,
                        hi: big,
                        ..Row::default()
                    });
                }
                // This body's turn about the axis, from the connected one.
                let angle = angle_about(bb.apply(self.ref_b), ba.apply(self.ref_a), ha);
                // Along -axis the rows' speed is how fast the angle grows.
                let grow = -ha;
                if j.use_limits {
                    let (lo, hi) = (radians(j.min_angle), radians(j.max_angle));
                    rows[2] = Some(limit(false, grow, angle - lo, angular_mass(grow, 0)));
                    rows[3] = Some(limit(false, ha, hi - angle, angular_mass(ha, 0)));
                }
                if j.use_motor {
                    let most = precise::from_fx(j.motor_force).max(0) / rate;
                    rows[4] = Some(Row {
                        linear: false,
                        dir: grow,
                        mass: angular_mass(grow, 0),
                        target: radians(j.motor_speed),
                        lo: -most,
                        hi: most,
                        ..Row::default()
                    });
                }
                if j.use_spring
                    && let Some((gamma, bias)) = soft(stiff, damp)
                {
                    let off = wrap(angle - radians(j.target_angle));
                    rows[5] = Some(Row {
                        linear: false,
                        dir: grow,
                        mass: angular_mass(grow, gamma),
                        target: -mul(bias, off),
                        gamma,
                        lo: -big,
                        hi: big,
                        pushed: 0,
                    });
                }
            }
            JointKind::Ball if turning && j.use_limits => {
                let ha = ba.apply(self.axis_a);
                let hb = bb.apply(self.axis_b);
                let across = hb.cross(ha);
                let swing = precise::atan2(across.length(), hb.dot(ha));
                let dir = across.normalize();
                if dir != P3::ZERO {
                    let room = radians(j.max_angle).abs() - swing;
                    // Along `dir` the speed is how fast the swing shrinks.
                    rows[3] = Some(limit(false, dir, room, angular_mass(dir, 0)));
                }
            }
            JointKind::Distance | JointKind::Spring => {
                let length = gap.length();
                let n = gap.normalize();
                let (lo, hi) = self.band();
                if n != P3::ZERO {
                    if self.kind == JointKind::Distance {
                        rows[2] = Some(limit(true, n, length - lo, linear_mass(n, 0)));
                        if let Some(hi) = hi {
                            rows[3] = Some(limit(true, -n, hi - length, linear_mass(-n, 0)));
                        }
                    } else if let Some((gamma, bias)) = soft(stiff, damp) {
                        let off = if length < lo {
                            length - lo
                        } else {
                            hi.map_or(0, |hi| (length - hi).max(0))
                        };
                        if off != 0 {
                            rows[5] = Some(Row {
                                linear: true,
                                dir: n,
                                mass: linear_mass(n, gamma),
                                target: -mul(bias, off),
                                gamma,
                                lo: -big,
                                hi: big,
                                pushed: 0,
                            });
                        }
                    }
                }
            }
            _ => {}
        }

        // Warm start: what each row pushed with last substep, again.
        if self.point.is_some() && self.point_pushed != P3::ZERO {
            apply(bodies, ia, ra, ib, rb, self.point_pushed);
        }
        if self.lock.is_some() && self.lock_pushed != P3::ZERO {
            twist(bodies, ia, ib, self.lock_pushed);
        }
        for (slot, row) in rows.iter_mut().enumerate() {
            match row {
                Some(r) if r.mass > 0 => {
                    r.pushed = self.kept[slot].clamp(r.lo, r.hi);
                    self.push(bodies, r.linear, r.dir * r.pushed);
                }
                _ => {
                    *row = None;
                    self.kept[slot] = 0;
                }
            }
        }
        self.rows = rows;
    }

    /// Distance and Spring: the nearest and furthest the anchors may be.
    fn band(&self) -> (P, Option<P>) {
        let (lo, hi) =
            (precise::from_fx(self.joint.min_distance), precise::from_fx(self.joint.max_distance));
        if lo <= 0 && hi <= 0 {
            (self.length, Some(self.length))
        } else if hi > 0 {
            (lo.max(0), Some(hi.max(lo)))
        } else {
            (lo.max(0), None)
        }
    }

    /// Pushes the bodies apart along a row: `j` to the connected side.
    fn push(&self, bodies: &mut [Body], linear: bool, j: P3) {
        let (ia, ib) = (self.a.body, self.b.body);
        if linear {
            apply(bodies, ia, self.ra, ib, self.rb, j);
        } else {
            twist(bodies, ia, ib, j);
        }
    }

    /// One velocity pass over the joint's rows.
    pub(super) fn solve(&mut self, bodies: &mut [Body], rate: i64) {
        let (ia, ib) = (self.a.body, self.b.body);
        let (ra, rb) = (self.ra, self.rb);
        let mut rows = self.rows;
        for r in rows.iter_mut().flatten() {
            let speed = if r.linear {
                (point_velocity(bodies, ib, rb) - point_velocity(bodies, ia, ra)).dot(r.dir)
            } else {
                (spin(bodies, ib) - spin(bodies, ia)).dot(r.dir)
            };
            let want = r.target - speed - mul(r.gamma, r.pushed);
            let total = (r.pushed + mul(r.mass, want)).clamp(r.lo, r.hi);
            let change = total - r.pushed;
            r.pushed = total;
            if change != 0 {
                self.push(bodies, r.linear, r.dir * change);
            }
        }
        self.rows = rows;
        if let Some((k, error)) = self.lock {
            let rel = spin(bodies, ib) - spin(bodies, ia);
            let change = solve3(&k, -rel - fix3(error, rate));
            self.lock_pushed += change;
            twist(bodies, ia, ib, change);
        }
        // The anchors last: they matter most.
        if let Some((k, gap)) = self.point {
            let rel = point_velocity(bodies, ib, rb) - point_velocity(bodies, ia, ra);
            let change = solve3(&k, -rel - fix3(gap, rate));
            self.point_pushed += change;
            apply(bodies, ia, ra, ib, rb, change);
        }
    }

    /// Adds up what the substep pushed this body with, and keeps it to
    /// start the next substep with.
    pub(super) fn end_substep(&mut self) {
        let mut impulse = -self.point_pushed;
        let mut angular = -self.lock_pushed;
        // A push at the anchor turns this body about its origin too.
        angular += self.ra.cross(-self.point_pushed);
        for (slot, row) in self.rows.iter().enumerate() {
            let pushed = row.map_or(0, |r| r.pushed);
            self.kept[slot] = pushed;
            if let Some(r) = row {
                if r.linear {
                    impulse -= r.dir * pushed;
                    angular += self.ra.cross(-(r.dir * pushed));
                } else {
                    angular -= r.dir * pushed;
                }
            }
        }
        self.impulse += impulse;
        self.angular += angular;
    }
}

/// An angle in radians brought into (-π, π].
fn wrap(a: P) -> P {
    let pi = (precise::PI_Q40 >> (40 - precise::P_BITS)) as P;
    let mut a = a % (2 * pi);
    if a > pi {
        a -= 2 * pi;
    } else if a <= -pi {
        a += 2 * pi;
    }
    a
}

/// Writes each joint's force and torque for the tick, breaks those pulled
/// past their limits, and returns which broke (with the force, in whole
/// units).
pub(super) fn finish(scene: &mut Scene, joints: &[Joint]) -> Vec<(ObjectId, i64)> {
    let hz = TICK_HZ as i64;
    let mut broke = Vec::new();
    for j in joints {
        let force = j.impulse * (hz * ONE);
        let torque = j.angular * (hz * ONE);
        let Some(c) = scene.get_mut::<Joint3D>(j.id) else { continue };
        c.force = force.to_fx();
        c.torque = torque.to_fx();
        let past = |limit: Fx, v: P3| limit > Fx::ZERO && v.length() > precise::from_fx(limit);
        if past(c.break_force, force) || past(c.break_torque, torque) {
            c.broken = true;
            broke.push((j.id, force.length() / ONE));
        }
    }
    broke
}

/// Breaks an object's joint, as if pulled apart (without a message).
pub fn break_joint(scene: &mut Scene, id: ObjectId) {
    if let Some(j) = scene.get_mut::<Joint3D>(id) {
        j.broken = true;
        j.force = FxVec3::ZERO;
        j.torque = FxVec3::ZERO;
    }
}

/// The force an object's joint put on it last tick (zero with no joint).
pub fn joint_force(scene: &Scene, id: ObjectId) -> FxVec3 {
    scene.get::<Joint3D>(id).map_or(FxVec3::ZERO, |j| j.force)
}

/// What the Scene view draws for a joint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JointGizmo {
    /// Between the two anchors.
    Link,
    /// A small cross on an anchor.
    Anchor,
    /// A hinge's axis, or a ball's limit direction.
    Axis,
}

/// Lines for every joint in the world: its anchors, what joins them, and a
/// hinge's axis. For the Scene view.
pub fn gizmo_lines(scene: &Scene) -> Vec<(ObjectId, [f32; 3], [f32; 3], JointGizmo)> {
    let mut out = Vec::new();
    for (id, joint) in scene.iter::<Joint3D>() {
        if joint.broken {
            continue;
        }
        let Ok(other) = connected(scene, id, joint) else { continue };
        let fa = frame(scene, id);
        let pa = fa.origin + fa.basis.apply(times(P3::from_fx(joint.anchor), fa.scale));
        let pb = if joint.auto() && !joint.rest.set {
            pa
        } else {
            let fb = other_frame(scene, other);
            fb.origin + fb.basis.apply(times(P3::from_fx(joint.connected_anchor), fb.scale))
        };
        let size = ONE / 10;
        for p in [pa, pb] {
            for e in [P3::X, P3::Y, P3::Z] {
                out.push((
                    id,
                    (p - e * size).to_f32(),
                    (p + e * size).to_f32(),
                    JointGizmo::Anchor,
                ));
            }
        }
        if pa != pb {
            out.push((id, pa.to_f32(), pb.to_f32(), JointGizmo::Link));
        }
        if matches!(joint.kind, JointKind::Hinge | JointKind::Ball) {
            let axis = fa.basis.apply(P3::from_fx(joint.axis).normalize()) * (ONE / 2);
            out.push((id, (pa - axis).to_f32(), (pa + axis).to_f32(), JointGizmo::Axis));
        }
    }
    out
}
