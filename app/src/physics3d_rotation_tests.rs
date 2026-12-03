//! Bodies that turn: rolling, tumbling, spin, torque and inertia.

use super::*;
use reign::physics::precise::Quat;

fn floor(scene: &mut Scene) -> ObjectId {
    let id = scene.spawn("Floor");
    scene.insert(id, Transform3D::at(FxVec3::from_units(0, -1, 0)));
    scene.insert(id, BoxCollider3D { size: FxVec3::from_units(40, 2, 40), ..Default::default() });
    id
}

fn turning() -> Rigidbody3D {
    Rigidbody3D { freeze_rotation: false, ..Default::default() }
}

fn ball(scene: &mut Scene, at: FxVec3) -> ObjectId {
    let id = scene.spawn("Ball");
    scene.insert(id, Transform3D::at(at));
    scene.insert(id, SphereCollider3D::default());
    scene.insert(id, turning());
    id
}

fn crate_at(scene: &mut Scene, at: FxVec3, size: FxVec3, rotation: FxVec3) -> ObjectId {
    let id = scene.spawn("Crate");
    scene.insert(id, Transform3D { rotation, ..Transform3D::at(at) });
    scene.insert(id, BoxCollider3D { size, ..Default::default() });
    scene.insert(id, turning());
    id
}

fn run(scene: &mut Scene, ticks: u32) {
    for _ in 0..ticks {
        step(scene);
    }
}

fn f(v: Fx) -> f32 {
    v.to_f32()
}

fn transform(scene: &Scene, id: ObjectId) -> Transform3D {
    scene.get::<Transform3D>(id).unwrap().clone()
}

fn body(scene: &Scene, id: ObjectId) -> Rigidbody3D {
    scene.get::<Rigidbody3D>(id).unwrap().clone()
}

#[test]
fn a_ball_rolls_down_a_slope_without_slipping() {
    let mut scene = Scene::new();
    let ramp = scene.spawn("Ramp");
    let tilt = Transform3D { rotation: FxVec3::from_units(0, 0, 20), ..Default::default() };
    scene.insert(ramp, tilt);
    scene.insert(ramp, BoxCollider3D { size: FxVec3::from_units(40, 1, 6), ..Default::default() });
    let b = ball(&mut scene, FxVec3::from_units(4, 3, 0));
    run(&mut scene, 120);
    let start = transform(&scene, b).position;
    let v0 = body(&scene, b).velocity;
    run(&mut scene, 60);
    let rb = body(&scene, b);
    let v = FxVec3::new(rb.velocity.x, rb.velocity.y, Fx::ZERO).length();
    // Rolling to the left (-x) down a ramp rising to the right spins it
    // about +z.
    assert!(rb.velocity.x < Fx::ZERO, "{:?}", rb.velocity);
    assert!(rb.angular_velocity.z > Fx::ZERO, "{:?}", rb.angular_velocity);
    // v = omega r, with r = 0.5.
    let omega = f(rb.angular_velocity.z).to_radians();
    assert!((f(v) - omega * 0.5).abs() < 0.03 * f(v), "v {} vs omega r {}", f(v), omega * 0.5);
    // Rolling, a ball speeds up at 5/7 g sin(angle), not the g sin(angle)
    // of sliding without friction.
    let dv = f((rb.velocity - v0).length()) / 0.5;
    let rolling = 9.81 * 20f32.to_radians().sin() * 5.0 / 7.0;
    assert!((dv - rolling).abs() < 0.05 * rolling, "accelerates at {dv}, rolling is {rolling}");
    assert!(transform(&scene, b).position.x < start.x);
}

#[test]
fn a_box_dropped_on_its_corner_or_edge_tumbles_and_settles_flat() {
    // On a corner, and balanced exactly on an edge (where it must not
    // fall asleep, but tip over).
    for (x, y, z) in [(40, 10, 35), (45, 45, 0), (0, 0, 45)] {
        let mut scene = Scene::new();
        floor(&mut scene);
        let rotation = FxVec3::from_units(x, y, z);
        let c = crate_at(&mut scene, FxVec3::from_units(0, 3, 0), FxVec3::ONE, rotation);
        run(&mut scene, 720);
        let t = transform(&scene, c);
        let rb = body(&scene, c);
        assert!((f(t.position.y) - 0.5).abs() < 0.02, "resting on a face: {:?}", t.position);
        assert!(f(rb.angular_velocity.length()) < 1.0, "{:?}", rb.angular_velocity);
        // One of its axes points straight up.
        let basis = Basis::from_degrees(t.rotation);
        let up = basis.0.iter().map(|a| a.y.abs()).max().unwrap();
        assert!(up > ONE * 9995 / 10000, "tilted: {:?} {:?}", t.rotation, basis);
        assert_ne!(t.rotation, rotation, "it turned");
    }
}

#[test]
fn a_resting_box_falls_asleep_and_wakes_when_its_support_goes() {
    let mut scene = Scene::new();
    let f0 = floor(&mut scene);
    let c = crate_at(
        &mut scene,
        FxVec3::new(Fx::ZERO, Fx::from_subpx(0, 128), Fx::ZERO),
        FxVec3::ONE,
        FxVec3::from_units(0, 30, 0),
    );
    run(&mut scene, 240);
    let rested = transform(&scene, c);
    run(&mut scene, 1200);
    assert_eq!(transform(&scene, c), rested, "asleep: no creeping or jitter");
    assert_eq!(body(&scene, c).angular_velocity, FxVec3::ZERO);
    scene.despawn(f0);
    run(&mut scene, 60);
    assert!(f(transform(&scene, c).position.y) < 0.0, "fell once the floor went");
}

#[test]
fn a_spinning_box_slows_under_angular_drag() {
    let mut scene = Scene::new();
    let c = crate_at(&mut scene, FxVec3::ZERO, FxVec3::ONE, FxVec3::ZERO);
    let rb = scene.get_mut::<Rigidbody3D>(c).unwrap();
    rb.gravity_scale = Fx::ZERO;
    rb.angular_drag = Fx::ONE;
    rb.angular_velocity = FxVec3::from_units(0, 360, 0);
    run(&mut scene, 120);
    // (1 - 1/120)^120 of the spin is left after a second.
    let w = f(body(&scene, c).angular_velocity.y);
    assert!((w - 360.0 * 0.3664).abs() < 1.0, "{w}");
    // Without drag it keeps spinning, and turns about y only.
    let mut scene = Scene::new();
    let c = crate_at(&mut scene, FxVec3::ZERO, FxVec3::ONE, FxVec3::ZERO);
    let rb = scene.get_mut::<Rigidbody3D>(c).unwrap();
    rb.gravity_scale = Fx::ZERO;
    rb.angular_drag = Fx::ZERO;
    rb.angular_velocity = FxVec3::from_units(0, 90, 0);
    run(&mut scene, 60);
    let r = transform(&scene, c).rotation;
    assert!((f(r.y) - 45.0).abs() < 0.05 && r.x == Fx::ZERO && r.z == Fx::ZERO, "{r:?}");
    assert_eq!(body(&scene, c).angular_velocity, FxVec3::from_units(0, 90, 0));
}

#[test]
fn torque_spins_a_body_the_right_way() {
    let mut scene = Scene::new();
    let c = crate_at(&mut scene, FxVec3::ZERO, FxVec3::ONE, FxVec3::ZERO);
    scene.get_mut::<Rigidbody3D>(c).unwrap().gravity_scale = Fx::ZERO;
    for _ in 0..30 {
        add_torque(&mut scene, c, FxVec3::from_units(0, 1, 0));
        step(&mut scene);
    }
    let rb = body(&scene, c);
    // Counter-clockwise from above: positive about y, and the object's
    // y angle grows.
    assert!(rb.angular_velocity.y > Fx::ZERO, "{:?}", rb.angular_velocity);
    assert!(rb.angular_velocity.x == Fx::ZERO && rb.angular_velocity.z == Fx::ZERO);
    assert!(transform(&scene, c).rotation.y > Fx::ZERO);
    // A unit cube of mass 1 has inertia 1/6: a torque of 1 for a quarter
    // second spins it at 1.5 radians a second.
    let w = f(rb.angular_velocity.y).to_radians();
    assert!((w - 1.5).abs() < 0.03, "{w}");
    // A frozen body takes no torque at all.
    scene.get_mut::<Rigidbody3D>(c).unwrap().freeze_rotation = true;
    let before = body(&scene, c);
    add_torque(&mut scene, c, FxVec3::from_units(0, 1, 0));
    assert_eq!(body(&scene, c), before);
}

#[test]
fn a_long_box_spins_slower_end_over_end_than_about_its_length() {
    let spin = |torque: FxVec3| {
        let mut scene = Scene::new();
        let c = crate_at(&mut scene, FxVec3::ZERO, FxVec3::from_units(4, 1, 1), FxVec3::ZERO);
        scene.get_mut::<Rigidbody3D>(c).unwrap().gravity_scale = Fx::ZERO;
        add_torque(&mut scene, c, torque);
        step(&mut scene);
        body(&scene, c).angular_velocity.length()
    };
    let along = spin(FxVec3::from_units(1, 0, 0));
    let across = spin(FxVec3::from_units(0, 1, 0));
    // Inertia (1 + 1) / 12 along x, (16 + 1) / 12 across: 8.5 times.
    let ratio = f(along) / f(across);
    assert!((ratio - 8.5).abs() < 0.2, "{ratio}: {along:?} vs {across:?}");
}

#[test]
fn locked_axes_never_turn() {
    let mut scene = Scene::new();
    let c = crate_at(&mut scene, FxVec3::ZERO, FxVec3::ONE, FxVec3::ZERO);
    let rb = scene.get_mut::<Rigidbody3D>(c).unwrap();
    rb.gravity_scale = Fx::ZERO;
    rb.freeze_rotation_x = true;
    rb.freeze_rotation_z = true;
    add_torque(&mut scene, c, FxVec3::from_units(3, 1, 3));
    run(&mut scene, 30);
    let w = body(&scene, c).angular_velocity;
    assert!(w.x == Fx::ZERO && w.z == Fx::ZERO && w.y > Fx::ZERO, "{w:?}");
    let r = transform(&scene, c).rotation;
    assert!(r.x == Fx::ZERO && r.z == Fx::ZERO && r.y > Fx::ZERO, "{r:?}");
}

#[test]
fn a_stack_of_three_boxes_stays_standing_for_ten_seconds() {
    let mut scene = Scene::new();
    floor(&mut scene);
    let boxes: Vec<ObjectId> = (0..3)
        .map(|i| {
            let at = FxVec3::new(Fx::from_raw(i * 5), Fx::from_subpx(i, 128), Fx::from_raw(-i * 3));
            crate_at(&mut scene, at, FxVec3::ONE, FxVec3::ZERO)
        })
        .collect();
    run(&mut scene, 1200);
    for (i, &b) in boxes.iter().enumerate() {
        let t = transform(&scene, b);
        let want = i as f32 + 0.5;
        assert!((f(t.position.y) - want).abs() < 0.05, "box {i} at {:?}", t.position);
        assert!(f(t.position.x).abs() < 0.1 && f(t.position.z).abs() < 0.1, "{:?}", t.position);
        let r = t.rotation;
        let tilt = f(r.x).abs().max(f(r.z).abs());
        assert!(tilt < 1.0, "box {i} tilted: {r:?}");
    }
}

#[test]
fn a_rolling_ball_and_a_tumbling_box_replay_exactly() {
    let build = || {
        let mut scene = Scene::new();
        floor(&mut scene);
        let b = ball(&mut scene, FxVec3::from_units(0, 1, 0));
        scene.get_mut::<Rigidbody3D>(b).unwrap().velocity = FxVec3::from_units(3, 0, 1);
        let r = FxVec3::from_units(30, 20, 45);
        crate_at(&mut scene, FxVec3::from_units(3, 2, 0), FxVec3::from_units(2, 1, 1), r);
        scene
    };
    let mut a = build();
    run(&mut a, 200);
    let checkpoint = a.clone();
    run(&mut a, 200);
    let mut b = checkpoint.clone();
    run(&mut b, 200);
    assert!(a == b, "a replay from the checkpoint ends the same");
    let mut c = build();
    run(&mut c, 400);
    assert!(a == c, "and so does a fresh run");
    // A saved scene carries the exact orientation and spin with it.
    let saved =
        ron::to_string(&body(&checkpoint, checkpoint.iter::<SphereCollider3D>().next().unwrap().0))
            .unwrap();
    assert!(saved.contains("spin"), "{saved}");
}

#[test]
fn a_scripted_turn_is_kept_and_physics_carries_on_from_it() {
    let mut scene = Scene::new();
    let c = crate_at(&mut scene, FxVec3::ZERO, FxVec3::ONE, FxVec3::ZERO);
    let rb = scene.get_mut::<Rigidbody3D>(c).unwrap();
    rb.gravity_scale = Fx::ZERO;
    rb.angular_drag = Fx::ZERO;
    rb.angular_velocity = FxVec3::from_units(0, 30, 0);
    run(&mut scene, 30);
    // Turned from outside (as a script or the editor would): physics takes
    // the new rotation as it is.
    scene.get_mut::<Transform3D>(c).unwrap().rotation = FxVec3::from_units(10, 0, 0);
    step(&mut scene);
    let r = transform(&scene, c).rotation;
    let q = Quat::from_degrees(FxVec3::from_units(10, 0, 0)).turned(P3::new(0, 34_315, 0), 120);
    assert!(Quat::from_degrees(r).angle_to(q) < ONE / 2000, "{r:?}");
}

#[test]
fn frozen_bodies_hash_as_they_always_did() {
    use std::hash::DefaultHasher;
    let rb = Rigidbody3D::default();
    let mut h = DefaultHasher::new();
    rb.hash(&mut h);
    // What deriving Hash on the fields from before rotation gave.
    let mut old = DefaultHasher::new();
    rb.body_type.hash(&mut old);
    rb.mass.hash(&mut old);
    rb.gravity_scale.hash(&mut old);
    rb.drag.hash(&mut old);
    rb.velocity.hash(&mut old);
    rb.grounded.hash(&mut old);
    [0i16; 6].hash(&mut old);
    assert_eq!(h.finish(), old.finish());
}

#[test]
fn a_turning_crate_rocks_on_the_waves_but_never_capsizes() {
    use crate::ocean::{self, Buoyancy3D, Ocean3D};
    let float = |sea: Ocean3D, seconds: u32| {
        let mut scene = Scene::new();
        let water = scene.spawn("Ocean");
        scene.insert(water, Transform3D::default());
        scene.insert(water, sea);
        let c = crate_at(&mut scene, FxVec3::from_units(0, 2, 0), FxVec3::ONE, FxVec3::ZERO);
        scene.insert(c, Buoyancy3D::default());
        let (mut most, mut least_up) = (0.0f32, 1.0f32);
        for t in 0..120 * seconds {
            ocean::tick(&mut scene);
            step(&mut scene);
            if t > 120 * 5 {
                let up = Basis::from_degrees(transform(&scene, c).rotation).0[1];
                let up = up.y as f32 / ONE as f32;
                least_up = least_up.min(up);
                most = most.max(up.clamp(-1.0, 1.0).acos().to_degrees());
            }
        }
        (scene, c, most, least_up)
    };
    // A calm sea: it settles level, half under.
    let calm = Ocean3D { amplitude: Fx::ZERO, ..Ocean3D::default() };
    let (scene, c, most, _) = float(calm, 15);
    assert!(most < 1.0, "level: {most} degrees");
    assert!(f(transform(&scene, c).position.y).abs() < 0.05, "{:?}", transform(&scene, c));
    // A swell: it rocks with the slope, both ways, and stays upright.
    let (scene, c, most, least_up) = float(Ocean3D::default(), 30);
    assert!(most > 2.0, "it tilts with the waves: {most} degrees");
    assert!(least_up > 0.7, "never capsizes: {least_up}");
    assert!(body(&scene, c).turns());
}

#[test]
fn balls_roll_and_crates_tumble_on_terrain_without_falling_through() {
    let mut scene = Scene::new();
    let land = scene.spawn("Land");
    scene.insert(land, Transform3D::default());
    scene.insert(land, crate::terrain::Terrain3D::default());
    let b = ball(&mut scene, FxVec3::from_units(3, 20, 5));
    let r = FxVec3::from_units(30, 0, 20);
    let c = crate_at(&mut scene, FxVec3::from_units(-4, 20, -3), FxVec3::ONE, r);
    let ground = |scene: &Scene, id: ObjectId| {
        let p = transform(scene, id).position;
        p.y - crate::terrain::height_at(scene, p.x, p.z).expect("over the terrain")
    };
    let mut rolled = 0;
    for tick in 0..1200 {
        step(&mut scene);
        assert!(ground(&scene, b) > Fx::from_subpx(0, 64), "tick {tick}: the ball sank");
        assert!(ground(&scene, c) > Fx::ZERO, "tick {tick}: the crate sank");
        let rb = body(&scene, b);
        if rb.grounded && rb.velocity.length() > Fx::ONE {
            // Rolling, not sliding: speed = spin x radius.
            let v = f(rb.velocity.length());
            let w = f(rb.angular_velocity.length()).to_radians() * 0.5;
            assert!((v - w).abs() < 0.15 * v, "tick {tick}: moves {v}, spins {w}");
            rolled += 1;
        }
    }
    assert!(rolled > 30, "it rolled downhill for {rolled} ticks");
    assert!(body(&scene, c).grounded);
    assert_ne!(transform(&scene, c).rotation, r, "the crate turned as it landed");
}
