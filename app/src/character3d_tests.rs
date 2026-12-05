//! CharacterController3D and PlayerController3D: walking, steps, slopes,
//! platforms, pushing, jumping, the camera and determinism.

use std::hash::{Hash, Hasher};

use reign::behaviour::{Behaviour, Behaviours, Envelope};
use reign::core::{Button, InputFrame};

use super::*;
use crate::physics3d::{BoxCollider3D, step};
use crate::runtime::{World, register_builtin_behaviours, schedule};
use crate::scene3d::Camera3D;

const SPEED: P = 3 * ONE;

fn floor(scene: &mut Scene) -> ObjectId {
    let id = scene.spawn("Floor");
    scene.insert(id, Transform3D::at(FxVec3::from_units(0, -1, 0)));
    scene.insert(id, BoxCollider3D { size: FxVec3::from_units(60, 2, 60), ..Default::default() });
    id
}

fn block(scene: &mut Scene, name: &str, at: FxVec3, size: FxVec3) -> ObjectId {
    let id = scene.spawn(name);
    scene.insert(id, Transform3D::at(at));
    scene.insert(id, BoxCollider3D { size, ..Default::default() });
    id
}

/// A ramp rising towards +x at `degrees`, its top surface through the
/// origin.
fn ramp(scene: &mut Scene, degrees: i32) -> ObjectId {
    let id = scene.spawn("Ramp");
    let rotation = FxVec3::from_units(0, 0, degrees);
    // The box's centre half its thickness below the surface.
    let down = FxVec3::new(Fx::ZERO, -Fx::ONE, Fx::ZERO).rotated_deg(rotation);
    scene.insert(id, Transform3D { position: down, rotation, ..Default::default() });
    scene.insert(id, BoxCollider3D { size: FxVec3::from_units(40, 2, 10), ..Default::default() });
    id
}

/// A controller with its feet at `at`.
fn character(scene: &mut Scene, at: FxVec3) -> ObjectId {
    let id = scene.spawn("Player");
    scene.insert(id, Transform3D::at(at));
    let centre = FxVec3::new(Fx::ZERO, Fx::ONE, Fx::ZERO);
    scene.insert(id, CharacterController3D { center: centre, ..Default::default() });
    id
}

fn pos(scene: &Scene, id: ObjectId) -> [f32; 3] {
    scene.get::<Transform3D>(id).unwrap().position.to_f32()
}

fn grounded(scene: &Scene, id: ObjectId) -> bool {
    scene.get::<CharacterController3D>(id).unwrap().grounded
}

/// One tick of walking at `v` (units a second) with gravity, as
/// `simple_move3d` does, then physics and platforms.
fn walk(scene: &mut Scene, id: ObjectId, v: P3, fall: &mut P) -> Outcome {
    if grounded(scene, id) && *fall < 0 {
        *fall = 0;
    }
    *fall -= GRAVITY / HZ;
    let out = move_precise(scene, id, P3::new(v.x / HZ, *fall / HZ, v.z / HZ));
    if out.grounded {
        *fall = 0;
    }
    step(scene);
    carry(scene);
    out
}

fn walk_for(scene: &mut Scene, id: ObjectId, v: P3, ticks: u32) -> Vec<Outcome> {
    let mut fall = 0;
    (0..ticks).map(|_| walk(scene, id, v, &mut fall)).collect()
}

#[test]
fn walks_on_flat_ground() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let me = character(&mut scene, FxVec3::ZERO);
    let outs = walk_for(&mut scene, me, P3::new(SPEED, 0, 0), 120);
    let [x, y, z] = pos(&scene, me);
    assert!((x - 3.0).abs() < 0.02, "{x}");
    assert!(y.abs() < 0.01 && z == 0.0, "{y} {z}");
    assert!(outs.iter().all(|o| o.grounded && o.flags == CharacterController3D::BELOW));
    let c = scene.get::<CharacterController3D>(me).unwrap();
    assert!((c.velocity.x.to_f32() - 3.0).abs() < 0.02, "{:?}", c.velocity);
}

#[test]
fn steps_up_a_low_step_but_not_a_high_wall() {
    for (height, climbs) in [(77, true), (154, false)] {
        let mut scene = Scene::new();
        floor(&mut scene);
        // Its near face at x = 1.
        let h = Fx::from_raw(height);
        block(
            &mut scene,
            "Step",
            FxVec3::new(Fx::from_px(6), h / 2, Fx::ZERO),
            FxVec3::new(Fx::from_px(10), h, Fx::from_px(10)),
        );
        let me = character(&mut scene, FxVec3::ZERO);
        walk_for(&mut scene, me, P3::new(SPEED, 0, 0), 120);
        let [x, y, _] = pos(&scene, me);
        if climbs {
            assert!(x > 2.8 && (y - h.to_f32()).abs() < 0.01, "up onto the step: {x} {y}");
            assert!(grounded(&scene, me));
        } else {
            assert!((x - 0.5).abs() < 0.01 && y.abs() < 0.01, "stopped by the wall: {x} {y}");
            let c = scene.get::<CharacterController3D>(me).unwrap();
            assert_eq!(
                c.collision_flags & CharacterController3D::SIDES,
                CharacterController3D::SIDES
            );
        }
    }
}

#[test]
fn slides_down_slopes_too_steep_and_stands_on_gentle_ones() {
    for (degrees, slides) in [(60, true), (30, false)] {
        let mut scene = Scene::new();
        ramp(&mut scene, degrees);
        // Above the ramp a little up it; it drops onto it first.
        let x = Fx::from_px(2);
        let up = 2.0 * (degrees as f32).to_radians().tan() + 0.8;
        let y = Fx::from_raw((up * 256.0) as i32);
        let me = character(&mut scene, FxVec3::new(x, y, Fx::ZERO));
        walk_for(&mut scene, me, P3::ZERO, 90);
        let start = pos(&scene, me);
        walk_for(&mut scene, me, P3::ZERO, 120);
        let end = pos(&scene, me);
        if slides {
            assert!(end[1] < start[1] - 1.0 && end[0] < start[0] - 0.5, "{start:?} {end:?}");
            assert!(!grounded(&scene, me));
        } else {
            assert!((end[0] - start[0]).abs() < 0.005, "{start:?} {end:?}");
            assert!((end[1] - start[1]).abs() < 0.005, "{start:?} {end:?}");
            assert!(grounded(&scene, me));
        }
    }
}

#[test]
fn walks_up_a_walkable_slope_but_not_a_steep_one() {
    for (degrees, climbs) in [(30, true), (60, false)] {
        let mut scene = Scene::new();
        floor(&mut scene);
        let r = ramp(&mut scene, degrees);
        // The ramp starts at x = 2.
        scene.get_mut::<Transform3D>(r).unwrap().position.x += Fx::from_px(2);
        let me = character(&mut scene, FxVec3::ZERO);
        walk_for(&mut scene, me, P3::new(SPEED, 0, 0), 240);
        let [x, y, _] = pos(&scene, me);
        if climbs {
            assert!(y > 1.5 && x > 4.5, "up the slope: {x} {y}");
        } else {
            assert!(y < 0.5 && x < 2.0, "kept off it: {x} {y}");
        }
    }
}

#[test]
fn walks_down_a_gentle_slope_without_hopping() {
    let mut scene = Scene::new();
    ramp(&mut scene, 25);
    let me = character(&mut scene, FxVec3::new(Fx::from_px(8), Fx::from_px(5), Fx::ZERO));
    walk_for(&mut scene, me, P3::ZERO, 120);
    assert!(grounded(&scene, me));
    let outs = walk_for(&mut scene, me, P3::new(-4 * ONE, 0, 0), 180);
    assert!(outs.iter().all(|o| o.grounded), "on the ground every tick");
    // And straight down the steps of a staircase.
    let mut scene = Scene::new();
    floor(&mut scene);
    for i in 0..4 {
        let h = Fx::from_raw(64 * (4 - i));
        block(
            &mut scene,
            "Stair",
            FxVec3::new(Fx::from_px(i), h / 2, Fx::ZERO),
            FxVec3::new(Fx::ONE, h, Fx::from_px(4)),
        );
    }
    let me = character(&mut scene, FxVec3::new(Fx::ZERO, Fx::ONE, Fx::ZERO));
    walk_for(&mut scene, me, P3::ZERO, 120);
    let outs = walk_for(&mut scene, me, P3::new(2 * ONE, 0, 0), 270);
    assert!(outs.iter().all(|o| o.grounded), "down the stairs on the ground");
    assert!(pos(&scene, me)[1].abs() < 0.01);
}

#[test]
fn rides_a_moving_platform() {
    let mut scene = Scene::new();
    let platform = block(
        &mut scene,
        "Platform",
        FxVec3::new(Fx::ZERO, -Fx::from_subpx(0, 128), Fx::ZERO),
        FxVec3::new(Fx::from_px(4), Fx::ONE, Fx::from_px(4)),
    );
    let rb = Rigidbody3D {
        velocity: FxVec3::new(Fx::from_px(2), Fx::ONE, Fx::ZERO),
        ..Rigidbody3D::of(BodyType::Kinematic)
    };
    scene.insert(platform, rb);
    let me = character(&mut scene, FxVec3::ZERO);
    let outs = walk_for(&mut scene, me, P3::ZERO, 120);
    let [px, py, _] = pos(&scene, platform);
    let [x, y, _] = pos(&scene, me);
    assert!((px - 2.0).abs() < 0.01 && (py - 0.5).abs() < 0.01, "{px} {py}");
    assert!((x - 2.0).abs() < 0.02, "carried along: {x}");
    assert!((y - 1.0).abs() < 0.03, "and up: {y}");
    assert!(outs.iter().skip(1).all(|o| o.grounded));
}

#[test]
fn pushes_a_dynamic_crate() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let c = block(
        &mut scene,
        "Crate",
        FxVec3::new(Fx::from_px(2), Fx::from_subpx(0, 128), Fx::ZERO),
        FxVec3::ONE,
    );
    scene.insert(c, Rigidbody3D::default());
    let me = character(&mut scene, FxVec3::ZERO);
    let outs = walk_for(&mut scene, me, P3::new(SPEED, 0, 0), 240);
    let cx = pos(&scene, c)[0];
    let x = pos(&scene, me)[0];
    assert!(cx > 5.0, "pushed along: {cx}");
    assert!(x > 4.0 && x < cx - 0.9, "behind it: {x} {cx}");
    assert!(outs.iter().any(|o| o.hits.iter().any(|(id, _)| *id == c)));
    // Heavier crates move slower.
    let mut scene = Scene::new();
    floor(&mut scene);
    let c = block(
        &mut scene,
        "Crate",
        FxVec3::new(Fx::from_px(2), Fx::from_subpx(0, 128), Fx::ZERO),
        FxVec3::ONE,
    );
    scene.insert(c, Rigidbody3D { mass: Fx::from_px(4), ..Default::default() });
    let me = character(&mut scene, FxVec3::ZERO);
    walk_for(&mut scene, me, P3::new(SPEED, 0, 0), 240);
    assert!(pos(&scene, c)[0] < cx - 1.0, "{}", pos(&scene, c)[0]);
}

#[test]
fn other_bodies_meet_it_as_a_capsule() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let me = character(&mut scene, FxVec3::ZERO);
    let ball = scene.spawn("Ball");
    scene.insert(ball, Transform3D::at(FxVec3::from_units(0, 5, 0)));
    scene.insert(ball, crate::physics3d::SphereCollider3D::default());
    scene.insert(ball, Rigidbody3D::default());
    for _ in 0..240 {
        step(&mut scene);
    }
    // Rests on (or rolls off) the top of its head, never inside it.
    let [bx, by, _] = pos(&scene, ball);
    assert!(by > 2.4 || bx.abs() > 0.9, "{bx} {by}");
    let _ = me;
}

// Through the runtime: the player controller, the camera and messages.

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Hits {
    seen: Vec<u32>,
}

impl Behaviour<World> for Hits {
    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        if let Some(other) = msg.body.controller_collider_hit() {
            let h = ctx.game.scene.get_mut::<Hits>(me).unwrap();
            if !h.seen.contains(&other.index) {
                h.seen.push(other.index);
            }
        }
    }
}

struct Run {
    world: World,
    behaviours: Behaviours<World>,
    schedule: reign::behaviour::Schedule<World>,
}

impl Run {
    fn new(scene: Scene) -> Run {
        let mut behaviours = Behaviours::new();
        register_builtin_behaviours(&mut behaviours);
        behaviours.behaviour::<Hits>();
        Run { world: World::new(scene), behaviours, schedule: schedule() }
    }

    fn tick(&mut self, buttons: &[Button]) {
        let bits = buttons.iter().fold(0, |b, &x| b | x as u16);
        self.world.step(InputFrame::from_bits(bits), &self.behaviours, &self.schedule);
    }

    fn ticks(&mut self, n: u32, buttons: &[Button]) {
        for _ in 0..n {
            self.tick(buttons);
        }
    }
}

fn hash(world: &World) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    world.hash(&mut h);
    h.finish()
}

/// The menu's player on a floor, the camera beside it.
fn player_scene() -> (Scene, ObjectId, ObjectId) {
    let mut scene = Scene::new();
    floor(&mut scene);
    let me = crate::scene3d::create(&mut scene, "3D Object/Character/Third Person Player", None)
        .unwrap();
    let cam = scene.walk().into_iter().find(|&id| scene.has::<Camera3D>(id)).unwrap();
    scene.insert(me, Hits::default());
    (scene, me, cam)
}

#[test]
fn the_menu_player_walks_relative_to_the_camera() {
    let (mut scene, me, cam) = player_scene();
    // Turned to face -x: the camera starts behind it, so Up walks to -x.
    scene.get_mut::<Transform3D>(me).unwrap().rotation = FxVec3::from_units(0, 90, 0);
    let mut run = Run::new(scene.clone());
    run.ticks(120, &[Button::Up]);
    let [x, y, z] = pos(&run.world.scene, me);
    assert!(x < -3.5 && y.abs() < 0.01 && z.abs() < 0.01, "{x} {y} {z}");
    let p = run.world.scene.get::<PlayerController3D>(me).unwrap();
    assert_eq!(p.camera_yaw, Fx::from_px(90));
    // The camera is behind (+x) and above, looking at it.
    let [cx, cy, _] = pos(&run.world.scene, cam);
    assert!(cx > x + 4.0 && cy > 2.0, "{cx} {cy}");

    // Right walks the camera's right (-z here) and turns to face it,
    // with the camera staying put.
    let mut run = Run::new(scene);
    run.ticks(120, &[Button::Right]);
    let [x, _, z] = pos(&run.world.scene, me);
    assert!(z < -3.5 && x.abs() < 0.01, "{x} {z}");
    let yaw = run.world.scene.get::<Transform3D>(me).unwrap().rotation.y;
    assert_eq!(yaw, Fx::ZERO, "faces -z");
    assert_eq!(run.world.scene.get::<PlayerController3D>(me).unwrap().camera_yaw, Fx::from_px(90));
    // It heard about the floor.
    assert!(!run.world.scene.get::<Hits>(me).unwrap().seen.is_empty());
}

#[test]
fn jumps_as_high_as_it_says_with_coyote_time_and_buffering() {
    let (scene, me, _) = player_scene();
    let mut run = Run::new(scene.clone());
    run.ticks(10, &[]);
    run.tick(&[Button::Jump]);
    let mut top = 0f32;
    for _ in 0..120 {
        run.tick(&[]);
        top = top.max(pos(&run.world.scene, me)[1]);
    }
    assert!((top - 1.2).abs() < 0.02, "{top}");
    assert!(grounded(&run.world.scene, me));

    // Off a ledge: Jump a few ticks after leaving it still jumps, too late
    // doesn't.
    for (late, jumps) in [(6, true), (20, false)] {
        let mut scene = scene.clone();
        let f = scene.walk().into_iter().find(|&id| scene.name(id) == Some("Floor")).unwrap();
        // The floor ends at x = 0.25.
        scene.get_mut::<Transform3D>(f).unwrap().position.x = Fx::from_subpx(-29, -192);
        let mut run = Run::new(scene);
        run.ticks(5, &[]);
        let mut left = None;
        for t in 0..120 {
            run.tick(&[Button::Right]);
            if left.is_none() && !grounded(&run.world.scene, me) {
                left = Some(t);
                break;
            }
        }
        assert!(left.is_some());
        run.ticks(late - 1, &[Button::Right]);
        run.tick(&[Button::Right, Button::Jump]);
        let before = pos(&run.world.scene, me)[1];
        run.ticks(5, &[Button::Right]);
        let after = pos(&run.world.scene, me)[1];
        assert_eq!(after > before, jumps, "{late}: {before} -> {after}");
    }

    // Pressed just before landing, it jumps on landing.
    let mut scene = scene;
    scene.get_mut::<Transform3D>(me).unwrap().position.y = Fx::from_px(2);
    let mut run = Run::new(scene);
    let mut t = 0;
    while pos(&run.world.scene, me)[1] > 0.4 {
        run.tick(&[]);
        t += 1;
        assert!(t < 200);
    }
    // Still in the air, a few ticks from the ground.
    assert!(!grounded(&run.world.scene, me));
    run.tick(&[Button::Jump]);
    let (mut landed, mut landed_and_rose) = (false, false);
    for _ in 0..30 {
        run.tick(&[]);
        landed |= pos(&run.world.scene, me)[1] < 0.01;
        landed_and_rose |= landed && pos(&run.world.scene, me)[1] > 0.5;
    }
    assert!(landed_and_rose, "the buffered jump went off on landing");
}

#[test]
fn the_camera_stays_out_of_walls() {
    let (mut scene, me, cam) = player_scene();
    // A wall 2 units behind the player, between it and the camera.
    block(&mut scene, "Wall", FxVec3::from_units(0, 2, 2), FxVec3::from_units(20, 4, 1));
    let mut run = Run::new(scene);
    run.ticks(60, &[]);
    let [_, _, cz] = pos(&run.world.scene, cam);
    assert!(cz < 1.5, "in front of the wall: {cz}");
    let _ = me;
}

#[test]
fn first_person_turns_and_carries_the_camera() {
    let (mut scene, me, cam) = player_scene();
    scene.get_mut::<PlayerController3D>(me).unwrap().mode = PlayerMode::FirstPerson;
    let mut run = Run::new(scene);
    run.ticks(90, &[Button::Right]);
    run.ticks(60, &[Button::Up]);
    let yaw = run.world.scene.get::<Transform3D>(me).unwrap().rotation.y;
    assert_eq!(yaw, Fx::from_px(-90), "turned right");
    let [x, _, z] = pos(&run.world.scene, me);
    assert!(x > 1.5 && z.abs() < 0.05, "walked to +x: {x} {z}");
    let [cx, cy, _] = pos(&run.world.scene, cam);
    assert!((cx - x).abs() < 0.01 && (cy - 1.75).abs() < 0.01, "at its eyes: {cx} {cy}");
}

#[test]
fn players_replay_exactly() {
    let (mut scene, _, _) = player_scene();
    for i in 0..3 {
        let c = block(
            &mut scene,
            "Crate",
            FxVec3::new(Fx::from_px(i - 1), Fx::from_subpx(0, 128), Fx::from_px(-3)),
            FxVec3::ONE,
        );
        scene.insert(c, Rigidbody3D::turning());
    }
    let script = |t: u32| -> Vec<Button> {
        let mut b = Vec::new();
        if t < 300 {
            b.push(Button::Up);
        }
        if t == 100 || t == 250 {
            b.push(Button::Jump);
        }
        if (200..400).contains(&t) {
            b.push(Button::Right);
        }
        b
    };
    let play = |scene: Scene| {
        let mut run = Run::new(scene);
        let mut checkpoint = None;
        for t in 0..480 {
            if t == 240 {
                checkpoint = Some(run.world.clone());
            }
            run.tick(&script(t));
        }
        (run, checkpoint.unwrap())
    };
    let (a, checkpoint) = play(scene.clone());
    let (b, _) = play(scene);
    assert_eq!(hash(&a.world), hash(&b.world));
    assert!(a.world == b.world);
    let mut replay = Run::new(Scene::new());
    replay.world = checkpoint;
    for t in 240..480 {
        replay.tick(&script(t));
    }
    assert_eq!(hash(&a.world), hash(&replay.world));
    // And it survives a save and load mid-game.
    let mut registry = reign::scene::ComponentRegistry::new();
    crate::components::register_builtins(&mut registry);
    registry.register::<Hits>();
    let text = a.world.scene.to_ron().unwrap();
    let back = Scene::from_ron(&text, &registry).unwrap();
    assert!(back == a.world.scene);
}
