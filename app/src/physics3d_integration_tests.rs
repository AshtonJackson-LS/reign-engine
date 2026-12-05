//! Exercise 3D physics through the same schedule and script API as games.
use std::hash::{Hash, Hasher};

use reign::behaviour::Behaviours;
use reign::core::InputFrame;
use reign::scene::ComponentRegistry;

use crate::components::register_builtins;
use crate::prelude::*;
use crate::runtime::schedule;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Listener3D {
    heard: Vec<String>,
}

impl Behaviour<World> for Listener3D {
    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        let event = match msg.body {
            Message::CollisionEnter(_) => "collision enter",
            Message::CollisionExit(_) => "collision exit",
            Message::TriggerEnter(_) => "trigger enter",
            Message::TriggerExit(_) => "trigger exit",
            _ => return,
        };
        ctx.get_mut::<Self>(me).unwrap().heard.push(event.into());
    }
}

fn hash(world: &World) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    world.hash(&mut h);
    h.finish()
}

#[test]
fn mixed_2d_and_3d_contacts_deliver_one_enter_and_exit_per_pair() {
    let mut scene = Scene::new();
    let a = scene.spawn("Moving");
    let b = scene.spawn("Scenery");
    for id in [a, b] {
        scene.insert(id, Listener3D::default());
        scene.insert(id, Transform3D::default());
        scene.insert(id, BoxCollider3D::default());
        scene.insert(id, BoxCollider::sized(2, 2));
    }
    scene.insert(a, Rigidbody { body_type: BodyType::Kinematic, ..Default::default() });
    let mut body = Rigidbody3D::default();
    body.body_type = BodyType::Kinematic;
    scene.insert(a, body);
    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Listener3D>();
    let schedule = schedule();
    for _ in 0..2 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    for id in [a, b] {
        assert_eq!(world.scene.get::<Listener3D>(id).unwrap().heard, ["collision enter"]);
    }
    assert_eq!(world.touching(a), [b]);
    // Removing just one dimension must not end the surviving contact.
    world.scene.get_mut::<Transform3D>(a).unwrap().position = FxVec3::from_units(10, 0, 0);
    world.step(InputFrame::default(), &behaviours, &schedule);
    assert_eq!(world.scene.get::<Listener3D>(a).unwrap().heard, ["collision enter"]);
    world.scene.set_world_position(a, FxVec2::from_px(10, 0));
    world.step(InputFrame::default(), &behaviours, &schedule);
    for id in [a, b] {
        assert_eq!(
            world.scene.get::<Listener3D>(id).unwrap().heard,
            ["collision enter", "collision exit"]
        );
    }
    assert!(world.touching(a).is_empty());
}

#[test]
fn triggers_enter_exit_and_replay_through_the_runtime() {
    let mut scene = Scene::new();
    let a = scene.spawn("Actor");
    let b = scene.spawn("Trigger");
    for id in [a, b] {
        scene.insert(id, Transform3D::default());
        scene.insert(id, Listener3D::default());
    }
    let mut body = Rigidbody3D::default();
    body.body_type = BodyType::Kinematic;
    scene.insert(a, body);
    scene.insert(a, SphereCollider3D::default());
    scene.insert(b, BoxCollider3D { is_trigger: true, ..Default::default() });
    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Listener3D>();
    let schedule = schedule();
    world.step(InputFrame::default(), &behaviours, &schedule);
    let checkpoint = world.clone();
    let leave = |w: &mut World| {
        w.scene.get_mut::<Transform3D>(a).unwrap().position = FxVec3::from_units(10, 0, 0);
        w.step(InputFrame::default(), &behaviours, &schedule);
    };
    leave(&mut world);
    for id in [a, b] {
        assert_eq!(
            world.scene.get::<Listener3D>(id).unwrap().heard,
            ["trigger enter", "trigger exit"]
        );
    }
    let mut replay = checkpoint;
    leave(&mut replay);
    assert_eq!(hash(&world), hash(&replay));
    assert_eq!(world, replay);
}

#[test]
fn falling_body_and_fractional_motion_survive_rollback_and_scene_save() {
    let mut scene = Scene::new();
    let floor = scene.spawn("Floor");
    scene.insert(floor, Transform3D::at(FxVec3::from_units(0, -1, 0)));
    scene
        .insert(floor, BoxCollider3D { size: FxVec3::from_units(20, 1, 20), ..Default::default() });
    let ball = scene.spawn("Ball");
    scene.insert(ball, Transform3D::at(FxVec3::from_units(0, 3, 0)));
    scene.insert(ball, SphereCollider3D::default());
    scene.insert(ball, Rigidbody3D::default());
    let slow = scene.spawn("Slow");
    scene.insert(slow, Transform3D::at(FxVec3::from_units(20, 0, 0)));
    let mut body = Rigidbody3D::default();
    body.gravity_scale = Fx::ZERO;
    body.velocity.x = Fx::from_raw(26); // ~0.1 units/s: below Fx's per-tick precision.
    scene.insert(slow, body);
    let mut world = World::new(scene);
    let behaviours = Behaviours::new();
    let schedule = schedule();
    for _ in 0..17 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    let mut replay = world.clone();
    let mut registry = ComponentRegistry::new();
    register_builtins(&mut registry);
    let mut saved = World::new(Scene::from_ron(&world.scene.to_ron().unwrap(), &registry).unwrap());
    for _ in 17..600 {
        for w in [&mut world, &mut replay, &mut saved] {
            w.step(InputFrame::default(), &behaviours, &schedule);
        }
        assert_eq!(hash(&world), hash(&replay));
        assert_eq!(
            world.scene, saved.scene,
            "hidden fractional carries must survive serialization"
        );
    }
    assert!(world.scene.get::<Rigidbody3D>(ball).unwrap().grounded);
    assert!(world.scene.get::<Transform3D>(ball).unwrap().position.y.abs() <= Fx::from_raw(4));
    let travelled = world.scene.get::<Transform3D>(slow).unwrap().position.x - Fx::from_px(20);
    assert!((travelled - Fx::from_raw(130)).abs() <= Fx::from_raw(3), "{travelled:?}");
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct QueryWalker3D {
    hits: u32,
}

impl Behaviour<World> for QueryWalker3D {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let wall = ctx.find("Wall").unwrap();
        let at = ctx.world_position3d(me);
        let hit = ctx
            .raycast3d(at, FxVec3::from_units(2, 0, 0), Fx::from_px(10), u32::MAX, false)
            .unwrap();
        assert_eq!(hit.object, wall);
        assert!(hit.normal.x < Fx::ZERO);
        assert!(hit.distance > Fx::ZERO);
        let moved = ctx.move_and_slide3d(me, FxVec3::from_units(120, 0, 12));
        assert!(!moved.grounded);
        ctx.get_mut::<Self>(me).unwrap().hits += 1;
    }
}

#[test]
fn script_queries_hit_a_wall_and_slide_along_it() {
    let mut scene = Scene::new();
    let actor = scene.spawn("Walker");
    scene.insert(actor, Transform3D::default());
    scene.insert(actor, SphereCollider3D::default());
    let mut body = Rigidbody3D::default();
    body.body_type = BodyType::Kinematic;
    scene.insert(actor, body);
    scene.insert(actor, QueryWalker3D::default());
    let wall = scene.spawn("Wall");
    scene.insert(wall, Transform3D::at(FxVec3::from_units(2, 0, 0)));
    scene.insert(wall, BoxCollider3D { size: FxVec3::from_units(1, 10, 20), ..Default::default() });
    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<QueryWalker3D>();
    let schedule = schedule();
    for _ in 0..5 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    let at = world.scene.get::<Transform3D>(actor).unwrap().position;
    assert!(at.x <= Fx::ONE + Fx::from_raw(2), "{at:?}");
    assert!(at.z >= Fx::from_raw(120), "sliding must preserve tangential movement: {at:?}");
    assert_eq!(world.scene.get::<QueryWalker3D>(actor).unwrap().hits, 5);
}

#[test]
fn a_solid_and_trigger_pair_has_both_events_but_one_touching_object() {
    let mut scene = Scene::new();
    let a = scene.spawn("Actor");
    let b = scene.spawn("Zone");
    for id in [a, b] {
        scene.insert(id, Transform3D::default());
        scene.insert(id, BoxCollider3D { is_trigger: true, ..Default::default() });
        scene.insert(id, BoxCollider::sized(2, 2));
        scene.insert(id, Listener3D::default());
    }
    scene.insert(a, Rigidbody { body_type: BodyType::Kinematic, ..Default::default() });
    let mut body = Rigidbody3D::default();
    body.body_type = BodyType::Kinematic;
    scene.insert(a, body);
    let mut world = World::new(scene);
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Listener3D>();
    world.step(InputFrame::default(), &behaviours, &schedule());
    for id in [a, b] {
        assert_eq!(
            world.scene.get::<Listener3D>(id).unwrap().heard,
            ["collision enter", "trigger enter"]
        );
    }
    assert_eq!(world.touching(a), [b]);
    assert_eq!(world.touching(b), [a]);
}

/// Spins itself up about y for half a second with `add_torque3d`, pushes
/// itself sideways off centre with `add_force_at3d`, then reads its spin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Spinner3D {
    ticks: u32,
    spin: FxVec3,
}

impl Behaviour<World> for Spinner3D {
    fn fixed_update(ctx: &mut Ctx, me: ObjectId) {
        let ticks = ctx.get::<Self>(me).unwrap().ticks;
        if ticks < 60 {
            ctx.add_torque3d(me, FxVec3::from_units(0, 2, 0));
        }
        if ticks == 90 {
            // Pushed along +x at a point above its middle: it tips about -z
            // as it slides.
            let at = ctx.world_position3d(me) + FxVec3::from_units(0, 1, 0);
            ctx.add_force_at3d(me, FxVec3::from_units(120, 0, 0), at);
            ctx.add_force3d(me, FxVec3::from_units(0, 0, 120));
        }
        let spin = ctx.angular_velocity3d(me);
        let me_state = ctx.get_mut::<Self>(me).unwrap();
        me_state.ticks += 1;
        me_state.spin = spin;
    }
}

fn spinning_world() -> (World, ObjectId) {
    let mut scene = Scene::new();
    let floor = scene.spawn("Floor");
    scene.insert(floor, Transform3D::at(FxVec3::from_units(0, -1, 0)));
    scene
        .insert(floor, BoxCollider3D { size: FxVec3::from_units(40, 1, 40), ..Default::default() });
    let c = scene.spawn("Crate");
    scene.insert(c, Transform3D::at(FxVec3::from_units(0, 2, 0)));
    scene.insert(c, BoxCollider3D::default());
    let mut body = Rigidbody3D::turning();
    body.gravity_scale = Fx::ZERO;
    body.angular_drag = Fx::ZERO;
    scene.insert(c, body);
    scene.insert(c, Spinner3D::default());
    let ball = scene.spawn("Ball");
    scene.insert(ball, Transform3D::at(FxVec3::from_units(3, 0, 0)));
    scene.insert(ball, SphereCollider3D::default());
    let mut rolling = Rigidbody3D::turning();
    rolling.velocity = FxVec3::from_units(0, 0, 2);
    scene.insert(ball, rolling);
    (World::new(scene), c)
}

#[test]
fn scripts_spin_bodies_with_torque_and_forces_and_replay_exactly() {
    let (mut world, c) = spinning_world();
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Spinner3D>();
    let schedule = schedule();
    for _ in 0..61 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    // Torque 2 for half a second on inertia 1/6: 6 radians a second.
    let spin = world.scene.get::<Spinner3D>(c).unwrap().spin;
    assert!((spin.y.to_f32().to_radians() - 6.0).abs() < 0.1, "{spin:?}");
    assert!(world.scene.get::<Transform3D>(c).unwrap().rotation.y != Fx::ZERO);
    let checkpoint = world.clone();
    for _ in 0..60 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    let rb = world.scene.get::<Rigidbody3D>(c).unwrap().clone();
    assert!(rb.velocity.x > Fx::ZERO && rb.velocity.z > Fx::ZERO, "{:?}", rb.velocity);
    assert!(rb.angular_velocity.z < Fx::ZERO, "tipped by the push above its middle: {rb:?}");
    // From the checkpoint, a replay ends in the same world.
    let mut replay = checkpoint;
    for _ in 0..60 {
        replay.step(InputFrame::default(), &behaviours, &schedule);
    }
    assert_eq!(hash(&world), hash(&replay));
    assert_eq!(world, replay);
    // And through a saved scene, exact orientation and spin included.
    let mut registry = ComponentRegistry::new();
    register_builtins(&mut registry);
    registry.register::<Spinner3D>();
    let mut saved = World::new(Scene::from_ron(&world.scene.to_ron().unwrap(), &registry).unwrap());
    for _ in 0..120 {
        for w in [&mut world, &mut saved] {
            w.step(InputFrame::default(), &behaviours, &schedule);
        }
    }
    assert_eq!(world.scene, saved.scene);
    // Two fresh runs agree.
    let run = || {
        let (mut w, _) = spinning_world();
        for _ in 0..300 {
            w.step(InputFrame::default(), &behaviours, &schedule);
        }
        hash(&w)
    };
    assert_eq!(run(), run());
}
