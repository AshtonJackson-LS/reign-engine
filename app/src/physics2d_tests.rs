//! Circle colliders, friction and bounciness of surfaces, colliders on
//! child objects, dropping through one-way platforms, and slope tiles.

use super::*;

const MAP: reign::assets::Guid = reign::assets::Guid(0x736c_6f70_6500_0000_0000_0000_0000_0001);

fn fit16(_: &Scene, _: ObjectId) -> Option<[i32; 2]> {
    Some([16, 16])
}

fn run(scene: &mut Scene, ticks: u32) -> Vec<Vec<Contact>> {
    (0..ticks).map(|_| step_with(scene, &fit16, &|_| None)).collect()
}

fn level(rows: &[&str]) -> Arc<Tilemap> {
    Arc::new(Tilemap {
        collision: rows.iter().map(|r| (*r).to_owned()).collect(),
        ..Tilemap::default()
    })
}

fn run_on(scene: &mut Scene, map: &Arc<Tilemap>, ticks: u32) -> Vec<Vec<Contact>> {
    let tiles = |h: Handle<Tilemap>| (h.guid == MAP).then(|| map.clone());
    (0..ticks).map(|_| step_with(scene, &fit16, &tiles)).collect()
}

fn tilemap(scene: &mut Scene) -> ObjectId {
    let id = scene.spawn("Tilemap");
    scene.insert(id, TilemapRenderer { tilemap: Handle::new(MAP), ..TilemapRenderer::default() });
    scene.insert(id, TilemapCollider::default());
    id
}

/// Static scenery: a box `w` by `h` centred at (`x`, `y`).
fn wall(scene: &mut Scene, x: i32, y: i32, w: u16, h: u16) -> ObjectId {
    let id = scene.spawn("Wall");
    scene.set_world_position(id, FxVec2::from_px(x, y));
    scene.insert(id, BoxCollider::sized(w, h));
    id
}

fn ball(scene: &mut Scene, x: i32, y: i32, r: u16) -> ObjectId {
    let id = scene.spawn("Ball");
    scene.set_world_position(id, FxVec2::from_px(x, y));
    scene.insert(id, CircleCollider::radius(r));
    scene.insert(id, Rigidbody::default());
    id
}

fn crate_at(scene: &mut Scene, x: i32, y: i32) -> ObjectId {
    let id = scene.spawn("Box");
    scene.set_world_position(id, FxVec2::from_px(x, y));
    scene.insert(id, BoxCollider::sized(16, 16));
    scene.insert(id, Rigidbody::default());
    id
}

fn body(scene: &mut Scene, id: ObjectId) -> &mut Rigidbody {
    scene.get_mut::<Rigidbody>(id).expect("rigidbody")
}

fn px(scene: &Scene, id: ObjectId) -> (i32, i32) {
    let p = scene.world_position(id);
    (p.x.round_px(), p.y.round_px())
}

fn geom_of(scene: &Scene, id: ObjectId) -> Geom {
    shapes(scene, &fit16).into_iter().find(|s| s.id == id).expect("a collider").geom
}

#[test]
fn a_circle_lands_flat_on_the_exact_pixel() {
    let mut scene = Scene::new();
    wall(&mut scene, 0, 200, 400, 16);
    let b = ball(&mut scene, 0, 0, 8);
    run(&mut scene, 240);
    // The floor's top is 192: the centre rests a radius above it.
    assert_eq!(scene.world_position(b), FxVec2::from_px(0, 184));
    let rb = scene.get::<Rigidbody>(b).unwrap();
    assert!(rb.grounded);
    assert_eq!(rb.velocity, FxVec2::ZERO);
}

#[test]
fn a_circle_rolls_off_a_box_corner_and_lands_on_the_floor() {
    let mut scene = Scene::new();
    wall(&mut scene, 0, 200, 400, 16);
    // A crate on the floor: x -16..16, top at 160.
    let block = wall(&mut scene, 0, 176, 32, 32);
    // Dropped so it lands on the crate's right corner, off centre.
    let b = ball(&mut scene, 20, 60, 8);
    // Grippy, so it stops rolling before the floor ends.
    body(&mut scene, b).friction = 100;
    let mut touched_block = false;
    for _ in 0..360 {
        let contacts = run(&mut scene, 1).pop().unwrap();
        touched_block |= contacts.iter().any(|c| c.other(b) == Some(block));
        assert!(!geom_of(&scene, b).overlaps(geom_of(&scene, block)), "never sinks into it");
    }
    assert!(touched_block, "it hit the corner");
    let (x, y) = px(&scene, b);
    assert_eq!(y, 184, "on the floor");
    assert!((24..200).contains(&x), "clear of the crate, rolled right ({x})");
}

#[test]
fn a_circle_on_the_middle_of_a_box_stays_put() {
    let mut scene = Scene::new();
    wall(&mut scene, 0, 176, 64, 32);
    let b = ball(&mut scene, 3, 100, 8);
    run(&mut scene, 240);
    assert_eq!(px(&scene, b), (3, 152));
}

#[test]
fn circles_bounce_off_each_other() {
    let mut scene = Scene::new();
    let a = ball(&mut scene, 0, 0, 8);
    let b = ball(&mut scene, 100, 0, 8);
    for (id, vx) in [(a, 200), (b, -200)] {
        let rb = body(&mut scene, id);
        rb.gravity_scale = Fx::ZERO;
        rb.bounciness = 80;
        rb.velocity = FxVec2::from_px(vx, 0);
    }
    let mut met = false;
    for contacts in run(&mut scene, 120) {
        met |= contacts.contains(&Contact { a, b, trigger: false });
        assert!(!geom_of(&scene, a).overlaps(geom_of(&scene, b)));
    }
    assert!(met, "they touched");
    let (va, vb) = (body(&mut scene, a).velocity.x, body(&mut scene, b).velocity.x);
    assert!(va < Fx::ZERO && vb > Fx::ZERO, "and flew apart: {va:?} {vb:?}");
    assert!(px(&scene, a).0 < 30 && px(&scene, b).0 > 70);
}

#[test]
fn a_circle_stacked_off_centre_on_another_rolls_off() {
    let mut scene = Scene::new();
    wall(&mut scene, 0, 200, 400, 16);
    let low = ball(&mut scene, 0, 184, 8);
    let high = ball(&mut scene, 5, 100, 8);
    body(&mut scene, high).friction = 100;
    run(&mut scene, 480);
    assert_eq!(px(&scene, low), (0, 184), "the lower one is pushed nowhere");
    let (x, y) = px(&scene, high);
    assert_eq!(y, 184, "the upper one rolled down to the floor");
    assert!((16..200).contains(&x), "beside the first ({x})");
}

#[test]
fn circles_meet_boxes_from_the_side() {
    let mut scene = Scene::new();
    wall(&mut scene, 100, 0, 16, 200);
    let b = ball(&mut scene, 0, 0, 8);
    let rb = body(&mut scene, b);
    rb.gravity_scale = Fx::ZERO;
    rb.velocity = FxVec2::from_px(600, 0);
    run(&mut scene, 60);
    // The wall's left side is 92.
    assert_eq!(px(&scene, b), (84, 0));
}

#[test]
fn friction_0_slides_further_than_friction_100() {
    let mut scene = Scene::new();
    wall(&mut scene, 0, 100, 2000, 16);
    let slippery = crate_at(&mut scene, 0, 84);
    let grippy = crate_at(&mut scene, -600, 84);
    body(&mut scene, grippy).friction = 100;
    for id in [slippery, grippy] {
        body(&mut scene, id).velocity = FxVec2::from_px(300, 0);
    }
    run(&mut scene, 240);
    let (slid, gripped) = (px(&scene, slippery).0, px(&scene, grippy).0 + 600);
    assert_eq!(slid, 600, "friction 0 keeps today's endless slide");
    // 300 px/s, losing 640 px/s each second: stops after about 70 px.
    assert!((60..=80).contains(&gripped), "friction 100 stops soon ({gripped})");
    assert_eq!(body(&mut scene, grippy).velocity.x, Fx::ZERO);
    assert_eq!(px(&scene, grippy).1, 84, "still on the floor");
}

#[test]
fn surfaces_bring_their_own_friction_and_bounciness() {
    let mut scene = Scene::new();
    let floor = wall(&mut scene, 0, 100, 2000, 16);
    *scene.get_mut::<BoxCollider>(floor).unwrap() =
        BoxCollider { friction: 50, bounciness: 70, ..BoxCollider::sized(2000, 16) };
    let b = crate_at(&mut scene, 0, 0);
    let mut rose = false;
    for _ in 0..600 {
        let before = scene.world_position(b).y;
        run(&mut scene, 1);
        rose |= scene.world_position(b).y < before;
    }
    assert!(rose, "the floor's bounciness bounced a body with none");
    assert_eq!(px(&scene, b), (0, 84), "and it settled");
    body(&mut scene, b).velocity = FxVec2::from_px(300, 0);
    run(&mut scene, 240);
    let x = px(&scene, b).0;
    assert!((120..=160).contains(&x), "the floor's friction 50 stopped it ({x})");

    // Tilemaps too.
    let map = level(&["....", "....", "####"]);
    let mut scene = Scene::new();
    let tm = tilemap(&mut scene);
    scene.get_mut::<TilemapCollider>(tm).unwrap().friction = 100;
    let b = crate_at(&mut scene, 8, 24);
    body(&mut scene, b).velocity = FxVec2::from_px(-60, 0);
    run_on(&mut scene, &map, 120);
    assert_eq!(body(&mut scene, b).velocity.x, Fx::ZERO);
    assert!(px(&scene, b).0 > 0);
}

#[test]
fn a_child_collider_stops_its_parent_body() {
    let mut scene = Scene::new();
    let floor = wall(&mut scene, 0, 100, 400, 16);
    let parent = scene.spawn("Player");
    scene.set_world_position(parent, FxVec2::from_px(0, 0));
    scene.insert(parent, Rigidbody::default());
    let feet = scene.spawn_child(parent, "Feet");
    scene.set_world_position(feet, FxVec2::from_px(0, 10));
    scene.insert(feet, BoxCollider::sized(8, 4));
    let contacts = run(&mut scene, 240);
    // The floor's top is 92; the feet's bottom (parent + 12) rests there.
    assert_eq!(px(&scene, parent), (0, 80));
    assert!(body(&mut scene, parent).grounded);
    assert_eq!(
        contacts.last().unwrap(),
        &vec![Contact { a: floor, b: feet, trigger: false }],
        "the contact names the child"
    );

    // A child sticking out sideways stops it at a wall, too.
    let mut scene = Scene::new();
    wall(&mut scene, 100, 0, 16, 200);
    let parent = crate_at(&mut scene, 0, 0);
    body(&mut scene, parent).gravity_scale = Fx::ZERO;
    body(&mut scene, parent).velocity = FxVec2::from_px(600, 0);
    let sword = scene.spawn_child(parent, "Sword");
    scene.set_world_position(sword, FxVec2::from_px(20, 0));
    scene.insert(sword, BoxCollider::sized(8, 8));
    run(&mut scene, 60);
    // The wall's left side is 92; the sword's right edge is parent + 24.
    assert_eq!(px(&scene, parent), (68, 0));
    assert_eq!(px(&scene, sword), (88, 0), "the child moved with it");
}

#[test]
fn a_bodys_own_colliders_never_collide_or_touch() {
    let mut scene = Scene::new();
    let parent = crate_at(&mut scene, 0, 0);
    body(&mut scene, parent).gravity_scale = Fx::ZERO;
    body(&mut scene, parent).velocity = FxVec2::from_px(120, 0);
    // Overlapping the parent's own box.
    let inner = scene.spawn_child(parent, "Inner");
    scene.insert(inner, CircleCollider::radius(6));
    let contacts = run(&mut scene, 60);
    assert_eq!(px(&scene, parent), (60, 0), "not held back by itself");
    assert!(contacts.iter().all(Vec::is_empty));
}

#[test]
fn kinematic_bodies_carry_their_child_colliders() {
    let mut scene = Scene::new();
    let lift = scene.spawn("Lift");
    scene.insert(lift, Rigidbody { body_type: BodyType::Kinematic, ..Rigidbody::default() });
    body(&mut scene, lift).velocity = FxVec2::from_px(60, 0);
    let deck = scene.spawn_child(lift, "Deck");
    scene.insert(deck, BoxCollider::sized(64, 8));
    // Not over the deck yet; it slides under the rider as it falls.
    let rider = crate_at(&mut scene, 40, -40);
    let contacts = run(&mut scene, 60);
    assert_eq!(px(&scene, lift), (30, 0));
    assert_eq!(px(&scene, deck), (30, 0));
    // The rider stands on the deck's top, 4 above it.
    assert_eq!(px(&scene, rider), (40, -12));
    assert!(contacts.last().unwrap().contains(&Contact { a: deck, b: rider, trigger: false }));
}

const LEDGES: &[&str] = &[
    "........", //
    "..----..", // a one-way plank, top at 16
    "........", "..----..", // another, top at 48
    "........", "########", // the floor, top at 80
];

#[test]
fn dropping_through_falls_past_one_way_tiles_then_lands_on_the_next_solid() {
    let map = level(LEDGES);
    let mut scene = Scene::new();
    let tm = tilemap(&mut scene);
    let b = crate_at(&mut scene, 64, -20);
    run_on(&mut scene, &map, 120);
    assert_eq!(px(&scene, b), (64, 8), "standing on the top plank");

    body(&mut scene, b).drop_through = DROP_THROUGH_TICKS;
    let contacts = run_on(&mut scene, &map, 240);
    // A quarter of a second lets it through the first plank; the second
    // catches it.
    assert_eq!(px(&scene, b), (64, 40), "on the second plank");
    assert_eq!(body(&mut scene, b).drop_through, 0, "counted down");
    assert!(contacts.last().unwrap().contains(&Contact { a: tm, b, trigger: false }));

    body(&mut scene, b).drop_through = DROP_THROUGH_TICKS;
    run_on(&mut scene, &map, 240);
    assert_eq!(px(&scene, b), (64, 72), "and then on the floor, which it can't drop through");
    body(&mut scene, b).drop_through = DROP_THROUGH_TICKS;
    run_on(&mut scene, &map, 120);
    assert_eq!(px(&scene, b), (64, 72));
}

#[test]
fn circles_drop_through_one_way_tiles_too() {
    let map = level(LEDGES);
    let mut scene = Scene::new();
    tilemap(&mut scene);
    let b = ball(&mut scene, 64, -20, 8);
    run_on(&mut scene, &map, 120);
    assert_eq!(px(&scene, b), (64, 8));
    body(&mut scene, b).drop_through = DROP_THROUGH_TICKS;
    run_on(&mut scene, &map, 240);
    assert_eq!(px(&scene, b), (64, 40));
}

#[test]
fn one_way_boxes_catch_from_above_let_through_from_below_and_drop_through() {
    let mut scene = Scene::new();
    wall(&mut scene, 0, 100, 400, 16);
    let plank = wall(&mut scene, 0, 40, 64, 8);
    scene.get_mut::<BoxCollider>(plank).unwrap().one_way = true;
    // Jumping up from the floor, through the plank.
    let b = crate_at(&mut scene, 0, 84);
    body(&mut scene, b).velocity = FxVec2::from_px(0, -400);
    let mut highest = 84;
    let mut stood = false;
    for _ in 0..240 {
        let contacts = run(&mut scene, 1).pop().unwrap();
        highest = highest.min(px(&scene, b).1);
        stood |= contacts.contains(&Contact { a: plank, b, trigger: false });
    }
    assert!(highest < 20, "went up through it ({highest})");
    // The plank's top is 36: it lands there.
    assert_eq!(px(&scene, b), (0, 28));
    assert!(stood && body(&mut scene, b).grounded);

    // Sideways through it.
    let side = crate_at(&mut scene, -100, 44);
    body(&mut scene, side).gravity_scale = Fx::ZERO;
    body(&mut scene, side).velocity = FxVec2::from_px(240, 0);
    run(&mut scene, 60);
    assert_eq!(px(&scene, side), (20, 44));

    // And dropping through.
    body(&mut scene, b).drop_through = DROP_THROUGH_TICKS;
    run(&mut scene, 240);
    assert_eq!(px(&scene, b), (0, 84));
}

/// A hill: up a `/` ramp, along a top, down a `\` ramp.
const HILL: &[&str] = &[
    "....................",
    "......./####\\.......",
    "....../######\\......",
    "...../########\\.....",
    "..../##########\\....",
    "####################",
];

#[test]
fn slope_tiles_parse_and_outline() {
    let map = level(HILL);
    let mut scene = Scene::new();
    tilemap(&mut scene);
    let grid = grids(&scene, &|_| Some(map.clone())).pop().unwrap();
    assert_eq!(grid.kind(7, 1), TileKind::SlopeUp);
    assert_eq!(grid.kind(12, 1), TileKind::SlopeDown);
    let tiles = |h: Handle<Tilemap>| (h.guid == MAP).then(|| map.clone());
    let cell = Rect { x: 112, y: 16, w: 16, h: 16 };
    let edges = outlines(&scene, cell, &tiles);
    // The diagonal, from the bottom left up to the top right.
    assert!(edges.contains(&(Rect { x: 112, y: 31, w: 1, h: 1 }, false)));
    assert!(edges.contains(&(Rect { x: 127, y: 16, w: 1, h: 1 }, false)));
    // Particles hit the solid half only.
    let solid = SolidTiles::with(&scene, &tiles);
    assert!(solid.solid(126.5, 20.5) && !solid.solid(114.5, 20.5));
    assert!(solid.solid(194.5, 30.5) && !solid.solid(206.5, 18.5));
}

#[test]
fn bodies_walk_up_and_down_slopes_smoothly() {
    let map = level(HILL);
    for shape in ["box", "circle"] {
        let mut scene = Scene::new();
        tilemap(&mut scene);
        let b =
            if shape == "box" { crate_at(&mut scene, 24, 72) } else { ball(&mut scene, 24, 72, 8) };
        run_on(&mut scene, &map, 10);
        let mut top = i32::MAX;
        let mut last_x = px(&scene, b).0;
        for t in 0..270 {
            // A script walking it right at 120 px/s.
            body(&mut scene, b).velocity.x = Fx::from_px(120);
            run_on(&mut scene, &map, 1);
            let (x, y) = px(&scene, b);
            assert!(x >= last_x, "{shape} never pushed back (tick {t})");
            last_x = x;
            top = top.min(y);
            assert!(
                body(&mut scene, b).grounded,
                "{shape} never leaves the ground (tick {t}, {x}, {y})"
            );
            if x >= 280 {
                break;
            }
        }
        assert_eq!(top, 8, "{shape} went over the top, at 16");
        let (x, y) = px(&scene, b);
        assert_eq!(y, 72, "{shape} back on the floor");
        assert!(x >= 280, "{shape} got all the way over ({x})");
    }
}

#[test]
fn a_box_rests_on_a_slope_and_a_circle_rolls_down_it() {
    let map = level(HILL);
    let mut scene = Scene::new();
    tilemap(&mut scene);
    // Over the middle of the `/` ramp.
    let b = crate_at(&mut scene, 88, 0);
    let c = ball(&mut scene, 232, 0, 6);
    body(&mut scene, c).friction = 100;
    run_on(&mut scene, &map, 600);
    let (bx, by) = px(&scene, b);
    assert_eq!(bx, 88, "the box stays where it landed");
    assert!(by < 72, "on the ramp, not the floor ({by})");
    assert!(body(&mut scene, b).grounded);
    // The ball landed on the `\` ramp and rolled down it, off to the right.
    let (cx, cy) = px(&scene, c);
    assert_eq!(cy, 74, "on the floor");
    assert!((257..320).contains(&cx), "past the foot of the ramp ({cx})");
}

#[test]
fn circles_friction_child_colliders_and_slopes_are_deterministic() {
    let map = level(HILL);
    let build = || {
        let mut scene = Scene::new();
        tilemap(&mut scene);
        for i in 0..10 {
            let id = if i % 2 == 0 {
                ball(&mut scene, 20 + i * 29, -i * 17, 4 + (i % 4) as u16)
            } else {
                crate_at(&mut scene, 20 + i * 29, -i * 17)
            };
            let rb = body(&mut scene, id);
            rb.bounciness = (i * 9) as u8;
            rb.friction = (i * 11) as u8;
            rb.velocity = FxVec2::from_px((i % 3 - 1) * 150, -(i % 2) * 200);
            if i % 3 == 0 {
                let child = scene.spawn_child(id, "Part");
                scene.set_world_position(child, FxVec2::from_px(20 + i * 29 + 6, -i * 17));
                scene.insert(child, CircleCollider::radius(3));
            }
        }
        let contacts = run_on(&mut scene, &map, 600);
        (scene, contacts)
    };
    let (a, ca) = build();
    let (b, cb) = build();
    assert!(a == b, "same scene");
    assert_eq!(ca, cb, "same contacts every tick");
}

/// A crowded, messy scene: falling, bouncing, rolling and fast bodies,
/// kinematic movers, one-way boxes, triggers, layers, a body with a child
/// collider, turned and stretched colliders, a long floor and slope tiles.
fn crowd(seed: u64) -> Scene {
    let mut rng = seed;
    let mut next = |n: i32| {
        rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((rng >> 33) % n as u64) as i32
    };
    let mut scene = Scene::new();
    wall(&mut scene, 0, 600, 20_000, 16);
    wall(&mut scene, -700, 300, 16, 600);
    wall(&mut scene, 700, 300, 16, 600);
    let map = tilemap(&mut scene);
    scene.set_world_position(map, FxVec2::from_px(-400, 400));
    for i in 0..160 {
        let (x, y) = (next(1300) - 650, next(560) - 40);
        let id = match i % 8 {
            0..=2 => crate_at(&mut scene, x, y),
            3..=4 => ball(&mut scene, x, y, 4 + next(10) as u16),
            5 => {
                let id = wall(&mut scene, x, y, 8 + next(60) as u16, 8);
                scene.get_mut::<BoxCollider>(id).unwrap().one_way = next(2) == 0;
                scene.get_mut::<BoxCollider>(id).unwrap().is_trigger = next(4) == 0;
                id
            }
            6 => {
                let id = crate_at(&mut scene, x, y);
                body(&mut scene, id).body_type = BodyType::Kinematic;
                id
            }
            _ => {
                let id = crate_at(&mut scene, x, y);
                let feet = scene.spawn_child(id, "Feet");
                scene.set_world_position(feet, FxVec2::from_px(x, y + 10));
                scene.insert(feet, CircleCollider::radius(5));
                id
            }
        };
        if let Some(rb) = scene.get_mut::<Rigidbody>(id) {
            rb.velocity = FxVec2::from_px(next(1200) - 600, next(1200) - 600);
            if i % 17 == 0 {
                rb.velocity.x = Fx::from_px(4000);
            }
            rb.bounciness = [0, 0, 50, 90][next(4) as usize];
            rb.friction = [0, 30, 100][next(3) as usize];
            if i % 23 == 0 {
                rb.drop_through = DROP_THROUGH_TICKS;
            }
        }
        if let Some(c) = scene.get_mut::<BoxCollider>(id) {
            c.layer = next(3) as u8;
            c.mask = if next(5) == 0 { 1 } else { u32::MAX };
        }
        if i % 13 == 0 {
            let t = &mut scene.object_mut(id).unwrap().transform;
            t.rotation = Fx::from_px([30, 90, 270][next(3) as usize]);
            t.scale = FxVec2::new(Fx::from_px(2), Fx::ONE);
        }
    }
    scene
}

#[test]
fn the_broad_phase_changes_nothing() {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let map = level(&[
        "#....................#",
        "#.....----...........#",
        r"#............/\......#",
        r"#........../##\......#",
        "######################",
    ]);
    let tiles = |h: Handle<Tilemap>| (h.guid == MAP).then(|| map.clone());
    let hash = |s: &Scene| {
        let mut h = DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    };
    for seed in 0..4 {
        let (mut fast, mut slow) = (crowd(seed), crowd(seed));
        for tick in 0..300 {
            let a = step_checked(&mut fast, &fit16, &tiles, true);
            let b = step_checked(&mut slow, &fit16, &tiles, false);
            assert_eq!(a, b, "contacts differ at tick {tick} (seed {seed})");
            assert_eq!(hash(&fast), hash(&slow), "bodies differ at tick {tick} (seed {seed})");
        }
    }
}
