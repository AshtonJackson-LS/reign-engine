//! Navigation: baking, paths, smoothing and agents, through the same
//! schedule as games.
use std::hash::{Hash, Hasher};
use std::time::Instant;

use reign::behaviour::Behaviours;
use reign::core::InputFrame;
use reign::physics::precise::{self, ONE, P3};

use crate::navmesh::{self, NavGrid};
use crate::prelude::*;
use crate::runtime::schedule;

/// Remembers the navigation messages its object hears.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Component)]
#[serde(default)]
struct Heard {
    names: Vec<String>,
}

impl Behaviour<World> for Heard {
    fn on_message(ctx: &mut Ctx, me: ObjectId, msg: &Envelope<Message>) {
        for name in ["DestinationReached", "PathFailed"] {
            if msg.body.is(name) {
                ctx.get_mut::<Self>(me).unwrap().names.push(name.into());
            }
        }
    }
}

fn fx(v: f32) -> Fx {
    Fx::from_raw((v * 256.0).round() as i32)
}

fn v3(x: f32, y: f32, z: f32) -> FxVec3 {
    FxVec3::new(fx(x), fx(y), fx(z))
}

fn p(x: f32) -> i64 {
    precise::from_fx(fx(x))
}

fn solid(scene: &mut Scene, name: &str, at: FxVec3, size: FxVec3) -> ObjectId {
    let id = scene.spawn(name);
    scene.insert(id, Transform3D::at(at));
    scene.insert(id, BoxCollider3D { size, ..Default::default() });
    id
}

/// A floor whose top is at y = 0, and a 20 by 20 surface over it.
fn level() -> (Scene, ObjectId) {
    let mut scene = Scene::new();
    solid(&mut scene, "Floor", v3(0.0, -0.5, 0.0), v3(40.0, 1.0, 40.0));
    let s = scene.spawn("NavMesh");
    scene.insert(s, Transform3D::default());
    scene.insert(s, NavMeshSurface::default());
    (scene, s)
}

/// A wall across x = 0 from z = -6 to 6.
fn wall(scene: &mut Scene) {
    solid(scene, "Wall", v3(0.0, 1.5, 0.0), v3(1.0, 3.0, 12.0));
}

fn agent(scene: &mut Scene, name: &str, at: FxVec3) -> ObjectId {
    let id = scene.spawn(name);
    scene.insert(id, Transform3D::at(at));
    scene.insert(id, CapsuleCollider3D { radius: fx(0.4), height: fx(2.0), ..Default::default() });
    scene.insert(id, Rigidbody3D::of(BodyType::Kinematic));
    let mut nav = NavAgent3D::default();
    nav.radius = fx(0.4);
    scene.insert(id, nav);
    scene.insert(id, Heard::default());
    id
}

fn walkable(grid: &NavGrid, x: f32, z: f32) -> bool {
    grid.cell_at(p(x), p(z)).is_some_and(|k| grid.walkable[k])
}

fn world(scene: Scene) -> (World, Behaviours<World>, reign::behaviour::Schedule<World>) {
    let mut behaviours = Behaviours::new();
    behaviours.behaviour::<Heard>();
    (World::new(scene), behaviours, schedule())
}

fn hash(world: &World) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    world.hash(&mut h);
    h.finish()
}

fn at(world: &World, id: ObjectId) -> [f32; 3] {
    world.scene.get::<Transform3D>(id).unwrap().position.to_f32()
}

fn heard(world: &World, id: ObjectId) -> Vec<String> {
    world.scene.get::<Heard>(id).unwrap().names.clone()
}

/// The cheapest cost from `a` to `b` by Dijkstra, to check A* against.
fn cheapest(grid: &NavGrid, a: usize, b: usize) -> Option<u32> {
    let mut cost = vec![u32::MAX; grid.walkable.len()];
    let mut open = std::collections::BinaryHeap::new();
    cost[a] = 0;
    open.push(std::cmp::Reverse((0, a)));
    while let Some(std::cmp::Reverse((c, k))) = open.pop() {
        if k == b {
            return Some(c);
        }
        if c > cost[k] {
            continue;
        }
        for (m, step) in grid.neighbours(k) {
            if c + step < cost[m] {
                cost[m] = c + step;
                open.push(std::cmp::Reverse((c + step, m)));
            }
        }
    }
    None
}

#[test]
fn baking_keeps_agents_a_radius_away_from_a_box() {
    let (mut scene, s) = level();
    solid(&mut scene, "Crate", v3(0.0, 1.0, 0.0), v3(2.0, 2.0, 2.0));
    let grid = navmesh::bake(&scene, s).unwrap();
    assert_eq!((grid.nx, grid.nz), (80, 80));
    // The box is 1 each side of the middle; agents are 0.5 wide.
    for (x, z) in [(1.3, 0.0), (0.0, -1.3), (1.2, 1.2), (-1.4, 0.3)] {
        assert!(!walkable(&grid, x, z), "({x}, {z}) is in the box or too near it");
    }
    for (x, z) in [(1.65, 0.0), (0.0, 1.65), (5.0, 5.0), (-9.0, 9.0)] {
        assert!(walkable(&grid, x, z), "({x}, {z}) is clear");
    }
    // The top of the box is ground too, but there's no way up.
    let top = grid.cell_at(0, 0).unwrap();
    let floor = grid.cell_at(p(5.0), p(5.0)).unwrap();
    assert_eq!(grid.heights[top], 2 * ONE);
    assert_ne!(grid.regions[top], grid.regions[floor]);
    // The floor is the ground, and the bake is cached.
    let k = grid.cell_at(p(5.0), p(5.0)).unwrap();
    assert_eq!(grid.heights[k], 0);
    assert!(std::sync::Arc::ptr_eq(&grid, &navmesh::bake(&scene, s).unwrap()));
    // Moving the box bakes again.
    let crate_id = scene.walk().into_iter().find(|o| scene.name(*o) == Some("Crate")).unwrap();
    scene.get_mut::<Transform3D>(crate_id).unwrap().position = v3(5.0, 1.0, 5.0);
    let moved = navmesh::bake(&scene, s).unwrap();
    assert!(walkable(&moved, 0.0, 0.0) && !walkable(&moved, 3.8, 5.0));
    assert_eq!(moved.heights[moved.cell_at(0, 0).unwrap()], 0);
}

#[test]
fn steep_terrain_is_not_walkable() {
    let mut scene = Scene::new();
    let t = scene.spawn("Terrain");
    scene.insert(t, Transform3D::default());
    scene.insert(
        t,
        Terrain3D { size: v3(20.0, 14.0, 20.0), resolution: 32, hills: 2, ..Default::default() },
    );
    let s = scene.spawn("NavMesh");
    scene.insert(s, Transform3D::at(v3(0.0, 7.0, 0.0)));
    scene.insert(s, NavMeshSurface { size: v3(19.0, 20.0, 19.0), ..Default::default() });
    let grid = navmesh::bake(&scene, s).unwrap();
    let field = crate::terrain::colliders(&scene)[0].2.clone();
    let cos45 = ONE * 7071 / 10000;
    let (mut steep, mut gentle_ok) = (0, 0);
    for k in 0..grid.walkable.len() {
        let (x, z) = grid.centre(k);
        let (h, n) = field.surface(x, z).unwrap();
        assert_eq!(grid.heights[k], h, "the ground is the terrain");
        if n.y < cos45 - ONE / 32 {
            steep += 1;
            assert!(!grid.walkable[k], "a slope of normal {} is too steep", n.y);
        } else if n.y > cos45 + ONE / 32 && grid.walkable[k] {
            gentle_ok += 1;
        }
    }
    assert!(steep > 20, "the terrain has steep parts: {steep}");
    assert!(gentle_ok > 100, "and walkable ones: {gentle_ok}");
}

#[test]
fn a_star_finds_the_shortest_way_round_a_wall() {
    let (mut scene, s) = level();
    wall(&mut scene);
    let grid = navmesh::bake(&scene, s).unwrap();
    let a = grid.cell_at(p(-5.0), p(0.0)).unwrap();
    let b = grid.cell_at(p(5.0), p(0.0)).unwrap();
    let cells = grid.search(a, b).expect("a way round");
    assert_eq!(Some(grid.cost(&cells)), cheapest(&grid, a, b), "as cheap as Dijkstra");
    for w in cells.windows(2) {
        assert!(grid.neighbours(w[0]).any(|(m, _)| m == w[1]), "each step joins");
    }
    // The same answer every time.
    assert_eq!(grid.search(a, b), Some(cells.clone()));
    let path = grid.path(P3::units(-5, 0, 0), P3::units(5, 0, 0)).unwrap();
    assert!(path.iter().any(|c| c.z.abs() > p(6.0)), "it goes round an end: {path:?}");
    assert_eq!(path.last(), Some(&P3::units(5, 0, 0)));
}

#[test]
fn nothing_finds_a_way_into_a_closed_room() {
    let (mut scene, s) = level();
    // A room from 3 to 9 on x and z, closed on all sides.
    solid(&mut scene, "N", v3(6.0, 1.5, 3.0), v3(7.0, 3.0, 0.6));
    solid(&mut scene, "S", v3(6.0, 1.5, 9.0), v3(7.0, 3.0, 0.6));
    solid(&mut scene, "W", v3(3.0, 1.5, 6.0), v3(0.6, 3.0, 7.0));
    solid(&mut scene, "E", v3(9.0, 1.5, 6.0), v3(0.6, 3.0, 7.0));
    let grid = navmesh::bake(&scene, s).unwrap();
    assert!(walkable(&grid, 6.0, 6.0), "the room's floor is walkable");
    assert_eq!(navmesh::find_path(&scene, v3(-5.0, 0.0, 0.0), v3(6.0, 0.0, 6.0)), None);
    assert!(navmesh::find_path(&scene, v3(-5.0, 0.0, 0.0), v3(-6.0, 0.0, 8.0)).is_some());
    let goer = agent(&mut scene, "Agent", v3(-5.0, 1.0, 0.0));
    scene.get_mut::<NavAgent3D>(goer).unwrap().set_destination(v3(6.0, 0.0, 6.0));
    let (mut world, behaviours, schedule) = world(scene);
    for _ in 0..30 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    assert_eq!(heard(&world, goer), ["PathFailed"], "once");
    assert_eq!(world.scene.get::<NavAgent3D>(goer).unwrap().status, NavStatus::Failed);
    assert_eq!(at(&world, goer), [-5.0, 1.0, 0.0], "it stays put");
}

#[test]
fn smoothed_paths_have_fewer_corners_and_stay_walkable() {
    let (mut scene, s) = level();
    wall(&mut scene);
    solid(&mut scene, "Pillar", v3(4.0, 1.0, -3.0), v3(1.0, 2.0, 1.0));
    let grid = navmesh::bake(&scene, s).unwrap();
    let (from, to) = (P3::units(-6, 0, -7), P3::units(7, 0, 3));
    let a = grid.cell_at(from.x, from.z).unwrap();
    let b = grid.cell_at(to.x, to.z).unwrap();
    let cells = grid.search(a, b).unwrap();
    let path = grid.path(from, to).unwrap();
    assert!(path.len() <= 5, "{} cells became {} corners: {path:?}", cells.len(), path.len());
    assert!(path.len() < cells.len());
    assert_eq!((path[0], *path.last().unwrap()), (from, to));
    for w in path.windows(2) {
        assert!(grid.clear((w[0].x, w[0].z), (w[1].x, w[1].z)), "{:?} sees {:?}", w[0], w[1]);
    }
    // A straight run with nothing in the way is one leg.
    let open = grid.path(P3::units(-8, 0, 8), P3::units(8, 0, 8)).unwrap();
    assert_eq!(open.len(), 2);
}

#[test]
fn an_agent_walks_round_a_wall_to_its_destination() {
    let (mut scene, _) = level();
    wall(&mut scene);
    let goer = agent(&mut scene, "Agent", v3(-5.0, 1.0, 0.0));
    let goal = scene.spawn("Goal");
    scene.insert(goal, Transform3D::at(v3(5.0, 0.0, 0.0)));
    scene.get_mut::<NavAgent3D>(goer).unwrap().target = "Goal".into();
    let (mut world, behaviours, schedule) = world(scene);
    let mut ticks = 0;
    while world.scene.get::<NavAgent3D>(goer).unwrap().status != NavStatus::Arrived {
        world.step(InputFrame::default(), &behaviours, &schedule);
        let [x, y, z] = at(&world, goer);
        assert!(!(x.abs() < 0.9 && z.abs() < 6.4), "through the wall at ({x}, {z})");
        assert!((y - 1.0).abs() < 0.05, "on the floor: {y}");
        ticks += 1;
        assert!(ticks < 1500, "still walking at {:?}", at(&world, goer));
    }
    let [x, _, z] = at(&world, goer);
    assert!((x - 5.0).abs() < 0.15 && z.abs() < 0.15, "there: ({x}, {z})");
    assert_eq!(heard(&world, goer), ["DestinationReached"]);
    // About 2 * sqrt(5.5² + 6.5²) = 17 units at 3.5 a second.
    assert!((560..900).contains(&ticks), "{ticks} ticks");
    let turned = world.scene.get::<Transform3D>(goer).unwrap().rotation.y.to_f32();
    // The last leg goes +x and -z (towards -x is a yaw of 90).
    assert!((-60.0..-20.0).contains(&turned), "it turned to face the way it went: {turned}");
    for _ in 0..60 {
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    assert_eq!(heard(&world, goer).len(), 1, "told once");
}

#[test]
fn two_agents_crossing_keep_apart() {
    let (mut scene, _) = level();
    let a = agent(&mut scene, "A", v3(-6.0, 1.0, 0.0));
    let b = agent(&mut scene, "B", v3(6.0, 1.0, 0.0));
    scene.get_mut::<NavAgent3D>(a).unwrap().set_destination(v3(6.0, 0.0, 0.0));
    scene.get_mut::<NavAgent3D>(b).unwrap().set_destination(v3(-6.0, 0.0, 0.0));
    let (mut world, behaviours, schedule) = world(scene);
    let mut closest = f32::MAX;
    for _ in 0..900 {
        world.step(InputFrame::default(), &behaviours, &schedule);
        let ([ax, _, az], [bx, _, bz]) = (at(&world, a), at(&world, b));
        closest = closest.min(((ax - bx).powi(2) + (az - bz).powi(2)).sqrt());
    }
    // Their capsules are 0.4 wide each: 0.8 apart is just touching.
    assert!(closest > 0.7, "they came within {closest}");
    for (id, x) in [(a, 6.0), (b, -6.0)] {
        let [ex, _, ez] = at(&world, id);
        assert!((ex - x).abs() < 0.3 && ez.abs() < 0.3, "{id:?} got there: ({ex}, {ez})");
        assert_eq!(heard(&world, id), ["DestinationReached"]);
    }
}

#[test]
fn an_agent_walks_over_hills() {
    let mut scene = Scene::new();
    let t = scene.spawn("Terrain");
    scene.insert(t, Transform3D::default());
    scene.insert(t, Terrain3D { size: v3(40.0, 3.0, 40.0), resolution: 64, ..Default::default() });
    let s = scene.spawn("NavMesh");
    scene.insert(s, Transform3D::at(v3(0.0, 2.0, 0.0)));
    scene.insert(s, NavMeshSurface { size: v3(36.0, 10.0, 36.0), ..Default::default() });
    let start = crate::terrain::height_at(&scene, fx(-15.0), fx(-15.0)).unwrap().to_f32();
    let goer = agent(&mut scene, "Agent", v3(-15.0, start + 1.0, -15.0));
    scene.get_mut::<NavAgent3D>(goer).unwrap().set_destination(v3(15.0, 0.0, 15.0));
    let (mut world, behaviours, schedule) = world(scene);
    let (mut low, mut high) = (f32::MAX, f32::MIN);
    for _ in 0..2400 {
        world.step(InputFrame::default(), &behaviours, &schedule);
        let [x, y, z] = at(&world, goer);
        let ground = crate::terrain::height_at(&world.scene, fx(x), fx(z)).unwrap().to_f32();
        assert!((y - 1.0 - ground).abs() < 0.1, "feet {} on ground {ground}", y - 1.0);
        low = low.min(y);
        high = high.max(y);
        if world.scene.get::<NavAgent3D>(goer).unwrap().status == NavStatus::Arrived {
            break;
        }
    }
    let [x, _, z] = at(&world, goer);
    let nav = world.scene.get::<NavAgent3D>(goer).unwrap();
    let end = navmesh::nearest_walkable(&world.scene, v3(15.0, 0.0, 15.0)).unwrap().to_f32();
    assert!(
        (x - end[0]).abs() < 0.2 && (z - end[2]).abs() < 0.2,
        "there: ({x}, {z}) {end:?} {nav:?}"
    );
    assert!(high - low > 0.5, "up and down hills: {low} to {high}");
    assert_eq!(heard(&world, goer), ["DestinationReached"]);
}

#[test]
fn navigation_replays_exactly() {
    let make = || {
        let (mut scene, _) = level();
        wall(&mut scene);
        let a = agent(&mut scene, "A", v3(-5.0, 1.0, 1.0));
        let b = agent(&mut scene, "B", v3(5.0, 1.0, -1.0));
        // A Dynamic one, which falls with gravity.
        let c = agent(&mut scene, "C", v3(-5.0, 1.5, -4.0));
        scene.insert(c, Rigidbody3D::default());
        let goal = scene.spawn("Goal");
        scene.insert(goal, Transform3D::at(v3(5.0, 0.0, 3.0)));
        scene.get_mut::<NavAgent3D>(a).unwrap().target = "Goal".into();
        scene.get_mut::<NavAgent3D>(b).unwrap().set_destination(v3(-5.0, 0.0, 0.0));
        scene.get_mut::<NavAgent3D>(c).unwrap().set_destination(v3(6.0, 0.0, -2.0));
        (scene, c)
    };
    // Twice through `--simulate`: the same state hash.
    let dir = std::env::temp_dir().join(format!("reign-nav-sim-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = reign::assets::AssetDb::loose(&dir).expect("an empty asset folder");
    let sim = crate::headless::Simulation { ticks: 600, ..Default::default() };
    let run = || {
        let out = crate::headless::simulate(&db, make().0, "nav", &crate::Scripts::none(), &sim);
        out.pretty()
    };
    let first = run();
    assert!(first.contains("\"state_hash\""));
    assert_eq!(first, run());
    let _ = std::fs::remove_dir_all(&dir);

    // From a checkpoint: the same world.
    let (scene, c) = make();
    let (mut world, behaviours, schedule) = world(scene);
    let mut checkpoint = None;
    for tick in 0..800 {
        if tick == 200 {
            checkpoint = Some(world.clone());
        }
        world.step(InputFrame::default(), &behaviours, &schedule);
    }
    let mut replay = checkpoint.unwrap();
    for _ in 200..800 {
        replay.step(InputFrame::default(), &behaviours, &schedule);
    }
    assert_eq!(hash(&world), hash(&replay));
    assert_eq!(world, replay);
    let [x, y, z] = at(&world, c);
    assert!(
        (x - 6.0).abs() < 0.2 && (z + 2.0).abs() < 0.2,
        "the Dynamic one got there: ({x}, {z})"
    );
    assert!((y - 1.0).abs() < 0.05, "standing on the floor: {y}");
}

#[test]
fn a_big_bake_and_a_long_path_are_quick() {
    let mut scene = Scene::new();
    solid(&mut scene, "Floor", v3(0.0, -0.5, 0.0), v3(80.0, 1.0, 80.0));
    // Rows of walls with gaps at alternate ends: a long zig-zag.
    for row in 0..7 {
        let z = -24.0 + row as f32 * 8.0;
        let x = if row % 2 == 0 { 4.0 } else { -4.0 };
        solid(&mut scene, "Wall", v3(x, 1.5, z), v3(56.0, 3.0, 1.0));
    }
    for i in 0..20 {
        let (x, z) = (-28.0 + (i * 7 % 56) as f32, -28.0 + (i * 11 % 56) as f32);
        solid(&mut scene, "Rock", v3(x, 0.5, z), v3(1.0, 1.0, 1.0));
    }
    let s = scene.spawn("NavMesh");
    scene.insert(s, Transform3D::default());
    scene.insert(
        s,
        NavMeshSurface { size: v3(64.0, 8.0, 64.0), cell_size: fx(0.5), ..Default::default() },
    );
    let started = Instant::now();
    let grid = navmesh::bake(&scene, s).unwrap();
    let baked = started.elapsed();
    assert_eq!((grid.nx, grid.nz), (128, 128));
    let started = Instant::now();
    let path = grid.path(P3::units(-30, 0, -30), P3::units(30, 0, 30)).expect("a long way");
    let found = started.elapsed();
    let started = Instant::now();
    let again = navmesh::bake(&scene, s).unwrap();
    let cached = started.elapsed();
    assert!(std::sync::Arc::ptr_eq(&grid, &again));
    eprintln!(
        "128x128 bake {baked:?}, long path ({} corners) {found:?}, cached lookup {cached:?}",
        path.len()
    );
    assert!(path.len() >= 8, "it zig-zags through the gaps: {}", path.len());
    assert!(baked.as_secs_f32() < 2.0 && found.as_secs_f32() < 1.0);
}

#[test]
fn a_path_within_one_cell_is_just_its_ends() {
    let (scene, _) = level();
    let (a, b) = (v3(2.02, 0.0, 2.02), v3(2.05, 0.0, 2.04));
    let path = navmesh::find_path(&scene, a, b).expect("there is a way");
    assert_eq!(path.len(), 2, "{path:?}");
    assert_eq!(navmesh::find_path(&scene, a, a).expect("already there").len(), 2);
}
