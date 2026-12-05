//! 3D joints: pendulums, chains, doors, motors, welds, ropes, springs,
//! breaking, and replaying them exactly.
use std::hash::{Hash, Hasher};

use reign::behaviour::Behaviours;
use reign::core::InputFrame;
use reign::physics::precise::P3;
use reign::scene::ComponentRegistry;

use crate::components::register_builtins;
use crate::physics3d::{frame, step};
use crate::prelude::*;
use crate::runtime::schedule;

fn v(x: f32, y: f32, z: f32) -> FxVec3 {
    let f = |a: f32| Fx::from_raw((a * 256.0).round() as i32);
    FxVec3::new(f(x), f(y), f(z))
}

fn ball(scene: &mut Scene, name: &str, at: FxVec3, radius: f32, turns: bool) -> ObjectId {
    let id = scene.spawn(name);
    scene.insert(id, Transform3D::at(at));
    let radius = Fx::from_raw((radius * 256.0) as i32);
    scene.insert(id, SphereCollider3D { radius, ..Default::default() });
    let body = if turns { Rigidbody3D::turning() } else { Rigidbody3D::default() };
    scene.insert(id, body);
    id
}

fn floor(scene: &mut Scene) -> ObjectId {
    let id = scene.spawn("Floor");
    scene.insert(id, Transform3D::at(FxVec3::from_units(0, -1, 0)));
    scene.insert(id, BoxCollider3D { size: FxVec3::from_units(40, 2, 40), ..Default::default() });
    id
}

/// Where an object's centre is in the world.
fn at(scene: &Scene, id: ObjectId) -> [f32; 3] {
    frame(scene, id).origin.to_f32()
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn joint(scene: &Scene, id: ObjectId) -> Joint3D {
    scene.get::<Joint3D>(id).unwrap().clone()
}

#[test]
fn a_pendulum_swings_with_the_right_period_and_keeps_its_length() {
    let mut scene = Scene::new();
    // Two units below a pivot at (0, 5, 0), a quarter-unit out: about 14
    // degrees.
    let start = v(0.5, 5.0 - 1.936, 0.0);
    let b = ball(&mut scene, "Bob", start, 0.1, true);
    scene.get_mut::<Rigidbody3D>(b).unwrap().angular_drag = Fx::ZERO;
    let mut j = Joint3D::new(JointKind::Ball, "");
    j.anchor = v(-0.5, 1.936, 0.0);
    scene.insert(b, j);
    let pivot = [0.0, 5.0, 0.0];
    let mut crossings = Vec::new();
    let mut last_x = at(&scene, b)[0];
    for tick in 0..1200 {
        step(&mut scene);
        let p = at(&scene, b);
        let len = dist(p, pivot);
        assert!((len - 2.0).abs() < 0.03, "tick {tick}: length {len}");
        if (p[0] < 0.0) != (last_x < 0.0) {
            crossings.push(tick as f32);
        }
        last_x = p[0];
    }
    // T = 2π sqrt((L² + 2r²/5) / (g L)) = 2.838 s; a little longer at 14°.
    let halves = (crossings.len() - 1) as f32;
    let period = 2.0 * (crossings.last().unwrap() - crossings[0]) / halves / 120.0;
    assert!(crossings.len() >= 6, "{crossings:?}");
    assert!((period - 2.85).abs() < 0.1, "period {period}");
    // It still swings: the solver hasn't eaten the motion.
    let swing = (0..400)
        .map(|_| {
            step(&mut scene);
            at(&scene, b)[0].abs()
        })
        .fold(0.0, f32::max);
    assert!(swing > 0.35, "swings out to {swing}");
}

/// Five balls in a row, each tied to the one before by a ball joint
/// halfway between them, the first to the world.
fn chain(scene: &mut Scene, turns: bool) -> Vec<ObjectId> {
    let mut links = Vec::new();
    for i in 0..5 {
        let id = ball(scene, &format!("Link{i}"), v(0.5 * (i + 1) as f32, 5.0, 0.0), 0.15, turns);
        let to = if i == 0 { String::new() } else { format!("Link{}", i - 1) };
        let mut j = Joint3D::new(JointKind::Ball, &to);
        j.anchor = v(-0.25, 0.0, 0.0);
        scene.insert(id, j);
        links.push(id);
    }
    links
}

#[test]
fn a_chain_falls_holds_together_and_never_explodes() {
    for turns in [true, false] {
        let mut scene = Scene::new();
        let links = chain(&mut scene, turns);
        let mut fastest: f32 = 0.0;
        let mut worst: f32 = 0.0;
        for _ in 0..1200 {
            step(&mut scene);
            for (i, &l) in links.iter().enumerate() {
                // Each link's anchor stays on the one before's.
                let j = joint(&scene, l);
                let place = |id: ObjectId, local: FxVec3| {
                    let f = frame(&scene, id);
                    (f.origin + f.basis.apply(P3::from_fx(local))).to_f32()
                };
                let held = if i == 0 {
                    P3::from_fx(j.connected_anchor).to_f32()
                } else {
                    place(links[i - 1], j.connected_anchor)
                };
                worst = worst.max(dist(place(l, j.anchor), held));
                // No further from the pivot than the chain reaches.
                assert!(dist(at(&scene, l), [0.25, 5.0, 0.0]) < 0.27 + 0.5 * i as f32);
                let s = scene.get::<Rigidbody3D>(l).unwrap().velocity;
                let speed = (s.x.to_f32().powi(2) + s.y.to_f32().powi(2)).sqrt();
                fastest = fastest.max(speed);
            }
        }
        assert!(fastest < 15.0, "turns {turns}: fastest {fastest}");
        assert!(worst < 0.03, "turns {turns}: links pulled apart by {worst}");
        if turns {
            // Ten seconds on, it hangs below the pivot.
            let last = at(&scene, links[4]);
            assert!(last[1] < 3.5, "{last:?}");
        } else {
            // Links that can't turn hold their anchors exactly where they
            // were: the chain stays a rigid bar.
            let last = at(&scene, links[4]);
            assert!(dist(last, [2.5, 5.0, 0.0]) < 0.05, "{last:?}");
        }
    }
}

/// A door one unit wide, hinged on its left edge about the world's y.
fn door(scene: &mut Scene) -> ObjectId {
    let id = scene.spawn("Door");
    scene.insert(id, Transform3D::at(FxVec3::from_units(0, 1, 0)));
    let size = v(1.0, 2.0, 0.1);
    scene.insert(id, BoxCollider3D { size, ..Default::default() });
    scene.insert(id, Rigidbody3D::turning());
    let mut j = Joint3D::new(JointKind::Hinge, "");
    j.anchor = v(-0.5, 0.0, 0.0);
    j.axis = FxVec3::from_units(0, 1, 0);
    scene.insert(id, j);
    id
}

#[test]
fn a_hinged_door_swings_and_stops_at_its_limit() {
    let mut scene = Scene::new();
    let d = door(&mut scene);
    let j = scene.get_mut::<Joint3D>(d).unwrap();
    j.use_limits = true;
    j.min_angle = Fx::from_px(-30);
    j.max_angle = Fx::from_px(60);
    scene.get_mut::<Rigidbody3D>(d).unwrap().angular_velocity = FxVec3::from_units(0, 180, 0);
    let mut widest: f32 = 0.0;
    for _ in 0..360 {
        step(&mut scene);
        let t = scene.get::<Transform3D>(d).unwrap();
        widest = widest.max(t.rotation.y.to_f32());
        // It turns about y only, and the hinge edge stays put.
        assert!(t.rotation.x.to_f32().abs() < 1.0 && t.rotation.z.to_f32().abs() < 1.0, "{t:?}");
        let f = frame(&scene, d);
        let edge = (f.origin + f.basis.apply(P3::new(-ONE / 2, 0, 0))).to_f32();
        assert!(dist(edge, [-0.5, 1.0, 0.0]) < 0.02, "hinge edge at {edge:?}");
    }
    let angle = scene.get::<Transform3D>(d).unwrap().rotation.y.to_f32();
    assert!(widest < 62.0, "swung to {widest}");
    assert!((angle - 60.0).abs() < 3.0, "rests at {angle}");
    let spin = scene.get::<Rigidbody3D>(d).unwrap().angular_velocity.y.to_f32();
    assert!(spin.abs() < 5.0, "{spin}");
}

use reign::physics::precise::ONE;

#[test]
fn a_motorised_wheel_spins_up_to_its_speed() {
    let mut scene = Scene::new();
    let w = ball(&mut scene, "Wheel", FxVec3::from_units(0, 3, 0), 0.5, true);
    let mut j = Joint3D::new(JointKind::Hinge, "");
    j.axis = FxVec3::from_units(0, 0, 1);
    j.use_motor = true;
    j.motor_speed = Fx::from_px(180);
    j.motor_force = Fx::from_px(20);
    scene.insert(w, j);
    for _ in 0..240 {
        step(&mut scene);
    }
    let spin = scene.get::<Rigidbody3D>(w).unwrap().angular_velocity;
    assert!((spin.z.to_f32() - 180.0).abs() < 3.0, "{spin:?}");
    assert!(spin.x.to_f32().abs() < 1.0 && spin.y.to_f32().abs() < 1.0, "{spin:?}");
    // Held up by the hinge, where it was.
    assert!(dist(at(&scene, w), [0.0, 3.0, 0.0]) < 0.02, "{:?}", at(&scene, w));
    // A weak motor gets there slowly: torque 0.1 on inertia 0.1 is one
    // radian a second, each second.
    let mut scene = Scene::new();
    let w = ball(&mut scene, "Wheel", FxVec3::from_units(0, 3, 0), 0.5, true);
    scene.get_mut::<Rigidbody3D>(w).unwrap().angular_drag = Fx::ZERO;
    let mut j = Joint3D::new(JointKind::Hinge, "");
    j.axis = FxVec3::from_units(0, 0, 1);
    j.use_motor = true;
    j.motor_speed = Fx::from_px(180);
    j.motor_force = Fx::from_raw(26);
    scene.insert(w, j);
    for _ in 0..120 {
        step(&mut scene);
    }
    let spin = scene.get::<Rigidbody3D>(w).unwrap().angular_velocity.z.to_f32().to_radians();
    assert!((spin - 1.0).abs() < 0.1, "{spin}");
}

#[test]
fn a_fixed_joint_welds_two_bodies_so_they_fall_and_tumble_as_one() {
    for turns in [true, false] {
        let mut scene = Scene::new();
        floor(&mut scene);
        let mut make = |name: &str, x: i32| {
            let id = scene.spawn(name);
            scene.insert(id, Transform3D::at(FxVec3::from_units(x, 4, 0)));
            scene.insert(id, BoxCollider3D::default());
            let body = if turns { Rigidbody3D::turning() } else { Rigidbody3D::default() };
            scene.insert(id, body);
            id
        };
        let a = make("A", 0);
        let b = make("B", 1);
        scene.insert(b, Joint3D::new(JointKind::Fixed, "A"));
        if turns {
            scene.get_mut::<Rigidbody3D>(a).unwrap().angular_velocity =
                FxVec3::from_units(40, 0, 90);
        }
        let mut worst: f32 = 0.0;
        for _ in 0..480 {
            step(&mut scene);
            let (fa, fb) = (frame(&scene, a), frame(&scene, b));
            // B stays one unit along A's x, turned just as A is.
            let want = fa.origin + fa.basis.0[0];
            worst = worst.max(dist(want.to_f32(), fb.origin.to_f32()));
            for i in 0..3 {
                let along = fa.basis.0[i].dot(fb.basis.0[i]) as f32 / ONE as f32;
                assert!(along > 0.995, "axis {i} apart: {along}");
            }
        }
        assert!(worst < 0.04, "turns {turns}: drifted {worst}");
        // Landed together on the floor.
        for id in [a, b] {
            assert!(at(&scene, id)[1] < 1.6, "{:?}", at(&scene, id));
        }
    }
}

#[test]
fn a_distance_joint_keeps_within_its_range() {
    let mut scene = Scene::new();
    let b = ball(&mut scene, "Bob", FxVec3::from_units(1, 5, 0), 0.2, false);
    let mut j = Joint3D::new(JointKind::Distance, "");
    j.connected_anchor = FxVec3::from_units(0, 5, 0);
    j.min_distance = Fx::from_subpx(0, 128);
    j.max_distance = Fx::from_px(2);
    scene.insert(b, j);
    let mut longest: f32 = 0.0;
    for _ in 0..600 {
        step(&mut scene);
        longest = longest.max(dist(at(&scene, b), [0.0, 5.0, 0.0]));
    }
    // It fell slack, then the rope caught it and it swung.
    assert!(longest > 1.95 && longest < 2.03, "{longest}");
    // Pushed inwards, it stops at the shortest.
    let mut scene = Scene::new();
    let b = ball(&mut scene, "Bob", FxVec3::from_units(1, 5, 0), 0.2, false);
    let mut j = Joint3D::new(JointKind::Distance, "");
    j.connected_anchor = FxVec3::from_units(0, 5, 0);
    j.min_distance = Fx::from_subpx(0, 128);
    j.max_distance = Fx::from_px(2);
    scene.insert(b, j);
    let rb = scene.get_mut::<Rigidbody3D>(b).unwrap();
    rb.gravity_scale = Fx::ZERO;
    rb.velocity = FxVec3::from_units(-3, 0, 0);
    let mut shortest: f32 = 9.0;
    for _ in 0..240 {
        step(&mut scene);
        shortest = shortest.min(dist(at(&scene, b), [0.0, 5.0, 0.0]));
    }
    assert!(shortest > 0.47 && shortest < 0.53, "{shortest}");
}

#[test]
fn a_spring_bobs_then_settles_where_its_pull_meets_gravity() {
    let mut scene = Scene::new();
    let b = ball(&mut scene, "Bob", FxVec3::from_units(0, 4, 0), 0.2, false);
    let mut j = Joint3D::new(JointKind::Spring, "");
    j.connected_anchor = FxVec3::from_units(0, 5, 0);
    j.spring = Fx::from_px(50);
    j.damper = Fx::ONE;
    scene.insert(b, j);
    // Rest length one; stretched by m g / k = 0.196.
    let rest = 4.0 - 9.81 / 50.0;
    let mut crossings = 0;
    let mut lowest: f32 = 9.0;
    let mut above = true;
    for _ in 0..360 {
        step(&mut scene);
        let y = at(&scene, b)[1];
        lowest = lowest.min(y);
        if (y > rest) != above {
            crossings += 1;
            above = y > rest;
        }
    }
    assert!(crossings >= 4, "bobbed past its rest {crossings} times");
    assert!(lowest < rest - 0.12, "overshot to {lowest}");
    for _ in 0..840 {
        step(&mut scene);
    }
    let y = at(&scene, b)[1];
    assert!((y - rest).abs() < 0.01, "settled at {y}, not {rest}");
    let force = joint(&scene, b).force;
    assert!((force.y.to_f32() - 9.81).abs() < 0.1, "holds the weight: {force:?}");
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Rope {
    heard: Vec<String>,
    values: Vec<i64>,
    pull: FxVec3,
    ticks: u32,
    /// Cut it (with `break_joint3d`) at this tick, if not zero.
    cut_at: u32,
}

impl Behaviour<World> for Rope {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let pull = ctx.joint_force3d(me);
        let state = ctx.get_mut::<Self>(me).unwrap();
        state.ticks += 1;
        state.pull = pull;
        let cut = state.cut_at != 0 && state.ticks == state.cut_at;
        if cut {
            ctx.break_joint3d(me);
        }
    }

    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        if let Message::Custom { name, value } = &msg.body {
            let state = ctx.get_mut::<Self>(me).unwrap();
            state.heard.push(name.clone());
            state.values.push(*value);
        }
    }
}

fn hanging(break_force: i32, cut_at: u32) -> (World, ObjectId) {
    let mut scene = Scene::new();
    let b = ball(&mut scene, "Bob", FxVec3::from_units(0, 4, 0), 0.2, true);
    let mut j = Joint3D::new(JointKind::Ball, "");
    j.anchor = FxVec3::from_units(0, 1, 0);
    j.break_force = Fx::from_px(break_force);
    scene.insert(b, j);
    scene.insert(b, Rope { cut_at, ..Default::default() });
    (World::new(scene), b)
}

fn behaviours() -> Behaviours<World> {
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Rope>();
    behaviours
}

#[test]
fn too_much_force_breaks_a_joint_and_sends_joint_break() {
    let behaviours = behaviours();
    let schedule = schedule();
    // Weight 9.81 against a joint that takes 5: it breaks straight away.
    let (mut world, b) = hanging(5, 0);
    for _ in 0..60 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    let rope = world.scene.get::<Rope>(b).unwrap().clone();
    assert_eq!(rope.heard.len(), 1, "{:?}", rope.heard);
    assert_eq!(rope.heard[0], "JointBreak");
    assert!((9..=10).contains(&rope.values[0]), "{:?}", rope.values);
    assert!(joint(&world.scene, b).broken);
    assert!(at(&world.scene, b)[1] < 3.0, "fell once it broke");
    // One that takes 50 holds, and scripts read its pull.
    let (mut world, b) = hanging(50, 0);
    for _ in 0..60 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    let rope = world.scene.get::<Rope>(b).unwrap().clone();
    assert!(rope.heard.is_empty(), "{:?}", rope.heard);
    assert!((rope.pull.y.to_f32() - 9.81).abs() < 0.2, "{:?}", rope.pull);
    assert!(rope.pull.x.to_f32().abs() < 0.1, "{:?}", rope.pull);
    // A script cuts it: it falls, with no message.
    let (mut world, b) = hanging(0, 30);
    for _ in 0..90 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    assert!(joint(&world.scene, b).broken);
    assert!(world.scene.get::<Rope>(b).unwrap().heard.is_empty());
    assert!(at(&world.scene, b)[1] < 3.5, "{:?}", at(&world.scene, b));
}

#[test]
fn connected_bodies_pass_through_each_other_unless_collision_is_enabled() {
    for enable in [false, true] {
        let mut scene = Scene::new();
        let mut make = |name: &str, x: f32| {
            let id = scene.spawn(name);
            scene.insert(id, Transform3D::at(v(x, 2.0, 0.0)));
            scene.insert(id, BoxCollider3D::default());
            let mut body = Rigidbody3D::default();
            body.gravity_scale = Fx::ZERO;
            scene.insert(id, body);
            id
        };
        let a = make("A", 0.0);
        let b = make("B", 0.5);
        let mut j = Joint3D::new(JointKind::Distance, "A");
        j.max_distance = Fx::from_px(5);
        j.enable_collision = enable;
        scene.insert(b, j);
        let mut touched = false;
        for _ in 0..60 {
            touched |= !step(&mut scene).is_empty();
        }
        let gap = dist(at(&scene, a), at(&scene, b));
        if enable {
            assert!(gap > 0.98, "pushed apart: {gap}");
            assert!(touched);
        } else {
            assert!((gap - 0.5).abs() < 0.001, "left overlapping: {gap}");
            assert!(!touched, "no contact reported between them");
        }
    }
}

fn hash(world: &World) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    world.hash(&mut h);
    h.finish()
}

fn jointed_world() -> World {
    let mut scene = Scene::new();
    floor(&mut scene);
    chain(&mut scene, true);
    let d = door(&mut scene);
    scene.get_mut::<Transform3D>(d).unwrap().position = FxVec3::from_units(-4, 1, 0);
    let j = scene.get_mut::<Joint3D>(d).unwrap();
    j.use_motor = true;
    j.motor_speed = Fx::from_px(90);
    j.motor_force = Fx::from_px(5);
    let s = ball(&mut scene, "Spring", FxVec3::from_units(4, 3, 0), 0.3, true);
    let mut j = Joint3D::new(JointKind::Spring, "");
    j.connected_anchor = FxVec3::from_units(4, 5, 1);
    scene.insert(s, j);
    World::new(scene)
}

#[test]
fn joints_replay_exactly_from_a_checkpoint_and_a_saved_scene() {
    let behaviours = Behaviours::new();
    let schedule = schedule();
    let run = |ticks: u32| {
        let mut w = jointed_world();
        for _ in 0..ticks {
            w.step(InputFrame::default(), &behaviours, &schedule);
        }
        w
    };
    assert_eq!(hash(&run(300)), hash(&run(300)));
    let mut world = run(150);
    let mut replay = world.clone();
    let mut registry = ComponentRegistry::new();
    register_builtins(&mut registry);
    let mut saved = World::new(Scene::from_ron(&world.scene.to_ron().unwrap(), &registry).unwrap());
    for _ in 0..150 {
        for w in [&mut world, &mut replay, &mut saved] {
            w.step(InputFrame::default(), &behaviours, &schedule);
        }
    }
    assert_eq!(hash(&world), hash(&replay));
    assert_eq!(world, replay);
    assert_eq!(world.scene, saved.scene, "joint rest state must survive saving");
}

#[test]
fn a_broken_joint_leaves_the_scene_as_if_it_had_none() {
    let build = |with_joint: bool| {
        let mut scene = Scene::new();
        floor(&mut scene);
        let a = ball(&mut scene, "A", FxVec3::from_units(0, 3, 0), 0.5, true);
        let b = ball(&mut scene, "B", v(0.3, 5.0, 0.2), 0.5, false);
        scene.get_mut::<Rigidbody3D>(a).unwrap().velocity = FxVec3::from_units(1, 0, 0);
        if with_joint {
            let mut j = Joint3D::new(JointKind::Fixed, "A");
            j.broken = true;
            scene.insert(b, j);
        }
        for _ in 0..300 {
            step(&mut scene);
        }
        [a, b].map(|id| {
            (scene.get::<Rigidbody3D>(id).unwrap().clone(), scene.get::<Transform3D>(id).cloned())
        })
    };
    assert_eq!(build(true), build(false));
}

#[test]
fn the_hinged_door_preset_swings_open_to_its_limit() {
    let mut scene = Scene::new();
    crate::scene3d::create(&mut scene, "3D Object/Physics/Floor", None);
    let d = crate::scene3d::create(&mut scene, "3D Object/Physics/Hinged Door", None).unwrap();
    scene.get_mut::<Rigidbody3D>(d).unwrap().angular_velocity = FxVec3::from_units(0, -400, 0);
    for _ in 0..240 {
        step(&mut scene);
    }
    let t = scene.get::<Transform3D>(d).unwrap();
    assert!((t.rotation.y.to_f32() + 90.0).abs() < 4.0, "{t:?}");
    assert!((t.position.y.to_f32() - 1.125).abs() < 0.02, "hangs on its hinge: {t:?}");
}
